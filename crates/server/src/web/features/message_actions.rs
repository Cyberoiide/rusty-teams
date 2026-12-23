//! What the user does to one message (crates/app/src/views/message_actions.rs): react, reply with a
//! quote, edit, delete and undo, forward, save, pin, mark as unread, translate; and the read
//! receipts and typing of a chat. Copy text and copy link need no route: each message brings its
//! `copy_text`, and the page builds a chat message's link as `teams_core::chat_message_link` does.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_source::message_html::send_html;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use chatsvc::{
    EventKind, MessageEvent, RealtimeEvent, StatusEvent, StatusKind, TranslationStatus,
    TranslationTrigger, TypingEvent,
};
use chrono::{DateTime, Utc};
use mcp::TeamsSource;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use store::MessageRecord;
use teams_core::{
    BoxFuture, CoreEvent, Draft, MentionInput, MessageExtras, ReceiptState, Result, Span,
};

use super::composer::{Mention, mention_inputs, placed};
use super::{custom_emoji, for_engines};
use crate::demo;
use crate::web::api::{
    changed, error, failed, json, not_found, refused, sent_answer, write_failed,
};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, lock, send_once};
use crate::web::{Change, WebState, spans};

const MESSAGE: &str = "/api/chats/{id}/messages/{mid}";
const MAX_TEXT_CHARS: usize = 28_000;
/// `forward_messages` takes at most five targets in one go, as Teams' own dialog.
const MAX_FORWARD_TARGETS: usize = 5;
/// Typing is told to Teams at most this often for one chat.
const TYPING_EVERY: Duration = Duration::from_secs(5);
/// How long someone shows as typing without a new signal: `REMOTE_TIMEOUT` of app-state/src/typing.rs.
const TYPING_SHOWN: Duration = Duration::from_secs(22);
/// The saved list is read again from Teams when a menu opens this long after: another device may
/// have saved since.
const SAVED_FRESH: Duration = Duration::from_secs(10 * 60);
/// The receipts of a chat are read again from Teams at most this often while its messages are read.
const RECEIPTS_EVERY: Duration = Duration::from_secs(60);
/// What the box cannot write and so cannot keep. The span check in `editable_text` covers the rest.
const EDITABLE_TAGS: [&str; 24] = [
    "p",
    "div",
    "span",
    "br",
    "b",
    "strong",
    "i",
    "em",
    "s",
    "strike",
    "del",
    "code",
    "pre",
    "a",
    "ul",
    "ol",
    "li",
    "blockquote",
    "img",
    "attachment",
    "emoji",
    "h1",
    "h2",
    "h3",
];

