//! The web session: one cookie per device, earned by showing the web token once. The cookie holds
//! a random key kept in the store, so it survives a restart. Neither the token, the key nor the
//! cookie is ever logged.

use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::http::header::{CONTENT_TYPE, COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rand::RngCore;
use serde::Deserialize;
use store::Store;
use subtle::ConstantTimeEq;

use super::WebState;

const META_KEY: &str = "web_session_key";
const META_TOKEN: &str = "web_token";
const COOKIE_NAME: &str = "rt_session";

/// Keeps two first requests from each making a secret.
static CREATE: Mutex<()> = Mutex::new(());

/// The session key: made on first use, then read from the store meta.
pub fn key(store: &Store) -> Result<String, store::Error> {
    secret(store, META_KEY)
}

/// The token of the pages for people, `/` and `/signin`. The MCP token does not open them: an
/// agent held to `--read-only` could send through them.
pub fn load_or_create_token(store: &Store) -> Result<String, store::Error> {
    secret(store, META_TOKEN)
}

pub fn right_token(presented: &str, token: &str) -> bool {
    presented.as_bytes().ct_eq(token.as_bytes()).into()
}

fn secret(store: &Store, name: &str) -> Result<String, store::Error> {
    let _guard = CREATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(secret) = store.meta(name)? {
        return Ok(secret);
    }
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let secret: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    store.set_meta(name, &secret)?;
    Ok(secret)
}

#[derive(Deserialize)]
struct SignIn {
    token: String,
}

/// The 401 the page answers with the token form. Any other 401 comes from a proxy in front.
fn sign_in_first() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(CONTENT_TYPE, "application/json")],
        r#"{"error":"sign in"}"#,
    )
        .into_response()
}

/// `POST /api/session`: the right web token earns the cookie.
pub async fn sign_in(State(state): State<Arc<WebState>>, body: axum::body::Bytes) -> Response {
    let right = serde_json::from_slice::<SignIn>(&body)
        .is_ok_and(|sign_in| right_token(&sign_in.token, &state.token));
    if !right {
        return sign_in_first();
    }
    match key(&state.store) {
        Ok(key) => (
            StatusCode::NO_CONTENT,
            [(
                SET_COOKIE,
                format!(
                    "{COOKIE_NAME}={key}; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=31536000"
                ),
            )],
        )
            .into_response(),
        Err(error) => {
            log::error!("web session key: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// True when `headers` carry this server's session cookie. Also the sign-in socket's check.
pub(crate) fn has_cookie(store: &Store, headers: &HeaderMap) -> Result<bool, store::Error> {
    let key = key(store)?;
    Ok(headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('='))
        .any(|presented| bool::from(presented.as_bytes().ct_eq(key.as_bytes()))))
}

/// The layer for every `/api/*` route except `POST /api/session`.
pub async fn require_session(
    State(state): State<Arc<WebState>>,
    request: Request,
    next: Next,
) -> Response {
    let signed_in = match has_cookie(&state.store, request.headers()) {
        Ok(signed_in) => signed_in,
        Err(error) => {
            log::error!("web session key: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    if !signed_in {
        return sign_in_first();
    }
    // Every method that may change something: a page of another site cannot send JSON without
    // asking first.
    let writes = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let json = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("application/json"));
    if writes && !json {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use agent_source::AppSource;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::web::routes;

    fn state_on(store: Arc<Store>) -> Arc<WebState> {
        Arc::new(WebState::new(
            store.clone(),
            Arc::new(AppSource::new(store)),
            "secret".to_owned(),
            Arc::new(|| Box::pin(async { false })),
        ))
    }

    async fn start() -> (SocketAddr, Arc<WebState>) {
        let state = state_on(Arc::new(Store::open_in_memory().unwrap()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = routes(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (addr, state)
    }

    /// The whole answer: status line, headers and body.
    async fn send(addr: SocketAddr, method: &str, path: &str, headers: &str, body: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}content-length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        String::from_utf8_lossy(&answer).into_owned()
    }

    const JSON: &str = "content-type: application/json\r\n";

    #[tokio::test]
    async fn right_token_sets_the_cookie() {
        let (addr, state) = start().await;
        let answer = send(addr, "POST", "/api/session", JSON, r#"{"token":"secret"}"#).await;
        let key = key(&state.store).unwrap();
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
        let cookie = format!(
            "set-cookie: rt_session={key}; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=31536000\r\n"
        );
        assert!(
            answer
                .to_ascii_lowercase()
                .contains(&cookie.to_ascii_lowercase()),
            "{answer}"
        );
        assert_eq!(key.len(), 64);
    }

    #[tokio::test]
    async fn wrong_token_is_401_and_sets_nothing() {
        let (addr, _) = start().await;
        for body in [r#"{"token":"nope"}"#, r#"{"token":""}"#, "not json"] {
            let answer = send(addr, "POST", "/api/session", JSON, body).await;
            assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
            assert!(answer.ends_with(r#"{"error":"sign in"}"#), "{answer}");
            assert!(
                !answer.to_ascii_lowercase().contains("set-cookie"),
                "{answer}"
            );
        }
    }

    #[tokio::test]
    async fn api_without_cookie_is_401() {
        let (addr, _) = start().await;
        let answer = send(addr, "GET", "/api/ping", "", "").await;
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
        assert!(answer.ends_with(r#"{"error":"sign in"}"#), "{answer}");
        let wrong = send(addr, "GET", "/api/ping", "cookie: rt_session=abc\r\n", "").await;
        assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");
    }

    #[tokio::test]
    async fn unknown_api_path_is_401_without_cookie() {
        let (addr, state) = start().await;
        let answer = send(addr, "GET", "/api/nope/deeper", "", "").await;
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
        let key = key(&state.store).unwrap();
        let cookie = format!("cookie: rt_session={key}\r\n");
        let answer = send(addr, "GET", "/api/nope/deeper", &cookie, "").await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        assert!(answer.ends_with(r#"{"error":"not found"}"#), "{answer}");
        let ping = send(addr, "GET", "/api/ping", &cookie, "").await;
        assert!(ping.starts_with("HTTP/1.1 200"), "{ping}");
    }

    #[tokio::test]
    async fn api_with_cookie_passes() {
        let (addr, state) = start().await;
        let key = key(&state.store).unwrap();
        let cookie = format!("cookie: other=1; rt_session={key}\r\n");
        let answer = send(addr, "GET", "/api/ping", &cookie, "").await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }

    #[tokio::test]
    async fn post_without_json_type_is_415() {
        let (addr, state) = start().await;
        let key = key(&state.store).unwrap();
        let cookie = format!("cookie: rt_session={key}\r\n");
        let plain = format!("{cookie}content-type: text/plain\r\n");
        for method in ["POST", "PUT", "PATCH", "DELETE"] {
            let answer = send(addr, method, "/api/ping", &plain, "x").await;
            assert!(answer.starts_with("HTTP/1.1 415"), "{answer}");
        }
        let json = format!("{cookie}{JSON}");
        let answer = send(addr, "POST", "/api/ping", &json, "{}").await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }

    #[test]
    fn key_survives_restart() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let first = key(&state_on(store.clone()).store).unwrap();
        let second = key(&state_on(store).store).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn the_web_token_is_its_own_and_survives_restart() {
        let store = Store::open_in_memory().unwrap();
        let token = load_or_create_token(&store).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(token, load_or_create_token(&store).unwrap());
        assert_ne!(token, key(&store).unwrap());
        assert_ne!(token, mcp::load_or_create_token(&store).unwrap());
    }
}
