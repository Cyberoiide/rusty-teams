//! Signing in to Teams from inside the web app. The sign-in socket of `crate::signin` also opens
//! with the session cookie, from a page of an allowed origin. A lost sign-in is first repaired
//! without anyone watching, by loading the login tab again: the broker's SSO cookie often signs
//! it in. A login that Microsoft refuses to renew is removed for that (`Session::
//! forget_refused_sign_in`).
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use serde_json::{Value, json};
use store::Store;
use teams_core::BoxFuture;
use tokio::time::Instant;

use super::for_engines;
use crate::web::api::{error, failed, json};
use crate::web::teams::lock;
use crate::web::{WebState, session};

/// How often the background check looks at the sign-in.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// At most one silent repair in this time, whoever asked for it.
const RETRY_EVERY: Duration = Duration::from_secs(10 * 60);
/// The same for a page that asks to sign in while no login is open: a repair wipes nothing typed,
/// but a sign-in just done needs this long to load Teams.
const RETRY_FOR_VIEWER: Duration = Duration::from_secs(90);
/// How long a repair waits for Teams to be signed in again.
const WAIT_FOR_SIGN_IN: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_secs(2);
/// Store key of the address that Microsoft's sign-in opens with.
const EMAIL_KEY: &str = "signin_email";
/// The longest address mail allows.
const MAX_EMAIL_BYTES: usize = 254;

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/signin/status", get(status))
            .route("/api/signin/email", get(email).put(save_email))
    }
}

/// `GET /api/signin/status`: whether the panel can show the sign-in. `--demo` has no browser and
/// no sign-in socket.
async fn status(State(state): State<Arc<WebState>>) -> Response {
    json(json!({ "available": !state.demo }))
}

/// The address that Microsoft's sign-in opens with, when one is set.
pub fn stored_email(store: &Store) -> Option<String> {
    let email = store.meta(EMAIL_KEY).ok().flatten();
    email.filter(|email| !email.is_empty())
}

async fn email(State(state): State<Arc<WebState>>) -> Response {
    json(json!({ "email": stored_email(&state.store).unwrap_or_default() }))
}

