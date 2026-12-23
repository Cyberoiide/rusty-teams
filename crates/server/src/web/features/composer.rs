//! Sending from the message box: `POST /api/chats/{id}/messages`.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::sync::Arc;

use agent_source::message_html::send_html;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use serde::Deserialize;
use store::MessageRecord;
use teams_core::{BoxFuture, Draft, MessageExtras, Result};

use super::{custom_emoji, for_engines};
use crate::web::WebState;
use crate::web::api::{error, refused, sent_answer};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, send_once};

const MAX_TEXT_CHARS: usize = 28_000;

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new().route("/api/chats/{id}/messages", post(send_message))
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    /// `ams`: the AMS objects the message shows, from `custom_emoji::outgoing_html`.
    fn send<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        ams: &'a [String],
    ) -> BoxFuture<'a, Result<MessageRecord>>;
}

for_engines!(impl Calls {
    fn send<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        ams: &'a [String],
    ) -> BoxFuture<'a, Result<MessageRecord>> {
        Box::pin(async move {
            let extras = MessageExtras {
                ams_references: ams.to_vec(),
                ..MessageExtras::default()
            };
            self.send_message_with_extras(chat, html, None, &[], &extras)
                .await
        })
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

#[derive(Deserialize)]
struct NewMessage {
    text: String,
    /// Names this send, so the same request arriving twice sends once.
    id: Option<String>,
}

/// `POST /api/chats/{id}/messages` `{"text", "id"}`: sent as the agent's direct writes are, with no
/// review and not through the agent hub. 201 is sent and 504 may have been sent; the page may
/// offer a second try after any other answer of this server.
async fn send_message(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    let Ok(NewMessage { text, id }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "text");
    };
    if text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS {
        return error(StatusCode::BAD_REQUEST, "text");
    }
    if id.as_ref().is_some_and(|id| id.len() > MAX_SEND_ID_BYTES) {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let html = send_html(&Draft::from_markdown(text.trim()).to_html());
    let work = {
        let (state, chat_id) = (state.clone(), chat_id.clone());
        async move {
            match custom_emoji::outgoing_html(&state, &chat_id, html).await {
                Ok((html, ams)) => {
                    let sent = teams.send(&chat_id, &html, &ams).await;
                    Sent::from(sent.map(|message| message.message_id))
                }
                Err(failure) => Sent::No(failure),
            }
        }
    };
    sent_answer(send_once(&state, &chat_id, id, work).await)
}

#[cfg(test)]
mod tests {
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{CHAT, Fake};
    use crate::web::testing::{demo_store, post, start, start_live, write};

    #[tokio::test]
    async fn empty_or_huge_text_is_400() {
        let (addr, cookie) = start(demo_store()).await;
        let huge = format!(r#"{{"text":"{}"}}"#, "a".repeat(MAX_TEXT_CHARS + 1));
        for body in [
            r#"{"text":""}"#,
            r#"{"text":"  \n"}"#,
            "{}",
            "nope",
            huge.as_str(),
        ] {
            let (status, _) =
                write(addr, "POST", "/api/chats/demo-1/messages", &cookie, body).await;
            assert!(status.starts_with("HTTP/1.1 400"), "{status}");
        }
        // The limit itself is fine: it only fails later, for lack of Teams.
        let limit = format!(r#"{{"text":"{}"}}"#, "é".repeat(MAX_TEXT_CHARS));
        let (status, _) = write(addr, "POST", "/api/chats/demo-1/messages", &cookie, &limit).await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
    }

    #[tokio::test]
    async fn a_send_is_sent_not_sent_or_maybe_sent() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let hi = r#"{"text":"hi"}"#;
        for (answer, status, body) in [
            (Some(403), "HTTP/1.1 502", r#"{"error":"not sent"}"#),
            (Some(500), "HTTP/1.1 504", r#"{"error":"maybe sent"}"#),
            (Some(0), "HTTP/1.1 504", r#"{"error":"maybe sent"}"#),
            (None, "HTTP/1.1 201", r#"{"id":"1727203440000"}"#),
        ] {
            let before = fake.calls().len();
            *fake.failing_post.lock().unwrap() = answer;
            let (got, text) = post(addr, &cookie, "messages", hi).await;
            assert!(got.starts_with(status), "{answer:?}: {got}");
            assert_eq!(text, body);
            let posts = fake.calls()[before..]
                .iter()
                .filter(|call| call.starts_with("chatsvc post"))
                .count();
            assert_eq!(posts, 1, "{answer:?} is never tried again");
        }
        let sent = store.messages(CHAT, None, 5).unwrap();
        assert_eq!(sent.len(), 1);
    }

    /// Chrome was seen to post three times on a connection that broke before the answer.
    #[tokio::test]
    async fn a_repeated_request_sends_once() {
        let fake = Arc::new(Fake::default());
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.post_gate.lock().unwrap() = Some(gate.clone());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let body = r#"{"text":"hi","id":"one"}"#;
        let release = async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            gate.notify_one();
        };
        let (first, repeated, ()) = tokio::join!(
            post(addr, &cookie, "messages", body),
            post(addr, &cookie, "messages", body),
            release
        );
        assert!(first.0.starts_with("HTTP/1.1 201"), "{}", first.0);
        assert_eq!(first, repeated);
        assert_eq!(first, post(addr, &cookie, "messages", body).await);
        assert_eq!(fake.chatsvc_posts.lock().unwrap().len(), 1);
        // The same text again on purpose is a new message.
        post(addr, &cookie, "messages", r#"{"text":"hi","id":"two"}"#).await;
        assert_eq!(fake.chatsvc_posts.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_dropped_connection_does_not_cancel_a_send() {
        let fake = Arc::new(Fake::default());
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.post_gate.lock().unwrap() = Some(gate.clone());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let phone =
            tokio::spawn(async move { post(addr, &cookie, "messages", r#"{"text":"hi"}"#).await });
        let wait = std::time::Duration::from_millis(20);
        while fake.post_gate.lock().unwrap().is_some() {
            tokio::time::sleep(wait).await;
        }
        phone.abort();
        assert!(phone.await.is_err());
        tokio::time::sleep(wait * 5).await;
        gate.notify_one();
        for _ in 0..100 {
            if !store.messages(CHAT, None, 5).unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(wait).await;
        }
        panic!("the message was not sent and stored");
    }

    /// What `custom_emoji::outgoing_html` names goes out as the message's `amsreferences`.
    #[tokio::test]
    async fn the_ams_objects_of_a_message_are_sent_with_it() {
        let fake = Arc::new(Fake::default());
        let engine = crate::web::fake::chat_engine(&fake, SyncConfig::default()).await;
        let ams = ["0-weu-d1-0123".to_owned()];
        Calls::send(&engine, CHAT, "<p>hi</p>", &ams).await.unwrap();
        Calls::send(&engine, CHAT, "<p>hi</p>", &[]).await.unwrap();
        assert_eq!(*fake.ams_sent.lock().unwrap(), [ams.to_vec(), Vec::new()]);
    }
}