/// A chat of invented people for `--demo`, with own messages that were seen and someone typing.
const DEMO_CHAT: demo::Chat = demo::Chat {
    id: "19:demo-actions@thread.v2",
    kind: "oneOnOne",
    title: "Robin Ferreira",
    others: &[ROBIN],
    newest_ago: 3_100,
    unread: false,
    lines: &[
        (
            &ROBIN,
            "Could you look at the <b>slides</b> before Friday?",
            demo::NO_REACTIONS,
        ),
        (
            &demo::ME,
            "Yes, I will look at them tonight.",
            demo::NO_REACTIONS,
        ),
        (
            &demo::ME,
            "Done: two small fixes on slide 4.<ul><li>a typo</li><li>the chart title</li></ul>",
            demo::NO_REACTIONS,
        ),
    ],
};
const ROBIN: (&str, &str) = ("demo-robin", "Robin Ferreira");

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        let at = |path: &str| format!("{MESSAGE}/{path}");
        Router::new()
            .route(
                &at("reactions/{emoji}"),
                put(set_reaction).delete(unset_reaction),
            )
            .route(MESSAGE, patch(edit).delete(delete))
            .route(&at("reply"), post(reply))
            .route(&at("restore"), post(restore))
            .route(&at("forward"), post(forward))
            .route(&at("saved"), put(save).delete(unsave))
            .route(&at("pin"), put(pin).delete(unpin))
            .route(&at("state"), get(message_state))
            .route(&at("unread"), post(mark_unread))
            .route(&at("translation"), get(translation))
            .route(&at("source"), get(source))
            .route("/api/chats/{id}/typing", get(typists).post(typing))
    }

    fn demo(&self, state: &Arc<WebState>) -> store::Result<()> {
        demo::add_chat(&state.store, &DEMO_CHAT)?;
        lock(&state.ext::<Typists>().0).insert(
            DEMO_CHAT.id.to_owned(),
            vec![Typist {
                id: ROBIN.0.to_owned(),
                name: ROBIN.1.to_owned(),
                until: None,
            }],
        );
        Ok(())
    }

    fn realtime(&self, state: &Arc<WebState>, event: &RealtimeEvent) {
        match event {
            RealtimeEvent::Typing(typing) => someone_typing(state, typing),
            RealtimeEvent::Message(event) if event.kind == EventKind::ReadReceipt => {
                if let Some(teams) = teams(state) {
                    let event = event.clone();
                    tokio::spawn(async move { teams.receipt_event(&event).await });
                }
            }
            RealtimeEvent::Status(status)
                if matches!(status.kind, StatusKind::Connected | StatusKind::MessageLoss) =>
            {
                if let Some(teams) = teams(state) {
                    let status = status.clone();
                    tokio::spawn(async move { teams.receipt_status(&status).await });
                }
            }
            _ => {}
        }
    }

    fn core_event(&self, state: &Arc<WebState>, event: &CoreEvent) {
        if let CoreEvent::ReceiptsChanged { conversation_id } = event {
            changed(state, Change::Chat(conversation_id.clone()));
        }
    }

    /// Who sent a message has stopped typing.
    fn arrived(&self, state: &Arc<WebState>, chat: &str, message_id: &str, is_new: bool) {
        if !is_new {
            return;
        }
        let Ok(Some(record)) = state
            .store
            .messages_by_id(chat, &[message_id.to_owned()])
            .map(|mut found| found.remove(message_id))
        else {
            return;
        };
        let Some(sender) = record.sender_id.as_deref() else {
            return;
        };
        let gone = {
            let typists = state.ext::<Typists>();
            let mut typists = lock(&typists.0);
            let list = typists.entry(chat.to_owned()).or_default();
            let before = list.len();
            list.retain(|typist| !same_user(&typist.id, sender));
            list.len() < before
        };
        if gone {
            tell_typing(state, chat, sender, "", false);
        }
    }

    fn decorate(
        &self,
        state: &Arc<WebState>,
        record: &MessageRecord,
        message: &mut Map<String, Value>,
    ) {
        if record.deleted
            || message
                .get("system")
                .is_some_and(|system| !system.is_null())
        {
            return;
        }
        message.insert("copy_text".into(), json!(teams_core::copy_text(record)));
        if message.get("own") != Some(&Value::Bool(true)) {
            return;
        }
        if let Some(receipt) = receipt(state, record) {
            message.insert("receipt".into(), receipt);
        }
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
    /// `ams`: the AMS objects the reply shows, from `custom_emoji::outgoing_html`.
    fn reply<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        html: &'a str,
        mentions: &'a [MentionInput],
        ams: &'a [String],
    ) -> BoxFuture<'a, Result<MessageRecord>>;
    /// Keeps the quote, pictures and files of the message, as the desktop's edit does.
    fn edit<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        html: &'a str,
    ) -> BoxFuture<'a, Result<()>>;
    fn delete<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        undo: bool,
    ) -> BoxFuture<'a, Result<()>>;
    /// The id of the forwarded message.
    fn forward<'a>(
        &'a self,
        chat: &'a str,
        target: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<String>>;
    fn save<'a>(&'a self, chat: &'a str, message: &'a str, on: bool) -> BoxFuture<'a, Result<()>>;
    /// Chat and message of every saved message.
    fn saved(&self) -> BoxFuture<'_, Result<Vec<(String, String)>>>;
    fn pin<'a>(&'a self, chat: &'a str, message: &'a str, on: bool) -> BoxFuture<'a, Result<()>>;
    fn pinned<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<String>>>;
    fn mark_unread<'a>(&'a self, chat: &'a str, from: DateTime<Utc>) -> BoxFuture<'a, Result<()>>;
    /// The HTML in the user's translation language, `None` when Teams gave none.
    fn translate<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>>>;
    fn typing<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>>;
    fn receipt(&self, record: &MessageRecord) -> ReceiptState;
    fn refresh_receipts<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>>;
    fn receipt_event<'a>(&'a self, event: &'a MessageEvent) -> BoxFuture<'a, ()>;
    fn receipt_status<'a>(&'a self, status: &'a StatusEvent) -> BoxFuture<'a, ()>;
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
    fn reply<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        html: &'a str,
        mentions: &'a [MentionInput],
        ams: &'a [String],
    ) -> BoxFuture<'a, Result<MessageRecord>> {
        Box::pin(async move {
            let extras = MessageExtras {
                ams_references: ams.to_vec(),
                ..MessageExtras::default()
            };
            self.reply_to_with_extras(chat, message, html, mentions, &extras)
                .await
        })
    }
    fn edit<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        html: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.edit_message_html(chat, message, html, &[]))
    }
    fn delete<'a>(&'a self, chat: &'a str, message: &'a str, undo: bool)
    -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if undo {
                self.undo_soft_delete_message(chat, message).await
            } else {
                self.soft_delete_message(chat, message).await
            }
        })
    }
    fn forward<'a>(
        &'a self,
        chat: &'a str,
        target: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let ids = [message.to_owned()];
            let done = self.forward_messages(chat, target, &ids, "").await?;
            Ok(done.message_id)
        })
    }
    fn save<'a>(&'a self, chat: &'a str, message: &'a str, on: bool) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.set_saved(chat, message, None, on))
    }
    fn saved(&self) -> BoxFuture<'_, Result<Vec<(String, String)>>> {
        Box::pin(async move {
            let saved = self.list_saved().await?;
            Ok(saved
                .into_iter()
                .map(|item| (item.conversation_id, item.message_id))
                .collect())
        })
    }
    fn pin<'a>(&'a self, chat: &'a str, message: &'a str, on: bool) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if on {
                return self.pin_message(chat, message).await;
            }
            // Teams names the pin of a channel reply by its post as well.
            let pins = self.chat_pins(chat).await?;
            let parent = pins
                .into_iter()
                .find(|pin| pin.message_id == message)
                .and_then(|pin| pin.parent_id);
            self.unpin_message(chat, message, parent.as_deref()).await
        })
    }
    fn pinned<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<String>>> {
        Box::pin(async move {
            let pins = self.chat_pins(chat).await?;
            Ok(pins.into_iter().map(|pin| pin.message_id).collect())
        })
    }
    fn mark_unread<'a>(&'a self, chat: &'a str, from: DateTime<Utc>) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.mark_unread_from(chat, from))
    }
    fn translate<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move {
            // As TranslationState::target of the desktop, without the list of languages.
            let target = match self.language_settings().await {
                Ok(settings) => teams_core::default_target(
                    settings.target_locale.as_deref(),
                    settings.display_locale.as_deref(),
                    &[],
                ),
                Err(_) => teams_core::FALLBACK_TARGET.to_owned(),
            };
            let ids = [message.to_owned()];
            let found = self
                .translate_messages(chat, &ids, &target, &TranslationTrigger::OnDemand)
                .await?;
            Ok(found
                .into_iter()
                .find(|done| done.message_id == message && done.status == TranslationStatus::Done)
                .and_then(|done| done.content_html))
        })
    }
    fn typing<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.send_typing(chat, None, true))
    }
    fn receipt(&self, record: &MessageRecord) -> ReceiptState {
        self.receipt_state_for(record)
    }
    fn refresh_receipts<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.refresh_receipts_debounced(chat))
    }
    fn receipt_event<'a>(&'a self, event: &'a MessageEvent) -> BoxFuture<'a, ()> {
        Box::pin(self.handle_receipt_event(event))
    }
    fn receipt_status<'a>(&'a self, status: &'a StatusEvent) -> BoxFuture<'a, ()> {
        Box::pin(self.handle_receipt_status(status))
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

#[derive(Default)]
struct Saved(Mutex<SavedList>);

/// Saved messages as Teams listed them, and when; `None` until the list was read. `writes`
/// counts the saves and unsaves of this app: a list read before one of them lacks it.
#[derive(Default)]
struct SavedList {
    read: Option<(Instant, HashSet<(String, String)>)>,
    writes: u64,
}

/// Who types in which chat; `until` is `None` for the demo's, who never stops.
#[derive(Default)]
struct Typists(Mutex<HashMap<String, Vec<Typist>>>);

#[derive(Clone)]
struct Typist {
    id: String,
    name: String,
    until: Option<Instant>,
}

/// When typing was last told to Teams, by chat.
#[derive(Default)]
struct TypingSent(Mutex<HashMap<String, Instant>>);

/// When the receipts of a chat were last asked for.
#[derive(Default)]
struct ReceiptsAsked(Mutex<HashMap<String, Instant>>);

fn me(state: &WebState) -> Option<String> {
    state.store.meta("me_user_id").ok().flatten()
}

/// Teams names a person `8:orgid:<id>` in some places and `<id>` in others.
fn same_user(a: &str, b: &str) -> bool {
    let bare = |id: &str| id.rsplit(':').next().unwrap_or(id).to_ascii_lowercase();
    bare(a) == bare(b)
}

fn mine(state: &WebState, record: &MessageRecord) -> bool {
    me(state).is_some_and(|me| record.sender_id.as_deref() == Some(me.as_str()))
}

fn stored(
    state: &WebState,
    chat: &str,
    message: &str,
) -> std::result::Result<MessageRecord, Response> {
    match state.store.messages_by_id(chat, &[message.to_owned()]) {
        Ok(mut found) => found.remove(message).ok_or_else(not_found),
        Err(problem) => Err(failed(problem)),
    }
}

/// The HTML that the message box's text is sent as: what `composer::send_message` sends.
fn html_of(text: &str) -> String {
    send_html(&Draft::from_markdown(text.trim()).to_html())
}

#[derive(Deserialize)]
struct Written {
    text: String,
    /// Names this write, so the same request arriving twice writes once.
    id: Option<String>,
    /// Of a reply: an edit keeps those the message has and takes no new ones.
    #[serde(default)]
    mentions: Vec<Mention>,
}

/// The HTML, the id and the mentions.
fn written(body: &[u8]) -> std::result::Result<(String, Option<String>, Vec<Mention>), Response> {
    let Ok(Written { text, id, mentions }) = serde_json::from_slice(body) else {
        return Err(error(StatusCode::BAD_REQUEST, "text"));
    };
    if text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS {
        return Err(error(StatusCode::BAD_REQUEST, "text"));
    }
    if id.as_ref().is_some_and(|id| id.len() > MAX_SEND_ID_BYTES) {
        return Err(error(StatusCode::BAD_REQUEST, "id"));
    }
    Ok((html_of(&text), id, mentions))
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
        Ok(()) => done(state, chat_id),
        Err(problem) => write_failed("reaction", &problem),
    }
}