/// `PUT /api/signin/email` with `{"email": "..."}`; an empty one asks for the address again.
async fn save_email(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(email) = body["email"].as_str().map(str::trim) else {
        return error(StatusCode::BAD_REQUEST, "email");
    };
    let address = email
        .split_once('@')
        .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty())
        && email.len() <= MAX_EMAIL_BYTES
        && !email.contains(|c: char| c.is_whitespace() || c.is_control());
    if !email.is_empty() && !address {
        return error(StatusCode::BAD_REQUEST, "email");
    }
    match state.store.set_meta(EMAIL_KEY, email) {
        Ok(()) => json(json!({ "email": email })),
        Err(problem) => failed(problem),
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {}
for_engines!(impl Calls {});

/// Who watches the sign-in, and the silent repair. One per server, in `WebState::ext`.
#[derive(Default)]
pub struct SignIn {
    viewers: AtomicUsize,
    repairing: AtomicBool,
    last_try: Mutex<Option<Instant>>,
    phone_asked: Mutex<Option<Instant>>,
    /// Set at [`boot`]: it asks Microsoft whether the login still renews.
    teams: OnceLock<::session::Session>,
}

/// A page connected to the sign-in socket; it leaves when dropped.
pub struct Viewer(Arc<SignIn>);

impl Drop for Viewer {
    /// A page that left may only be asleep, as a phone is while its user is in Authenticator: a
    /// repair waits [`RETRY_EVERY`] from here, so a login half done is not wiped.
    fn drop(&mut self) {
        *self.0.last_try() = Some(Instant::now());
        self.0.viewers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SignIn {
    pub fn join(self: &Arc<Self>) -> Viewer {
        self.viewers.fetch_add(1, Ordering::SeqCst);
        Viewer(self.clone())
    }

    /// True while a silent repair runs: the socket shows no login meanwhile.
    pub fn repairing(&self) -> bool {
        self.repairing.load(Ordering::SeqCst)
    }

    /// False for [`RETRY_EVERY`] after the owner's phone was asked: a page that loads again, or a
    /// browser that starts again, does not ask again.
    pub fn may_ask_phone(&self) -> bool {
        lock(&self.phone_asked).is_none_or(|at| at.elapsed() >= RETRY_EVERY)
    }

    pub fn asked_phone(&self) {
        *lock(&self.phone_asked) = Some(Instant::now());
    }

    /// The sign-in just moved on: the next repair waits from here.
    pub fn tried(&self) {
        *self.last_try() = Some(Instant::now());
    }

    /// Takes a repair when none ran for `every` and at most `viewers` pages watch. A repair
    /// reloads the tab, which would wipe what a watching page has typed.
    fn claim(&self, viewers: usize, every: Duration) -> bool {
        let mut last = self.last_try();
        if self.viewers.load(Ordering::SeqCst) > viewers
            || self.repairing()
            || last.is_some_and(|at| at.elapsed() < every)
        {
            return false;
        }
        *last = Some(Instant::now());
        self.repairing.store(true, Ordering::SeqCst);
        true
    }

    /// The last repair, or the last page that left.
    fn last_try(&self) -> std::sync::MutexGuard<'_, Option<Instant>> {
        lock(&self.last_try)
    }
}

/// Loads Teams again, then waits up to [`WAIT_FOR_SIGN_IN`] for it to be signed in. Ends the
/// repair that [`SignIn::claim`] started.
async fn repair<R, F>(sign_in: &SignIn, ready: &R, reload: impl Future<Output = ()>)
where
    R: Fn() -> F,
    F: Future<Output = bool>,
{
    reload.await;
    let end = Instant::now() + WAIT_FOR_SIGN_IN;
    while !ready().await && Instant::now() < end {
        tokio::time::sleep(POLL).await;
    }
    sign_in.repairing.store(false, Ordering::SeqCst);
}

/// In the background: a sign-out with no page watching is repaired silently.
async fn watch<R, F, W, G>(sign_in: Arc<SignIn>, ready: R, reload: W)
where
    R: Fn() -> F,
    F: Future<Output = bool>,
    W: Fn() -> G,
    G: Future<Output = ()>,
{
    let mut was_out = false;
    loop {
        tokio::time::sleep(CHECK_EVERY).await;
        let out = !ready().await;
        // Out at two checks in a row: not a first start that is still signing in.
        if out && was_out && sign_in.claim(0, RETRY_EVERY) {
            repair(&sign_in, &ready, reload()).await;
        }
        was_out = out;
    }
}

fn ready(browser: &browser::Browser) -> impl Fn() -> BoxFuture<'static, bool> + Send + 'static {
    let browser = browser.clone();
    move || {
        let browser = browser.clone();
        Box::pin(async move { browser.teams_sign_in_ready().await })
    }
}

fn reload(
    browser: &browser::Browser,
    teams: ::session::Session,
    store: Arc<Store>,
) -> impl Fn() -> BoxFuture<'static, ()> + Send + 'static {
    let browser = browser.clone();
    move || {
        let (browser, teams) = (browser.clone(), teams.clone());
        let email = stored_email(&store);
        Box::pin(async move {
            crate::signin::reload_login(&browser, &teams, email.as_deref()).await;
        })
    }
}

/// Called once when the server starts, before anyone signed in, and never in demo mode.
pub fn boot(runtime: &Arc<crate::Runtime>, teams: ::session::Session) {
    let browser = &runtime.browser;
    let sign_in = runtime.web.ext::<SignIn>();
    let _ = sign_in.teams.set(teams.clone());
    let reload = reload(browser, teams, runtime.web.store.clone());
    tokio::spawn(watch(sign_in, ready(browser), reload));
}

/// A page asks to sign in while Teams is signed out: unless a repair ran lately, try silently
/// before it shows a login. With `login_open`, another page may be typing in it.
pub fn repair_for_viewer(runtime: &Arc<crate::Runtime>, login_open: bool) {
    let sign_in = runtime.web.ext::<SignIn>();
    let Some(teams) = sign_in.teams.get().cloned() else {
        return;
    };
    let (viewers, every) = if login_open {
        (1, RETRY_EVERY)
    } else {
        (usize::MAX, RETRY_FOR_VIEWER)
    };
    if !sign_in.claim(viewers, every) {
        return;
    }
    let ready = ready(&runtime.browser);
    let reload = reload(&runtime.browser, teams, runtime.web.store.clone());
    tokio::spawn(async move { repair(&sign_in, &ready, reload()).await });
}

/// True when the sign-in socket opens with the session cookie, with no token: a browser's page
/// (`Origin` is there) that has the cookie. The host guard in front (`mcp::auth::require_host`)
/// already refused an `Origin` that is not one of `--allowed-host`. It is not compared with
/// `Host`: the SSO proxy in front sends the server's own address there.
pub fn opens_by_cookie(state: &WebState, headers: &HeaderMap) -> bool {
    // Another client has the token to show.
    if headers.get(ORIGIN).is_none() {
        return false;
    }
    session::has_cookie(&state.store, headers).unwrap_or_else(|error| {
        log::error!("web session key: {error}");
        false
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    use super::*;
    use crate::web::testing;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(*name, value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn the_cookie_opens_only_from_a_browser_page() {
        let state = testing::state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let cookie = format!("rt_session={}", session::key(&state.store).unwrap());
        let opens = |pairs: &[(&'static str, &str)]| opens_by_cookie(&state, &headers(pairs));
        // Behind the SSO proxy, `Host` is the server's own address.
        let host = ("host", "10.0.0.5:40615");
        let page = ("origin", "https://teams.example.test");
        assert!(opens(&[host, page, ("cookie", &cookie)]));
        assert!(!opens(&[host, page]));
        assert!(!opens(&[host, page, ("cookie", "rt_session=wrong")]));
        // Without a browser's Origin, the cookie alone is not enough: the token comes first.
        assert!(!opens(&[host, ("cookie", &cookie)]));
    }

    /// The sign-in routes behind the server's real host guard, as `main.rs` serves them, for
    /// `allowed` hosts. The browser is never started. Gives the cookie value too.
    async fn start_guarded(allowed: &[&str]) -> (mcp::ServerHandle, String) {
        let store = Arc::new(store::Store::open_in_memory().unwrap());
        let web = testing::state_on(store.clone());
        let cookie = format!("rt_session={}", session::key(&web.store).unwrap());
        let runtime = Arc::new(crate::Runtime {
            browser: crate::signin::test_browser(),
            web_token: "right".to_owned(),
            web,
        });
        let source = Arc::new(agent_source::AppSource::new(store.clone()));
        let (ui_tx, _ui_rx) = tokio::sync::mpsc::unbounded_channel();
        let hub = mcp::AgentHub::new(store, crate::server_policy(true), ui_tx);
        let handle = mcp::start_with(
            hub,
            source as Arc<dyn mcp::TeamsSource>,
            mcp::ServerOptions {
                addr: "127.0.0.1:0".parse().unwrap(),
                allowed_hosts: allowed.iter().map(|host| (*host).to_owned()).collect(),
                routes: crate::signin::routes(runtime),
                read_only: true,
            },
            "agent".to_owned(),
        )
        .await
        .unwrap();
        (handle, cookie)
    }

    #[tokio::test]
    async fn the_proxy_opens_the_socket_and_another_site_does_not() {
        let (handle, cookie) = start_guarded(&["10.0.0.5:40615", "teams.example.test"]).await;
        let addr = handle.addr;
        let open = |origin: Option<&'static str>| {
            let cookie = cookie.clone();
            async move {
                let mut request = format!("ws://{addr}/signin/ws")
                    .into_client_request()
                    .unwrap();
                let headers = request.headers_mut();
                headers.insert("host", "10.0.0.5:40615".parse().unwrap());
                if let Some(origin) = origin {
                    headers.insert("origin", origin.parse().unwrap());
                }
                headers.insert("cookie", cookie.parse().unwrap());
                tokio_tungstenite::connect_async(request).await
            }
        };
        for origin in ["https://evil.example", "null"] {
            let refused = open(Some(origin)).await;
            assert!(
                matches!(&refused, Err(tokio_tungstenite::tungstenite::Error::Http(answer)) if answer.status() == 403),
                "{origin}: {refused:?}"
            );
        }
        // Without an Origin the cookie alone opens nothing: the token is asked, and a wrong one
        // closes the socket.
        let (mut client, _) = open(None).await.unwrap();
        client
            .send(WsMessage::text(r#"{"type":"auth","token":"wrong"}"#))
            .await
            .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(10), client.next())
            .await
            .expect("the server answers")
            .expect("a message")
            .unwrap();
        assert!(
            matches!(&first, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 4401),
            "{first:?}"
        );
        // The proxied page needs no token: the status comes first.
        let (mut client, _) = open(Some("https://teams.example.test")).await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(10), client.next())
            .await
            .expect("the server answers")
            .expect("a message")
            .unwrap();
        let status: serde_json::Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
        assert_eq!(status["type"], "status");
        assert_eq!(status["signed_in"], false);
        client.close(None).await.unwrap();
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn status_route_says_demo_has_no_sign_in() {
        let (addr, cookie) = testing::start_demo().await;
        let status = testing::get_json(addr, "/api/signin/status", &cookie).await;
        assert_eq!(status, json!({"available": false}));
    }

    #[tokio::test]
    async fn the_sign_in_address_is_kept_and_checked() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (addr, cookie) = testing::serve(testing::state_on(store.clone())).await;
        let path = "/api/signin/email";
        assert_eq!(
            testing::get_json(addr, path, &cookie).await,
            json!({"email": ""})
        );
        let put = |body: &'static str| testing::write(addr, "PUT", path, &cookie, body);
        assert!(
            put(r#"{"email":" ada@example.test "}"#)
                .await
                .0
                .contains("200")
        );
        assert_eq!(stored_email(&store).as_deref(), Some("ada@example.test"));
        for bad in [
            r#"{"email":"ada"}"#,
            r#"{"email":"ada@"}"#,
            r#"{"email":"a b@c"}"#,
            r#"{}"#,
            "no",
        ] {
            assert!(put(bad).await.0.contains("400"), "{bad}");
        }
        assert_eq!(stored_email(&store).as_deref(), Some("ada@example.test"));
        assert!(put(r#"{"email":""}"#).await.0.contains("200"));
        assert_eq!(stored_email(&store), None);
    }

    /// A fake browser: how often Teams was loaded again, and whether it is signed in.
    #[derive(Default)]
    struct Fake {
        reloads: AtomicU32,
        signed_in: AtomicBool,
        /// Signed in once it is loaded again.
        heals: AtomicBool,
    }

    fn spawn_watch(sign_in: &Arc<SignIn>, fake: &Arc<Fake>) {
        let (ready_fake, reload_fake) = (fake.clone(), fake.clone());
        tokio::spawn(watch(
            sign_in.clone(),
            move || {
                let fake = ready_fake.clone();
                async move { fake.signed_in.load(Ordering::SeqCst) }
            },
            move || {
                let fake = reload_fake.clone();
                async move {
                    fake.reloads.fetch_add(1, Ordering::SeqCst);
                    if fake.heals.load(Ordering::SeqCst) {
                        fake.signed_in.store(true, Ordering::SeqCst);
                    }
                }
            },
        ));
    }

    async fn wait(time: Duration) {
        tokio::time::sleep(time).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_sign_out_is_repaired_once_per_ten_minutes() {
        let (sign_in, fake) = (Arc::new(SignIn::default()), Arc::new(Fake::default()));
        spawn_watch(&sign_in, &fake);
        // The first check could be a start still signing in.
        wait(CHECK_EVERY + Duration::from_secs(1)).await;
        assert_eq!(fake.reloads.load(Ordering::SeqCst), 0);
        wait(CHECK_EVERY).await;
        assert_eq!(fake.reloads.load(Ordering::SeqCst), 1);
        assert!(sign_in.repairing(), "it waits for the sign-in");
        wait(WAIT_FOR_SIGN_IN + POLL).await;
        assert!(!sign_in.repairing(), "it gives up after 20 s");
        wait(RETRY_EVERY - Duration::from_secs(120)).await;
        assert_eq!(fake.reloads.load(Ordering::SeqCst), 1);
        wait(Duration::from_secs(120)).await;
        assert_eq!(fake.reloads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_repair_that_works_ends_at_once() {
        let (sign_in, fake) = (Arc::new(SignIn::default()), Arc::new(Fake::default()));
        fake.heals.store(true, Ordering::SeqCst);
        spawn_watch(&sign_in, &fake);
        wait(CHECK_EVERY * 2 + Duration::from_secs(1)).await;
        assert_eq!(fake.reloads.load(Ordering::SeqCst), 1);
        assert!(!sign_in.repairing());
        wait(RETRY_EVERY * 2).await;
        assert_eq!(
            fake.reloads.load(Ordering::SeqCst),
            1,
            "signed in: nothing to repair"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn never_reloads_while_a_page_watches() {
        let (sign_in, fake) = (Arc::new(SignIn::default()), Arc::new(Fake::default()));
        let viewer = sign_in.join();
        spawn_watch(&sign_in, &fake);
        wait(RETRY_EVERY * 3).await;
        assert_eq!(fake.reloads.load(Ordering::SeqCst), 0);
        // The one watching page may start a repair before it shows the login; a second may not.
        assert!(!sign_in.claim(0, RETRY_EVERY));
        let second = sign_in.join();
        assert!(!sign_in.claim(1, RETRY_EVERY));
        drop(second);
        assert!(
            !sign_in.claim(1, RETRY_EVERY),
            "a page that left counts as a try"
        );
        drop(viewer);
        wait(CHECK_EVERY * 2).await;
        assert_eq!(fake.reloads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn without_an_open_login_a_page_need_not_wait_ten_minutes() {
        let sign_in = Arc::new(SignIn::default());
        let _viewers = (sign_in.join(), sign_in.join());
        // The background tries every ten minutes, so its last try is nearly always recent.
        sign_in.tried();
        wait(RETRY_FOR_VIEWER).await;
        assert!(!sign_in.claim(1, RETRY_EVERY));
        assert!(sign_in.claim(usize::MAX, RETRY_FOR_VIEWER));
        wait(RETRY_FOR_VIEWER).await;
        assert!(
            !sign_in.claim(usize::MAX, RETRY_FOR_VIEWER),
            "one repair at a time"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_phone_is_asked_once_per_ten_minutes() {
        let sign_in = SignIn::default();
        assert!(sign_in.may_ask_phone());
        sign_in.asked_phone();
        wait(RETRY_EVERY - Duration::from_secs(1)).await;
        assert!(!sign_in.may_ask_phone());
        wait(Duration::from_secs(1)).await;
        assert!(sign_in.may_ask_phone());
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_that_left_holds_off_a_repair_for_ten_minutes() {
        let sign_in = Arc::new(SignIn::default());
        let viewer = sign_in.join();
        // A phone asleep while its user is in Authenticator, after a long look at the login.
        wait(Duration::from_secs(11 * 60)).await;
        drop(viewer);
        assert!(!sign_in.claim(0, RETRY_EVERY));
        assert!(!sign_in.claim(1, RETRY_EVERY));
        wait(RETRY_EVERY - Duration::from_secs(1)).await;
        assert!(!sign_in.claim(0, RETRY_EVERY));
        wait(Duration::from_secs(1)).await;
        assert!(sign_in.claim(0, RETRY_EVERY));
    }
}
