//! The Activity feed, unread badges and web push.
//!
//! Showing the feed, a badge or a notification marks nothing as read. Push is the one way message
//! text leaves this server: `push.rs` says to whom, `rules.rs` what for.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

mod feed;
mod push;
mod rules;

pub use rules::Kind;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chatsvc::{RealtimeEvent, StatusKind};
use chrono::Utc;
use ring::digest::{SHA256, digest};
use rusqlite::{OptionalExtension, Row, params};
use serde::Deserialize;
use serde_json::{Value, json};
use store::Sidebar;
use teams_core::{
    ActivitySnapshot, BoxFuture, CoreEvent, DesktopNotifications, Result, stored_activity_feed,
};
use tokio::sync::Semaphore;
use tokio::time::Instant;

use self::push::{Outcome, Post, Target};
use super::for_engines;
use crate::web::api::{
    changed, error, failed, json, not_found, refused, sent_answer, write_failed,
};
use crate::web::spans::segment;
use crate::web::teams::{self, Failure, MAX_SEND_ID_BYTES, Read, Sent, lock, send_once};
use crate::web::{Change, WebState};

/// The faces of the newest rows are fetched with the feed.
const FACES_OF: usize = 100;
/// The account's notification settings change rarely, and nothing tells of it.
const SETTINGS_EVERY: Duration = Duration::from_secs(60 * 60);
/// Time for the chat list to tell what is muted or read by now, on another device or in an open page.
const SETTLE: Duration = Duration::from_secs(3);
/// More of it for the first message of a new chat, until the chat list has that chat.
const SETTLE_NEW_CHAT: [Duration; 2] = [Duration::from_secs(7), Duration::from_secs(20)];
/// Without an answer in this time, a message notifies as if the user were free.
const STATUS_WAIT: Duration = Duration::from_secs(5);
/// How long the chat list read after a new connection may take.
const LIST_WAIT: Duration = Duration::from_secs(60);
/// How long a catch-up may take, after the chat list read.
const CATCH_UP_TIME: Duration = Duration::from_secs(60);
/// The user's status is asked once for messages that come together.
const STATUS_FRESH: Duration = Duration::from_secs(30);
/// A push without a clear answer is tried again after each of these.
const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];
/// Messages on their way to one device. More are dropped: it does not answer, or a chat runs over.
const MAX_UNDER_WAY: usize = 16;
/// More than arrive in a chat in the two minutes a message is news.
const CATCH_UP_MESSAGES: usize = 20;
/// Far longer than a message is news.
const REMEMBER_TOLD_SECONDS: i64 = 60 * 60;
/// Topics are at most this long.
const TOPIC_BYTES: usize = 32;

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/activity", get(activity))
            .route("/api/activity/badge", get(badge))
            .route("/api/activity/read", post(mark_all_read))
            .route("/api/activity/{id}/read", post(mark_read))
            .route("/api/push/key", get(push_key))
            .route("/api/push/subscription", put(subscribe).delete(unsubscribe))
            .route("/api/push/test", post(test_push))
    }

    /// `push_key` names this server to the push services: with another one, every device would have
    /// to subscribe again. `push_told` holds the messages told, so a restart tells none twice.
    fn tables(&self) -> &'static str {
        "CREATE TABLE IF NOT EXISTS push_key (id INTEGER PRIMARY KEY CHECK (id = 1), pkcs8 BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS push_devices (
             id TEXT PRIMARY KEY, endpoint TEXT NOT NULL, p256dh BLOB NOT NULL, auth BLOB NOT NULL,
             preview INTEGER NOT NULL, mentions_only INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS push_told (
             chat TEXT NOT NULL, message TEXT NOT NULL, at INTEGER NOT NULL,
             PRIMARY KEY (chat, message));"
    }

    fn realtime(&self, state: &Arc<WebState>, event: &RealtimeEvent) {
        // What arrived while away comes with no event of its own: sync reads the chat list again.
        // Connected and MessageLoss come together, and share one catch-up.
        if let RealtimeEvent::Status(status) = event
            && matches!(status.kind, StatusKind::Connected | StatusKind::MessageLoss)
            && state.core().is_some()
            && lock(&state.ext::<CatchUp>().0)
                .replace(Instant::now())
                .is_none()
        {
            tokio::spawn(catch_up_when_listed(state.clone()));
        }
        // The chat list reads the feed too, every two minutes and after a new connection.
        if let RealtimeEvent::Message(message) = event
            && message.conversation_id.as_deref() == Some(chatsvc::ACTIVITY_FEED_ID)
            && let Some(teams) = teams(state)
        {
            tokio::spawn(async move { teams.refresh().await });
        }
    }

    fn core_event(&self, state: &Arc<WebState>, event: &CoreEvent) {
        match event {
            CoreEvent::ActivityChanged => {
                tell_page(state);
                if state.core().is_some() {
                    tokio::spawn(notify_activity(state.clone()));
                }
            }
            // Asked by anyone: the user changed it, say.
            CoreEvent::PresenceStatusChanged(status) => {
                state.ext::<Status>().told(is_busy(status));
            }
            _ => {}
        }
    }

    fn start(&self, state: &Arc<WebState>) {
        // The rules read the account's own notification settings; without them Teams' defaults count.
        if let Some(teams) = teams(state) {
            tokio::spawn(async move {
                loop {
                    if let Err(problem) = teams.refresh_settings().await {
                        log::warn!(
                            "notification settings not read: {}",
                            crate::loggable(&problem)
                        );
                    }
                    tokio::time::sleep(SETTINGS_EVERY).await;
                }
            });
        }
    }

    fn arrived(&self, state: &Arc<WebState>, chat: &str, message_id: &str, is_new: bool) {
        if !is_new {
            return;
        }
        let (state, chat, message_id) = (state.clone(), chat.to_owned(), message_id.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(SETTLE).await;
            for wait in SETTLE_NEW_CHAT {
                if listed(&state, &chat) {
                    break;
                }
                tokio::time::sleep(wait).await;
            }
            if let Err(problem) = notify(&state, &chat, &message_id).await {
                log::warn!("no notification: {problem}");
            }
        });
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn refresh(&self) -> BoxFuture<'_, ()>;
    fn refresh_settings(&self) -> BoxFuture<'_, Result<()>>;
    fn mark_read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>>;
    fn mark_all_read(&self) -> BoxFuture<'_, Result<()>>;
    /// The chat's own setting, apart from muting it.
    fn chat_setting(&self, chat: &str) -> DesktopNotifications;
    /// Whether the user's status in Teams is "Do not disturb".
    fn do_not_disturb(&self) -> BoxFuture<'_, Result<bool>>;
}

for_engines!(impl Calls {
    fn refresh(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.refresh_activity())
    }
    fn refresh_settings(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { self.refresh_chat_settings().await.map(|_| ()) })
    }
    fn mark_read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.mark_activity_read(id))
    }
    fn mark_all_read(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.mark_all_activity_read())
    }
    fn chat_setting(&self, chat: &str) -> DesktopNotifications {
        self.chat_desktop_notifications(chat)
    }
    fn do_not_disturb(&self) -> BoxFuture<'_, Result<bool>> {
        Box::pin(async move { Ok(is_busy(&self.refresh_own_status().await?)) })
    }
});

