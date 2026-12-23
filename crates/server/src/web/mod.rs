//! The web app: static files for Rusty Teams in a browser, and its JSON API behind the web
//! session. Everything is embedded, nothing is read from disk.

mod api;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../../core/tests/engine/common.rs"]
pub mod fake;
pub mod features;
mod live;
mod session;
mod spans;
mod teams;
#[cfg(test)]
pub mod testing;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use agent_source::AppSource;
use axum::Router;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::{Method, StatusCode, Uri};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::Connection;
use serde_json::Value;
use store::Store;
use tokio::sync::{OnceCell, broadcast};

pub use features::chat_list::face_ids;
pub use session::{load_or_create_token, right_token};
pub use teams::{Core, Teams};

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const CSP: &str = "default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self'; style-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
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
    /// For the page's handler of `kind`, with no message text in `data`.
    #[allow(dead_code)]
    Event { kind: &'static str, data: Value },
}

/// What the web routes share.
pub struct WebState {
    pub store: Arc<Store>,
    /// Set once sync is ready. Reached through `core`, or the `teams` function of a feature.
    pub engine: OnceCell<Arc<dyn Teams>>,
    /// Set with `engine`, for the clients of `chatsvc` and `graph` that the engine has no call for.
    pub session: OnceCell<::session::Session>,
    pub source: Arc<AppSource>,
    /// The web token. The agent's MCP token does not open the web app.
    pub token: String,
    pub changes: broadcast::Sender<Change>,
    pub signed_in: SignedIn,
    /// `--demo`: what needs Teams answers with invented data.
    pub demo: bool,
    pub reads: teams::Reads,
    pub sends: teams::Sends,
    db: Mutex<Connection>,
    ext: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl WebState {
    /// With a `web.db` in memory; `with_db` gives it a real one.
    pub fn new(
        store: Arc<Store>,
        source: Arc<AppSource>,
        token: String,
        signed_in: SignedIn,
    ) -> Self {
        let db = Connection::open_in_memory().and_then(prepare_db);
        WebState {
            store,
            engine: OnceCell::new(),
            session: OnceCell::new(),
            source,
            token,
            changes: broadcast::channel(64).0,
            signed_in,
            demo: false,
            reads: teams::Reads::default(),
            sends: teams::Sends::default(),
            db: Mutex::new(db.expect("a database in memory opens")),
            ext: Mutex::default(),
        }
    }

    pub fn with_db(mut self, db: Connection) -> Self {
        self.db = Mutex::new(db);
        self
    }

    /// The core engine calls; `None` before sign-in and in demo mode.
    pub fn core(&self) -> Option<Arc<dyn Core>> {
        Some(self.engine.get()?.clone())
    }

    /// `web.db`: what only the web app keeps. Never held across an `await`.
    #[allow(dead_code)]
    pub fn db(&self) -> MutexGuard<'_, Connection> {
        teams::lock(&self.db)
    }

    /// The one `T` of this server, made on first use: what a feature keeps in memory. `T` is a
    /// type of the feature's own.
    #[allow(dead_code)]
    pub fn ext<T: Default + Send + Sync + 'static>(&self) -> Arc<T> {
        let mut kept = teams::lock(&self.ext);
        let found = kept
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Arc::new(T::default()))
            .clone();
        found.downcast().expect("kept under its own type")
    }
}

/// Opens `web.db` in the data folder, with the tables of every feature. Another process may have
/// it open too.
pub fn open_db(data_dir: &Path) -> store::Result<Connection> {
    let path = data_dir.join("web.db");
    // It holds secrets. SQLite gives the files beside it the same mode.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
    }
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    Ok(prepare_db(db)?)
}

