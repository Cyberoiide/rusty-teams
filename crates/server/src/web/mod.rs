//! The web app: static files for Rusty Teams in a browser, and its JSON API behind the web
//! session. Everything is embedded, nothing is read from disk.

mod api;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../../core/tests/engine/common.rs"]
pub mod fake;
mod live;
mod session;
mod spans;
mod teams;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use agent_source::AppSource;
use axum::Router;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::{Method, StatusCode, Uri};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use store::Store;
use tokio::sync::{OnceCell, broadcast};

pub use api::face_ids;
pub use session::{load_or_create_token, right_token};
pub use teams::Teams;

const CSP: &str = "default-src 'self'; img-src 'self' data:; connect-src 'self'; style-src 'self'; font-src 'self'";
const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const FONT: &str = "font/ttf";
const SVG: &str = "image/svg+xml";
const PNG: &str = "image/png";
const MANIFEST: &str = "application/manifest+json";
/// The page's own files are asked for again on each visit, so an update never mixes old and new.
const CACHE_PAGE: &str = "no-cache";
const CACHE_ART: &str = "public, max-age=86400";

/// Whether Teams is signed in. A future because the real check asks the browser.
pub type SignedIn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// Something an open page should fetch again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The chat list.
    List,
    /// The messages of one chat, and its row.
    Chat(String),
    /// Photos that were missing may be there now.
    Photos,
}

/// What the web routes share.
pub struct WebState {
    pub store: Arc<Store>,
    /// Set once sync is ready.
    pub engine: OnceCell<Arc<dyn Teams>>,
    pub source: Arc<AppSource>,
    /// The web token. The agent's MCP token does not open the web app.
    pub token: String,
    pub changes: broadcast::Sender<Change>,
    pub signed_in: SignedIn,
    pub reads: teams::Reads,
    pub sends: teams::Sends,
}

impl WebState {
    pub fn new(
        store: Arc<Store>,
        source: Arc<AppSource>,
        token: String,
        signed_in: SignedIn,
    ) -> Self {
        WebState {
            store,
            engine: OnceCell::new(),
            source,
            token,
            changes: broadcast::channel(64).0,
            signed_in,
            reads: teams::Reads::default(),
            sends: teams::Sends::default(),
        }
    }
}

pub fn routes(state: Arc<WebState>) -> Router {
    Router::new()
        .route("/api/session", post(session::sign_in))
        .merge(api(state.clone()))
        .fallback(files)
        .with_state(state)
}

/// Every `/api/*` route but `POST /api/session` goes in here, behind the session layer. The
/// catch-all keeps unknown `/api/` paths behind it too: 401 signed out, 404 signed in.
fn api(state: Arc<WebState>) -> Router<Arc<WebState>> {
    let routes = Router::new()
        .route("/api/status", get(api::status))
        .route("/api/sidebar", get(api::sidebar))
        .route(
            "/api/chats/{id}/messages",
            get(api::messages).post(api::send_message),
        )
        .route("/api/chats/{id}/sync", post(api::sync))
        .route("/api/chats/{id}/read", post(api::mark_read))
        .route(
            "/api/chats/{id}/messages/{mid}/reactions/{emoji}",
            put(api::set_reaction).delete(api::unset_reaction),
        )
        .route("/api/live", get(live::live))
        .route(
            "/api/chats/{id}/messages/{mid}/images/{image_id}",
            get(api::image),
        )
        .route("/api/avatars/{user_id}", get(api::avatar))
        .route(
            "/api/{*rest}",
            axum::routing::any(|| async {
                (
                    StatusCode::NOT_FOUND,
                    [(CONTENT_TYPE, "application/json")],
                    r#"{"error":"not found"}"#,
                )
            }),
        );
    #[cfg(test)]
    let routes = routes.route("/api/ping", axum::routing::any(|| async { "pong" }));
    routes.layer(from_fn_with_state(state, session::require_session))
}

