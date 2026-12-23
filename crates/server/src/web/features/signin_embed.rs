//! Signing in to Teams from inside the web app. The sign-in socket of `crate::signin` also opens
//! with the session cookie, from this server's own page. A lost sign-in is first repaired without
//! anyone watching, by loading the Teams tab again: the broker's SSO cookie often signs it in.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::header::{HOST, ORIGIN};
use axum::response::Response;
use axum::routing::get;
use serde_json::json;
use teams_core::BoxFuture;
use tokio::time::Instant;

use super::for_engines;
use crate::web::api::json;
use crate::web::{WebState, session};

/// How often the background check looks at the sign-in.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// At most one silent repair in this time, whoever asked for it.
const RETRY_EVERY: Duration = Duration::from_secs(10 * 60);
/// How long a repair waits for Teams to be signed in again.
const WAIT_FOR_SIGN_IN: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_secs(2);

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new().route("/api/signin/status", get(status))
    }
}

/// `GET /api/signin/status`: whether the panel can show the sign-in, and whether a silent repair
/// runs now.
async fn status(State(state): State<Arc<WebState>>) -> Response {
    let signed_in = (state.signed_in)().await;
    json(json!({
        "signed_in": signed_in,
        "repairing": state.ext::<SignIn>().repairing(),
        // `--demo` has no browser and no sign-in socket.
        "available": !state.demo,
    }))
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
}

/// A page connected to the sign-in socket; it leaves when dropped.
pub struct Viewer(Arc<SignIn>);

