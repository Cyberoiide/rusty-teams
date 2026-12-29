//! The sign-in page: streams the browser's login tab as JPEG frames over a WebSocket and sends
//! the user's clicks and keys back to it. Frames are screenshots of the Microsoft login and the
//! input carries passwords: nothing here is logged or written to disk.

pub mod input;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use browser::{Browser, PipeConnection};
use serde_json::{Value, json};
use session::Session;
use tokio::time::{Interval, MissedTickBehavior};

use crate::Runtime;
use crate::web::features::signin_embed::{self, SignIn};
use input::{ClientMessage, MouseEvent, cdp_command, device_metrics};

const PAGE: &str = include_str!("page.html");
const SCRIPT: &str = include_str!("signin.js");
/// Run in the login tab while someone watches it.
const AUTHENTICATOR: &str = include_str!("authenticator.js");
const MICROSOFT_LOGIN: &str = "https://login.microsoftonline.com";
// It drives a remote browser: no other site may frame it.
const CSP: &str = "default-src 'self'; img-src data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const UNAUTHORIZED: u16 = 4401;
const STATUS_EVERY: Duration = Duration::from_secs(2);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long asking Microsoft whether the login still renews may take.
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(15);
/// A client that takes no message for this long (asleep, half-open TCP) counts as gone.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

pub fn routes(runtime: Arc<Runtime>) -> Router {
    Router::new()
        .route("/signin", get(page))
        .route("/signin.js", get(script))
        .route("/signin/ws", get(websocket))
        .with_state(runtime)
}

async fn page() -> Response {
    (
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CONTENT_SECURITY_POLICY, CSP),
            (CACHE_CONTROL, "no-cache"),
        ],
        PAGE,
    )
        .into_response()
}