fn is_busy(status: &chatsvc::PresenceStatus) -> bool {
    status.availability.eq_ignore_ascii_case("DoNotDisturb")
}

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

fn tell_page(state: &WebState) {
    changed(
        state,
        Change::Event {
            kind: "activity",
            data: Value::Null,
        },
    );
}

/// The feed Teams gave last. The one of `--demo` is made once, so its times stand still.
fn snapshot(state: &WebState) -> ActivitySnapshot {
    #[derive(Default)]
    struct Demo(OnceLock<ActivitySnapshot>);
    if state.demo {
        return state.ext::<Demo>().0.get_or_init(feed::demo_feed).clone();
    }
    stored_activity_feed(&state.store).unwrap_or_default()
}

/// The page's address of a message. A channel goes through the Activity view, which knows whether
/// there is a view for channels.
fn href(conversation: &str, message: Option<&str>, channel: bool) -> String {
    let view = if channel { "activity/channel" } else { "chat" };
    let message = message
        .filter(|id| !id.is_empty())
        .map(|id| format!("/{}", segment(id)))
        .unwrap_or_default();
    format!("#/{view}/{}{message}", segment(conversation))
}

/// The team and channel names of a channel.
fn channel_of<'a>(sidebar: &'a Sidebar, id: &str) -> Option<(&'a str, &'a str)> {
    sidebar.teams.iter().find_map(|team| {
        let channel = team.channels.iter().find(|channel| channel.id == id)?;
        Some((team.team.name.as_str(), channel.name.as_str()))
    })
}

/// `GET /api/activity`: `{"items"}`, newest first.
async fn activity(State(state): State<Arc<WebState>>) -> Response {
    let sidebar = match state.store.sidebar() {
        Ok(sidebar) => sidebar,
        Err(problem) => return failed(problem),
    };
    let snapshot = snapshot(&state);
    if let Some(core) = state.core() {
        let people: HashSet<&str> = snapshot
            .items
            .iter()
            .take(FACES_OF)
            .filter_map(feed::actor_id)
            .collect();
        let people: Vec<String> = people.into_iter().map(str::to_owned).collect();
        // The engine skips those it has, and tells the page of new ones. The photo loop of `sync`
        // says once when photos cannot be read.
        tokio::spawn(async move { core.fetch_avatars(&people).await });
    }
    json(json!({"items": feed::rows(&snapshot, &sidebar)}))
}

/// Unread activities newer than the last look at them in Teams, and the unread chats that are not
/// muted on top.
fn counts(state: &WebState) -> store::Result<(usize, usize)> {
    let snapshot = snapshot(state);
    let activity = snapshot
        .items
        .iter()
        .filter(|item| snapshot.counts_for_bell(item))
        .count();
    let sidebar = state.store.sidebar()?;
    let chats = sidebar
        .chats
        .iter()
        .filter(|chat| chat.unread && !chat.muted)
        .count();
    Ok((activity, activity + chats))
}

/// `GET /api/activity/badge`: `activity` for the rail, `total` for the icon on the home screen.
async fn badge(State(state): State<Arc<WebState>>) -> Response {
    match counts(&state) {
        Ok((activity, total)) => json(json!({"activity": activity, "total": total})),
        Err(problem) => failed(problem),
    }
}

/// `POST /api/activity/{id}/read`. Doing it twice changes nothing.
async fn mark_read(State(state): State<Arc<WebState>>, Path(id): Path<String>) -> Response {
    if !snapshot(&state)
        .items
        .iter()
        .any(|item| item.message_id == id)
    {
        return not_found();
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.mark_read(&id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(problem) => write_failed("mark activity read", &problem),
    }
}

#[derive(Deserialize)]
struct Named {
    id: String,
}

/// The `id` of a write's body.
fn named(body: &[u8]) -> Option<String> {
    let Named { id } = serde_json::from_slice(body).ok()?;
    (!id.is_empty() && id.len() <= MAX_SEND_ID_BYTES).then_some(id)
}

/// `POST /api/activity/read` `{"id"}`: all of them. Named, as it means everything until now: a
/// browser that repeats the request must not mark what came since.
async fn mark_all_read(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Some(id) = named(&body) else {
        return error(StatusCode::BAD_REQUEST, "id");
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = async move { Sent::from(teams.mark_all_read().await.map(|()| String::new())) };
    sent_answer(send_once(&state, "", Some(id), work).await)
}

/// A browser that takes notifications, with what its user chose there.
#[derive(Clone, PartialEq, Eq)]
struct Device {
    id: String,
    target: Target,
    preview: bool,
    mentions_only: bool,
}

const DEVICE_COLUMNS: &str = "id, endpoint, p256dh, auth, preview, mentions_only";

impl Device {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Device> {
        Ok(Device {
            id: row.get(0)?,
            target: Target {
                endpoint: row.get(1)?,
                p256dh: row.get(2)?,
                auth: row.get(3)?,
            },
            preview: row.get(4)?,
            mentions_only: row.get(5)?,
        })
    }
}

/// Names a device without its endpoint, which is a secret: whoever has it can reach the device.
fn device_id(endpoint: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest(&SHA256, endpoint.as_bytes()))
}

fn devices(state: &WebState) -> rusqlite::Result<Vec<Device>> {
    state
        .db()
        .prepare(&format!("SELECT {DEVICE_COLUMNS} FROM push_devices"))?
        .query_map([], Device::from_row)?
        .collect()
}

fn device(state: &WebState, id: &str) -> rusqlite::Result<Option<Device>> {
    state
        .db()
        .query_row(
            &format!("SELECT {DEVICE_COLUMNS} FROM push_devices WHERE id = ?1"),
            [id],
            Device::from_row,
        )
        .optional()
}

fn forget(state: &WebState, id: &str) -> rusqlite::Result<usize> {
    state
        .db()
        .execute("DELETE FROM push_devices WHERE id = ?1", [id])
}

/// The key that names this server to the push services, made on first use.
fn server_key(state: &WebState) -> store::Result<Vec<u8>> {
    let read = "SELECT pkcs8 FROM push_key WHERE id = 1";
    let db = state.db();
    if let Some(key) = db.query_row(read, [], |row| row.get(0)).optional()? {
        return Ok(key);
    }
    let key = push::new_key().map_err(|_| std::io::Error::other("no push key could be made"))?;
    db.execute(
        "INSERT OR IGNORE INTO push_key (id, pkcs8) VALUES (1, ?1)",
        [key],
    )?;
    Ok(db.query_row(read, [], |row| row.get(0))?)
}

fn shows_preview(state: &WebState) -> bool {
    teams_core::stored_chat_settings(&state.store)
        .settings()
        .notifications
        .show_preview
}

/// `GET /api/push/key`: `{"key", "preview", "devices"}`, what the page needs to subscribe and to
/// tell whether it has. `preview` is the account's own setting, for a device that is new.
async fn push_key(State(state): State<Arc<WebState>>) -> Response {
    let key = match server_key(&state) {
        Ok(key) => push::public_key(&key),
        Err(problem) => return failed(problem),
    };
    let (Ok(key), Ok(devices)) = (key, devices(&state)) else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "store");
    };
    let devices: Vec<Value> = devices
        .iter()
        .map(|device| {
            json!({
                "id": device.id,
                "preview": device.preview,
                "mentions_only": device.mentions_only,
            })
        })
        .collect();
    json(json!({"key": key, "preview": shows_preview(&state), "devices": devices}))
}