impl Drop for Viewer {
    fn drop(&mut self) {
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

    /// Takes the one repair of the next [`RETRY_EVERY`], when at most `viewers` pages watch. A
    /// repair reloads the tab, which would wipe what a watching page has typed.
    fn claim(&self, viewers: usize) -> bool {
        let mut last = self
            .last_try
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.viewers.load(Ordering::SeqCst) > viewers
            || last.is_some_and(|at| at.elapsed() < RETRY_EVERY)
        {
            return false;
        }
        *last = Some(Instant::now());
        self.repairing.store(true, Ordering::SeqCst);
        true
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
        if out && was_out && sign_in.claim(0) {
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

fn reload(browser: &browser::Browser) -> impl Fn() -> BoxFuture<'static, ()> + Send + 'static {
    let browser = browser.clone();
    move || {
        let browser = browser.clone();
        Box::pin(async move {
            if let Err(error) = browser.wake(browser::App::Teams).await {
                log::warn!("loading Teams again for sign-in: {error}");
            }
        })
    }
}

/// Called once when the server starts, before anyone signed in, and never in demo mode.
pub fn boot(runtime: &Arc<crate::Runtime>) {
    let browser = &runtime.browser;
    tokio::spawn(watch(
        runtime.web.ext::<SignIn>(),
        ready(browser),
        reload(browser),
    ));
}

/// A page opened the sign-in while Teams is signed out: unless another page watches or a repair
/// ran lately, try silently before the page shows the login.
pub fn repair_for_viewer(runtime: &Arc<crate::Runtime>) {
    let sign_in = runtime.web.ext::<SignIn>();
    if !sign_in.claim(1) {
        return;
    }
    let (ready, reload) = (ready(&runtime.browser), reload(&runtime.browser));
    tokio::spawn(async move { repair(&sign_in, &ready, reload()).await });
}

/// How the sign-in socket is opened.
#[derive(Debug, PartialEq, Eq)]
pub enum SocketAuth {
    /// This server's page, with its session cookie: signed in already.
    Cookie,
    /// The web token must come as the first message, as on `/signin`.
    Token,
    /// A page of another site.
    Refused,
}

pub fn socket_auth(state: &WebState, headers: &HeaderMap) -> SocketAuth {
    // Only a browser sends `Origin`; another client has the token to show.
    if headers.get(ORIGIN).is_none() {
        return SocketAuth::Token;
    }
    if !same_origin(headers) {
        return SocketAuth::Refused;
    }
    match session::has_cookie(&state.store, headers) {
        Ok(true) => SocketAuth::Cookie,
        Ok(false) => SocketAuth::Token,
        Err(error) => {
            log::error!("web session key: {error}");
            SocketAuth::Token
        }
    }
}

/// True when `Origin` names the host the request went to.
fn same_origin(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let (Some(origin), Some(host)) = (text(ORIGIN), text(HOST)) else {
        return false;
    };
    origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .is_some_and(|authority| authority.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use futures_util::StreamExt;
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
    fn origin_must_name_the_host() {
        let same = |pairs: &[(&'static str, &str)]| same_origin(&headers(pairs));
        assert!(same(&[
            ("origin", "https://teams.example"),
            ("host", "teams.example")
        ]));
        assert!(same(&[
            ("origin", "http://127.0.0.1:40699"),
            ("host", "127.0.0.1:40699")
        ]));
        assert!(same(&[
            ("origin", "https://Teams.Example"),
            ("host", "teams.example")
        ]));
        assert!(!same(&[
            ("origin", "https://evil.example"),
            ("host", "teams.example")
        ]));
        assert!(!same(&[
            ("origin", "https://teams.example.evil"),
            ("host", "teams.example")
        ]));
        assert!(!same(&[
            ("origin", "https://teams.example:8443"),
            ("host", "teams.example")
        ]));
        assert!(!same(&[("origin", "null"), ("host", "teams.example")]));
        assert!(!same(&[("host", "teams.example")]));
        assert!(!same(&[("origin", "https://teams.example")]));
    }

    #[test]
    fn the_cookie_opens_only_from_the_same_origin() {
        let state = testing::state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let cookie = format!("rt_session={}", session::key(&state.store).unwrap());
        let auth = |pairs: &[(&'static str, &str)]| socket_auth(&state, &headers(pairs));
        let host = ("host", "teams.example");
        let ours = ("origin", "https://teams.example");
        let theirs = ("origin", "https://evil.example");
        assert_eq!(auth(&[host, ours, ("cookie", &cookie)]), SocketAuth::Cookie);
        assert_eq!(
            auth(&[host, theirs, ("cookie", &cookie)]),
            SocketAuth::Refused
        );
        assert_eq!(auth(&[host, theirs]), SocketAuth::Refused);
        assert_eq!(auth(&[host, ours]), SocketAuth::Token);
        assert_eq!(
            auth(&[host, ours, ("cookie", "rt_session=wrong")]),
            SocketAuth::Token
        );
        // Without a browser's Origin, the cookie alone is not enough.
        assert_eq!(auth(&[host, ("cookie", &cookie)]), SocketAuth::Token);
    }

    /// The sign-in routes on a loopback port, the browser never started. Gives the cookie value.
    async fn start_signin() -> (std::net::SocketAddr, String) {
        let web = testing::state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let cookie = format!("rt_session={}", session::key(&web.store).unwrap());
        let runtime = Arc::new(crate::Runtime {
            browser: crate::signin::test_browser(),
            web_token: "right".to_owned(),
            web,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, crate::signin::routes(runtime)).await });
        (addr, cookie)
    }

    #[tokio::test]
    async fn a_cross_site_page_cannot_open_the_socket() {
        let (addr, cookie) = start_signin().await;
        let open = |origin: String| {
            let cookie = cookie.clone();
            async move {
                let mut request = format!("ws://{addr}/signin/ws")
                    .into_client_request()
                    .unwrap();
                request
                    .headers_mut()
                    .insert("origin", origin.parse().unwrap());
                request
                    .headers_mut()
                    .insert("cookie", cookie.parse().unwrap());
                tokio_tungstenite::connect_async(request).await
            }
        };
        let refused = open("https://evil.example".to_owned()).await;
        assert!(
            matches!(&refused, Err(tokio_tungstenite::tungstenite::Error::Http(answer)) if answer.status() == 403),
            "{refused:?}"
        );
        // The same page of this server needs no token: the status comes first.
        let (mut client, _) = open(format!("http://{addr}")).await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(10), client.next())
            .await
            .expect("the server answers")
            .expect("a message")
            .unwrap();
        let status: serde_json::Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
        assert_eq!(status["type"], "status");
        assert_eq!(status["signed_in"], false);
        client.close(None).await.unwrap();
    }

    #[tokio::test]
    async fn status_route_says_demo_has_no_sign_in() {
        let (addr, cookie) = testing::start_demo().await;
        let status = testing::get_json(addr, "/api/signin/status", &cookie).await;
        assert_eq!(
            status,
            json!({"signed_in": false, "repairing": false, "available": false})
        );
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
        assert!(!sign_in.claim(0));
        let second = sign_in.join();
        assert!(!sign_in.claim(1));
        drop(second);
        assert!(sign_in.claim(1));
        assert!(!sign_in.claim(1), "once per ten minutes");
        drop(viewer);
        wait(CHECK_EVERY * 2).await;
        assert_eq!(
            fake.reloads.load(Ordering::SeqCst),
            0,
            "the page's repair counts"
        );
    }
}
