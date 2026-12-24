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
use axum::extract::Request;
use axum::http::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_SECURITY_POLICY,
    CONTENT_TYPE, ETAG, IF_NONE_MATCH, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::Connection;
use serde_json::Value;
use store::Store;
use tokio::sync::{OnceCell, broadcast};

pub use features::chat_list::face_ids;
pub use session::{load_or_create_token, right_token};
pub use teams::{Core, Teams};

/// A file of the page, as build.rs embeds it.
struct Asset {
    url: &'static str,
    body: &'static [u8],
    gzip: Option<&'static [u8]>,
    kind: &'static str,
    etag: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const CSP: &str = "default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self'; style-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
/// The page's own files are asked for again on each visit, so an update never mixes old and new.
const CACHE_PAGE: &str = "no-cache";
/// Past the day the kept copy is still drawn at once while the browser asks again: a font that
/// waits for its 304 hides the text, an icon pops in.
const CACHE_ART: &str = "public, max-age=86400, stale-while-revalidate=2592000";
/// Under `/v/<PAGE_VERSION>/` a file never changes: a new build has another address.
const CACHE_VERSIONED: &str = "private, max-age=31536000, immutable";
/// Smaller JSON answers gain less than the work costs.
const GZIP_MIN_BYTES: usize = 1024;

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
    routes
        .layer(from_fn_with_state(state, session::require_session))
        .layer(from_fn(gzip_json))
}

/// Whether the client takes gzip: `Accept-Encoding` names it, or `*`, without `q=0`.
/// gzip named with `q=0` is refused even when `*` is taken.
fn accepts_gzip(headers: &HeaderMap) -> bool {
    let codings = headers.get_all(ACCEPT_ENCODING).iter();
    let codings = codings.filter_map(|value| value.to_str().ok());
    let mut any = false;
    for coding in codings.flat_map(|value| value.split(',')) {
        let mut parts = coding.split(';').map(str::trim);
        let name = parts.next().unwrap_or_default();
        let refused = parts.any(|part| {
            part.strip_prefix("q=")
                .and_then(|q| q.parse::<f32>().ok())
                .is_some_and(|q| q == 0.0)
        });
        if name.eq_ignore_ascii_case("gzip") {
            return !refused;
        }
        any |= name == "*" && !refused;
    }
    any
}