#[derive(Deserialize)]
struct Subscription {
    endpoint: String,
    keys: Keys,
    preview: bool,
    mentions_only: bool,
}

#[derive(Deserialize)]
struct Keys {
    p256dh: String,
    auth: String,
}

/// `PUT /api/push/subscription`: this device takes notifications, with these choices. Answers its
/// `{"id"}`; the same device again replaces its choices.
async fn subscribe(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(wanted) = serde_json::from_slice::<Subscription>(&body) else {
        return error(StatusCode::BAD_REQUEST, "subscription");
    };
    let Keys { p256dh, auth } = &wanted.keys;
    let Some(target) = Target::new(&wanted.endpoint, p256dh, auth) else {
        return error(StatusCode::BAD_REQUEST, "subscription");
    };
    let id = device_id(&target.endpoint);
    let kept = state.db().execute(
        &format!(
            "INSERT OR REPLACE INTO push_devices ({DEVICE_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
        ),
        params![
            id,
            target.endpoint,
            target.p256dh,
            target.auth,
            wanted.preview,
            wanted.mentions_only
        ],
    );
    match kept {
        Ok(_) => json(json!({ "id": id })),
        Err(problem) => failed(problem.into()),
    }
}

/// `DELETE /api/push/subscription` `{"id"}`
async fn unsubscribe(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Some(id) = named(&body) else {
        return error(StatusCode::BAD_REQUEST, "id");
    };
    match forget(&state, &id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(problem) => failed(problem.into()),
    }
}

/// `POST /api/push/test` `{"id"}`: a notification with no message in it, to that device. Tried
/// once, as the user is there to try again. `{"sent": false}` in demo mode, which sends nothing.
async fn test_push(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Some(id) = named(&body) else {
        return error(StatusCode::BAD_REQUEST, "id");
    };
    match device(&state, &id) {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem.into()),
    }
    if state.demo {
        return json(json!({"sent": false}));
    }
    let badge = counts(&state).map_or(0, |(_, total)| total);
    let message = Message {
        tag: "test".to_owned(),
        payload: |_| {
            json!({
                "title": "Rusty Teams",
                "body": "Notifications work on this device.",
                "tag": "test",
                "href": "#/",
                "badge": badge,
            })
        },
    };
    match attempt(&state, &id, &message).await {
        Outcome::Sent => json(json!({"sent": true})),
        Outcome::Gone => not_found(),
        Outcome::Refused => error(StatusCode::BAD_GATEWAY, "not sent"),
        Outcome::Unclear => error(StatusCode::GATEWAY_TIMEOUT, "maybe sent"),
    }
}

/// How a push is posted: over the network, unless a test set something else first.
#[derive(Default)]
struct Sender(OnceLock<Post>);

/// The messages on their way, by device.
#[derive(Default)]
struct UnderWay(Mutex<HashMap<String, Arc<Semaphore>>>);

/// One notification for any device: `tag` names it, and a device shows one tag once.
struct Message<P: Fn(&Device) -> Value> {
    tag: String,
    payload: P,
}

/// One try. The device is read each time: turned off meanwhile, it gets nothing.
async fn attempt<P: Fn(&Device) -> Value>(
    state: &WebState,
    id: &str,
    message: &Message<P>,
) -> Outcome {
    let (Ok(Some(device)), Ok(key)) = (device(state, id), server_key(state)) else {
        return Outcome::Gone;
    };
    let post = state
        .ext::<Sender>()
        .0
        .get_or_init(push::over_https)
        .clone();
    // Not the tag itself, which holds the chat: the push service can read it.
    let topic = device_id(&format!("{}\n{}", device.target.endpoint, message.tag));
    let payload = (message.payload)(&device).to_string();
    let outcome = push::send(
        &post,
        &key,
        &device.target,
        payload.as_bytes(),
        &topic[..TOPIC_BYTES],
    )
    .await;
    if outcome == Outcome::Gone {
        log::info!("a device took back its notifications");
        if let Err(problem) = forget(state, id) {
            log::warn!("push device not removed: {problem}");
        }
    }
    outcome
}

/// The chat list has this chat or channel, and so knows its name and whether it is muted.
fn listed(state: &WebState, id: &str) -> bool {
    matches!(state.store.chat(id), Ok(Some(_))) || matches!(state.store.channel(id), Ok(Some(_)))
}

/// Since when a catch-up waits for the chat list: the newest new connection. `None` when none waits.
#[derive(Default)]
struct CatchUp(Mutex<Option<Instant>>);

/// One at a time. It waits for a read of the chat list that started after the new connection, then
/// catches up, both for a bounded time. A new connection meanwhile gets a round of its own after it.
async fn catch_up_when_listed(state: Arc<WebState>) {
    let Some(asked) = *lock(&state.ext::<CatchUp>().0) else {
        return;
    };
    let mut round = Round {
        state: state.clone(),
        covers: asked,
    };
    let mut listed = state.ext::<crate::sync::SidebarRead>().subscribe();
    let after = |read: &Option<Instant>| read.is_some_and(|at| at >= asked);
    let read = tokio::time::timeout_at(asked + LIST_WAIT, listed.wait_for(after)).await;
    // The start of the read that answered, and not the value itself: it would hold up sync.
    let read = read.ok().and_then(|read| read.ok().and_then(|read| *read));
    if let Some(at) = read {
        round.covers = at;
        if tokio::time::timeout(CATCH_UP_TIME, catch_up(&state))
            .await
            .is_err()
        {
            log::warn!("catch-up of notifications took too long");
        }
    }
}

/// A round of `catch_up_when_listed`, which hands on when it ends, also by a panic: `covers` the new
/// connections until then.
struct Round {
    state: Arc<WebState>,
    covers: Instant,
}

impl Drop for Round {
    fn drop(&mut self) {
        let catch_up = self.state.ext::<CatchUp>();
        let mut pending = lock(&catch_up.0);
        if pending.is_some_and(|since| since > self.covers)
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            drop(pending);
            runtime.spawn(catch_up_when_listed(self.state.clone()));
        } else {
            *pending = None;
        }
    }
}

/// Notifies of the messages that arrived while live updates were away: the newest of each unread
/// chat whose last message is new enough. `notify` drops the old ones and those told already.
async fn catch_up(state: &Arc<WebState>) {
    let Some(core) = state.core() else {
        return;
    };
    let since = Utc::now() - rules::FRESH;
    let chats = match state.store.sidebar() {
        Ok(sidebar) => sidebar.chats,
        Err(problem) => return log::warn!("no catch-up of notifications: {problem}"),
    };
    let missed = chats.into_iter().filter(|chat| {
        chat.unread && !chat.muted && chat.last_message_at.is_some_and(|at| at > since)
    });
    for chat in missed {
        if teams::read(state, &core, Read::Newer(chat.id.clone()))
            .await
            .is_err()
        {
            continue;
        }
        let Ok(messages) = state.store.messages(&chat.id, None, CATCH_UP_MESSAGES) else {
            continue;
        };
        for message in messages.iter().filter(|message| message.created_at > since) {
            if let Err(problem) = notify(state, &chat.id, &message.message_id).await {
                log::warn!("no notification: {problem}");
            }
        }
    }
}

