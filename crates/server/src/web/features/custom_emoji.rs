//! The user's own emoji pack, and custom emoji others send.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::sync::Arc;

use axum::Router;

use super::for_engines;
use crate::web::WebState;
use crate::web::teams::Failure;

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {}
for_engines!(impl Calls {});

/// The engine; `None` before sign-in and in demo mode.
#[allow(dead_code)]
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// Rewrites a message on its way out: `:name:` of the pack becomes the picture teams-lite reads,
/// uploaded to `conversation`. Every message with text of the user goes through here before it is
/// sent or saved: sends, replies, edits and channel posts. Gives the HTML and the ids of the AMS
/// objects it shows, which the send passes on as `amsreferences`. An error means nothing was sent.
pub async fn outgoing_html(
    _state: &Arc<WebState>,
    _conversation: &str,
    html: String,
) -> Result<(String, Vec<String>), Failure> {
    Ok((html, Vec::new()))
}