async fn script() -> Response {
    (
        [
            (CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        SCRIPT,
    )
        .into_response()
}

async fn websocket(
    State(runtime): State<Arc<Runtime>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let by_cookie = signin_embed::opens_by_cookie(&runtime.web, &headers);
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| serve(socket, runtime, by_cookie))
}

/// The page that asks its user to sign in: the newest Microsoft login, else the page of the
/// organisation that the login went on to. Never Teams itself: it shows cached chats while it is
/// signed out, which look signed in. Beside a Teams tab, a page of the organisation is left over
/// from an earlier login.
pub fn login_tab(tabs: &[browser::Tab]) -> Option<&browser::Tab> {
    let newest = |wanted: fn(&browser::Tab) -> bool| tabs.iter().rev().find(|tab| wanted(tab));
    newest(|tab| tab.login).or_else(|| match teams_tab(tabs) {
        Some(_) => None,
        None => newest(|tab| tab.secure && tab.app.is_none()),
    })
}

fn teams_tab(tabs: &[browser::Tab]) -> Option<&browser::Tab> {
    tabs.iter().find(|tab| tab.app == Some(browser::App::Teams))
}

/// The tab a silent sign-in loads again: the newest login page, else the Teams tab.
pub fn pick_tab(tabs: &[browser::Tab]) -> Option<&browser::Tab> {
    tabs.iter()
        .rev()
        .find(|tab| tab.login)
        .or_else(|| teams_tab(tabs))
}

/// `by_cookie`: the web app's own page, signed in already; else the token comes first.
async fn serve(mut socket: WebSocket, runtime: Arc<Runtime>, by_cookie: bool) {
    if !by_cookie && !authenticate(&mut socket, &runtime.web_token).await {
        let close = CloseFrame {
            code: UNAUTHORIZED,
            reason: "unauthorized".into(),
        };
        let _ = socket.send(Message::Close(Some(close))).await;
        return;
    }
    let sign_in = runtime.web.ext::<SignIn>();
    let _viewer = sign_in.join();
    if !runtime.browser.teams_sign_in_ready().await {
        // Not known counts as open: another page may be typing in it.
        let login_open = !matches!(current_login(&runtime.browser).await, Ok(None));
        signin_embed::repair_for_viewer(&runtime, login_open);
    }
    // The size the page asked the login to be drawn at, for a phone.
    let mut metrics = None;
    let mut ticker = tokio::time::interval(STATUS_EVERY);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Each pass waits for a tick, so a lost tab or a closed pipe is retried after a pause.
    while wait_tick(&mut socket, &mut ticker, &mut metrics).await {
        let signed_in = runtime.browser.teams_sign_in_ready().await;
        let repairing = sign_in.repairing();
        let listed = if signed_in || repairing {
            Ok(None)
        } else {
            current_login(&runtime.browser).await
        };
        let unknown = listed.is_err();
        let login = listed.unwrap_or_default();
        // Without a login to show, the page says that the sign-in runs by itself.
        let by_itself = !signed_in && login.is_none();
        if send(&mut socket, status_message(signed_in, by_itself, None))
            .await
            .is_err()
        {
            return;
        }
        if signed_in || repairing || unknown {
            continue;
        }
        let Some(target) = login else {
            signin_embed::repair_for_viewer(&runtime, false);
            continue;
        };
        let Some(pipe) = runtime.browser.pipe() else {
            continue;
        };
        let cast = Cast {
            sign_in: &sign_in,
            browser: &runtime.browser,
            pipe: &pipe,
            target: &target,
        };
        if !cast.run(&mut socket, &mut ticker, &mut metrics).await {
            return;
        }
        // The login may be done: Teams gets time to load before the next silent try.
        sign_in.tried();
    }
}

/// True when the first message, within [`AUTH_TIMEOUT`], is `auth` with the web token.
async fn authenticate(socket: &mut WebSocket, token: &str) -> bool {
    let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(AUTH_TIMEOUT, socket.recv()).await
    else {
        return false;
    };
    match serde_json::from_str::<ClientMessage>(text.as_str()) {
        Ok(ClientMessage::Auth { token: presented }) => crate::web::right_token(&presented, token),
        _ => false,
    }
}

/// Waits for the next status tick, dropping page messages meanwhile but the size it asks for.
/// False once the socket closed.
async fn wait_tick(
    socket: &mut WebSocket,
    ticker: &mut Interval,
    metrics: &mut Option<Value>,
) -> bool {
    loop {
        tokio::select! {
            _ = ticker.tick() => return true,
            message = socket.recv() => {
                if !is_open(&message) {
                    return false;
                }
                if let Some(asked) = viewport(&message) {
                    *metrics = asked;
                }
            }
        }
    }
}

/// For a `viewport` message: the device metrics it asks for, `None` inside for the browser's own.
fn viewport(message: &Option<Result<Message, axum::Error>>) -> Option<Option<Value>> {
    let Some(Ok(Message::Text(text))) = message else {
        return None;
    };
    match serde_json::from_str::<ClientMessage>(text.as_str()) {
        Ok(ClientMessage::Viewport { width, height }) => Some(device_metrics(width, height)),
        _ => None,
    }
}

fn is_open(message: &Option<Result<Message, axum::Error>>) -> bool {
    matches!(message, Some(Ok(message)) if !matches!(message, Message::Close(_)))
}

/// What a silent sign-in loads again.
#[derive(Debug, PartialEq, Eq)]
pub enum Reload<'a> {
    /// The tab the sign-in page would show, in place: no tab is added.
    Tab(&'a str),
    /// No login and no Teams tab at all: Teams is opened.
    OpenTeams,
}

pub fn reload_plan(tabs: &[browser::Tab]) -> Reload<'_> {
    match pick_tab(tabs) {
        Some(tab) => Reload::Tab(&tab.id),
        None => Reload::OpenTeams,
    }
}

/// Loads the login again for a silent sign-in, by [`reload_plan`]. A login that Microsoft refuses
/// to renew is removed first: with it Teams only loads its cached chats again, which look signed
/// in, and never opens the Microsoft sign-in.
pub async fn reload_login(browser: &Browser, teams: &Session, email: Option<&str>) {
    let Ok(tabs) = browser.tabs().await else {
        return;
    };
    // Removing would take the state of an open login from under it.
    if login_tab(&tabs).is_none() {
        match tokio::time::timeout(REFUSAL_TIMEOUT, teams.forget_refused_sign_in(email)).await {
            Ok(Ok(true)) => {
                log::info!("Microsoft refuses to renew the Teams login: removed it");
                return;
            }
            Ok(Ok(false)) => {}
            Ok(Err(error)) => log::info!(
                "Teams login not checked: {}",
                crate::loggable_session(&error)
            ),
            Err(_) => log::info!("Teams login not checked: no answer in time"),
        }
    }
    match reload_plan(&tabs) {
        Reload::Tab(target) => {
            // No pipe: teams-server refuses to start without one (`require_pipe`), nothing to try.
            let Some(pipe) = browser.pipe() else { return };
            let attached = call(
                &pipe,
                "Target.attachToTarget",
                json!({ "targetId": target, "flatten": true }),
                None,
            )
            .await;
            let Some(session) = attached
                .as_ref()
                .and_then(|answer| answer.get("sessionId"))
                .and_then(Value::as_str)
            else {
                return;
            };
            call(
                &pipe,
                "Page.reload",
                json!({ "ignoreCache": false }),
                Some(session),
            )
            .await;
            call(
                &pipe,
                "Target.detachFromTarget",
                json!({ "sessionId": session }),
                None,
            )
            .await;
        }
        Reload::OpenTeams => {
            if let Err(error) = browser.wake(browser::App::Teams).await {
                log::warn!("opening Teams for sign-in: {error}");
            }
        }
    }
}