/// The chat list and message pages are tens of KB of JSON: 4 to 7 times less over a phone's link.
async fn gzip_json(request: Request, next: Next) -> Response {
    let gzip = accepts_gzip(request.headers());
    let response = next.run(request).await;
    let headers = response.headers();
    let json = headers
        .get(CONTENT_TYPE)
        .is_some_and(|kind| kind.as_bytes().starts_with(b"application/json"));
    if !json || headers.contains_key(CONTENT_ENCODING) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    // Packed or not, the answer depends on the header: right for any cache added later.
    parts
        .headers
        .insert(VARY, HeaderValue::from_static("accept-encoding"));
    if !gzip {
        return Response::from_parts(parts, body);
    }
    // Every JSON answer is built in memory, so reading it again cannot fail.
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if bytes.len() < GZIP_MIN_BYTES {
        return Response::from_parts(parts, bytes.into());
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let packed = std::io::Write::write_all(&mut encoder, &bytes).and_then(|()| encoder.finish());
    let Ok(packed) = packed else {
        return Response::from_parts(parts, bytes.into());
    };
    parts
        .headers
        .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts.headers.remove(CONTENT_LENGTH);
    Response::from_parts(parts, packed.into())
}

async fn files(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    if method != Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(asset) = asset(uri.path()) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let versioned = uri
        .path()
        .strip_prefix("/v/")
        .and_then(|rest| rest.split_once('/'));
    let cache = if asset.kind.starts_with("image/") || asset.kind.starts_with("font/") {
        CACHE_ART
    } else if versioned.is_some_and(|(version, file)| {
        // Only what index.html links there: a page or worker kept for a year would never update.
        version == PAGE_VERSION
            && (file.ends_with(".js") || file.ends_with(".css"))
            && file != "sw.js"
    }) {
        CACHE_VERSIONED
    } else {
        // Also an older build's address, from a page open across an update: today's file.
        CACHE_PAGE
    };
    let tag = |tag: &str| tag.trim().trim_start_matches("W/").to_owned();
    let unchanged = headers
        .get_all(IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|seen| tag(seen) == tag(asset.etag) || seen.trim() == "*");
    // Also on a 304, which updates what the browser kept: a new policy reaches unchanged files.
    let kept = [
        (ETAG, asset.etag),
        (CACHE_CONTROL, cache),
        (VARY, "accept-encoding"),
        (CONTENT_SECURITY_POLICY, CSP),
    ];
    // `no-cache` asks again on each visit; an unchanged file then costs a few header bytes.
    if unchanged {
        return (StatusCode::NOT_MODIFIED, kept).into_response();
    }
    let kind = [(CONTENT_TYPE, asset.kind)];
    match asset.gzip.filter(|_| accepts_gzip(&headers)) {
        Some(packed) => (kept, kind, [(CONTENT_ENCODING, "gzip")], packed).into_response(),
        None => (kept, kind, asset.body).into_response(),
    }
}

/// A file of the page, from the table build.rs writes, also under `/v/<version>/`.
fn asset(path: &str) -> Option<&'static Asset> {
    let path = if path == "/" { "/index.html" } else { path };
    let path = match path
        .strip_prefix("/v/")
        .and_then(|rest| rest.split_once('/'))
    {
        Some((_, rest)) => &path[path.len() - rest.len() - 1..],
        None => path,
    };
    ASSETS.iter().find(|asset| asset.url == path)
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
            assert!(answer.contains(CACHE_ART), "{path}: {answer}");
        }
    }

    /// A visit after an update downloads only the files that changed, packed when the browser
    /// takes gzip.
    #[tokio::test]
    async fn page_files_come_packed_and_once() {
        use std::io::Read;
        let addr = start().await;
        let (_, first, _) = testing::get(addr, "/app.js", "accept-encoding: gzip, br\r\n").await;
        assert!(first.contains("content-encoding: gzip"), "{first}");
        assert!(first.contains("vary: accept-encoding"), "{first}");
        let etag = asset("/app.js").unwrap().etag;
        assert!(first.contains(&format!("etag: {}", etag.to_ascii_lowercase())));
        let seen = format!("if-none-match: {etag}\r\n");
        let (again, head, body) = testing::get(addr, "/app.js", &seen).await;
        assert!(again.starts_with("http/1.1 304"), "{again}");
        assert!(
            head.contains("cache-control: no-cache") && body.is_empty(),
            "{head}"
        );
        assert!(head.contains(&format!(
            "content-security-policy: {}",
            CSP.to_ascii_lowercase()
        )));
        let (other, ..) = testing::get(addr, "/app.css", &seen).await;
        assert!(other.starts_with("http/1.1 200"), "{other}");
        // A list of tags, or `*`, also matches.
        for list in [format!("W/\"0\", {etag}"), "*".to_string()] {
            let (again, ..) =
                testing::get(addr, "/app.js", &format!("if-none-match: {list}\r\n")).await;
            assert!(again.starts_with("http/1.1 304"), "{list}: {again}");
        }
        let (_, any, _) = testing::get(addr, "/app.js", "accept-encoding: *\r\n").await;
        assert!(any.contains("content-encoding: gzip"), "{any}");
        for refused in [
            "",
            "accept-encoding: gzip;q=0\r\n",
            "accept-encoding: gzip;q=0, *\r\n",
            "accept-encoding: br\r\n",
        ] {
            let (_, head, body) = testing::get(addr, "/app.js", refused).await;
            assert!(!head.contains("content-encoding"), "{refused}: {head}");
            assert_eq!(body, asset("/app.js").unwrap().body);
        }
        // Pictures that are packed already stay as they are.
        assert!(asset("/icon.png").unwrap().gzip.is_none());
        for asset in ASSETS.iter().filter(|asset| asset.gzip.is_some()) {
            let mut opened = Vec::new();
            let packed = asset.gzip.unwrap();
            flate2::read::GzDecoder::new(packed)
                .read_to_end(&mut opened)
                .unwrap();
            assert_eq!(opened, asset.body, "{}", asset.url);
        }
    }

    /// index.html names the page's code under this build's version, kept for good, and asks for
    /// every module at once; an older build's address gets today's file, asked again each visit.
    #[tokio::test]
    async fn page_code_comes_versioned() {
        let addr = start().await;
        let (status, head, body) = testing::get(addr, "/", "").await;
        assert!(status.starts_with("http/1.1 200") && head.contains("cache-control: no-cache"));
        let html = String::from_utf8(body).unwrap();
        let base = format!("/v/{PAGE_VERSION}/");
        for linked in ["app.js", "page.css", "theme-boot.js"] {
            assert!(
                html.contains(&format!("\"{base}{linked}\"")),
                "{linked}: {html}"
            );
        }
        // The stylesheets come as one, in the order index.html names them.
        assert_eq!(html.matches("rel=\"stylesheet\"").count(), 1, "{html}");
        let source = include_str!("../../web/index.html");
        let styles = std::str::from_utf8(asset("/page.css").unwrap().body).unwrap();
        let named: Vec<_> = source.split("rel=\"stylesheet\" href=\"").skip(1).collect();
        assert!(named.len() > 10 && named[0].starts_with("theme.css"));
        let mut from = 0;
        for name in named {
            let url = format!("/{}", name.split('"').next().unwrap());
            let text = std::str::from_utf8(asset(&url).unwrap().body).unwrap();
            let at = styles[from..].find(text).map(|at| at + from);
            from = at.unwrap_or_else(|| panic!("{url} is not in page.css after the one before"));
        }
        // The manifest and the icons keep their addresses: a home screen app knows them.
        assert!(
            html.contains("href=\"manifest.webmanifest\"") && html.contains("href=\"icon.png\"")
        );
        for module in ["features.js", "message.js", "features/chat_side/profile.js"] {
            let preload = format!("<link rel=\"modulepreload\" href=\"{base}{module}\">");
            assert!(html.contains(&preload), "{module}");
        }
        assert!(!html.contains(&format!("modulepreload\" href=\"{base}app.js")));
        let (status, head, body) = testing::get(addr, &format!("{base}message.js"), "").await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        assert!(
            head.contains(&format!("cache-control: {CACHE_VERSIONED}")),
            "{head}"
        );
        assert_eq!(body, asset("/message.js").unwrap().body);
        let (_, head, _) = testing::get(addr, "/v/0000000000000000/message.js", "").await;
        assert!(head.contains("cache-control: no-cache"), "{head}");
        for kept_fresh in ["index.html", "sw.js", "manifest.webmanifest"] {
            let (_, head, _) = testing::get(addr, &format!("{base}{kept_fresh}"), "").await;
            assert!(
                head.contains("cache-control: no-cache"),
                "{kept_fresh}: {head}"
            );
        }
        let (status, ..) = testing::get(addr, &format!("{base}nothing.js"), "").await;
        assert!(status.starts_with("http/1.1 404"), "{status}");
        // Fonts stay where they are across builds.
        let (_, head, _) =
            testing::get(addr, &format!("{base}fonts/GoogleSansFlex-Bold.ttf"), "").await;
        assert!(
            head.contains(&format!("cache-control: {CACHE_ART}")),
            "{head}"
        );
        let css = std::str::from_utf8(asset("/app.css").unwrap().body).unwrap();
        assert!(
            !css.contains("url(\"fonts/"),
            "a relative font is fetched again for each build"
        );
    }

    /// The chat list and message pages go packed; small answers do not.
    #[tokio::test]
    async fn json_answers_come_packed() {
        use std::io::Read;
        let (addr, cookie) = testing::start_demo().await;
        let plain = testing::get_json(addr, "/api/sidebar", &cookie).await;
        let (status, head, body) = testing::get(
            addr,
            "/api/sidebar",
            &format!("{cookie}accept-encoding: gzip\r\n"),
        )
        .await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        assert!(head.contains("content-encoding: gzip"), "{head}");
        let mut opened = Vec::new();
        flate2::read::GzDecoder::new(&body[..])
            .read_to_end(&mut opened)
            .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&opened).unwrap(), plain);
        let small = format!("{cookie}accept-encoding: gzip\r\n");
        let (_, head, body) = testing::get(addr, "/api/status", &small).await;
        assert!(!head.contains("content-encoding"), "{head}");
        assert!(head.contains("vary: accept-encoding"), "{head}");
        serde_json::from_slice::<Value>(&body).unwrap();
        let (status, head, _) =
            testing::get(addr, "/api/status", "accept-encoding: gzip\r\n").await;
        assert!(status.starts_with("http/1.1 401") && !head.contains("content-encoding"));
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
        let body = asset("/manifest.webmanifest").unwrap().body;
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
        assert_eq!(asset(icon).map(|asset| asset.kind), Some("image/png"));
    }

    /// The text of every page file with this extension, with its address.
    fn page_texts(extension: &str) -> Vec<(&'static str, &'static str)> {
        let texts: Vec<_> = ASSETS
            .iter()
            .filter(|asset| asset.url.ends_with(extension) && !asset.url.starts_with("/symbols/"))
            .map(|asset| (asset.url, std::str::from_utf8(asset.body).unwrap()))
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
                let from = if name.starts_with('/') { "" } else { folder };
                let mut path: Vec<&str> = from.split('/').collect();
                for step in name.split('/').skip(usize::from(name.starts_with('/'))) {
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