/// The user's "Do not disturb" as last heard, and the one ask under way.
#[derive(Default)]
struct Status {
    kept: Mutex<Heard>,
    asking: tokio::sync::Mutex<()>,
}

#[derive(Clone, Copy, Default)]
struct Heard {
    at: Option<Instant>,
    /// `None` when it could not be asked.
    busy: Option<bool>,
    /// Changes the engine told of: they are newer than an answer asked for before them.
    told: u64,
}

impl Status {
    fn told(&self, busy: bool) {
        let mut heard = lock(&self.kept);
        *heard = Heard {
            at: Some(Instant::now()),
            busy: Some(busy),
            told: heard.told + 1,
        };
    }
}

/// Whether the user is on "Do not disturb", `None` when unknown. Asked at most every
/// `STATUS_FRESH`, also when it fails, and once for messages that come together.
async fn do_not_disturb(state: &WebState, teams: &dyn Calls) -> Option<bool> {
    let status = state.ext::<Status>();
    let fresh = || {
        let heard = *lock(&status.kept);
        heard
            .at
            .filter(|at| at.elapsed() < STATUS_FRESH)
            .map(|_| heard.busy)
    };
    if let Some(busy) = fresh() {
        return busy;
    }
    let _asking = status.asking.lock().await;
    if let Some(busy) = fresh() {
        return busy;
    }
    let told = lock(&status.kept).told;
    let answer = tokio::time::timeout(STATUS_WAIT, teams.do_not_disturb())
        .await
        .ok()
        .and_then(Result::ok);
    let mut heard = lock(&status.kept);
    if heard.told == told {
        // A failed ask does not undo a "Do not disturb" heard before.
        let busy = answer.or(heard.busy.filter(|busy| *busy));
        *heard = Heard {
            at: Some(Instant::now()),
            busy,
            told,
        };
    }
    heard.busy
}

/// Tells the open pages and every device that wants it of a message that just arrived, once.
async fn notify(state: &Arc<WebState>, chat: &str, message_id: &str) -> store::Result<()> {
    let found = state
        .store
        .messages_by_id(chat, &[message_id.to_owned()])?
        .remove(message_id);
    let Some(record) = found else {
        return Ok(());
    };
    let account = teams_core::stored_chat_settings(&state.store)
        .settings()
        .notifications;
    let own = teams(state)
        .map(|teams| teams.chat_setting(chat))
        .unwrap_or_default();
    match rules::news(&state.store, &record, &account, own, Utc::now())? {
        Some(news) => tell(state, Some(chat), message_id, news).await,
        None => Ok(()),
    }
}

/// Notifies of the unread activities that just came and say something of their own: reactions,
/// calls, apps, teams. Each once.
async fn notify_activity(state: Arc<WebState>) {
    let snapshot = snapshot(&state);
    let sidebar = match state.store.sidebar() {
        Ok(sidebar) => sidebar,
        Err(problem) => return log::warn!("no activity notifications: {problem}"),
    };
    let account = teams_core::stored_chat_settings(&state.store)
        .settings()
        .notifications;
    let now = Utc::now();
    for item in snapshot.items.iter().filter(|item| !snapshot.is_read(item)) {
        let Some(news) = feed::news(item, &sidebar, &account, now) else {
            continue;
        };
        if let Err(problem) = tell(&state, None, &item.message_id, news).await {
            log::warn!("no notification: {problem}");
        }
    }
}

/// Tells of `news` once: the open pages, so they play its sound, then the devices. `chat` is `None`
/// for an activity, which `id` names. "Do not disturb" lets only urgent messages through.
async fn tell(
    state: &Arc<WebState>,
    chat: Option<&str>,
    id: &str,
    news: rules::News,
) -> store::Result<()> {
    let place = chat.unwrap_or("activity");
    let mut hidden = false;
    if let Some(teams) = teams(state).filter(|_| !news.urgent) {
        match do_not_disturb(state, &*teams).await {
            // Noted as told: the feed is read again, and must not tell it once "Do not disturb" ends.
            Some(true) => return first_time(state, place, id).map(|_| ()).map_err(Into::into),
            Some(false) => {}
            // Unknown: told, but not what it says.
            None => hidden = true,
        }
    }
    if !first_time(state, place, id)? {
        return Ok(());
    }
    let tag = format!("{place}/{id}");
    super::notify_sounds::told(
        state,
        super::notify_sounds::Told {
            id: tag.clone(),
            kind: news.kind,
            chat: chat.map(str::to_owned),
            title: news.title.clone(),
            body: news.body(shows_preview(state) && !hidden).to_owned(),
            href: news.href.clone(),
        },
    );
    let devices = devices(state)?;
    if devices.is_empty() {
        return Ok(());
    }
    // The chat list may not count this message yet.
    let badge = counts(state)?.1.max(1);
    let to_me = news.to_me;
    let message = Arc::new(Message {
        tag: tag.clone(),
        payload: move |device: &Device| {
            json!({
                "title": news.title,
                "body": news.body(device.preview && !hidden),
                "tag": tag,
                "href": news.href,
                "badge": badge,
                "kind": news.kind.key(),
            })
        },
    });
    for device in devices {
        if !device.mentions_only || to_me {
            deliver(state, device.id, message.clone());
        }
    }
    Ok(())
}

/// Notes that the devices hear of this message. False when they did before: Teams tells of some
/// messages twice, and again after a new connection.
fn first_time(state: &WebState, chat: &str, message_id: &str) -> rusqlite::Result<bool> {
    let now = Utc::now().timestamp();
    let db = state.db();
    db.execute(
        "DELETE FROM push_told WHERE at < ?1",
        [now - REMEMBER_TOLD_SECONDS],
    )?;
    let added = db.execute(
        "INSERT OR IGNORE INTO push_told (chat, message, at) VALUES (?1, ?2, ?3)",
        params![chat, message_id, now],
    )?;
    Ok(added == 1)
}

/// Sends in its own task, so a slow push service holds up neither sync nor the other devices.
fn deliver<P>(state: &Arc<WebState>, id: String, message: Arc<Message<P>>)
where
    P: Fn(&Device) -> Value + Send + Sync + 'static,
{
    let slots = lock(&state.ext::<UnderWay>().0)
        .entry(id.clone())
        .or_insert_with(|| Arc::new(Semaphore::new(MAX_UNDER_WAY)))
        .clone();
    let Ok(slot) = slots.try_acquire_owned() else {
        log::warn!("a device has too many notifications waiting: one dropped");
        return;
    };
    let state = state.clone();
    tokio::spawn(async move {
        let _slot = slot;
        let mut outcome = attempt(&state, &id, &*message).await;
        for wait in RETRY_AFTER {
            if outcome != Outcome::Unclear {
                break;
            }
            tokio::time::sleep(wait).await;
            outcome = attempt(&state, &id, &*message).await;
        }
        if !matches!(outcome, Outcome::Sent | Outcome::Gone) {
            log::warn!("a notification was not delivered: {outcome:?}");
        }
    });
}