async fn current_login(browser: &Browser) -> Result<Option<String>, browser::BrowserError> {
    let tabs = browser.tabs().await?;
    Ok(login_tab(&tabs).map(|tab| tab.id.clone()))
}

/// One tab streamed to one page.
struct Cast<'a> {
    sign_in: &'a SignIn,
    browser: &'a Browser,
    pipe: &'a PipeConnection,
    target: &'a str,
}

impl Cast<'_> {
    /// Streams `target` until it is no login page any more, a newer one should be shown, or Teams
    /// is signed in. The tab is drawn at the size `metrics` asks for while it streams. False once the
    /// socket closed.
    async fn run(
        &self,
        socket: &mut WebSocket,
        ticker: &mut Interval,
        metrics: &mut Option<Value>,
    ) -> bool {
        let pipe = self.pipe;
        let attached = call(
            pipe,
            "Target.attachToTarget",
            json!({ "targetId": self.target, "flatten": true }),
            None,
        )
        .await;
        let Some(session) = attached
            .as_ref()
            .and_then(|answer| answer.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return true;
        };
        let mut events = pipe.subscribe_session(&session);
        if let Some(metrics) = metrics.clone() {
            call(
                pipe,
                "Emulation.setDeviceMetricsOverride",
                metrics,
                Some(&session),
            )
            .await;
        }
        let open = match call(
            pipe,
            "Page.startScreencast",
            json!({"format": "jpeg", "quality": 60, "maxWidth": 1280, "maxHeight": 900}),
            Some(&session),
        )
        .await
        {
            Some(_) => {
                self.stream(socket, ticker, &session, &mut events, metrics)
                    .await
            }
            None => true,
        };
        if !pipe.is_closed() {
            // The tab is drawn at its own size again for whoever uses it next.
            call(
                pipe,
                "Emulation.clearDeviceMetricsOverride",
                json!({}),
                Some(&session),
            )
            .await;
            call(pipe, "Page.stopScreencast", json!({}), Some(&session)).await;
        }
        pipe.forget_session(&session);
        if !pipe.is_closed() {
            call(
                pipe,
                "Target.detachFromTarget",
                json!({ "sessionId": session }),
                None,
            )
            .await;
        }
        open
    }

    async fn stream(
        &self,
        socket: &mut WebSocket,
        ticker: &mut Interval,
        session: &str,
        events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
        metrics: &mut Option<Value>,
    ) -> bool {
        let (browser, pipe) = (self.browser, self.pipe);
        // Until the first frame there is no image to point at; mouse input waits for it.
        let mut scale = f64::NAN;
        // Someone clicked or typed: the page is theirs, and nothing is chosen for them any more.
        let mut touched = false;
        loop {
            tokio::select! {
                event = events.recv() => {
                    // The tab went away, its session detached, or the pipe closed.
                    let Some(event) = event else { return true };
                    if event.get("method").and_then(Value::as_str) != Some("Page.screencastFrame") {
                        continue;
                    }
                    let Some(frame) = event.get("params").and_then(read_frame) else { continue };
                    if let Some(frame_scale) = frame.scale {
                        scale = frame_scale;
                    }
                    if send(socket, frame.message).await.is_err() {
                        return false;
                    }
                    call(pipe, "Page.screencastFrameAck", json!({ "sessionId": frame.ack }), Some(session)).await;
                }
                message = socket.recv() => {
                    if !is_open(&message) {
                        return false;
                    }
                    if let Some(asked) = viewport(&message) {
                        let command = match &asked {
                            Some(asked) => ("Emulation.setDeviceMetricsOverride", asked.clone()),
                            None => ("Emulation.clearDeviceMetricsOverride", json!({})),
                        };
                        *metrics = asked;
                        call(pipe, command.0, command.1, Some(session)).await;
                        continue;
                    }
                    // A non-text message, bad JSON, or input `cdp_command` refuses is dropped without a
                    // trace. A message over the size limit is a socket error and ends the stream above.
                    let Some(Ok(Message::Text(text))) = message else { continue };
                    let Ok(message) = serde_json::from_str::<ClientMessage>(text.as_str()) else { continue };
                    touched |= !matches!(message, ClientMessage::Mouse { event: MouseEvent::Move, .. });
                    if let Some((method, params)) = cdp_command(&message, scale) {
                        call(pipe, method, params, Some(session)).await;
                    }
                }
                _ = ticker.tick() => {
                    let signed_in = browser.teams_sign_in_ready().await;
                    let may_ask = !touched && self.sign_in.may_ask_phone();
                    let number = match authenticator(pipe, session, may_ask).await {
                        Some(Value::Bool(true)) => {
                            self.sign_in.asked_phone();
                            None
                        }
                        Some(Value::String(number)) => Some(number),
                        _ => None,
                    };
                    if send(socket, status_message(signed_in, false, number.as_deref())).await.is_err() {
                        return false;
                    }
                    // A failed tab listing is no reason to restart: a closed tab ends `events`.
                    let moved = browser.tabs().await.is_ok_and(|tabs| {
                        login_tab(&tabs).is_none_or(|tab| tab.id != self.target)
                    });
                    if signed_in || moved {
                        return true;
                    }
                }
            }
        }
    }
}

