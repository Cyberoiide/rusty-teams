//! What sits beside a chat: shared files, pins, details, recaps and Copilot.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::sync::Arc;

use axum::Router;

use super::for_engines;
use crate::web::WebState;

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