#[cfg(test)]
mod tests {
    use store::{MessageImportance, MessageRecord};
    use teams_core::{ActivityItem, SyncConfig};
    use tokio::time::Instant;

    use super::push::tests::Browser;
    use super::rules::tests::{ME, message, store};
    use super::*;
    use crate::web::fake::{CHAT, Fake, chat_engine};
    use crate::web::testing::{get_json, serve, start_demo, start_live, state_on, write};

    const PHONE: &str = "https://web.push.apple.com/phone";
    const LAPTOP: &str = "https://updates.push.services.mozilla.com/laptop";

    fn subscription(target: &Target, preview: bool, mentions_only: bool) -> String {
        json!({
            "endpoint": target.endpoint,
            "keys": {
                "p256dh": URL_SAFE_NO_PAD.encode(&target.p256dh),
                "auth": URL_SAFE_NO_PAD.encode(&target.auth),
            },
            "preview": preview,
            "mentions_only": mentions_only,
        })
        .to_string()
    }

    fn add(state: &WebState, target: &Target, preview: bool, mentions_only: bool) -> String {
        let id = device_id(&target.endpoint);
        state
            .db()
            .execute(
                "INSERT INTO push_devices VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    target.endpoint,
                    target.p256dh,
                    target.auth,
                    preview,
                    mentions_only
                ],
            )
            .unwrap();
        id
    }

    /// What was posted: when, where to, and the sealed body.
    type Posted = Arc<Mutex<Vec<(Instant, String, Vec<u8>)>>>;

    /// Answers posts with `answer(url)`, a status or none, in place of the network.
    fn outbox(
        state: &WebState,
        answer: impl Fn(&str) -> BoxFuture<'static, Option<u16>> + Send + Sync + 'static,
    ) -> Posted {
        let posted = Posted::default();
        let kept = posted.clone();
        let post: Post = Arc::new(move |request| {
            let answer = answer(&request.url);
            lock(&kept).push((Instant::now(), request.url, request.body));
            answer
        });
        assert!(state.ext::<Sender>().0.set(post).is_ok());
        posted
    }

    fn always(
        status: Option<u16>,
    ) -> impl Fn(&str) -> BoxFuture<'static, Option<u16>> + Send + Sync + 'static {
        move |_| Box::pin(async move { status })
    }

    fn arrive(state: &Arc<WebState>, record: MessageRecord) {
        let (chat, id) = (record.conversation_id.clone(), record.message_id.clone());
        state.store.upsert_messages(&[record]).unwrap();
        super::super::Feature::arrived(&Feature, state, &chat, &id, true);
    }

    /// Longer than every try takes; the clock of these tests jumps.
    async fn all_done() {
        tokio::time::sleep(Duration::from_secs(120)).await;
    }

    #[tokio::test]
    async fn the_demo_shows_a_feed_and_sends_nothing() {
        let (addr, cookie) = start_demo().await;
        let feed = get_json(addr, "/api/activity", &cookie).await;
        let items = feed["items"].as_array().unwrap();
        assert_eq!(items.len(), 6);
        assert_eq!(items[0]["headline"], "Mara Lindqvist mentioned you");
        assert_eq!(items[0]["location"], "Atlas core team");
        assert_eq!(
            items[0]["href"],
            "#/chat/19%3Ademo-atlas%40thread.v2/19%3Ademo-atlas%40thread.v2-3"
        );
        assert_eq!(get_json(addr, "/api/activity", &cookie).await, feed);
        let badge = get_json(addr, "/api/activity/badge", &cookie).await;
        assert_eq!(badge["activity"], 3);
        assert!(badge["total"].as_u64() > badge["activity"].as_u64());
        for path in ["/api/activity/demo-activity-1/read", "/api/activity/read"] {
            let (status, body) = write(addr, "POST", path, &cookie, r#"{"id":"a"}"#).await;
            assert!(status.contains("503"), "{path}: {status}");
            assert!(body.contains("teams not signed in"), "{body}");
        }
        let target = Browser::new(PHONE).target;
        let body = subscription(&target, true, false);
        write(addr, "PUT", "/api/push/subscription", &cookie, &body).await;
        let id = json!({"id": device_id(PHONE)}).to_string();
        let (status, body) = write(addr, "POST", "/api/push/test", &cookie, &id).await;
        assert!(status.contains("200"), "{status}");
        assert_eq!(body, r#"{"sent":false}"#);
    }

    #[tokio::test]
    async fn a_device_is_added_changed_and_removed() {
        let (addr, cookie) = serve(state_on(Arc::new(store()))).await;
        let put =
            async |body: &str| write(addr, "PUT", "/api/push/subscription", &cookie, body).await;
        let before = get_json(addr, "/api/push/key", &cookie).await;
        assert_eq!(before["key"].as_str().unwrap().len(), 87);
        assert_eq!(before["preview"], true);
        assert_eq!(before["devices"], json!([]));
        let target = Browser::new(PHONE).target;
        let id = device_id(PHONE);
        let (status, body) = put(&subscription(&target, true, false)).await;
        assert!(status.contains("200"), "{status}");
        assert_eq!(body, json!({ "id": id }).to_string());
        put(&subscription(&target, false, true)).await;
        let after = get_json(addr, "/api/push/key", &cookie).await;
        // The key stays, or every device would have to subscribe again.
        assert_eq!(after["key"], before["key"]);
        assert_eq!(
            after["devices"],
            json!([{"id": id, "preview": false, "mentions_only": true}])
        );
        assert!(!after.to_string().contains("push.apple.com"));
        let elsewhere = Target {
            endpoint: "https://example.com/phone".to_owned(),
            ..target
        };
        for bad in [
            subscription(&elsewhere, true, false),
            "{}".to_owned(),
            "no".to_owned(),
        ] {
            let (status, _) = put(&bad).await;
            assert!(status.contains("400"), "{status}");
        }
        let id = json!({ "id": id }).to_string();
        // Twice, as a browser may repeat it.
        for _ in 0..2 {
            let (status, _) = write(addr, "DELETE", "/api/push/subscription", &cookie, &id).await;
            assert!(status.contains("204"), "{status}");
        }
        let gone = get_json(addr, "/api/push/key", &cookie).await;
        assert_eq!(gone["devices"], json!([]));
        let (status, _) = write(addr, "POST", "/api/push/test", &cookie, &id).await;
        assert!(status.contains("404"), "{status}");
    }

    #[tokio::test]
    async fn the_test_button_says_what_became_of_it() {
        for (answer, status) in [
            (Some(201), "200"),
            (Some(400), "502"),
            (None, "504"),
            (Some(410), "404"),
        ] {
            let state = state_on(Arc::new(store()));
            let phone = Browser::new(PHONE);
            let id = json!({"id": add(&state, &phone.target, true, false)}).to_string();
            let posted = outbox(&state, always(answer));
            let (addr, cookie) = serve(state).await;
            let (got, _) = write(addr, "POST", "/api/push/test", &cookie, &id).await;
            assert!(got.contains(status), "{answer:?}: {got}");
            let posted = lock(&posted);
            assert_eq!(posted.len(), 1);
            let shown: Value = serde_json::from_slice(&phone.open(&posted[0].2)).unwrap();
            assert_eq!(shown["title"], "Rusty Teams");
        }
    }

    #[tokio::test]
    async fn only_a_tap_marks_activity_read_and_a_repeat_marks_once() {
        let fake = Arc::new(Fake::default());
        fake.activity_feed.lock().unwrap().items = vec![ActivityItem {
            message_id: "a1".to_owned(),
            activity_type: "mentionInChat".to_owned(),
            source_thread_id: CHAT.to_owned(),
            timestamp_ms: 1000,
            version_ms: 1000,
            ..ActivityItem::default()
        }];
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let marks = || {
            let calls = fake.calls.lock().unwrap();
            let marks = calls.iter().filter(|call| call.starts_with("activity"));
            marks.cloned().collect::<Vec<_>>()
        };
        let feed = get_json(addr, "/api/activity", &cookie).await;
        assert_eq!(feed["items"][0]["read"], false);
        let badge = get_json(addr, "/api/activity/badge", &cookie).await;
        assert_eq!(badge["activity"], 1);
        assert!(marks().is_empty());
        let post = async |path: &str, body: &str| write(addr, "POST", path, &cookie, body).await.0;
        assert!(post("/api/activity/other/read", "{}").await.contains("404"));
        assert!(marks().is_empty());
        assert!(post("/api/activity/a1/read", "{}").await.contains("204"));
        assert_eq!(marks(), ["activity read a1"]);
        let feed = get_json(addr, "/api/activity", &cookie).await;
        assert_eq!(feed["items"][0]["read"], true);
        assert!(post("/api/activity/read", "{}").await.contains("400"));
        for _ in 0..2 {
            let answer = post("/api/activity/read", r#"{"id":"tap-1"}"#).await;
            assert!(answer.contains("201"), "{answer}");
        }
        assert_eq!(marks(), ["activity read a1", "activity all read"]);
    }

    #[tokio::test]
    async fn a_change_of_the_feed_reaches_the_page() {
        let fake = Arc::new(Fake::default());
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let state = state_on(engine.store().clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        let mut heard = state.changes.subscribe();
        fake.activity_feed.lock().unwrap().items = vec![ActivityItem {
            message_id: "a1".to_owned(),
            ..ActivityItem::default()
        }];
        let event = RealtimeEvent::Message(chatsvc::MessageEvent {
            resource_type: "NewMessage".to_owned(),
            kind: chatsvc::EventKind::NewMessage,
            conversation_id: Some(chatsvc::ACTIVITY_FEED_ID.to_owned()),
            message_id: Some("a1".to_owned()),
            received_at: Utc::now(),
        });
        super::super::Feature::realtime(&Feature, &state, &event);
        while snapshot(&state).items.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        super::super::Feature::core_event(&Feature, &state, &CoreEvent::ActivityChanged);
        let told = Change::Event {
            kind: "activity",
            data: Value::Null,
        };
        assert_eq!(heard.recv().await.unwrap(), told);
    }

    #[tokio::test(start_paused = true)]
    async fn each_device_gets_a_message_once_and_its_own_way() {
        let state = state_on(Arc::new(store()));
        let (phone, laptop) = (Browser::new(PHONE), Browser::new(LAPTOP));
        let mentions = Browser::new("https://fcm.googleapis.com/fcm/send/mentions");
        add(&state, &phone.target, true, false);
        add(&state, &laptop.target, false, false);
        add(&state, &mentions.target, true, true);
        let posted = outbox(&state, always(Some(201)));
        // Told of twice, as after a new connection.
        for _ in 0..2 {
            arrive(&state, message("group", "7", Utc::now()));
        }
        all_done().await;
        arrive(&state, message("group", "7", Utc::now()));
        all_done().await;
        let posted = lock(&posted);
        assert_eq!(posted.len(), 2);
        let to = |url: &str| &posted.iter().find(|(_, to, _)| to == url).unwrap().2;
        let shown = |browser: Browser, url: &str| -> Value {
            serde_json::from_slice(&browser.open(to(url))).unwrap()
        };
        assert_eq!(
            shown(phone, PHONE),
            json!({
                "title": "Planning",
                "body": "Ada: Lunch at noon?",
                "tag": "group/7",
                "href": "#/chat/group/7",
                "badge": 1,
                "kind": "message",
            })
        );
        assert_eq!(shown(laptop, LAPTOP)["body"], "New message");
        // Told, and still unread.
        assert!(
            state
                .store
                .chat("group")
                .unwrap()
                .unwrap()
                .last_read_at
                .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn open_pages_hear_of_a_message_without_any_device() {
        let state = state_on(Arc::new(store()));
        let mut heard = state.changes.subscribe();
        arrive(&state, message("group", "7", Utc::now()));
        all_done().await;
        let told = Change::Event {
            kind: "notify",
            data: json!({"id": "group/7", "kind": "message", "chat": "group"}),
        };
        assert_eq!(heard.recv().await.unwrap(), told);
        assert!(heard.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_reaction_in_the_feed_notifies_once_with_its_kind() {
        let fake = Arc::new(Fake::default());
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let state = state_on(engine.store().clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        let phone = Browser::new(PHONE);
        add(&state, &phone.target, true, false);
        let posted = outbox(&state, always(Some(201)));
        let now = Utc::now().timestamp_millis();
        let item = |id: &str, activity_type: &str, at: i64| ActivityItem {
            message_id: id.to_owned(),
            activity_type: activity_type.to_owned(),
            activity_subtype: "like".to_owned(),
            source_thread_id: CHAT.to_owned(),
            source_user_name: "Ada Example".to_owned(),
            preview: "Ship it".to_owned(),
            count: 1,
            timestamp_ms: at,
            version_ms: at,
            ..ActivityItem::default()
        };
        fake.activity_feed.lock().unwrap().items = vec![
            item("a1", "reactionInChat", now),
            item("a2", "mentionInChat", now),
            item(
                "a3",
                "reactionInChat",
                now - rules::FRESH.num_milliseconds(),
            ),
        ];
        teams(&state).unwrap().refresh().await;
        let mut heard = state.changes.subscribe();
        for _ in 0..2 {
            super::super::Feature::core_event(&Feature, &state, &CoreEvent::ActivityChanged);
            all_done().await;
        }
        let posted = lock(&posted);
        assert_eq!(posted.len(), 1);
        let shown: Value = serde_json::from_slice(&phone.open(&posted[0].2)).unwrap();
        assert_eq!(shown["kind"], "reaction");
        assert_eq!(shown["title"], "Ada Example reacted to your message");
        assert_eq!(shown["tag"], "activity/a1");
        let mut events = Vec::new();
        while let Ok(change) = heard.try_recv() {
            if let Change::Event {
                kind: "notify",
                data,
            } = change
            {
                events.push(data);
            }
        }
        assert_eq!(
            events,
            [json!({"id": "activity/a1", "kind": "reaction", "chat": null})]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_does_not_bring_old_messages_or_changes() {
        let state = state_on(Arc::new(store()));
        add(&state, &Browser::new(PHONE).target, true, false);
        let posted = outbox(&state, always(Some(201)));
        for minutes in 2..40 {
            let at = Utc::now() - chrono::Duration::minutes(minutes);
            arrive(&state, message("group", &minutes.to_string(), at));
        }
        let mine = MessageRecord {
            sender_id: Some(ME.to_owned()),
            ..message("direct", "mine", Utc::now())
        };
        arrive(&state, mine);
        arrive(&state, message("muted", "1", Utc::now()));
        let edited = message("direct", "edited", Utc::now());
        state.store.upsert_messages(&[edited]).unwrap();
        super::super::Feature::arrived(&Feature, &state, "direct", "edited", false);
        super::super::Feature::arrived(&Feature, &state, "direct", "never fetched", true);
        all_done().await;
        assert_eq!(lock(&posted).len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn do_not_disturb_lets_only_urgent_messages_through() {
        let fake = Arc::new(Fake::default());
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let state = state_on(engine.store().clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        add(&state, &Browser::new(PHONE).target, true, false);
        let posted = outbox(&state, always(Some(201)));
        let tell = async |id: &str, availability: &str, importance: MessageImportance| {
            fake.own_status_answer.lock().unwrap().availability = availability.to_owned();
            let record = MessageRecord {
                importance,
                ..message(CHAT, id, Utc::now())
            };
            state.store.upsert_messages(&[record]).unwrap();
            notify(&state, CHAT, id).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            lock(&posted).len()
        };
        let (normal, urgent) = (MessageImportance::Normal, MessageImportance::Urgent);
        assert_eq!(tell("1", "DoNotDisturb", normal).await, 0);
        assert_eq!(tell("2", "DoNotDisturb", urgent).await, 1);
        // The status is asked again only after a while.
        assert_eq!(tell("3", "Busy", normal).await, 1);
        tokio::time::sleep(STATUS_FRESH).await;
        assert_eq!(tell("4", "Busy", normal).await, 2);
        // What "Do not disturb" held back is not told late, when it is read again after it ends.
        assert_eq!(tell("1", "Busy", normal).await, 2);
    }

    /// A signed-in state with an unread chat whose newest message came while away.
    async fn away() -> (Arc<Fake>, Arc<WebState>, Posted) {
        let fake = Arc::new(Fake::default());
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let state = state_on(engine.store().clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        state.store.set_meta("me_user_id", ME).unwrap();
        add(&state, &Browser::new(PHONE).target, true, false);
        let posted = outbox(&state, always(Some(201)));
        let now = (Utc::now() - crate::web::fake::base()).num_minutes();
        fake.set_chat_messages(vec![
            crate::web::fake::message(1, now - 10, "<p>old</p>"),
            crate::web::fake::message(2, now, "<p>new</p>"),
        ]);
        let chat = state.store.chat(CHAT).unwrap().unwrap();
        let unread = store::ChatRecord {
            unread: true,
            last_message_at: Some(Utc::now()),
            ..chat
        };
        state.store.upsert_chats(&[unread]).unwrap();
        (fake, state, posted)
    }

    fn live(state: &Arc<WebState>, kind: StatusKind) {
        let event = RealtimeEvent::Status(chatsvc::StatusEvent {
            kind,
            detail: String::new(),
        });
        super::super::Feature::realtime(&Feature, state, &event);
    }

    /// Sync read the chat list, starting at `at`.
    fn listed_at(state: &WebState, at: Instant) {
        state.ext::<crate::sync::SidebarRead>().read(at);
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_that_came_while_away_notifies_once_after_the_new_connection() {
        let (_fake, state, posted) = away().await;
        // The second time, as after another new connection, it is told already.
        for told in [1, 1] {
            let before = lock(&posted).len();
            live(&state, StatusKind::Connected);
            tokio::time::sleep(LIST_WAIT / 2).await;
            // Nothing before the chat list was read.
            assert_eq!(lock(&posted).len(), before);
            listed_at(&state, Instant::now());
            all_done().await;
            assert_eq!(lock(&posted).len(), told);
        }
        let posted = lock(&posted);
        assert_eq!(posted[0].1, PHONE);
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_read_of_the_chat_list_after_the_new_connection_brings_the_catch_up() {
        let (_fake, state, posted) = away().await;
        let before = Instant::now();
        tokio::time::sleep(Duration::from_secs(1)).await;
        live(&state, StatusKind::Connected);
        // A send or a folder change tells the page of the list, and a read under way ends.
        changed(&state, Change::List);
        listed_at(&state, before);
        tokio::time::sleep(LIST_WAIT / 2).await;
        assert_eq!(lock(&posted).len(), 0);
        listed_at(&state, Instant::now());
        all_done().await;
        assert_eq!(lock(&posted).len(), 1);
        // Without a read in time, nothing is caught up, and the next connection waits again.
        live(&state, StatusKind::Connected);
        all_done().await;
        assert!(lock(&state.ext::<CatchUp>().0).is_none());
        state.db().execute("DELETE FROM push_told", []).unwrap();
        live(&state, StatusKind::Connected);
        listed_at(&state, Instant::now());
        all_done().await;
        assert_eq!(lock(&posted).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_during_a_catch_up_gets_a_round_of_its_own() {
        let (fake, state, _posted) = away().await;
        let reads = || *fake.chat_calls.lock().unwrap();
        let pending = || *lock(&state.ext::<CatchUp>().0);
        let before = reads();
        live(&state, StatusKind::Connected);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let between = Instant::now();
        tokio::time::sleep(Duration::from_secs(1)).await;
        live(&state, StatusKind::MessageLoss);
        // A read that started before the second connection serves only the first.
        listed_at(&state, between);
        tokio::time::sleep(Duration::from_secs(5)).await;
        let once = reads() - before;
        assert!(once > 0 && pending().is_some());
        listed_at(&state, Instant::now());
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(reads() - before, 2 * once);
        assert!(pending().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_catch_up_that_is_cut_off_frees_its_place() {
        let (_fake, state, posted) = away().await;
        *lock(&state.ext::<CatchUp>().0) = Some(Instant::now());
        let round = tokio::spawn(catch_up_when_listed(state.clone()));
        tokio::time::sleep(Duration::from_secs(1)).await;
        round.abort();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(lock(&state.ext::<CatchUp>().0).is_none());
        live(&state, StatusKind::Connected);
        listed_at(&state, Instant::now());
        all_done().await;
        assert_eq!(lock(&posted).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn connections_that_come_together_share_one_catch_up() {
        let (fake, state, posted) = away().await;
        let reads = || *fake.chat_calls.lock().unwrap();
        let mut asked = Vec::new();
        for kinds in [
            &[StatusKind::Connected][..],
            &[
                StatusKind::Connected,
                StatusKind::MessageLoss,
                StatusKind::Connected,
            ],
        ] {
            let before = reads();
            for kind in kinds {
                live(&state, *kind);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            listed_at(&state, Instant::now());
            all_done().await;
            asked.push(reads() - before);
        }
        assert!(asked[0] > 0);
        assert_eq!(asked[0], asked[1]);
        assert_eq!(lock(&posted).len(), 1);
    }

    /// Answers whether the user is on "Do not disturb" after a second, or fails then.
    struct Asked {
        answer: Mutex<Option<bool>>,
        times: Mutex<usize>,
    }

    impl Calls for Asked {
        fn refresh(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn refresh_settings(&self) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn mark_read<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn mark_all_read(&self) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn chat_setting(&self, _: &str) -> DesktopNotifications {
            DesktopNotifications::default()
        }
        fn do_not_disturb(&self) -> BoxFuture<'_, Result<bool>> {
            *lock(&self.times) += 1;
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                lock(&self.answer).ok_or(teams_core::Error::Unsupported("no status"))
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_status_is_asked_once_for_messages_together_and_seldom_when_it_fails() {
        let state = state_on(Arc::new(store()));
        let asked = Asked {
            answer: Mutex::new(None),
            times: Mutex::new(0),
        };
        let ask = || do_not_disturb(&state, &asked);
        assert_eq!(tokio::join!(ask(), ask(), ask()), (None, None, None));
        assert_eq!(*lock(&asked.times), 1);
        // A failed ask is not tried again for every message.
        *lock(&asked.answer) = Some(false);
        assert_eq!(ask().await, None);
        assert_eq!(*lock(&asked.times), 1);
        tokio::time::sleep(STATUS_FRESH).await;
        assert_eq!(ask().await, Some(false));
        assert_eq!(*lock(&asked.times), 2);
        // The user turned it on: heard at once, with no ask.
        let busy = chatsvc::PresenceStatus {
            availability: "DoNotDisturb".to_owned(),
            ..chatsvc::PresenceStatus::default()
        };
        let event = CoreEvent::PresenceStatusChanged(busy);
        super::super::Feature::core_event(&Feature, &state, &event);
        assert_eq!(ask().await, Some(true));
        assert_eq!(*lock(&asked.times), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_ask_keeps_do_not_disturb_and_a_change_beats_a_late_answer() {
        let state = state_on(Arc::new(store()));
        let status = state.ext::<Status>();
        let asked = Asked {
            answer: Mutex::new(None),
            times: Mutex::new(0),
        };
        let ask = || do_not_disturb(&state, &asked);
        // Busy before, and the ask fails: still busy. Free before: unknown, so without the text.
        for (before, after) in [(true, Some(true)), (false, None)] {
            status.told(before);
            tokio::time::sleep(STATUS_FRESH).await;
            assert_eq!(ask().await, after, "{before}");
        }
        assert_eq!(*lock(&asked.times), 2);
        // Turned on while an ask that says free is under way.
        tokio::time::sleep(STATUS_FRESH).await;
        *lock(&asked.answer) = Some(false);
        let change = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            status.told(true);
        };
        assert_eq!(tokio::join!(ask(), change).0, Some(true));
        assert_eq!(ask().await, Some(true));
        assert_eq!(*lock(&asked.times), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unknown_status_notifies_without_the_text() {
        let fake = Arc::new(Fake::default());
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let state = state_on(engine.store().clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        let phone = Browser::new(PHONE);
        add(&state, &phone.target, true, false);
        let posted = outbox(&state, always(Some(201)));
        *lock(&state.ext::<Status>().kept) = Heard {
            at: Some(Instant::now()),
            ..Heard::default()
        };
        state
            .store
            .upsert_messages(&[message(CHAT, "1", Utc::now())])
            .unwrap();
        notify(&state, CHAT, "1").await.unwrap();
        all_done().await;
        let posted = lock(&posted);
        let shown: Value = serde_json::from_slice(&phone.open(&posted[0].2)).unwrap();
        assert_eq!(shown["body"], "New message");
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_message_of_a_new_chat_waits_for_the_chat_list() {
        let state = state_on(Arc::new(store()));
        add(&state, &Browser::new(PHONE).target, true, false);
        let posted = outbox(&state, always(Some(201)));
        arrive(&state, message("new", "1", Utc::now()));
        tokio::time::sleep(SETTLE + Duration::from_secs(1)).await;
        assert_eq!(lock(&posted).len(), 0);
        let chat = super::rules::tests::chat("new", "oneOnOne");
        state.store.upsert_chats(&[chat]).unwrap();
        all_done().await;
        assert_eq!(lock(&posted).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unclear_push_is_tried_three_times_in_all() {
        for (answer, tries) in [(None, 3), (Some(503), 3), (Some(400), 1), (Some(201), 1)] {
            let state = state_on(Arc::new(store()));
            add(&state, &Browser::new(PHONE).target, true, false);
            let posted = outbox(&state, always(answer));
            arrive(&state, message("group", "7", Utc::now()));
            all_done().await;
            assert_eq!(lock(&posted).len(), tries, "{answer:?}");
            assert_eq!(devices(&state).unwrap().len(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_is_gone_or_turned_off_gets_no_more() {
        let state = state_on(Arc::new(store()));
        add(&state, &Browser::new(PHONE).target, true, false);
        let posted = outbox(&state, always(Some(410)));
        for id in ["1", "2"] {
            arrive(&state, message("group", id, Utc::now()));
            all_done().await;
        }
        assert_eq!(lock(&posted).len(), 1);
        assert!(devices(&state).unwrap().is_empty());

        // Turned off between two tries.
        let state = state_on(Arc::new(store()));
        let id = add(&state, &Browser::new(PHONE).target, true, false);
        let posted = outbox(&state, always(None));
        arrive(&state, message("group", "1", Utc::now()));
        tokio::time::sleep(SETTLE + Duration::from_secs(1)).await;
        forget(&state, &id).unwrap();
        all_done().await;
        assert_eq!(lock(&posted).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_push_service_holds_up_no_other_device() {
        let state = state_on(Arc::new(store()));
        add(&state, &Browser::new(PHONE).target, true, false);
        add(&state, &Browser::new(LAPTOP).target, true, false);
        let posted = outbox(&state, |url| {
            let slow = url == PHONE;
            Box::pin(async move {
                if slow {
                    std::future::pending::<()>().await;
                }
                Some(201)
            })
        });
        let count = MAX_UNDER_WAY + 5;
        let mut last = Instant::now();
        for id in 0..count {
            tokio::time::sleep(Duration::from_secs(1)).await;
            last = Instant::now();
            arrive(&state, message("group", &id.to_string(), Utc::now()));
            // The hook itself took no time.
            assert_eq!(Instant::now(), last);
        }
        all_done().await;
        let posted = lock(&posted);
        let to = |url: &str| posted.iter().filter(|(_, to, _)| to == url).count();
        // The one that never answers is left alone after a while.
        assert_eq!((to(PHONE), to(LAPTOP)), (MAX_UNDER_WAY, count));
        let end = posted.iter().map(|(at, ..)| *at).max().unwrap();
        assert!(end - last < SETTLE + Duration::from_secs(1));
    }
}
