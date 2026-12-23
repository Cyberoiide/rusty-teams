//! `GET /api/live`: tells an open page that something changed, so it fetches again. The socket
//! carries no message content, only which chat changed. It sits behind the session layer, so the
//! cookie is checked before the upgrade.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use serde_json::json;
use tokio::sync::broadcast::{self, error::RecvError};

use super::{Change, WebState};

/// The page sends nothing; this only bounds what a client may push.
const MAX_MESSAGE_BYTES: usize = 1024;
/// `PING_MS` in web/app.js: the page replaces a socket silent for two of these.
const PING_EVERY: Duration = Duration::from_secs(25);
/// A client that takes no message for this long (asleep, half-open TCP) counts as gone.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

pub async fn live(State(state): State<Arc<WebState>>, upgrade: WebSocketUpgrade) -> Response {
    // Subscribed before the upgrade finishes, so nothing sent in between is missed.
    let changes = state.changes.subscribe();
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| serve(socket, changes))
}

fn text(change: &Change) -> String {
    match change {
        Change::List => json!({"type": "changed", "chat": null}),
        Change::Chat(chat) => json!({"type": "changed", "chat": chat}),
        Change::Photos => json!({"type": "photos"}),
        Change::Event { kind, data } => json!({"type": kind, "data": data}),
    }
    .to_string()
}

async fn serve(mut socket: WebSocket, mut changes: broadcast::Receiver<Change>) {
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
    loop {
        let text = tokio::select! {
            change = changes.recv() => match change {
                Ok(change) => text(&change),
                // Missed some: one "the list changed" makes the page fetch everything again.
                Err(RecvError::Lagged(_)) => text(&Change::List),
                Err(RecvError::Closed) => return,
            },
            _ = ping.tick() => json!({"type": "ping"}).to_string(),
            message = socket.recv() => match message {
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
        };
        let sent =
            tokio::time::timeout(SEND_TIMEOUT, socket.send(Message::Text(text.into()))).await;
        if !matches!(sent, Ok(Ok(()))) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use agent_source::AppSource;
    use futures_util::StreamExt;
    use store::Store;
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    use super::*;
    use crate::web::{routes, session};

    async fn start() -> (SocketAddr, Arc<WebState>) {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let state = Arc::new(WebState::new(
            store.clone(),
            Arc::new(AppSource::new(store)),
            "t".to_owned(),
            Arc::new(|| Box::pin(async { false })),
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = routes(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (addr, state)
    }

    async fn connect(
        addr: SocketAddr,
        state: &WebState,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        let mut request = format!("ws://{addr}/api/live")
            .into_client_request()
            .unwrap();
        let cookie = format!("rt_session={}", session::key(&state.store).unwrap());
        request
            .headers_mut()
            .insert("cookie", cookie.parse().unwrap());
        tokio_tungstenite::connect_async(request).await.unwrap().0
    }

    async fn next_json(
        client: &mut (
                 impl StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin
             ),
    ) -> serde_json::Value {
        let message = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("the server answers")
            .expect("a message")
            .unwrap();
        // A value, not the text: the order of the keys depends on serde_json's features.
        serde_json::from_str(message.into_text().unwrap().as_str()).unwrap()
    }

    #[tokio::test]
    async fn live_forwards_changes() {
        let (addr, state) = start().await;
        let mut client = connect(addr, &state).await;
        // The server subscribes while it upgrades: wait until it has.
        while state.changes.receiver_count() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        state
            .changes
            .send(Change::Chat("19:a@thread.v2".to_owned()))
            .unwrap();
        assert_eq!(
            next_json(&mut client).await,
            json!({"chat": "19:a@thread.v2", "type": "changed"})
        );
        state.changes.send(Change::List).unwrap();
        assert_eq!(
            next_json(&mut client).await,
            json!({"chat": null, "type": "changed"})
        );
        state.changes.send(Change::Photos).unwrap();
        assert_eq!(next_json(&mut client).await, json!({"type": "photos"}));
        let typing = Change::Event {
            kind: "typing",
            data: json!({"chat": "c"}),
        };
        state.changes.send(typing).unwrap();
        assert_eq!(
            next_json(&mut client).await,
            json!({"data": {"chat": "c"}, "type": "typing"})
        );
    }

    #[tokio::test]
    async fn live_without_cookie_is_401() {
        let (addr, _) = start().await;
        let error = tokio_tungstenite::connect_async(format!("ws://{addr}/api/live"))
            .await
            .unwrap_err();
        match error {
            tokio_tungstenite::tungstenite::Error::Http(response) => {
                assert_eq!(response.status(), 401);
            }
            other => panic!("expected a 401, got {other:?}"),
        }
    }
}
