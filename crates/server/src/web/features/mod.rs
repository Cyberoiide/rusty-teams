//! One module per feature of the web app. A feature adds to the server only in its own module, by
//! overriding the hooks of [`Feature`] it needs. crates/server/web/README.md has an example of each.

pub mod activity_push;
pub mod calendar;
pub mod calls;
pub mod channels;
pub mod chat_list;
pub mod chat_side;
pub mod composer;
pub mod custom_emoji;
pub mod mail;
pub mod message_actions;
pub mod message_content;
pub mod settings_more;
pub mod signin_embed;

use std::sync::Arc;

use axum::Router;
use chatsvc::RealtimeEvent;
use serde_json::{Map, Value};
use store::MessageRecord;
use teams_core::CoreEvent;

use super::WebState;
pub(crate) use super::teams::for_engines;

/// The hooks of a feature. They run in the caller's task: a hook that has to wait spawns its own.
pub trait Feature: Sync {
    /// Served behind the session layer. Path parameters are named as in the other routes: `{id}`
    /// for a chat, `{mid}` for a message.
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
    }

    /// `CREATE TABLE IF NOT EXISTS` statements, run each time `web.db` opens.
    fn tables(&self) -> &'static str {
        ""
    }

    /// Fills the store and `web.db` of `--demo`, after the demo chats of `crate::demo`.
    fn demo(&self, _state: &Arc<WebState>) -> store::Result<()> {
        Ok(())
    }

    /// Teams is signed in: `state.engine` and `state.session` are there. Once per start, and
    /// never in demo mode.
    fn start(&self, _state: &Arc<WebState>) {}

    /// Everything Teams pushes: typing, receipts, presence, pins, messages.
    fn realtime(&self, _state: &Arc<WebState>, _event: &RealtimeEvent) {}

    /// Everything the sync engine tells of.
    fn core_event(&self, _state: &Arc<WebState>, _event: &CoreEvent) {}

    /// A message that arrived (`is_new`) or changed was fetched. After a failed fetch it is not in
    /// the store.
    fn arrived(&self, _state: &Arc<WebState>, _chat: &str, _message_id: &str, _is_new: bool) {}

    /// Adds fields to a message of the page, or changes those of `message_json`.
    fn decorate(
        &self,
        _state: &Arc<WebState>,
        _record: &MessageRecord,
        _message: &mut Map<String, Value>,
    ) {
    }
}

static FEATURES: [&dyn Feature; 13] = [
    &message_content::Feature,
    &message_actions::Feature,
    &composer::Feature,
    &chat_list::Feature,
    &channels::Feature,
    &custom_emoji::Feature,
    &activity_push::Feature,
    &calendar::Feature,
    &signin_embed::Feature,
    &mail::Feature,
    &chat_side::Feature,
    &settings_more::Feature,
    &calls::Feature,
];

pub fn routes() -> Router<Arc<WebState>> {
    FEATURES
        .iter()
        .fold(Router::new(), |all, feature| all.merge(feature.routes()))
}

pub fn tables() -> impl Iterator<Item = &'static str> {
    FEATURES.iter().map(|feature| feature.tables())
}

pub fn demo(state: &Arc<WebState>) -> store::Result<()> {
    FEATURES.iter().try_for_each(|feature| feature.demo(state))
}

pub fn start(state: &Arc<WebState>) {
    for feature in FEATURES {
        feature.start(state);
    }
}

pub fn realtime(state: &Arc<WebState>, event: &RealtimeEvent) {
    for feature in FEATURES {
        feature.realtime(state, event);
    }
}

pub fn core_event(state: &Arc<WebState>, event: &CoreEvent) {
    for feature in FEATURES {
        feature.core_event(state, event);
    }
}

pub fn arrived(state: &Arc<WebState>, chat: &str, message_id: &str, is_new: bool) {
    for feature in FEATURES {
        feature.arrived(state, chat, message_id, is_new);
    }
}

pub fn decorate(state: &Arc<WebState>, record: &MessageRecord, message: &mut Map<String, Value>) {
    for feature in FEATURES {
        feature.decorate(state, record, message);
    }
}

#[cfg(test)]
mod tests {
    use crate::web::testing::{get_json, start_demo};

    /// The demo hooks of all features together, and no route that clashes with another.
    #[tokio::test]
    async fn the_demo_of_every_feature_is_served() {
        let (addr, cookie) = start_demo().await;
        let sidebar = get_json(addr, "/api/sidebar", &cookie).await;
        assert_eq!(sidebar["sections"][0]["title"], "Favorites");
    }
}
