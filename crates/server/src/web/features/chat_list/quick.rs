//! The quick views above the list: `GET /api/saved` and `GET /api/mentions`, and the demo
//! meeting chat they and the Meeting chats filter show.

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use store::Store;
use teams_core::{ActivityItem, SavedMessage};

use super::teams;
use crate::demo::{Chat, JONAS, MARA, ME, NO_REACTIONS, PRIYA};
use crate::web::WebState;
use crate::web::api::{json, refused, time, write_failed};
use crate::web::teams::Failure;

const MEETING_ID: &str = "19:meeting_demo-weekly@thread.v2";

/// Invented, and three days old: below every other demo chat.
pub(super) const MEETING: Chat = Chat {
    id: MEETING_ID,
    kind: "meeting",
    title: "Weekly planning",
    others: &[MARA, JONAS, PRIYA],
    newest_ago: 4320,
    unread: false,
    lines: &[
        (
            &MARA,
            "Agenda for Monday: roadmap, hiring, then open questions.",
            NO_REACTIONS,
        ),
        (
            &JONAS,
            "Dana, can you bring the budget numbers?",
            NO_REACTIONS,
        ),
        (&ME, "Sure, they will be ready.", NO_REACTIONS),
    ],
};

/// Demo saved messages and mentions: (chat, message number), newest first.
const DEMO_SAVED: [(&str, usize); 2] = [
    ("19:demo-release@thread.v2", 1),
    ("19:demo-atlas@thread.v2", 2),
];
const DEMO_MENTIONS: [(&str, usize); 1] = [(MEETING_ID, 2)];

/// The activity types Teams counts as a mention, as `kind_of` in
/// `crates/app-state/src/activity/server.rs`.
const MENTION_TYPES: [&str; 5] = [
    "mention",
    "mentionInChat",
    "mentionInCommunity",
    "mentionInSubCommunity",
    "communityMention",
];

struct Row<'a> {
    chat_id: &'a str,
    message_id: &'a str,
    author: Option<&'a str>,
    author_id: Option<&'a str>,
    at: DateTime<Utc>,
    preview: &'a str,
}

/// A row of a quick view; `place` is the chat's title. `None` for a chat the store does not have,
/// such as a channel: the page cannot open it.
fn row(store: &Store, row: Row) -> Option<Value> {
    let place = store.chat(row.chat_id).ok()??.display_title();
    Some(json!({
        "chat_id": row.chat_id,
        "message_id": row.message_id,
        "author": row.author,
        "author_id": row.author_id,
        "place": place,
        "at": time(row.at),
        "preview": row.preview,
    }))
}

/// The answer of a quick view: its rows, and how many it has none for.
fn listed(view: &str, rows: Vec<Option<Value>>) -> Response {
    let all = rows.len();
    let rows: Vec<Value> = rows.into_iter().flatten().collect();
    json(json!({"left_out": all - rows.len(), view: rows}))
}

/// The rows of stored demo messages.
fn demo_rows(store: &Store, messages: &[(&str, usize)]) -> Vec<Option<Value>> {
    messages
        .iter()
        .map(|(chat, number)| {
            let id = format!("{chat}-{number}");
            let message = store
                .messages_by_id(chat, std::slice::from_ref(&id))
                .ok()?
                .remove(&id)?;
            let preview = store::plain_text(&message.body_html);
            row(
                store,
                Row {
                    chat_id: chat,
                    message_id: &id,
                    author: message.sender_name.as_deref(),
                    author_id: message.sender_id.as_deref(),
                    at: message.created_at,
                    preview: &preview,
                },
            )
        })
        .collect()
}

fn saved_row(store: &Store, saved: &SavedMessage) -> Option<Value> {
    row(
        store,
        Row {
            chat_id: &saved.conversation_id,
            message_id: &saved.message_id,
            author: saved.author_name.as_deref(),
            author_id: saved.author_id.as_deref(),
            at: saved.saved_at,
            preview: &saved.preview,
        },
    )
}