async fn files(method: Method, uri: Uri) -> Response {
    if method != Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some((body, content_type)) = asset(uri.path()) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let cache = match content_type {
        FONT | SVG | PNG => CACHE_ART,
        _ => CACHE_PAGE,
    };
    (
        [
            (CONTENT_TYPE, content_type),
            (CONTENT_SECURITY_POLICY, CSP),
            (CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response()
}

/// The fixed list of files the page may ask for.
fn asset(path: &str) -> Option<(&'static [u8], &'static str)> {
    let found: (&'static [u8], &'static str) = match path {
        "/" | "/index.html" => (include_bytes!("../../web/index.html"), HTML),
        "/app.js" => (include_bytes!("../../web/app.js"), JS),
        "/api.js" => (include_bytes!("../../web/api.js"), JS),
        "/avatar.js" => (include_bytes!("../../web/avatar.js"), JS),
        "/composer.js" => (include_bytes!("../../web/composer.js"), JS),
        "/conversation.js" => (include_bytes!("../../web/conversation.js"), JS),
        "/dom.js" => (include_bytes!("../../web/dom.js"), JS),
        "/sidebar.js" => (include_bytes!("../../web/sidebar.js"), JS),
        "/spans.js" => (include_bytes!("../../web/spans.js"), JS),
        "/time.js" => (include_bytes!("../../web/time.js"), JS),
        "/icon.png" => (
            include_bytes!("../../../app/assets/icon/teams-fast-256.png"),
            PNG,
        ),
        "/manifest.webmanifest" => (include_bytes!("../../web/manifest.webmanifest"), MANIFEST),
        "/app.css" => (include_bytes!("../../web/app.css"), CSS),
        "/theme.css" => (include_bytes!("../../web/theme.css"), CSS),
        "/fonts/GoogleSansFlex-Regular.ttf" => (
            include_bytes!("../../../app/assets/fonts/GoogleSansFlex-Regular.ttf"),
            FONT,
        ),
        "/fonts/GoogleSansFlex-SemiBold.ttf" => (
            include_bytes!("../../../app/assets/fonts/GoogleSansFlex-SemiBold.ttf"),
            FONT,
        ),
        "/fonts/GoogleSansFlex-Bold.ttf" => (
            include_bytes!("../../../app/assets/fonts/GoogleSansFlex-Bold.ttf"),
            FONT,
        ),
        "/fonts/GoogleSansFlex-Italic.ttf" => (
            include_bytes!("../../../app/assets/fonts/GoogleSansFlex-Italic.ttf"),
            FONT,
        ),
        "/symbols/arrow_back.svg" => (
            include_bytes!("../../../app/assets/symbols/arrow_back.svg"),
            SVG,
        ),
        "/symbols/send.svg" => (include_bytes!("../../../app/assets/symbols/send.svg"), SVG),
        "/symbols/add.svg" => (include_bytes!("../../../app/assets/symbols/add.svg"), SVG),
        "/symbols/calendar_month.svg" => (
            include_bytes!("../../../app/assets/symbols/calendar_month.svg"),
            SVG,
        ),
        "/symbols/chat_bubble_fill.svg" => (
            include_bytes!("../../../app/assets/symbols/chat_bubble_fill.svg"),
            SVG,
        ),
        "/symbols/keyboard_arrow_down.svg" => (
            include_bytes!("../../../app/assets/symbols/keyboard_arrow_down.svg"),
            SVG,
        ),
        "/symbols/keyboard_arrow_right.svg" => (
            include_bytes!("../../../app/assets/symbols/keyboard_arrow_right.svg"),
            SVG,
        ),
        "/symbols/notifications_off.svg" => (
            include_bytes!("../../../app/assets/symbols/notifications_off.svg"),
            SVG,
        ),
        "/symbols/search.svg" => (
            include_bytes!("../../../app/assets/symbols/search.svg"),
            SVG,
        ),
        _ => return None,
    };
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn start() -> std::net::SocketAddr {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let state = Arc::new(WebState::new(
            store.clone(),
            Arc::new(AppSource::new(store)),
            "t".to_owned(),
            Arc::new(|| Box::pin(async { false })),
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, routes(state)).await });
        addr
    }

    /// The head of the answer, lowercased: status line and headers.
    async fn head(addr: std::net::SocketAddr, path: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        let text = String::from_utf8_lossy(&answer).to_ascii_lowercase();
        text.split("\r\n\r\n").next().unwrap_or_default().to_owned()
    }

    #[tokio::test]
    async fn serves_the_page_with_csp() {
        let addr = start().await;
        let page = head(addr, "/").await;
        assert!(page.starts_with("http/1.1 200"), "{page}");
        assert!(
            page.contains("content-type: text/html; charset=utf-8"),
            "{page}"
        );
        assert!(
            page.contains(&format!("content-security-policy: {CSP}")),
            "{page}"
        );
        let script = head(addr, "/app.js").await;
        assert!(script.contains("content-type: text/javascript"), "{script}");
        let font = head(addr, "/fonts/GoogleSansFlex-Regular.ttf").await;
        assert!(font.starts_with("http/1.1 200") && font.contains("content-type: font/ttf"));
        let symbol = head(addr, "/symbols/send.svg").await;
        assert!(symbol.contains("content-type: image/svg+xml"), "{symbol}");
        assert!(head(addr, "/nope.js").await.starts_with("http/1.1 404"));
    }

    /// A home screen app must not run old scripts against a new server.
    #[tokio::test]
    async fn page_files_are_checked_on_each_visit() {
        let addr = start().await;
        for path in ["/", "/app.js", "/app.css", "/manifest.webmanifest"] {
            let answer = head(addr, path).await;
            assert!(
                answer.contains("cache-control: no-cache"),
                "{path}: {answer}"
            );
        }
        for path in [
            "/icon.png",
            "/symbols/send.svg",
            "/fonts/GoogleSansFlex-Bold.ttf",
        ] {
            let answer = head(addr, path).await;
            assert!(answer.contains("max-age=86400"), "{path}: {answer}");
        }
    }

    /// The home screen app: served as a manifest, its colors the dark `--background`, its icon
    /// a file the server has.
    #[tokio::test]
    async fn serves_the_manifest() {
        let addr = start().await;
        let answer = head(addr, "/manifest.webmanifest").await;
        assert!(answer.starts_with("http/1.1 200"), "{answer}");
        assert!(
            answer.contains("content-type: application/manifest+json"),
            "{answer}"
        );
        let (body, _) = asset("/manifest.webmanifest").unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(body).unwrap();
        let theme = include_str!("../../web/theme.css");
        let background = theme
            .split("--background: ")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .unwrap();
        assert_eq!(manifest["theme_color"], background);
        assert_eq!(manifest["background_color"], background);
        assert_eq!(manifest["display"], "standalone");
        let icon = manifest["icons"][0]["src"].as_str().unwrap();
        assert_eq!(asset(icon).map(|(_, kind)| kind), Some(PNG));
    }

    #[test]
    fn page_scripts_build_no_html_strings() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/web");
        let mut seen = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "js") {
                let text = std::fs::read_to_string(&path).unwrap();
                for banned in [
                    "innerHTML",
                    "outerHTML",
                    "insertAdjacentHTML",
                    "document.write",
                ] {
                    assert!(!text.contains(banned), "{} uses {banned}", path.display());
                }
                seen += 1;
            }
        }
        assert!(seen > 0);
    }

    /// Every module a script imports and every symbol it draws is in the `asset` match. A
    /// symbol is a quoted word inside `icon(…)` or `iconDisc(…)` with a file in
    /// `crates/app/assets/symbols/`.
    #[test]
    fn page_files_are_served() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/web");
        let symbols = concat!(env!("CARGO_MANIFEST_DIR"), "/../app/assets/symbols");
        let mut wanted = Vec::new();
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "js") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for piece in text.split("from \"./").skip(1) {
                wanted.push(format!("/{}", piece.split('"').next().unwrap_or_default()));
            }
            for marker in ["icon(", "iconDisc("] {
                for piece in text.split(marker).skip(1) {
                    let call = piece.split(')').next().unwrap_or_default();
                    for word in call.split('"').skip(1).step_by(2) {
                        if std::path::Path::new(symbols)
                            .join(format!("{word}.svg"))
                            .exists()
                        {
                            wanted.push(format!("/symbols/{word}.svg"));
                        }
                    }
                }
            }
        }
        assert!(wanted.iter().any(|path| path.starts_with("/symbols/")));
        for path in wanted {
            assert!(asset(&path).is_some(), "{path} is not served");
        }
    }
}