/// What `authenticator.js` answers in the login tab.
async fn authenticator(pipe: &PipeConnection, session: &str, may_ask: bool) -> Option<Value> {
    let expression = format!("{AUTHENTICATOR}({}, {may_ask})", json!(MICROSOFT_LOGIN));
    let params = json!({ "expression": expression, "returnByValue": true });
    let answer = call(pipe, "Runtime.evaluate", params, Some(session)).await?;
    answer.pointer("/result/value").cloned()
}

/// `method` on the browser, or on the tab of `session`; `None` when it failed or timed out.
async fn call(
    pipe: &PipeConnection,
    method: &str,
    params: Value,
    session: Option<&str>,
) -> Option<Value> {
    tokio::time::timeout(CALL_TIMEOUT, pipe.call(method, params, session))
        .await
        .ok()?
        .ok()
}

async fn send(socket: &mut WebSocket, text: String) -> Result<(), ()> {
    bounded(socket.send(Message::Text(text.into()))).await
}

/// `send`, failed when it is not done within [`SEND_TIMEOUT`], so a stalled client ends the
/// stream and the screencast is stopped and detached.
async fn bounded<E>(send: impl std::future::Future<Output = Result<(), E>>) -> Result<(), ()> {
    match tokio::time::timeout(SEND_TIMEOUT, send).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// `repairing`: there is no login to show, the sign-in runs by itself. `number`: to be entered in
/// the Authenticator app.
fn status_message(signed_in: bool, repairing: bool, number: Option<&str>) -> String {
    json!({"type": "status", "signed_in": signed_in, "repairing": repairing, "number": number})
        .to_string()
}

struct Frame {
    /// The `frame` message for the page.
    message: String,
    /// The frame number `Page.screencastFrameAck` wants back.
    ack: Value,
    /// CSS pixels per image pixel, when the image could be read.
    scale: Option<f64>,
}

/// The parts of a `Page.screencastFrame` event the page and the ack need.
fn read_frame(params: &Value) -> Option<Frame> {
    let data = params.get("data")?.as_str()?;
    let ack = params.get("sessionId")?.clone();
    let device_width = params
        .get("metadata")
        .and_then(|metadata| metadata.get("deviceWidth"))
        .and_then(Value::as_f64);
    let image_width = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()
        .and_then(|bytes| jpeg_width(&bytes));
    let scale = match (device_width, image_width) {
        (Some(css), Some(pixels)) if css > 0.0 && pixels > 0 => Some(css / f64::from(pixels)),
        _ => None,
    };
    Some(Frame {
        message: json!({"type": "frame", "data": data}).to_string(),
        ack,
        scale,
    })
}

/// The width in the start-of-frame segment of a JPEG.
fn jpeg_width(bytes: &[u8]) -> Option<u16> {
    if bytes.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xFF {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        match marker {
            // Fill byte before a marker.
            0xFF => at += 1,
            // Start of scan: the header is over.
            0xDA => return None,
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let width = bytes.get(at + 7..at + 9)?;
                return Some(u16::from_be_bytes([width[0], width[1]]));
            }
            _ => {
                let length = bytes.get(at + 2..at + 4)?;
                at += 2 + usize::from(u16::from_be_bytes([length[0], length[1]]));
            }
        }
    }
}