fn prepare_db(db: Connection) -> rusqlite::Result<Connection> {
    for tables in features::tables() {
        db.execute_batch(tables)?;
    }
    Ok(db)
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
    let routes = features::routes()
        .route("/api/status", get(api::status))
        .route("/api/chats/{id}/messages", get(api::messages))
        .route("/api/chats/{id}/sync", post(api::sync))
        .route("/api/chats/{id}/read", post(api::mark_read))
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
    let cache = if content_type.starts_with("image/") || content_type.starts_with("font/") {
        CACHE_ART
    } else {
        CACHE_PAGE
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

/// A file of the page and its content type, from the table build.rs writes.
fn asset(path: &str) -> Option<(&'static [u8], &'static str)> {
    let path = if path == "/" { "/index.html" } else { path };
    ASSETS
        .iter()
        .find(|(url, ..)| *url == path)
        .map(|(_, body, content_type)| (*body, *content_type))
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
        assert!(
            page.contains("frame-ancestors 'none'"),
            "no other site frames the page"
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
        assert_eq!(asset(icon).map(|(_, kind)| kind), Some("image/png"));
    }

    /// The text of every page file with this extension, with its address.
    fn page_texts(extension: &str) -> Vec<(&'static str, &'static str)> {
        let texts: Vec<_> = ASSETS
            .iter()
            .filter(|(url, ..)| url.ends_with(extension) && !url.starts_with("/symbols/"))
            .map(|(url, body, _)| (*url, std::str::from_utf8(body).unwrap()))
            .collect();
        assert!(!texts.is_empty());
        texts
    }

    #[test]
    fn page_scripts_build_no_html_strings() {
        for (url, text) in page_texts(".js") {
            for banned in [
                "innerHTML",
                "outerHTML",
                "insertAdjacentHTML",
                "createContextualFragment",
                "document.write",
            ] {
                assert!(!text.contains(banned), "{url} uses {banned}");
            }
        }
    }

    /// The quoted text after each `marker`.
    fn quoted<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
        text.split(marker)
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect()
    }

    /// Every file a page file names is served: imports, what index.html links, and symbols.
    #[test]
    fn page_files_are_served() {
        let mut wanted = Vec::new();
        for (url, text) in page_texts(".js").into_iter().chain(page_texts(".html")) {
            let mut named = quoted(text, "from \"");
            named.extend(quoted(text, "import \""));
            named.extend(quoted(text, " href=\""));
            named.extend(quoted(text, " src=\""));
            let folder = url.rsplit_once('/').unwrap().0;
            for name in named {
                let mut path: Vec<&str> = folder.split('/').collect();
                for step in name.split('/') {
                    match step {
                        "." => {}
                        ".." => assert!(path.pop().is_some(), "{url}: {name}"),
                        step => path.push(step),
                    }
                }
                wanted.push((url, path.join("/")));
            }
            for marker in ["icon(\"", "iconDisc(\"", "icon: \"", "activeIcon: \""] {
                let symbols = quoted(text, marker).into_iter();
                wanted.extend(symbols.map(|name| (url, format!("/symbols/{name}.svg"))));
            }
        }
        for folder in ["/features/calls/", "/symbols/"] {
            assert!(wanted.iter().any(|(_, path)| path.starts_with(folder)));
        }
        for (url, path) in wanted {
            assert!(asset(&path).is_some(), "{url} names {path}");
        }
    }

    #[test]
    fn a_feature_keeps_its_own_state_and_tables() {
        #[derive(Default)]
        struct Seen(Mutex<u32>);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let state = testing::state_on(store);
        *state.ext::<Seen>().0.lock().unwrap() += 1;
        assert_eq!(*state.ext::<Seen>().0.lock().unwrap(), 1);
        assert!(state.db().is_autocommit());

        let folder = tempfile::tempdir().unwrap();
        let one = open_db(folder.path()).unwrap();
        one.execute_batch("CREATE TABLE t (n INTEGER); INSERT INTO t VALUES (7);")
            .unwrap();
        // The import command runs while the server has it open.
        let two = open_db(folder.path()).unwrap();
        let read: i64 = two
            .query_row("SELECT n FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(read, 7);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(folder.path().join("web.db"));
            assert_eq!(mode.unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
