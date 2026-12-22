//! A served web app for the tests of every route, over the demo data or a fake Teams.

use std::net::SocketAddr;
use std::sync::Arc;

use agent_source::AppSource;
use serde_json::Value;
use store::Store;
use teams_core::SyncConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::fake::{Fake, chat_engine};
use super::{WebState, features, routes, session};

/// The app as `--demo` serves it: with the demo data of every feature, and no Teams.
pub async fn start_demo() -> (SocketAddr, String) {
    let mut state = new_state(Arc::new(demo_store()));
    state.demo = true;
    let state = Arc::new(state);
    features::demo(&state).unwrap();
    serve(state).await
}

/// The app over `store`, and no Teams. Gives the address and the `cookie:` header line.
pub async fn start(store: Store) -> (SocketAddr, String) {
    serve(state_on(Arc::new(store))).await
}

pub fn state_on(store: Arc<Store>) -> Arc<WebState> {
    Arc::new(new_state(store))
}

fn new_state(store: Arc<Store>) -> WebState {
    WebState::new(
        store.clone(),
        Arc::new(AppSource::new(store)),
        "secret".to_owned(),
        Arc::new(|| Box::pin(async { false })),
    )
}

pub async fn serve(state: Arc<WebState>) -> (SocketAddr, String) {
    let cookie = format!(
        "cookie: rt_session={}\r\n",
        session::key(&state.store).unwrap()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, routes(state)).await });
    (addr, cookie)
}

pub fn demo_store() -> Store {
    let store = Store::open_in_memory().unwrap();
    crate::demo::fill(&store).unwrap();
    store
}

/// Status line, head (lowercased) and body.
pub async fn get(addr: SocketAddr, path: &str, headers: &str) -> (String, String, Vec<u8>) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8_lossy(&answer[..split]).to_ascii_lowercase();
    let status = head.lines().next().unwrap_or_default().to_owned();
    (status, head, answer[split + 4..].to_vec())
}

pub async fn get_json(addr: SocketAddr, path: &str, cookie: &str) -> Value {
    let (status, _, body) = get(addr, path, cookie).await;
    assert!(status.starts_with("http/1.1 200"), "{path}: {status}");
    serde_json::from_slice(&body).unwrap()
}

/// The status line and body of a write with a JSON body.
pub async fn write(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> (String, String) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{cookie}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    (
        head.lines().next().unwrap_or_default().to_owned(),
        body.to_owned(),
    )
}

/// The web app over the real engine, with a fake Teams behind it.
pub async fn start_live(fake: &Arc<Fake>, config: SyncConfig) -> (SocketAddr, String, Arc<Store>) {
    let engine = chat_engine(fake, config).await;
    let store = engine.store().clone();
    let state = state_on(store.clone());
    assert!(state.engine.set(Arc::new(engine)).is_ok());
    let (addr, cookie) = serve(state).await;
    (addr, cookie, store)
}

pub const LIVE: &str = "/api/chats/19%3Achat%40thread.v2";

pub async fn post(addr: SocketAddr, cookie: &str, path: &str, body: &str) -> (String, String) {
    write(addr, "POST", &format!("{LIVE}/{path}"), cookie, body).await
}