#[cfg(test)]
pub use tests::{first_answer, test_browser};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    use super::*;
    use crate::Runtime;

    fn tab(id: &str, app: Option<browser::App>, login: bool) -> browser::Tab {
        browser::Tab {
            id: id.to_owned(),
            app,
            host: None,
            login,
            parked: false,
            web: true,
            secure: true,
        }
    }

    #[test]
    fn picks_newest_login_tab() {
        let tabs = [
            tab("LOGIN-1", None, true),
            tab("TEAMS", Some(browser::App::Teams), false),
            tab("LOGIN-2", None, true),
        ];
        assert_eq!(pick_tab(&tabs).map(|tab| tab.id.as_str()), Some("LOGIN-2"));
        let tabs = [
            tab("OTHER", None, false),
            tab("TEAMS", Some(browser::App::Teams), false),
        ];
        assert_eq!(pick_tab(&tabs).map(|tab| tab.id.as_str()), Some("TEAMS"));
        assert!(pick_tab(&[tab("OTHER", None, false)]).is_none());
    }

    #[test]
    fn only_a_login_page_is_shown_never_teams() {
        let shown = |tabs: &[browser::Tab]| login_tab(tabs).map(|tab| tab.id.clone());
        let teams = || tab("TEAMS", Some(browser::App::Teams), false);
        assert_eq!(shown(&[teams()]), None);
        assert_eq!(shown(&[]), None);
        assert_eq!(
            shown(&[
                tab("LOGIN-1", None, true),
                teams(),
                tab("LOGIN-2", None, true)
            ]),
            Some("LOGIN-2".to_owned())
        );
        // Microsoft sent the login on to the organisation's own page.
        assert_eq!(shown(&[tab("ORG", None, false)]), Some("ORG".to_owned()));
        // Left over from an earlier login: it must not keep a dead login from being removed.
        assert_eq!(shown(&[teams(), tab("ORG", None, false)]), None);
        let mut blank = tab("BLANK", None, false);
        blank.secure = false;
        assert_eq!(shown(&[blank]), None);
    }

    #[test]
    fn a_repair_reloads_the_login_tab_and_opens_none() {
        // Signed out, the Teams tab has moved to the login: no tab is Teams any more.
        let tabs = [tab("LOGIN", None, true), tab("OTHER", None, false)];
        assert_eq!(reload_plan(&tabs), Reload::Tab("LOGIN"));
        let tabs = [tab("TEAMS", Some(browser::App::Teams), false)];
        assert_eq!(reload_plan(&tabs), Reload::Tab("TEAMS"));
        assert_eq!(reload_plan(&[tab("OTHER", None, false)]), Reload::OpenTeams);
        assert_eq!(reload_plan(&[]), Reload::OpenTeams);
    }

    /// A JPEG header with a quantization table, then a baseline start of frame of 640x480.
    fn jpeg(width: u16) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x04, 0x00, 0x00];
        bytes.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0xE0]);
        bytes.extend(width.to_be_bytes());
        bytes
    }

    #[test]
    fn jpeg_width_reads_the_start_of_frame() {
        assert_eq!(jpeg_width(&jpeg(640)), Some(640));
        assert_eq!(jpeg_width(b"not a jpeg"), None);
        assert_eq!(jpeg_width(&jpeg(640)[..10]), None);
        // A Huffman table (C4) is not a start of frame; scan data ends the search.
        let mut huffman = vec![0xFF, 0xD8, 0xFF, 0xC4, 0x00, 0x02, 0xFF, 0xDA];
        assert_eq!(jpeg_width(&huffman), None);
        huffman.truncate(6);
        huffman.extend(&jpeg(320)[8..]);
        assert_eq!(jpeg_width(&huffman), Some(320));
    }

    #[test]
    fn frame_has_data_ack_and_scale() {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(jpeg(640));
        let params = json!({"data": data, "sessionId": 7, "metadata": {"deviceWidth": 1280.0}});
        let frame = read_frame(&params).unwrap();
        assert_eq!(frame.ack, json!(7));
        assert_eq!(frame.scale, Some(2.0));
        let message: Value = serde_json::from_str(&frame.message).unwrap();
        assert_eq!(message, json!({"type": "frame", "data": data}));
        // An unreadable image still shows; mouse input keeps the last scale.
        let params = json!({"data": "AAAA", "sessionId": 8, "metadata": {"deviceWidth": 800}});
        assert_eq!(read_frame(&params).unwrap().scale, None);
        assert!(read_frame(&json!({"data": "AAAA", "sessionId": 9})).is_some());
        assert!(read_frame(&json!({"sessionId": 9, "metadata": {}})).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_send_the_client_never_takes_fails() {
        assert_eq!(
            bounded(std::future::pending::<Result<(), ()>>()).await,
            Err(())
        );
        assert_eq!(bounded(async { Ok::<(), ()>(()) }).await, Ok(()));
        assert_eq!(bounded(async { Err::<(), _>("closed") }).await, Err(()));
    }

    #[test]
    fn status_names_sign_in() {
        assert_eq!(
            serde_json::from_str::<Value>(&status_message(true, false, None)).unwrap(),
            json!({"type": "status", "signed_in": true, "repairing": false, "number": null})
        );
        assert_eq!(
            serde_json::from_str::<Value>(&status_message(false, false, Some("07"))).unwrap(),
            json!({"type": "status", "signed_in": false, "repairing": false, "number": "07"})
        );
    }

    pub fn test_browser() -> browser::Browser {
        let to_local = |path: &str| path.to_owned();
        let inputs = browser::ConfigInputs {
            windows_variables: Default::default(),
            linux_data_dir: Some("/nonexistent-data".into()),
            home_dir: Some("/nonexistent-home".into()),
            to_local: &to_local,
        };
        let config =
            browser::Config::resolve(browser::Platform::Linux, browser::DEFAULT_PORT, &inputs)
                .unwrap();
        browser::Browser::new(config)
    }

    /// The sign-in routes on a loopback port; the browser is never started.
    async fn start_server() -> std::net::SocketAddr {
        let runtime = Arc::new(Runtime {
            browser: test_browser(),
            web_token: "right".to_owned(),
            web: crate::web::testing::state_on(Arc::new(store::Store::open_in_memory().unwrap())),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, routes(runtime)).await });
        addr
    }

    #[tokio::test]
    async fn ws_closes_without_auth() {
        let addr = start_server().await;
        assert_eq!(first_answer(addr, "wrong").await, None);
    }

    /// The first message `token` gets from the page's socket; `None` when it is refused.
    pub async fn first_answer(addr: std::net::SocketAddr, token: &str) -> Option<String> {
        let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/signin/ws"))
            .await
            .unwrap();
        client
            .send(WsMessage::text(
                json!({"type": "auth", "token": token}).to_string(),
            ))
            .await
            .unwrap();
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), client.next())
            .await
            .expect("the server answers")
            .expect("a message")
            .unwrap();
        match first {
            WsMessage::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), 4401);
                None
            }
            message => Some(message.into_text().unwrap().as_str().to_owned()),
        }
    }

    #[tokio::test]
    async fn right_token_gets_status_without_a_browser() {
        let addr = start_server().await;
        let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/signin/ws"))
            .await
            .unwrap();
        client
            .send(WsMessage::text(r#"{"type":"auth","token":"right"}"#))
            .await
            .unwrap();
        // Dropped without closing the socket: not JSON, then a message with no command.
        client.send(WsMessage::text("not json")).await.unwrap();
        client
            .send(WsMessage::text(r#"{"type":"auth","token":"again"}"#))
            .await
            .unwrap();
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), client.next())
            .await
            .expect("the server answers")
            .expect("a message")
            .unwrap();
        let status: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
        // The test browser never signs in; the page's own repair runs meanwhile.
        assert_eq!(status["type"], "status");
        assert_eq!(status["signed_in"], false);
    }

    async fn get(addr: std::net::SocketAddr, path: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn page_and_script_are_served_with_the_csp() {
        let addr = start_server().await;
        let page = get(addr, "/signin").await.to_ascii_lowercase();
        assert!(page.starts_with("http/1.1 200"), "{page}");
        assert!(page.contains(&format!("content-security-policy: {CSP}")));
        assert!(CSP.contains("frame-ancestors 'none'"));
        assert!(page.contains(r#"src="signin.js""#) && !page.contains("<script>"));
        let script = get(addr, "/signin.js").await;
        assert!(script.starts_with("HTTP/1.1 200") && script.contains("signin/ws"));
    }
}
