//! What the user does to one message: reactions.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::put;
use mcp::TeamsSource;
use teams_core::{BoxFuture, Result};

use super::for_engines;
use crate::web::api::{changed, error, refused, write_failed};
use crate::web::teams::Failure;
use crate::web::{Change, WebState};

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new().route(
            "/api/chats/{id}/messages/{mid}/reactions/{emoji}",
            put(set_reaction).delete(unset_reaction),
        )
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn react<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        value: &'a str,
        on: bool,
    ) -> BoxFuture<'a, Result<()>>;
}

for_engines!(impl Calls {
    fn react<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        value: &'a str,
        on: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if on {
                self.set_reaction(chat, message, value).await
            } else {
                self.unset_reaction(chat, message, value).await
            }
        })
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// `PUT /api/chats/{id}/messages/{mid}/reactions/{emoji}`
async fn set_reaction(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id, emoji)): Path<(String, String, String)>,
) -> Response {
    react(&state, &chat_id, &message_id, &emoji, true).await
}

/// `DELETE /api/chats/{id}/messages/{mid}/reactions/{emoji}`
async fn unset_reaction(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id, emoji)): Path<(String, String, String)>,
) -> Response {
    react(&state, &chat_id, &message_id, &emoji, false).await
}

async fn react(
    state: &WebState,
    chat_id: &str,
    message_id: &str,
    emoji: &str,
    on: bool,
) -> Response {
    if !state.source.reaction_supported(emoji) {
        return error(StatusCode::BAD_REQUEST, "reaction");
    }
    let Some(teams) = teams(state) else {
        return refused(Failure::NotSignedIn);
    };
    let value = crate::deliver::reaction_value(emoji);
    match teams.react(chat_id, message_id, &value, on).await {
        Ok(()) => {
            changed(state, Change::Chat(chat_id.to_owned()));
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed("reaction", &problem),
    }
}

#[cfg(test)]
mod tests {
    use crate::web::testing::{demo_store, start, write};

    #[tokio::test]
    async fn unsupported_reaction_is_400() {
        let (addr, cookie) = start(demo_store()).await;
        for method in ["PUT", "DELETE"] {
            let path = "/api/chats/demo-1/messages/1/reactions/not%20an%20emoji";
            let (status, _) = write(addr, method, path, &cookie, "").await;
            assert!(status.starts_with("HTTP/1.1 400"), "{method}: {status}");
        }
    }
}