/// `GET /api/saved`
pub(super) async fn saved(State(state): State<Arc<WebState>>) -> Response {
    if state.demo {
        return listed("saved", demo_rows(&state.store, &DEMO_SAVED));
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.list_saved().await {
        Ok(saved) => {
            let rows = saved.iter().map(|saved| saved_row(&state.store, saved));
            listed("saved", rows.collect())
        }
        Err(problem) => write_failed("saved", &problem),
    }
}

/// The mentions of the stored activity feed, newest first.
fn stored_mentions(store: &Store) -> Vec<Option<Value>> {
    let Some(feed) = teams_core::stored_activity_feed(store) else {
        return Vec::new();
    };
    let mut mentions: Vec<&ActivityItem> = feed
        .items
        .iter()
        .filter(|item| MENTION_TYPES.contains(&item.activity_type.as_str()))
        .collect();
    mentions.sort_by_key(|item| std::cmp::Reverse(item.timestamp_ms));
    // One without a message to open counts as left out too.
    mentions
        .into_iter()
        .map(|item| {
            let item = Row {
                chat_id: &item.source_thread_id,
                message_id: item.source_message_id.as_deref()?,
                author: Some(item.source_user_name.as_str()).filter(|name| !name.is_empty()),
                author_id: item.source_user_id.as_deref(),
                at: DateTime::from_timestamp_millis(item.timestamp_ms)?,
                preview: &item.preview,
            };
            row(store, item)
        })
        .collect()
}

/// `GET /api/mentions`: from the activity feed the store keeps; works before sign-in.
pub(super) async fn mentions(State(state): State<Arc<WebState>>) -> Response {
    let mentions = if state.demo {
        demo_rows(&state.store, &DEMO_MENTIONS)
    } else {
        stored_mentions(&state.store)
    };
    listed("mentions", mentions)
}

#[cfg(test)]
mod tests {
    use chatsvc::ActivitySnapshot;
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::Fake;
    use crate::web::testing::{demo_store, get, get_json, start, start_demo, start_live};

    #[tokio::test]
    async fn the_demo_has_a_meeting_chat_saved_messages_and_a_mention() {
        let (addr, cookie) = start_demo().await;
        let sidebar = get_json(addr, "/api/sidebar", &cookie).await;
        let others = sidebar["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|section| section["kind"] == "others")
            .unwrap();
        let meeting = others["chats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|chat| chat["kind"] == "meeting")
            .unwrap();
        assert_eq!(meeting["title"], "Weekly planning");
        let saved = get_json(addr, "/api/saved", &cookie).await;
        let left_out = saved["left_out"].clone();
        let saved = saved["saved"].as_array().unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(left_out, 0);
        assert_eq!(saved[0]["place"], "Release planning");
        assert_eq!(saved[1]["chat_id"], "19:demo-atlas@thread.v2");
        assert_eq!(saved[1]["message_id"], "19:demo-atlas@thread.v2-2");
        assert_eq!(saved[1]["author"], "Priya Nair");
        assert_eq!(saved[1]["author_id"], "demo-priya");
        assert_eq!(saved[1]["place"], "Atlas core team");
        assert!(
            saved[1]["preview"]
                .as_str()
                .unwrap()
                .starts_with("Nice. Benchmarks")
        );
        let mentions = get_json(addr, "/api/mentions", &cookie).await;
        assert_eq!(mentions["mentions"][0]["place"], "Weekly planning");
        assert_eq!(mentions["mentions"][0]["author"], "Jonas Ortega");
        assert_eq!(
            mentions["mentions"][0]["preview"],
            "Dana, can you bring the budget numbers?"
        );
    }

    fn item(kind: &str, message: &str, at: i64) -> ActivityItem {
        ActivityItem {
            message_id: format!("feed-{message}"),
            activity_type: kind.to_owned(),
            source_thread_id: "19:demo-lunch@thread.v2".to_owned(),
            source_message_id: Some(message.to_owned()),
            source_user_id: Some("user-ada".to_owned()),
            source_user_name: "Ada Example".to_owned(),
            preview: format!("preview {message}"),
            timestamp_ms: at,
            ..ActivityItem::default()
        }
    }

    #[tokio::test]
    async fn mentions_are_the_stored_feeds_newest_first() {
        let store = demo_store();
        let feed = ActivitySnapshot {
            items: vec![
                item("mentionInChat", "1", 1_000),
                item("reactionInChat", "2", 3_000),
                item("mention", "3", 2_000),
                // In a channel.
                ActivityItem {
                    source_thread_id: "19:channel@thread.tacv2".to_owned(),
                    ..item("mention", "4", 4_000)
                },
                // No message to open.
                ActivityItem {
                    source_message_id: None,
                    ..item("mention", "5", 5_000)
                },
            ],
            ..ActivitySnapshot::default()
        };
        store
            .set_meta("activity_feed", &serde_json::to_string(&feed).unwrap())
            .unwrap();
        let (addr, cookie) = start(store).await;
        let mentions = get_json(addr, "/api/mentions", &cookie).await;
        let ids: Vec<&str> = mentions["mentions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["message_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["3", "1"]);
        assert_eq!(mentions["left_out"], 2);
        assert_eq!(mentions["mentions"][0]["place"], "Lunch crew");
        assert_eq!(mentions["mentions"][0]["at"], "1970-01-01T00:00:02.000Z");
    }

    #[test]
    fn a_saved_message_is_placed_in_its_chat_or_left_out() {
        let store = demo_store();
        let saved = |chat: &str| SavedMessage {
            conversation_id: chat.to_owned(),
            message_id: "m1".to_owned(),
            root_id: "m1".to_owned(),
            author_id: None,
            author_name: None,
            preview: "hi".to_owned(),
            saved_at: DateTime::from_timestamp_millis(0).unwrap(),
            topic: Some("Topic".to_owned()),
        };
        assert_eq!(
            saved_row(&store, &saved("19:demo-lunch@thread.v2")).unwrap()["place"],
            "Lunch crew"
        );
        assert_eq!(saved_row(&store, &saved("19:channel@thread.tacv2")), None);
    }

    #[tokio::test]
    async fn saved_needs_teams() {
        let (addr, cookie) = start(demo_store()).await;
        let (status, _, _) = get(addr, "/api/saved", &cookie).await;
        assert!(status.starts_with("http/1.1 503"), "{status}");
        // The fake has no saved list: Teams' refusal.
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (status, _, _) = get(addr, "/api/saved", &cookie).await;
        assert!(status.starts_with("http/1.1 502"), "{status}");
    }
}
