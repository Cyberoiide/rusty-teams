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
pub mod notify_sounds;
pub mod settings_more;
pub mod signin_embed;

use std::panic::{AssertUnwindSafe, catch_unwind};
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

static FEATURES: [&dyn Feature; 14] = [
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
    &notify_sounds::Feature,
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

/// Runs `hook` of each feature. One that panics is logged and skipped: the hooks run inside sync and
/// the message pages, which must go on for the other features. Its own panic message goes to the
/// log as Rust prints it, so a hook never panics with message text in it.
fn each(features: &[&dyn Feature], hook: &str, mut run: impl FnMut(&dyn Feature)) {
    for (index, feature) in features.iter().enumerate() {
        if catch_unwind(AssertUnwindSafe(|| run(*feature))).is_err() {
            log::error!("web feature {index} panicked in {hook}");
        }
    }
}

pub fn start(state: &Arc<WebState>) {
    each(&FEATURES, "start", |feature| feature.start(state));
}

pub fn realtime(state: &Arc<WebState>, event: &RealtimeEvent) {
    each(&FEATURES, "realtime", |feature| {
        feature.realtime(state, event)
    });
}

pub fn core_event(state: &Arc<WebState>, event: &CoreEvent) {
    each(&FEATURES, "core_event", |feature| {
        feature.core_event(state, event)
    });
}

pub fn arrived(state: &Arc<WebState>, chat: &str, message_id: &str, is_new: bool) {
    each(&FEATURES, "arrived", |feature| {
        feature.arrived(state, chat, message_id, is_new)
    });
}

pub fn decorate(state: &Arc<WebState>, record: &MessageRecord, message: &mut Map<String, Value>) {
    each(&FEATURES, "decorate", |feature| {
        feature.decorate(state, record, message)
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::web::testing::{get_json, start_demo, state_on};

    struct Broken;
    impl Feature for Broken {
        fn arrived(&self, _: &Arc<WebState>, _: &str, _: &str, _: bool) {
            panic!("broken feature");
        }
    }

    #[derive(Default)]
    struct Counting(Mutex<u32>);
    impl Feature for Counting {
        fn arrived(&self, _: &Arc<WebState>, _: &str, _: &str, _: bool) {
            *self.0.lock().unwrap() += 1;
        }
    }

    #[test]
    fn a_feature_that_panics_stops_no_other() {
        let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let counting = Counting::default();
        let features: [&dyn Feature; 3] = [&Broken, &counting, &Broken];
        for _ in 0..2 {
            each(&features, "arrived", |feature| {
                feature.arrived(&state, "c", "m", true)
            });
        }
        assert_eq!(*counting.0.lock().unwrap(), 2);
    }

    /// The demo hooks of all features together, and no route that clashes with another.
    #[tokio::test]
    async fn the_demo_of_every_feature_is_served() {
        let (addr, cookie) = start_demo().await;
        let sidebar = get_json(addr, "/api/sidebar", &cookie).await;
        assert_eq!(sidebar["sections"][0]["title"], "Favorites");
    }
}