/// 204, and open pages fetch the chat again.
fn done(state: &WebState, chat_id: &str) -> Response {
    changed(state, Change::Chat(chat_id.to_owned()));
    StatusCode::NO_CONTENT.into_response()
}

/// `POST …/reply` `{"text", "id", "mentions"}`: a new message in the chat that quotes this one.
async fn reply(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let (html, id, mentions) = match written(&body) {
        Ok(written) => written,
        Err(answer) => return answer,
    };
    let Some(mentions) = mention_inputs(&chat_id, &html, &mentions) else {
        return error(StatusCode::BAD_REQUEST, "mentions");
    };
    if let Err(answer) = stored(&state, &chat_id, &message_id) {
        return answer;
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = {
        let (state, chat_id) = (state.clone(), chat_id.clone());
        async move {
            match custom_emoji::outgoing_html(&state, &chat_id, html).await {
                Ok((html, _)) if !placed(&html, &mentions) => Sent::No(Failure::Mentions),
                Ok((html, ams)) => {
                    let sent = teams
                        .reply(&chat_id, &message_id, &html, &mentions, &ams)
                        .await;
                    Sent::from(sent.map(|message| message.message_id))
                }
                Err(failure) => Sent::No(failure),
            }
        }
    };
    sent_answer(send_once(&state, &chat_id, id, work).await)
}

/// `GET …/source`: `{"editable": true, "text"}` with the text the message box edits, or
/// `{"editable": false}` when saving from here would lose something: edit it in Teams.
async fn source(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    let record = match stored(&state, &chat_id, &message_id) {
        Ok(record) => record,
        Err(answer) => return answer,
    };
    match editable_text(&record).filter(|_| mine(&state, &record)) {
        Some(text) => json(json!({"editable": true, "text": text})),
        None => json(json!({"editable": false})),
    }
}

/// `PATCH …` `{"text", "id"}`: the new text of an own message.
async fn edit(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let (html, id, _) = match written(&body) {
        Ok(written) => written,
        Err(answer) => return answer,
    };
    let record = match stored(&state, &chat_id, &message_id) {
        Ok(record) => record,
        Err(answer) => return answer,
    };
    if !mine(&state, &record) || record.deleted {
        return error(StatusCode::FORBIDDEN, "not own");
    }
    if editable_text(&record).is_none() {
        return error(StatusCode::CONFLICT, "edit in teams");
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = {
        let (state, chat_id) = (state.clone(), chat_id.clone());
        async move {
            // shortcut: `edit_message_html` takes no extras, so the custom emoji of an edit go
            // without `amsreferences`; give `edit_post_html` the extras if teams-lite needs them.
            match custom_emoji::outgoing_html(&state, &chat_id, html).await {
                Ok((html, _ams)) => {
                    let edited = teams.edit(&chat_id, &message_id, &html).await;
                    Sent::from(edited.map(|()| message_id))
                }
                Err(failure) => Sent::No(failure),
            }
        }
    };
    sent_answer(send_once(&state, &chat_id, id, work).await)
}

/// `DELETE …`: an own message, for everyone; `restore` takes it back.
async fn delete(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    delete_or_restore(&state, &chat_id, &message_id, false).await
}

/// `POST …/restore`
async fn restore(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    delete_or_restore(&state, &chat_id, &message_id, true).await
}

async fn delete_or_restore(
    state: &WebState,
    chat_id: &str,
    message_id: &str,
    undo: bool,
) -> Response {
    let record = match stored(state, chat_id, message_id) {
        Ok(record) => record,
        Err(answer) => return answer,
    };
    if !mine(state, &record) {
        return error(StatusCode::FORBIDDEN, "not own");
    }
    let Some(teams) = teams(state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.delete(chat_id, message_id, undo).await {
        Ok(()) => done(state, chat_id),
        Err(problem) => write_failed("delete", &problem),
    }
}

#[derive(Deserialize)]
struct Forward {
    targets: Vec<String>,
    id: Option<String>,
}

/// `POST …/forward` `{"targets": [chat ids], "id"}`: to one to five chats of the list. Answers
/// `{"sent", "not_sent", "maybe"}`, the targets by outcome.
async fn forward(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let Ok(Forward { targets, id }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "targets");
    };
    let distinct: HashSet<&String> = targets.iter().collect();
    if targets.is_empty() || targets.len() > MAX_FORWARD_TARGETS || distinct.len() < targets.len() {
        return error(StatusCode::BAD_REQUEST, "targets");
    }
    if id.as_ref().is_none_or(|id| id.len() > MAX_SEND_ID_BYTES) {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    if let Err(answer) = stored(&state, &chat_id, &message_id) {
        return answer;
    }
    for target in &targets {
        match state.store.chat(target) {
            Ok(Some(_)) => {}
            Ok(None) => return error(StatusCode::BAD_REQUEST, "targets"),
            Err(problem) => return failed(problem),
        }
    }
    if teams(&state).is_none() {
        return refused(Failure::NotSignedIn);
    }
    // Its own task: a phone that drops the request still has every target done, once.
    let all = tokio::spawn(forward_to(state, chat_id, message_id, targets, id));
    match all.await {
        Ok(answer) => json(answer),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "maybe sent"),
    }
}

async fn forward_to(
    state: Arc<WebState>,
    chat_id: String,
    message_id: String,
    targets: Vec<String>,
    id: Option<String>,
) -> Value {
    let Some(teams) = teams(&state) else {
        return json!({"sent": [], "not_sent": targets, "maybe": []});
    };
    let (mut sent, mut not_sent, mut maybe) = (Vec::new(), Vec::new(), Vec::new());
    for target in targets {
        let work = {
            let (teams, chat_id, message_id, target) = (
                teams.clone(),
                chat_id.clone(),
                message_id.clone(),
                target.clone(),
            );
            async move { Sent::from(teams.forward(&chat_id, &target, &message_id).await) }
        };
        // One send per target, so a repeated request forwards to none twice.
        let key = id.as_ref().map(|id| format!("{id}/{target}"));
        match send_once(&state, &target, key, work).await {
            Sent::Yes { .. } => sent.push(target),
            Sent::No(_) => not_sent.push(target),
            Sent::Maybe => maybe.push(target),
        }
    }
    json!({"sent": sent, "not_sent": not_sent, "maybe": maybe})
}

/// `PUT …/saved`
async fn save(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    set_saved(&state, chat_id, message_id, true).await
}

/// `DELETE …/saved`
async fn unsave(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    set_saved(&state, chat_id, message_id, false).await
}

async fn set_saved(state: &WebState, chat_id: String, message_id: String, on: bool) -> Response {
    if let Err(answer) = stored(state, &chat_id, &message_id) {
        return answer;
    }
    let Some(teams) = teams(state) else {
        return refused(Failure::NotSignedIn);
    };
    if let Err(problem) = teams.save(&chat_id, &message_id, on).await {
        return write_failed("save", &problem);
    }
    // Read again, with this write on top: the list may not have it yet.
    let kept = state.ext::<Saved>();
    let writes = lock(&kept.0).writes;
    let listed = teams.saved().await.ok();
    let mut kept = lock(&kept.0);
    if let Some(listed) = listed
        && kept.writes == writes
    {
        kept.read = Some((Instant::now(), listed.into_iter().collect()));
    }
    kept.writes += 1;
    if let Some((_, saved)) = kept.read.as_mut() {
        let key = (chat_id, message_id);
        if on {
            saved.insert(key);
        } else {
            saved.remove(&key);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

/// `PUT …/pin`: pinned for everyone in the chat.
async fn pin(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    set_pinned(&state, &chat_id, &message_id, true).await
}

/// `DELETE …/pin`
async fn unpin(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    set_pinned(&state, &chat_id, &message_id, false).await
}

async fn set_pinned(state: &WebState, chat_id: &str, message_id: &str, on: bool) -> Response {
    if let Err(answer) = stored(state, chat_id, message_id) {
        return answer;
    }
    let Some(teams) = teams(state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.pin(chat_id, message_id, on).await {
        Ok(()) => done(state, chat_id),
        Err(problem) => write_failed("pin", &problem),
    }
}

/// `GET …/state`: `{"saved", "pinned"}`, each `null` when Teams could not say.
async fn message_state(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    if let Err(answer) = stored(&state, &chat_id, &message_id) {
        return answer;
    }
    if state.demo {
        return json(json!({"saved": false, "pinned": false}));
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let (saved, pinned) = tokio::join!(
        is_saved(&state, &*teams, &chat_id, &message_id),
        teams.pinned(&chat_id)
    );
    let pinned = pinned.ok().map(|ids| ids.contains(&message_id));
    json(json!({"saved": saved, "pinned": pinned}))
}

async fn is_saved(
    state: &WebState,
    teams: &dyn Calls,
    chat_id: &str,
    message_id: &str,
) -> Option<bool> {
    let key = (chat_id.to_owned(), message_id.to_owned());
    let kept = state.ext::<Saved>();
    let (writes, stale) = {
        let list = lock(&kept.0);
        let known = list
            .read
            .as_ref()
            .map(|(at, saved)| (at.elapsed(), saved.contains(&key)));
        if let Some((age, found)) = known
            && age < SAVED_FRESH
        {
            return Some(found);
        }
        (list.writes, known.map(|(_, found)| found))
    };
    // Teams not answering: the older list says more than nothing.
    let Ok(listed) = teams.saved().await else {
        return stale;
    };
    let listed: HashSet<_> = listed.into_iter().collect();
    let mut list = lock(&kept.0);
    // A save since this read began is in the kept list, and not in this one.
    if list.writes == writes {
        list.read = Some((Instant::now(), listed));
    }
    list.read.as_ref().map(|(_, saved)| saved.contains(&key))
}

/// `POST …/unread`: the chat is unread from this message on.
async fn mark_unread(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    let record = match stored(&state, &chat_id, &message_id) {
        Ok(record) => record,
        Err(answer) => return answer,
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.mark_unread(&chat_id, record.created_at).await {
        Ok(()) => {
            changed(&state, Change::List);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed("mark unread", &problem),
    }
}

/// `GET …/translation`: `{"spans"}` of the message in the user's translation language. Reads only.
async fn translation(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    if let Err(answer) = stored(&state, &chat_id, &message_id) {
        return answer;
    }
    if state.demo {
        let text =
            Span::Text("Demo translation: this text stands in for the one Teams gives.".into());
        return json(json!({"spans": spans::to_json(&[text], &chat_id, &message_id)}));
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.translate(&chat_id, &message_id).await {
        Ok(Some(html)) => {
            let translated = teams_core::html_to_spans(&html);
            json(json!({"spans": spans::to_json(&translated, &chat_id, &message_id)}))
        }
        Ok(None) => error(StatusCode::BAD_GATEWAY, "not translated"),
        Err(problem) => write_failed("translation", &problem),
    }
}

/// `GET /api/chats/{id}/typing`: `{"typing": [{"id", "name"}]}`, who types there now.
async fn typists(State(state): State<Arc<WebState>>, Path(chat_id): Path<String>) -> Response {
    let now = Instant::now();
    let typists = state.ext::<Typists>();
    let mut typists = lock(&typists.0);
    let list = typists.entry(chat_id).or_default();
    list.retain(|typist| typist.until.is_none_or(|until| until > now));
    let shown: Vec<Value> = list
        .iter()
        .map(|typist| json!({"id": typist.id, "name": typist.name}))
        .collect();
    json(json!({"typing": shown}))
}

/// `POST /api/chats/{id}/typing`: the user types there. Told to Teams at most every 5 seconds.
async fn typing(State(state): State<Arc<WebState>>, Path(chat_id): Path<String>) -> Response {
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    {
        let sent = state.ext::<TypingSent>();
        let mut sent = lock(&sent.0);
        let now = Instant::now();
        if sent
            .get(&chat_id)
            .is_some_and(|at| now.duration_since(*at) < TYPING_EVERY)
        {
            return StatusCode::NO_CONTENT.into_response();
        }
        sent.insert(chat_id.clone(), now);
    }
    match teams.typing(&chat_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(problem) => write_failed("typing", &problem),
    }
}

fn someone_typing(state: &WebState, event: &TypingEvent) {
    if me(state).is_some_and(|me| same_user(&me, &event.user_id)) {
        return;
    }
    {
        let typists = state.ext::<Typists>();
        let mut typists = lock(&typists.0);
        let list = typists.entry(event.conversation_id.clone()).or_default();
        list.retain(|typist| !same_user(&typist.id, &event.user_id));
        if event.active {
            list.push(Typist {
                id: event.user_id.clone(),
                name: event.display_name.clone(),
                until: Some(Instant::now() + TYPING_SHOWN),
            });
        }
    }
    tell_typing(
        state,
        &event.conversation_id,
        &event.user_id,
        &event.display_name,
        event.active,
    );
}

fn tell_typing(state: &WebState, chat: &str, user: &str, name: &str, active: bool) {
    changed(
        state,
        Change::Event {
            kind: "typing",
            data: json!({"chat": chat, "id": user, "name": name, "active": active}),
        },
    );
}

/// `{"read", "label"}` for an own message: `receipt_label` of app-state/src/rows.rs.
fn receipt(state: &WebState, record: &MessageRecord) -> Option<Value> {
    if state.demo {
        return (record.conversation_id == DEMO_CHAT.id)
            .then(|| json!({"read": true, "label": "Seen"}));
    }
    let teams = teams(state)?;
    ask_receipts(state, &teams, &record.conversation_id);
    let (read, label) = match teams.receipt(record) {
        ReceiptState::Sent => (false, "Sent".to_owned()),
        ReceiptState::Read {
            readers,
            total_others,
        } if total_others > 1 => {
            let label = if readers.len() >= total_others {
                "Seen by everyone".to_owned()
            } else {
                let names: Vec<&str> = readers.iter().map(|reader| reader.name.as_str()).collect();
                format!("Seen by {}", names.join(", "))
            };
            (true, label)
        }
        ReceiptState::Read { .. } => (true, "Seen".to_owned()),
        ReceiptState::Unknown => return None,
    };
    Some(json!({"read": read, "label": label}))
}

/// Reads the receipts of a chat whose messages are read, at most once a minute: the desktop reads
/// them when a chat opens, and receipt events keep them fresh after.
fn ask_receipts(state: &WebState, teams: &Arc<dyn Calls>, chat: &str) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    {
        let asked = state.ext::<ReceiptsAsked>();
        let mut asked = lock(&asked.0);
        let now = Instant::now();
        if asked
            .get(chat)
            .is_some_and(|at| now.duration_since(*at) < RECEIPTS_EVERY)
        {
            return;
        }
        asked.insert(chat.to_owned(), now);
    }
    let (teams, chat) = (teams.clone(), chat.to_owned());
    runtime.spawn(async move {
        if let Err(problem) = teams.refresh_receipts(&chat).await {
            log::debug!("receipts not read: {}", crate::loggable(&problem));
        }
    });
}

/// The message's own text, without its quote, as the message box edits it: only when saving that
/// text unchanged sends the message as it is, with every format, mention, picture and file.
/// `None`: edit it in Teams.
fn editable_text(record: &MessageRecord) -> Option<String> {
    // The span check cannot see these: a forward's blockquote reads as a quote, and the edit sends
    // no files, link preview or card again.
    if teams_core::is_forwarded(record)
        || !teams_core::files(record).is_empty()
        || teams_core::link_preview(record).is_some()
        || teams_core::attachments(record)
            .iter()
            .any(teams_core::AttachmentInfo::is_card)
    {
        return None;
    }
    if record.deleted || !known_tags(&record.body_html) {
        return None;
    }
    let spans = teams_core::message_spans(record);
    let own: Vec<Span> = spans
        .iter()
        .filter(|span| !matches!(span, Span::Quote { .. }))
        .cloned()
        .collect();
    let text = markdown(&own)?;
    // What `edit_post_html` sends for it: the quote, the text, the pictures and the files.
    let mut saved = record.clone();
    saved.body_html = teams_core::edit_preserved(record).wrap_body_html(&html_of(&text));
    (teams_core::message_spans(&saved) == spans).then_some(text)
}

fn known_tags(html: &str) -> bool {
    html.split('<').skip(1).all(|rest| {
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let name: String = rest
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        name.is_empty() || EDITABLE_TAGS.contains(&name.as_str())
    })
}

/// Markdown that `Draft::from_markdown` reads as `spans`, or `None` for a span it cannot write.
/// Pictures are left out: the edit keeps them.
fn markdown(spans: &[Span]) -> Option<String> {
    let mut out = String::new();
    // A block ends its line: the break after it starts the next paragraph, it is no empty line.
    let mut after_block = false;
    for span in spans {
        let block = matches!(
            span,
            Span::List { .. } | Span::BlockQuote(_) | Span::CodeBlock { .. } | Span::Heading { .. }
        );
        match span {
            Span::LineBreak if after_block => {}
            Span::LineBreak => out.push('\n'),
            Span::List {
                ordered,
                start,
                items,
            } => list(*ordered, *start, items, 0, &mut out)?,
            Span::BlockQuote(children) => {
                start_line(&mut out);
                for line in markdown(children)?.split('\n') {
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            Span::CodeBlock { language, code } => {
                start_line(&mut out);
                out.push_str("```");
                out.push_str(language.as_deref().unwrap_or_default());
                out.push('\n');
                out.push_str(code.trim_end_matches('\n'));
                out.push_str("\n```\n");
            }
            Span::Heading { level, children } => {
                start_line(&mut out);
                out.push_str(&"#".repeat(usize::from(*level)));
                out.push(' ');
                out.push_str(&inline(children)?);
                out.push('\n');
            }
            Span::Image { .. } => {}
            other => inline_span(other, &mut out)?,
        }
        after_block = block;
    }
    Some(out.trim_matches('\n').to_owned())
}

fn start_line(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn list(
    ordered: bool,
    start: u32,
    items: &[Vec<Span>],
    depth: usize,
    out: &mut String,
) -> Option<()> {
    for (index, item) in items.iter().enumerate() {
        start_line(out);
        out.push_str(&"  ".repeat(depth));
        if ordered {
            out.push_str(&format!("{}. ", start + u32::try_from(index).ok()?));
        } else {
            out.push_str("- ");
        }
        for span in item {
            match span {
                Span::List {
                    ordered,
                    start,
                    items,
                } => list(*ordered, *start, items, depth + 1, out)?,
                Span::LineBreak => return None,
                other => inline_span(other, out)?,
            }
        }
    }
    out.push('\n');
    Some(())
}

fn inline(spans: &[Span]) -> Option<String> {
    let mut out = String::new();
    for span in spans {
        inline_span(span, &mut out)?;
    }
    Some(out)
}

fn inline_span(span: &Span, out: &mut String) -> Option<()> {
    let mut wrap = |marker: &str, children: &[Span]| -> Option<()> {
        let inner = inline(children)?;
        out.push_str(marker);
        out.push_str(&inner);
        out.push_str(marker);
        Some(())
    };
    match span {
        Span::Text(text) => out.push_str(text),
        Span::Bold(children) => wrap("**", children)?,
        Span::Italic(children) => wrap("_", children)?,
        Span::Strike(children) => wrap("~~", children)?,
        Span::Code(code) if !code.contains('`') => {
            out.push('`');
            out.push_str(code);
            out.push('`');
        }
        Span::Link { url, children } => {
            let label = inline(children)?;
            if label == *url {
                out.push_str(url);
            } else {
                out.push_str(&format!("[{label}]({url})"));
            }
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{CHAT, Fake, ME};
    use crate::web::testing::{LIVE, demo_store, get_json, start, start_demo, start_live, write};

    #[tokio::test]
    async fn unsupported_reaction_is_400() {
        let (addr, cookie) = start(demo_store()).await;
        for method in ["PUT", "DELETE"] {
            let path = "/api/chats/demo-1/messages/1/reactions/not%20an%20emoji";
            let (status, _) = write(addr, method, path, &cookie, "").await;
            assert!(status.starts_with("HTTP/1.1 400"), "{method}: {status}");
        }
    }

    fn record(body: &str) -> MessageRecord {
        MessageRecord {
            conversation_id: "c".into(),
            message_id: "m".into(),
            sender_id: Some(ME.into()),
            body_html: body.into(),
            attachments_json: "[]".into(),
            reactions_json: "[]".into(),
            mentions_json: "[]".into(),
            links_json: "[]".into(),
            ..MessageRecord::default()
        }
    }

    #[test]
    fn the_box_edits_what_it_can_write_back() {
        for (body, text) in [
            ("<p>Hello there</p>", "Hello there"),
            (
                "<p>a <b>bold</b>, <i>slanted</i> and <s>gone</s> word</p>",
                "a **bold**, _slanted_ and ~~gone~~ word",
            ),
            (
                "<p>see <a href=\"https://example.com/x\">the page</a></p>",
                "see [the page](https://example.com/x)",
            ),
            ("<p>one</p><p>two</p>", "one\ntwo"),
            ("<ul><li>a</li><li>b</li></ul>", "- a\n- b"),
            ("<p>run <code>cargo test</code></p>", "run `cargo test`"),
            (
                "<ol><li>one</li><li>two</li></ol><p>after</p>",
                "1. one\n2. two\nafter",
            ),
            (
                "<blockquote>quoted</blockquote><p>mine</p>",
                "> quoted\nmine",
            ),
            (
                "<pre><code class=\"language-rust\">fn main() {}</code></pre>",
                "```rust\nfn main() {}\n```",
            ),
            // Teams' own emoji become the character, as in the desktop's edit.
            (
                "<p>nice <span class=\"animated-emoticon-20-smile\" itemscope itemtype=\"http://schema.skype.com/Emoji\" title=\"Smile\"><img itemscope itemtype=\"http://schema.skype.com/Emoji\" itemid=\"smile\" src=\"https://statics.teams.cdn.office.net/evergreen-assets/personal-expressions/v2/assets/emoticons/smile/default/20_f.png\" title=\"Smile\" alt=\"🙂\"></span></p>",
                "nice 🙂",
            ),
            // A picture after the text stays after it: the edit sends it again.
            (
                "<p>look</p><p><img src=\"https://eu-api.asm.skype.com/v1/objects/0-weu-d1-abc/views/imgo\" itemscope itemtype=\"http://schema.skype.com/AMSImage\" width=\"200\" height=\"100\"></p>",
                "look",
            ),
        ] {
            assert_eq!(
                editable_text(&record(body)).as_deref(),
                Some(text),
                "{body}"
            );
        }
    }

    #[test]
    fn what_the_box_cannot_keep_is_edited_in_teams() {
        for body in [
            // A mention would become plain text.
            r#"<p>hi <span itemtype="http://schema.skype.com/Mention" itemscope itemid="0">Ada</span></p>"#,
            "<table><tr><td>a</td><td>b</td></tr></table>",
            "<p>with <u>underline</u></p>",
            r#"<p><span style="color:#ff0000">red</span></p>"#,
            "<p>an <unknownthing>element</unknownthing></p>",
            // The edit would move the picture to the end.
            "<p>look <img src=\"https://eu-api.asm.skype.com/v1/objects/0-weu-d1-abc/views/imgo\" itemscope itemtype=\"http://schema.skype.com/AMSImage\" width=\"200\" height=\"100\"> here</p>",
        ] {
            assert_eq!(editable_text(&record(body)), None, "{body}");
        }
    }

    /// What the edit would drop for everyone, whatever the body says.
    #[test]
    fn forwards_files_previews_and_cards_are_edited_in_teams() {
        let forward = r#"<blockquote itemtype="http://schema.skype.com/Forward" itemid="1"><p>the original</p></blockquote><p>mine</p>"#;
        assert_eq!(editable_text(&record(forward)), None);
        let with = |attachments: &str, links: &str, body: &str| {
            let mut found = record(body);
            found.attachments_json = attachments.into();
            found.links_json = links.into();
            editable_text(&found)
        };
        let file = r#"[{"content_type":"reference","name":"plan.docx","url":"https://example.com/plan.docx"}]"#;
        let card = r#"[{"content_type":"application/vnd.microsoft.card.adaptive","content":"{\"type\":\"AdaptiveCard\",\"body\":[]}"}]"#;
        let link = r#"<p><a href="https://example.com/a">https://example.com/a</a></p>"#;
        let preview = r#"[{"url":"https://example.com/a","previewenabled":true,"preview":{"title":"A page","description":"About a"}}]"#;
        assert_eq!(
            with("[]", "[]", link).as_deref(),
            Some("https://example.com/a")
        );
        assert_eq!(with(file, "[]", "<p>see</p>"), None);
        assert_eq!(with(card, "[]", "<p>see</p>"), None);
        assert_eq!(with("[]", preview, link), None);
    }

    #[test]
    fn an_edit_keeps_the_quote_out_of_the_box() {
        let body = r#"<blockquote itemscope itemtype="http://schema.skype.com/Reply" itemid="1"><strong itemprop="mri" itemid="8:orgid:ada">Ada Example</strong><span itemprop="time" itemid="1"></span><p itemprop="preview">the question</p></blockquote><p>the answer</p>"#;
        assert_eq!(editable_text(&record(body)).as_deref(), Some("the answer"));
    }

    /// The page's copy link (message_actions.js) gives the same address.
    #[test]
    fn a_chat_message_link_is_this() {
        assert_eq!(
            teams_core::chat_message_link("19:abc@thread.v2", "1700000000000", None),
            "https://teams.microsoft.com/l/message/19:abc@thread.v2/1700000000000?context=%7B%22contextType%22%3A%22chat%22%7D"
        );
    }

    #[tokio::test]
    async fn the_demo_has_receipts_typing_and_the_text_to_edit() {
        let (addr, cookie) = start_demo().await;
        let chat = "/api/chats/19%3Ademo-actions%40thread.v2";
        let page = get_json(addr, &format!("{chat}/messages?limit=10"), &cookie).await;
        let messages = page["messages"].as_array().unwrap();
        assert_eq!(messages[0]["receipt"], Value::Null, "only own messages");
        assert_eq!(messages[1]["receipt"]["label"], "Seen");
        assert_eq!(
            messages[2]["copy_text"],
            "Done: two small fixes on slide 4.\n- a typo\n- the chart title"
        );
        let typing = get_json(addr, &format!("{chat}/typing"), &cookie).await;
        assert_eq!(typing["typing"][0]["name"], "Robin Ferreira");
        let own = get_json(
            addr,
            &format!("{chat}/messages/19%3Ademo-actions%40thread.v2-3/source"),
            &cookie,
        )
        .await;
        assert_eq!(
            own,
            json!({"editable": true, "text": "Done: two small fixes on slide 4.\n- a typo\n- the chart title"})
        );
        let others = get_json(
            addr,
            &format!("{chat}/messages/19%3Ademo-actions%40thread.v2-1/source"),
            &cookie,
        )
        .await;
        assert_eq!(others, json!({"editable": false}));
        let state = get_json(
            addr,
            &format!("{chat}/messages/19%3Ademo-actions%40thread.v2-1/state"),
            &cookie,
        )
        .await;
        assert_eq!(state, json!({"saved": false, "pinned": false}));
        let translated = get_json(
            addr,
            &format!("{chat}/messages/19%3Ademo-actions%40thread.v2-1/translation"),
            &cookie,
        )
        .await;
        assert!(
            translated["spans"][0]["v"]
                .as_str()
                .unwrap()
                .starts_with("Demo translation")
        );
    }

    #[tokio::test]
    async fn demo_writes_answer_503_and_bad_ones_400() {
        let (addr, cookie) = start_demo().await;
        let message =
            "/api/chats/19%3Ademo-actions%40thread.v2/messages/19%3Ademo-actions%40thread.v2-3";
        for (method, path, body, status) in [
            ("PATCH", "", r#"{"text":"new"}"#, "503"),
            ("PATCH", "", r#"{"text":"  "}"#, "400"),
            ("DELETE", "", "", "503"),
            ("POST", "/restore", "", "503"),
            ("POST", "/reply", r#"{"text":"ok"}"#, "503"),
            (
                "POST",
                "/forward",
                r#"{"targets":["19:demo-release@thread.v2"]}"#,
                "503",
            ),
            ("POST", "/forward", r#"{"targets":[]}"#, "400"),
            (
                "POST",
                "/forward",
                r#"{"targets":["a","b","c","d","e","f"]}"#,
                "400",
            ),
            (
                "POST",
                "/forward",
                r#"{"targets":["19:not-a-chat@thread.v2"]}"#,
                "400",
            ),
            ("PUT", "/saved", "", "503"),
            ("PUT", "/pin", "", "503"),
            ("POST", "/unread", "", "503"),
        ] {
            let body = crate::web::testing::with_id(body);
            let (got, _) = write(addr, method, &format!("{message}{path}"), &cookie, &body).await;
            assert!(
                got.starts_with(&format!("HTTP/1.1 {status}")),
                "{method} {path}: {got}"
            );
        }
        let others =
            "/api/chats/19%3Ademo-actions%40thread.v2/messages/19%3Ademo-actions%40thread.v2-1";
        let (got, _) = write(addr, "PATCH", others, &cookie, r#"{"text":"mine now"}"#).await;
        assert!(got.starts_with("HTTP/1.1 403"), "{got}");
        let (got, _) = write(
            addr,
            "DELETE",
            "/api/chats/19%3Ademo-actions%40thread.v2/messages/nope",
            &cookie,
            "",
        )
        .await;
        assert!(got.starts_with("HTTP/1.1 404"), "{got}");
    }

    /// A chat whose message `m1` is the user's own and `m2` someone else's.
    async fn live() -> (std::net::SocketAddr, String, Arc<store::Store>, Arc<Fake>) {
        let fake = Arc::new(Fake::default());
        let message = |id: &str, from: &str| -> graph::Message {
            serde_json::from_value(json!({
                "id": id,
                "messageType": "message",
                "createdDateTime": "2026-10-06T08:01:00Z",
                "from": {"user": {"id": from, "displayName": "Someone"}},
                "body": {"contentType": "html", "content": "<p>first</p>"},
            }))
            .unwrap()
        };
        fake.set_chat_messages(vec![message("m1", ME), message("m2", "user-ada")]);
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        store.set_meta("me_user_id", ME).unwrap();
        let (status, _) = write(addr, "POST", &format!("{LIVE}/sync"), &cookie, "").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        (addr, cookie, store, fake)
    }

    fn called(fake: &Fake, start: &str) -> Vec<String> {
        fake.calls()
            .into_iter()
            .filter(|call| call.starts_with(start))
            .collect()
    }

    #[tokio::test]
    async fn the_writes_reach_teams() {
        let (addr, cookie, _store, fake) = live().await;
        let at = |path: &str| format!("{LIVE}/messages/m1{path}");
        for (method, path, body) in [
            ("PATCH", "", r#"{"text":"**second**","id":"e1"}"#),
            ("DELETE", "", ""),
            ("POST", "/restore", ""),
            ("PUT", "/saved", ""),
            ("PUT", "/pin", ""),
        ] {
            let (got, text) = write(addr, method, &at(path), &cookie, body).await;
            assert!(
                got.starts_with("HTTP/1.1 20"),
                "{method} {path}: {got} {text}"
            );
        }
        let edit = called(&fake, "edit");
        assert_eq!(edit, ["edit m1 <b>second</b>"]);
        assert_eq!(called(&fake, "soft_delete").len(), 1);
        assert_eq!(called(&fake, "undo_soft_delete").len(), 1);
        assert_eq!(called(&fake, "save ").len(), 1);
        assert_eq!(called(&fake, "pin ").len(), 1);
        let (got, _) = write(
            addr,
            "POST",
            &format!("{LIVE}/messages/m2/unread"),
            &cookie,
            "",
        )
        .await;
        assert!(got.starts_with("HTTP/1.1 204"), "{got}");
        assert_eq!(called(&fake, "read bookmark").len(), 1);
    }

    #[tokio::test]
    async fn a_reply_names_the_people_it_mentions_or_is_refused() {
        let (addr, cookie, _store, fake) = live().await;
        let path = format!("{LIVE}/messages/m2/reply");
        let body = |text: &str| {
            crate::web::testing::with_id(&format!(
                r#"{{"text":"{text}","mentions":[{{"kind":"user","id":"user-ada","text":"Ada"}}]}}"#
            ))
        };
        let (got, answer) = write(addr, "POST", &path, &cookie, &body("**@Ada **")).await;
        assert!(got.starts_with("HTTP/1.1 400"), "{got}");
        assert_eq!(answer, r#"{"error":"mentions"}"#);
        assert!(fake.chatsvc_posts.lock().unwrap().is_empty());
        let (got, _) = write(addr, "POST", &path, &cookie, &body("sure @Ada")).await;
        assert!(got.starts_with("HTTP/1.1 201"), "{got}");
        let posts = fake.chatsvc_posts.lock().unwrap();
        assert!(
            posts[0].1.contains("schema.skype.com/Mention"),
            "{}",
            posts[0].1
        );
    }

    #[tokio::test]
    async fn a_forward_goes_once_to_each_target() {
        let (addr, cookie, _store, fake) = live().await;
        let body = format!(r#"{{"targets":["{CHAT}"],"id":"f1"}}"#);
        let path = format!("{LIVE}/messages/m2/forward");
        let (got, text) = write(addr, "POST", &path, &cookie, &body).await;
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap()["sent"],
            json!([CHAT])
        );
        write(addr, "POST", &path, &cookie, &body).await;
        assert_eq!(
            called(&fake, "forward").len(),
            1,
            "a repeated request forwards once"
        );
    }

    #[tokio::test]
    async fn a_stale_saved_list_answers_when_teams_does_not() {
        let fake = Arc::new(Fake::default());
        let engine = crate::web::fake::chat_engine(&fake, SyncConfig::default()).await;
        let state = crate::web::testing::state_on(engine.store().clone());
        let old = Instant::now().checked_sub(SAVED_FRESH * 2).unwrap();
        let key = ("c".to_owned(), "m".to_owned());
        lock(&state.ext::<Saved>().0).read = Some((old, HashSet::from([key])));
        // The fake Teams cannot list saved messages.
        assert_eq!(is_saved(&state, &engine, "c", "m").await, Some(true));
        assert_eq!(is_saved(&state, &engine, "c", "other").await, Some(false));
    }

    /// A phone that drops the request while the first target is under way: every target is still
    /// forwarded to, and only once.
    #[tokio::test]
    async fn a_dropped_forward_still_reaches_every_target_once() {
        let (addr, cookie, store, fake) = live().await;
        let other = "19:other@thread.v2";
        store
            .upsert_chats(&[store::ChatRecord {
                id: other.into(),
                kind: "group".into(),
                ..store::ChatRecord::default()
            }])
            .unwrap();
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.chat_page_gate.lock().unwrap() = Some(gate.clone());
        let body = format!(r#"{{"targets":["{CHAT}","{other}"],"id":"f2"}}"#);
        let path = format!("{LIVE}/messages/m2/forward");
        let phone = tokio::spawn(async move { write(addr, "POST", &path, &cookie, &body).await });
        let wait = Duration::from_millis(20);
        // The first target's refresh waits at the gate.
        while fake.chat_page_gate.lock().unwrap().is_some() {
            tokio::time::sleep(wait).await;
        }
        phone.abort();
        assert!(phone.await.is_err());
        tokio::time::sleep(wait * 5).await;
        gate.notify_one();
        for _ in 0..100 {
            if called(&fake, "forward").len() == 2 {
                break;
            }
            tokio::time::sleep(wait).await;
        }
        tokio::time::sleep(wait * 5).await;
        let forwards = called(&fake, "forward");
        assert_eq!(forwards.len(), 2, "{forwards:?}");
        assert!(forwards[1].contains(other), "{forwards:?}");
    }

    #[tokio::test]
    async fn typing_goes_to_teams_at_most_every_five_seconds() {
        let (addr, cookie, _store, fake) = live().await;
        for _ in 0..3 {
            let (got, _) = write(addr, "POST", &format!("{LIVE}/typing"), &cookie, "").await;
            assert!(got.starts_with("HTTP/1.1 204"), "{got}");
        }
        assert_eq!(called(&fake, "typing").len(), 1);
    }

    #[tokio::test]
    async fn others_typing_shows_until_their_message_arrives() {
        let state = crate::web::testing::state_on(Arc::new(demo_store()));
        let mut news = state.changes.subscribe();
        let typing = |user: &str, active| {
            RealtimeEvent::Typing(TypingEvent {
                conversation_id: "19:demo-release@thread.v2".into(),
                user_id: format!("8:orgid:{user}"),
                display_name: "Mara Lindqvist".into(),
                active,
                received_at: Utc::now(),
            })
        };
        use super::super::Feature as _;
        Feature.realtime(&state, &typing("demo-me", true));
        Feature.realtime(&state, &typing("demo-mara", true));
        let told = news.try_recv().unwrap();
        assert!(
            matches!(told, Change::Event { kind: "typing", ref data } if data["active"] == true)
        );
        assert!(news.try_recv().is_err(), "the own typing is not shown");
        let shown =
            |state: &WebState| lock(&state.ext::<Typists>().0)["19:demo-release@thread.v2"].len();
        assert_eq!(shown(&state), 1);
        // Mara's message in the demo chat.
        Feature.arrived(
            &state,
            "19:demo-release@thread.v2",
            "19:demo-release@thread.v2-1",
            true,
        );
        assert_eq!(shown(&state), 0);
        assert!(
            matches!(news.try_recv().unwrap(), Change::Event { ref data, .. } if data["active"] == false)
        );
    }
}
