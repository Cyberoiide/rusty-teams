//! Teams and channels: posts, threads and replies.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::sync::Arc;

use agent_source::message_html::send_html;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use chrono::{DateTime, Duration, Utc};
use graph::{DriveEntry, DriveFolder};
use mcp::TeamsSource;
use serde::Deserialize;
use serde_json::{Value, json};
use store::{
    ChannelLayoutRecord, ChannelMentions, ChannelNotificationLevel, ChannelNotifications,
    ChannelRecord, ChannelTabRecord, MessageRecord, Store, TeamLayoutRecord, TeamRecord,
    TeamRights,
};
use teams_core::{BoxFuture, CallPhase, Draft, MessageExtras, Result};

use super::for_engines;
use crate::web::api::{
    MAX_OLDER_READS, changed, error, failed, json, message_json, not_found, query, refused,
    sent_answer, stored_page, time, write_failed,
};
use crate::web::teams::{self as reads, Failure, MAX_SEND_ID_BYTES, Read, Sent, send_once};
use crate::web::{Change, WebState};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
const MAX_TEXT_CHARS: usize = 28_000;
const MAX_SUBJECT_CHARS: usize = 250;
/// Replies a post card shows; the older ones are named in "N replies from …".
const SHOWN_REPLIES: usize = 3;
const UNKNOWN_USER: &str = "Unknown user";

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/teams", get(teams_list))
            .route("/api/channels/{id}/posts", get(posts).post(new_post))
            .route("/api/channels/{id}/posts/{root}", get(thread))
            .route("/api/channels/{id}/posts/{root}/sync", post(thread_sync))
            .route("/api/channels/{id}/posts/{root}/replies", post(new_reply))
            .route("/api/channels/{id}/sync", post(crate::web::api::sync))
            .route("/api/channels/{id}/read", post(crate::web::api::mark_read))
            .route("/api/channels/{id}/notifications", put(notifications))
            .route("/api/channels/{id}/files", get(files))
            .route("/api/channels/{id}/tabs", get(tabs))
    }

    fn demo(&self, state: &Arc<WebState>) -> store::Result<()> {
        fill_demo(&state.store)
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn post<'a>(
        &'a self,
        channel: &'a str,
        html: &'a str,
        subject: Option<&'a str>,
    ) -> BoxFuture<'a, Result<MessageRecord>>;
    /// A reply at the end of the thread of `root`, with no quote.
    fn reply_in_post<'a>(
        &'a self,
        channel: &'a str,
        root: &'a str,
        html: &'a str,
    ) -> BoxFuture<'a, Result<MessageRecord>>;
    fn notify<'a>(
        &'a self,
        channel: &'a str,
        notifications: ChannelNotifications,
    ) -> BoxFuture<'a, Result<()>>;
    fn open_thread<'a>(&'a self, channel: &'a str, root: &'a str) -> BoxFuture<'a, Result<()>>;
    /// The top folder of the channel's Files tab.
    fn files<'a>(&'a self, channel: &'a str) -> BoxFuture<'a, Result<Vec<DriveEntry>>>;
}

for_engines!(impl Calls {
    fn post<'a>(
        &'a self,
        channel: &'a str,
        html: &'a str,
        subject: Option<&'a str>,
    ) -> BoxFuture<'a, Result<MessageRecord>> {
        Box::pin(async move {
            self.post_to_channel_with_extras(channel, html, subject, &[], &MessageExtras::default())
                .await
        })
    }
    fn reply_in_post<'a>(
        &'a self,
        channel: &'a str,
        root: &'a str,
        html: &'a str,
    ) -> BoxFuture<'a, Result<MessageRecord>> {
        Box::pin(async move {
            // Not `reply_in_thread_with_extras`: given the root, it sends a quote of the root.
            // The desktop's thread box sends this way (outbox `OutboxTarget::Thread`).
            self.send_message_with_extras(channel, html, Some(root), &[], &MessageExtras::default())
                .await
        })
    }
    fn notify<'a>(
        &'a self,
        channel: &'a str,
        notifications: ChannelNotifications,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.set_channel_notifications(channel, notifications))
    }
    fn open_thread<'a>(&'a self, channel: &'a str, root: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.open_channel_thread(channel, root))
    }
    fn files<'a>(&'a self, channel: &'a str) -> BoxFuture<'a, Result<Vec<DriveEntry>>> {
        Box::pin(async move {
            let root = self.channel_library_root(channel).await?;
            self.library_children(&DriveFolder {
                drive_id: root.drive_id,
                item_id: root.id,
            })
            .await
        })
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// The channel is stored, and neither it nor its team is hidden.
// shortcut: reads the whole sidebar for one channel, add a store query if it shows in a profile.
fn visible(store: &Store, channel_id: &str) -> store::Result<bool> {
    let Some(channel) = store.channel(channel_id)? else {
        return Ok(false);
    };
    Ok(store.sidebar()?.teams.iter().any(|team| {
        team.team.id == channel.team_id
            && !team.hidden
            && !team.hidden_channel_ids.iter().any(|id| id == channel_id)
    }))
}

/// `Some(answer)` when the channel cannot be shown.
fn unknown(store: &Store, channel_id: &str) -> Option<Response> {
    match visible(store, channel_id) {
        Ok(true) => None,
        Ok(false) => Some(not_found()),
        Err(problem) => Some(failed(problem)),
    }
}

fn stored_root(
    store: &Store,
    channel_id: &str,
    root_id: &str,
) -> store::Result<Option<MessageRecord>> {
    Ok(store
        .messages_by_id(channel_id, &[root_id.to_owned()])?
        .remove(root_id)
        .filter(|record| record.reply_to_id.is_none()))
}

/// What the channel feed draws, as `shows_in_feed` of crates/app-state/src/rows.rs.
fn shows_in_feed(record: &MessageRecord) -> bool {
    if teams_core::roster_event::roster_event(record).is_some() || is_blank_system_record(record) {
        return false;
    }
    match teams_core::call_event(record) {
        None => true,
        Some(event) if record.reply_to_id.is_none() => event.phase == CallPhase::Started,
        Some(event) => event.phase == CallPhase::RecordingSaved,
    }
}

fn is_blank_system_record(record: &MessageRecord) -> bool {
    record.sender_id.is_none()
        && record.call_event_json.is_none()
        && record.body_html.trim().is_empty()
        && record
            .subject
            .as_deref()
            .is_none_or(|subject| subject.trim().is_empty())
        && record.attachments_json.trim() == "[]"
}

fn subject(record: &MessageRecord) -> Option<&str> {
    record
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|subject| !subject.is_empty())
}

/// `GET /api/teams`: the teams and channels of the sidebar, hidden ones left out.
async fn teams_list(State(state): State<Arc<WebState>>) -> Response {
    let sidebar = match state.store.sidebar() {
        Ok(sidebar) => sidebar,
        Err(problem) => return failed(problem),
    };
    let teams: Vec<Value> = sidebar
        .teams
        .iter()
        .filter(|team| !team.hidden)
        .map(|team| {
            let channels: Vec<Value> = team
                .channels
                .iter()
                .filter(|channel| !team.hidden_channel_ids.contains(&channel.id))
                .map(|channel| {
                    let mentions = team.channel_mentions(&channel.id);
                    let notifications = team.channel_notifications(&channel.id);
                    json!({
                        "id": channel.id,
                        "name": channel.name,
                        "unread": channel.unread,
                        // Of its newest message, which the store may not have yet.
                        "at": channel.last_message_at.map(time),
                        "private": channel
                            .membership_type
                            .as_deref()
                            .is_some_and(|kind| kind.eq_ignore_ascii_case("private")),
                        "mentions": mentions.personal + mentions.channel + mentions.team,
                        "notifications": {
                            "level": notifications.level.key(),
                            "include_replies": notifications.include_replies,
                        },
                    })
                })
                .collect();
            json!({"id": team.team.id, "name": team.team.name, "channels": channels})
        })
        .collect();
    json(json!({ "teams": teams }))
}

/// `GET /api/channels/{id}/posts?before=<RFC 3339>&limit=<1..100>`: the posts with a message in a
/// page of raw channel messages, newest activity first. `oldest` is the next `before`, and with
/// `newest` says what the page covers. A post older than its replies comes again with the page it
/// started in.
async fn posts(
    State(state): State<Arc<WebState>>,
    Path(channel_id): Path<String>,
    uri: Uri,
) -> Response {
    let store = &state.store;
    if let Some(answer) = unknown(store, &channel_id) {
        return answer;
    }
    let before = match query(&uri, "before") {
        None => None,
        Some(text) => match DateTime::parse_from_rfc3339(&text) {
            Ok(before) => Some(before.with_timezone(&Utc)),
            Err(_) => return error(StatusCode::BAD_REQUEST, "before"),
        },
    };
    let limit = match query(&uri, "limit").map(|text| text.parse::<usize>()) {
        None => DEFAULT_LIMIT,
        Some(Ok(limit)) => limit.clamp(1, MAX_LIMIT),
        Some(Err(_)) => return error(StatusCode::BAD_REQUEST, "limit"),
    };
    let core = state.core();
    let read = || stored_page(store, &channel_id, before, limit, core.is_some());
    let mut page = match read() {
        Ok(page) => page,
        Err(problem) => return failed(problem),
    };
    // The store ran out: ask Teams, which may answer pages that hold nothing to show.
    for _ in 0..MAX_OLDER_READS {
        let Some(core) = core.as_ref().filter(|_| page.ran_out) else {
            break;
        };
        if let Err(failure) = reads::read(&state, core, Read::Older(channel_id.clone())).await {
            return refused(failure);
        }
        page = match read() {
            Ok(page) => page,
            Err(problem) => return failed(problem),
        };
    }
    let me = state.source.me_id();
    let mut cards = Vec::new();
    // Also the older post of a new reply: reading the channel marks that reply read.
    let root_ids: Vec<String> = page
        .messages
        .iter()
        .filter(|record| shows_in_feed(record))
        .map(|record| record.reply_to_id.as_ref().unwrap_or(&record.message_id))
        .cloned()
        .collect();
    let roots = match store.messages_by_id(&channel_id, &root_ids) {
        Ok(roots) => roots,
        Err(problem) => return failed(problem),
    };
    for root in roots.values().filter(|root| shows_in_feed(root)) {
        match store.thread_messages(&channel_id, &root.message_id) {
            Ok(thread) => cards.push(post_card(&state, root, &thread, me.as_deref())),
            Err(problem) => return failed(problem),
        }
    }
    cards.sort_by_key(|(last_at, _)| std::cmp::Reverse(*last_at));
    let posts: Vec<Value> = cards.into_iter().map(|(_, card)| card).collect();
    let at = |record: Option<&MessageRecord>| record.map(|record| time(record.created_at));
    let (oldest, newest) = (at(page.messages.first()), at(page.messages.last()));
    json(json!({"posts": posts, "more": page.more, "oldest": oldest, "newest": newest}))
}

/// One post card and when its thread last had something new.
fn post_card(
    state: &Arc<WebState>,
    root: &MessageRecord,
    thread: &[MessageRecord],
    me: Option<&str>,
) -> (DateTime<Utc>, Value) {
    let replies: Vec<&MessageRecord> = thread
        .iter()
        .filter(|record| record.reply_to_id.is_some() && shows_in_feed(record))
        .collect();
    let hidden = replies.len().saturating_sub(SHOWN_REPLIES);
    let mut hidden_repliers: Vec<String> = Vec::new();
    for reply in replies[..hidden]
        .iter()
        .filter(|reply| reply.call_event_json.is_none())
    {
        let name = reply.sender_name.as_deref().unwrap_or(UNKNOWN_USER);
        if !hidden_repliers.iter().any(|seen| seen == name) {
            hidden_repliers.push(name.to_owned());
        }
    }
    let last_at = replies
        .iter()
        .map(|reply| reply.created_at)
        .fold(root.created_at, DateTime::max);
    let shown: Vec<Value> = replies[hidden..]
        .iter()
        .map(|reply| message_json(state, reply, me, &[]))
        .collect();
    let card = json!({
        "root": message_json(state, root, me, &[]),
        "subject": subject(root),
        "replies": shown,
        "reply_count": replies.len(),
        "hidden_repliers": hidden_repliers,
        "last_at": time(last_at),
    });
    (last_at, card)
}

/// `GET /api/channels/{id}/posts/{root}`: the root, then its replies oldest first.
async fn thread(
    State(state): State<Arc<WebState>>,
    Path((channel_id, root_id)): Path<(String, String)>,
) -> Response {
    let store = &state.store;
    if let Some(answer) = unknown(store, &channel_id) {
        return answer;
    }
    let root = match stored_root(store, &channel_id, &root_id) {
        Ok(Some(root)) => root,
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem),
    };
    let thread = match store.thread_messages(&channel_id, &root_id) {
        Ok(thread) => thread,
        Err(problem) => return failed(problem),
    };
    let me = state.source.me_id();
    let messages: Vec<Value> = std::iter::once(&root)
        .chain(
            thread
                .iter()
                .filter(|record| record.reply_to_id.is_some() && shows_in_feed(record)),
        )
        .map(|record| message_json(&state, record, me.as_deref(), &[]))
        .collect();
    json(json!({"subject": subject(&root), "messages": messages}))
}

/// `POST /api/channels/{id}/posts/{root}/sync`: reads the thread's replies from Teams.
async fn thread_sync(
    State(state): State<Arc<WebState>>,
    Path((channel_id, root_id)): Path<(String, String)>,
) -> Response {
    let Some(teams) = teams(&state) else {
        return json(json!({"synced": false}));
    };
    match teams.open_thread(&channel_id, &root_id).await {
        // The page that asked reads the thread again; telling it of a change could go in circles.
        Ok(()) => json(json!({"synced": true})),
        Err(problem) => write_failed("thread sync", &problem),
    }
}

#[derive(Deserialize)]
struct NewPost {
    text: String,
    subject: Option<String>,
    /// Names this send, so the same request arriving twice posts once.
    id: Option<String>,
}

fn bad_text(text: &str) -> bool {
    text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS
}

fn bad_id(id: Option<&String>) -> bool {
    id.is_some_and(|id| id.len() > MAX_SEND_ID_BYTES)
}

/// `POST /api/channels/{id}/posts` `{"text", "subject"?, "id"?}`: a new post. Answers as a send.
/// `:name:` stays text: Graph may strip or re-host an AMS picture, so no custom emoji here.
async fn new_post(
    State(state): State<Arc<WebState>>,
    Path(channel_id): Path<String>,
    body: Bytes,
) -> Response {
    let Ok(NewPost { text, subject, id }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "text");
    };
    if bad_text(&text) {
        return error(StatusCode::BAD_REQUEST, "text");
    }
    let subject = subject
        .map(|subject| subject.trim().to_owned())
        .filter(|subject| !subject.is_empty());
    if subject
        .as_ref()
        .is_some_and(|subject| subject.chars().count() > MAX_SUBJECT_CHARS)
    {
        return error(StatusCode::BAD_REQUEST, "subject");
    }
    if bad_id(id.as_ref()) {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    if let Some(answer) = unknown(&state.store, &channel_id) {
        return answer;
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let html = send_html(&Draft::from_markdown(text.trim()).to_html());
    let work = {
        let channel_id = channel_id.clone();
        async move {
            let sent = teams.post(&channel_id, &html, subject.as_deref()).await;
            Sent::from(sent.map(|message| message.message_id))
        }
    };
    sent_answer(send_once(&state, &channel_id, id, work).await)
}

#[derive(Deserialize)]
struct NewReply {
    text: String,
    id: Option<String>,
}

/// `POST /api/channels/{id}/posts/{root}/replies` `{"text", "id"?}`: a reply in the thread.
async fn new_reply(
    State(state): State<Arc<WebState>>,
    Path((channel_id, root_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let Ok(NewReply { text, id }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "text");
    };
    if bad_text(&text) {
        return error(StatusCode::BAD_REQUEST, "text");
    }
    if bad_id(id.as_ref()) {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    if let Some(answer) = unknown(&state.store, &channel_id) {
        return answer;
    }
    match stored_root(&state.store, &channel_id, &root_id) {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem),
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let html = send_html(&Draft::from_markdown(text.trim()).to_html());
    let work = {
        let channel_id = channel_id.clone();
        async move {
            let sent = teams.reply_in_post(&channel_id, &root_id, &html).await;
            Sent::from(sent.map(|message| message.message_id))
        }
    };
    sent_answer(send_once(&state, &channel_id, id, work).await)
}

#[derive(Deserialize)]
struct Notifications {
    level: String,
    #[serde(default)]
    include_replies: bool,
}

/// `PUT /api/channels/{id}/notifications` `{"level": "banner"|"feed"|"off", "include_replies"}`
async fn notifications(
    State(state): State<Arc<WebState>>,
    Path(channel_id): Path<String>,
    body: Bytes,
) -> Response {
    let wanted = serde_json::from_slice::<Notifications>(&body)
        .ok()
        .filter(|wanted| matches!(wanted.level.as_str(), "banner" | "feed" | "off"));
    let Some(Notifications {
        level,
        include_replies,
    }) = wanted
    else {
        return error(StatusCode::BAD_REQUEST, "level");
    };
    if let Some(answer) = unknown(&state.store, &channel_id) {
        return answer;
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let notifications = ChannelNotifications {
        // Off has no replies to include.
        include_replies: include_replies && level != "off",
        level: ChannelNotificationLevel::from_key(&level),
    };
    match teams.notify(&channel_id, notifications).await {
        Ok(()) => {
            changed(&state, Change::List);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed("channel notifications", &problem),
    }
}

/// `GET /api/channels/{id}/files`: the top folder of the channel's files.
async fn files(State(state): State<Arc<WebState>>, Path(channel_id): Path<String>) -> Response {
    if let Some(answer) = unknown(&state.store, &channel_id) {
        return answer;
    }
    if state.demo {
        return files_json(&demo_files());
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.files(&channel_id).await {
        Ok(entries) => files_json(&entries),
        Err(problem) => write_failed("channel files", &problem),
    }
}

fn https(url: &str) -> Option<&str> {
    url.starts_with("https://").then_some(url)
}

fn files_json(entries: &[DriveEntry]) -> Response {
    let files: Vec<Value> = entries
        .iter()
        .map(|entry| {
            json!({
                "name": entry.name,
                "url": https(&entry.web_url),
                "size": entry.size,
                "modified_at": entry.modified_at.map(time),
                "modified_by": entry.modified_by,
                "folder": entry.is_folder(),
            })
        })
        .collect();
    json(json!({ "files": files }))
}

/// `GET /api/channels/{id}/tabs`: the channel's other tabs, each with a link to open.
async fn tabs(State(state): State<Arc<WebState>>, Path(channel_id): Path<String>) -> Response {
    if let Some(answer) = unknown(&state.store, &channel_id) {
        return answer;
    }
    let stored = match state.store.channel_tabs(&channel_id) {
        Ok(tabs) => tabs,
        Err(problem) => return failed(problem),
    };
    let tabs: Vec<Value> = stored
        .iter()
        .map(|tab| {
            let url = tab
                .open_url
                .as_deref()
                .and_then(https)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    teams_core::channel_tab_link(&channel_id, &tab.tab_id, &tab.name)
                });
            json!({"id": tab.tab_id, "name": tab.name, "url": url})
        })
        .collect();
    json(json!({ "tabs": tabs }))
}

const HARBOR: &str = "demo-team-harbor";
const GENERAL: &str = "19:demo-harbor-general@thread.tacv2";
const DESIGN: &str = "19:demo-harbor-design@thread.tacv2";

fn demo_layout() -> Vec<TeamLayoutRecord> {
    let channel =
        |channel_id: &str, general: bool, tabs: Vec<ChannelTabRecord>| ChannelLayoutRecord {
            channel_id: channel_id.to_owned(),
            general,
            hidden: false,
            tabs,
            notifications: ChannelNotifications::default(),
            substrate_group_id: None,
        };
    let roadmap = ChannelTabRecord {
        tab_id: "demo-tab-roadmap".to_owned(),
        name: "Roadmap".to_owned(),
        definition_id: "com.microsoft.teamspace.tab.web".to_owned(),
        open_url: Some("https://example.com/roadmap".to_owned()),
    };
    vec![TeamLayoutRecord {
        team_id: HARBOR.to_owned(),
        hidden: false,
        rights: TeamRights::default(),
        channels: vec![
            channel(GENERAL, true, vec![roadmap]),
            channel(DESIGN, false, Vec::new()),
        ],
    }]
}

/// Invented: a team with two channels, older than the demo chats.
fn fill_demo(store: &Store) -> store::Result<()> {
    use crate::demo::{JONAS, LEA, MARA, ME, NO_REACTIONS, PRIYA};
    let now = Utc::now();
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    // Channel, id, sender, minutes ago, HTML, root, subject, reactions.
    type Post = (
        &'static str,
        &'static str,
        &'static (&'static str, &'static str),
        i64,
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        &'static str,
    );
    let launch = "demo-harbor-launch";
    let posts: [Post; 7] = [
        (
            GENERAL,
            launch,
            &MARA,
            3300,
            "<p>Launch is next week. The <b>press kit</b> goes out on Monday, the site on Tuesday.</p>",
            None,
            Some("Launch week plan"),
            r#"[{"reaction_type":"like","user_id":"demo-jonas","user_name":"Jonas Ortega"}]"#,
        ),
        (
            GENERAL,
            "demo-harbor-launch-lea",
            &LEA,
            3290,
            "<p>I can write the release notes.</p>",
            Some(launch),
            None,
            NO_REACTIONS,
        ),
        (
            GENERAL,
            "demo-harbor-desk",
            &JONAS,
            3280,
            "<p>The new desks arrive on Thursday.</p>",
            None,
            None,
            NO_REACTIONS,
        ),
        (
            GENERAL,
            "demo-harbor-launch-jonas",
            &JONAS,
            3270,
            "<p>Staging is ready for the site.</p>",
            Some(launch),
            None,
            NO_REACTIONS,
        ),
        (
            GENERAL,
            "demo-harbor-launch-priya",
            &PRIYA,
            3260,
            "<p>Banners are done, I will share them today.</p>",
            Some(launch),
            None,
            NO_REACTIONS,
        ),
        (
            GENERAL,
            "demo-harbor-launch-me",
            &ME,
            3250,
            "<p>Great, thanks all.</p>",
            Some(launch),
            None,
            NO_REACTIONS,
        ),
        (
            DESIGN,
            "demo-harbor-icons",
            &PRIYA,
            3100,
            "<p>Here is the first draft of the icons. Dana, could you look at the colours?</p>",
            None,
            Some("New icon set"),
            NO_REACTIONS,
        ),
    ];
    store.upsert_teams(&[TeamRecord {
        id: HARBOR.to_owned(),
        name: "Harbor Studio".to_owned(),
    }])?;
    let channel = |id: &str, name: &str, last: i64, unread: bool| ChannelRecord {
        id: id.to_owned(),
        team_id: HARBOR.to_owned(),
        name: name.to_owned(),
        membership_type: Some("standard".to_owned()),
        last_message_at: Some(ago(last)),
        unread,
    };
    store.upsert_channels(&[
        channel(GENERAL, "General", 3250, false),
        channel(DESIGN, "Design reviews", 3100, true),
    ])?;
    store.replace_team_layout(&demo_layout())?;
    store.replace_channel_mentions(&[(
        DESIGN.to_owned(),
        ChannelMentions {
            personal: 1,
            channel: 0,
            team: 0,
        },
    )])?;
    let messages: Vec<MessageRecord> = posts
        .iter()
        .map(
            |(channel, id, sender, minutes, html, root, subject, reactions)| MessageRecord {
                conversation_id: (*channel).to_owned(),
                message_id: (*id).to_owned(),
                reply_to_id: root.map(str::to_owned),
                sender_id: Some(sender.0.to_owned()),
                sender_name: Some(sender.1.to_owned()),
                created_at: ago(*minutes),
                body_html: (*html).to_owned(),
                attachments_json: "[]".to_owned(),
                reactions_json: (*reactions).to_owned(),
                mentions_json: "[]".to_owned(),
                links_json: "[]".to_owned(),
                subject: subject.map(str::to_owned),
                ..MessageRecord::default()
            },
        )
        .collect();
    crate::demo::save_messages(store, &messages)
}

fn demo_files() -> Vec<DriveEntry> {
    let now = Utc::now();
    let entry = |id: &str, name: &str, size: u64, days: i64, by: &str, folder: bool| DriveEntry {
        drive_id: "demo-drive".to_owned(),
        id: id.to_owned(),
        name: name.to_owned(),
        web_url: format!("https://example.com/files/{id}"),
        size,
        modified_at: Some(now - Duration::days(days)),
        modified_by: Some(by.to_owned()),
        child_count: folder.then_some(4),
        download_url: None,
    };
    vec![
        entry("brand-assets", "Brand assets", 0, 6, "Priya Nair", true),
        entry(
            "launch-checklist",
            "Launch checklist.docx",
            48_213,
            2,
            "Mara Lindqvist",
            false,
        ),
        entry(
            "budget-2027",
            "Budget 2027.xlsx",
            21_904,
            9,
            "Jonas Ortega",
            false,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{Fake, chat_engine, store_alpha_team};
    use crate::web::testing::{demo_store, get, get_json, serve, state_on, write};

    const GENERAL_PATH: &str = "/api/channels/19%3Ademo-harbor-general%40thread.tacv2";
    const LIVE_CHANNEL: &str = "19:general@thread.tacv2";
    const LIVE_PATH: &str = "/api/channels/19%3Ageneral%40thread.tacv2";
    const LIVE_ROOT: &str = "1700000000001";

    /// The demo store with this feature's demo, served as `--demo` (`demo`) or as a server
    /// before sign-in.
    async fn start_channels(demo: bool, change: impl FnOnce(&Store)) -> (SocketAddr, String) {
        let store = Arc::new(demo_store());
        let mut state = state_on(store.clone());
        Arc::get_mut(&mut state).unwrap().demo = demo;
        fill_demo(&store).unwrap();
        change(&store);
        serve(state).await
    }

    /// Over a fake Teams with the team Alpha stored, and one post in its General channel.
    async fn start_teams(fake: &Arc<Fake>) -> (SocketAddr, String, Arc<Store>) {
        let engine = chat_engine(fake, SyncConfig::default()).await;
        store_alpha_team(&engine);
        let store = engine.store().clone();
        store
            .upsert_messages(&[MessageRecord {
                conversation_id: LIVE_CHANNEL.to_owned(),
                message_id: LIVE_ROOT.to_owned(),
                sender_id: Some("user-ada".to_owned()),
                sender_name: Some("Ada Example".to_owned()),
                created_at: Utc::now(),
                body_html: "<p>root</p>".to_owned(),
                attachments_json: "[]".to_owned(),
                reactions_json: "[]".to_owned(),
                mentions_json: "[]".to_owned(),
                links_json: "[]".to_owned(),
                ..MessageRecord::default()
            }])
            .unwrap();
        let state = state_on(store.clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        let (addr, cookie) = serve(state).await;
        (addr, cookie, store)
    }

    fn ids(values: &Value) -> Vec<&str> {
        values
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value["id"].as_str().unwrap())
            .collect()
    }

    fn root_ids(page: &Value) -> Vec<&str> {
        page["posts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|post| post["root"]["id"].as_str().unwrap())
            .collect()
    }

    async fn status_of(addr: SocketAddr, path: &str, cookie: &str) -> String {
        get(addr, path, cookie).await.0
    }

    #[tokio::test]
    async fn teams_leave_out_hidden_teams_and_channels() {
        let (addr, cookie) = start_channels(true, |store| {
            store
                .upsert_teams(&[TeamRecord {
                    id: "demo-team-old".to_owned(),
                    name: "Old team".to_owned(),
                }])
                .unwrap();
            let channel = |id: &str, team: &str| ChannelRecord {
                id: id.to_owned(),
                team_id: team.to_owned(),
                name: "Archive".to_owned(),
                membership_type: None,
                last_message_at: None,
                unread: false,
            };
            store
                .upsert_channels(&[
                    channel("19:demo-old@thread.tacv2", "demo-team-old"),
                    channel("19:demo-harbor-archive@thread.tacv2", HARBOR),
                ])
                .unwrap();
            store.set_team_hidden("demo-team-old", true).unwrap();
            store
                .set_channel_hidden("19:demo-harbor-archive@thread.tacv2", true)
                .unwrap();
        })
        .await;
        let teams = get_json(addr, "/api/teams", &cookie).await;
        assert_eq!(ids(&teams["teams"]), [HARBOR]);
        let harbor = &teams["teams"][0];
        assert_eq!(harbor["name"], "Harbor Studio");
        assert_eq!(ids(&harbor["channels"]), [GENERAL, DESIGN]);
        assert!(harbor["channels"][1]["at"].is_string());
        assert_eq!(
            harbor["channels"][1],
            json!({
                "id": DESIGN, "name": "Design reviews", "unread": true, "mentions": 1,
                "at": harbor["channels"][1]["at"], "private": false,
                "notifications": {"level": "feed", "include_replies": false},
            })
        );
        assert_eq!(harbor["channels"][0]["unread"], false);
        let hidden = "/api/channels/19%3Ademo-harbor-archive%40thread.tacv2/posts";
        assert!(
            status_of(addr, hidden, &cookie)
                .await
                .starts_with("http/1.1 404")
        );
        let hidden_team = "/api/channels/19%3Ademo-old%40thread.tacv2/posts";
        assert!(
            status_of(addr, hidden_team, &cookie)
                .await
                .starts_with("http/1.1 404")
        );
    }

    #[tokio::test]
    async fn posts_group_replies_by_last_activity_and_page_back() {
        let (addr, cookie) = start_channels(true, |_| {}).await;
        let all = get_json(addr, &format!("{GENERAL_PATH}/posts"), &cookie).await;
        // The launch post started first and had a reply after the desk post.
        assert_eq!(root_ids(&all), ["demo-harbor-launch", "demo-harbor-desk"]);
        assert_eq!(all["more"], false);
        let launch = &all["posts"][0];
        assert_eq!(launch["subject"], "Launch week plan");
        assert_eq!(launch["root"]["sender_name"], "Mara Lindqvist");
        assert_eq!(launch["root"]["reactions"][0]["count"], 1);
        assert_eq!(
            ids(&launch["replies"]),
            [
                "demo-harbor-launch-jonas",
                "demo-harbor-launch-priya",
                "demo-harbor-launch-me"
            ]
        );
        assert_eq!(launch["replies"][2]["own"], true);
        assert_eq!(launch["reply_count"], 4);
        assert_eq!(launch["hidden_repliers"], json!(["Lea Schneider"]));
        assert_eq!(launch["last_at"], launch["replies"][2]["at"]);
        let desk = &all["posts"][1];
        assert_eq!(desk["subject"], Value::Null);
        assert_eq!(desk["replies"], json!([]));
        assert_eq!(desk["reply_count"], 0);
        assert_eq!(desk["last_at"], desk["root"]["at"]);
        // Four raw messages: the desk post and three replies, which bring their older post.
        let newest = get_json(addr, &format!("{GENERAL_PATH}/posts?limit=4"), &cookie).await;
        assert_eq!(
            root_ids(&newest),
            ["demo-harbor-launch", "demo-harbor-desk"]
        );
        assert_eq!(newest["more"], true);
        assert_eq!(newest["newest"], newest["posts"][0]["last_at"]);
        assert_eq!(newest["oldest"], newest["posts"][1]["root"]["at"]);
        let before = newest["oldest"].as_str().unwrap();
        let older = get_json(
            addr,
            &format!("{GENERAL_PATH}/posts?limit=4&before={before}"),
            &cookie,
        )
        .await;
        assert_eq!(root_ids(&older), ["demo-harbor-launch"]);
        assert_eq!(older["posts"][0]["reply_count"], 4);
        assert_eq!(older["more"], false);
        assert_eq!(older["oldest"], older["posts"][0]["root"]["at"]);
        let bad = format!("{GENERAL_PATH}/posts?before=yesterday");
        assert!(
            status_of(addr, &bad, &cookie)
                .await
                .starts_with("http/1.1 400")
        );
        let unknown = "/api/channels/nope/posts";
        assert!(
            status_of(addr, unknown, &cookie)
                .await
                .starts_with("http/1.1 404")
        );
    }

    #[test]
    fn roster_notices_and_blank_records_are_not_posts() {
        let written = MessageRecord {
            sender_id: Some("demo-mara".to_owned()),
            body_html: "<p>hi</p>".to_owned(),
            attachments_json: "[]".to_owned(),
            ..MessageRecord::default()
        };
        assert!(shows_in_feed(&written));
        let blank = MessageRecord {
            sender_id: None,
            body_html: " ".to_owned(),
            ..written.clone()
        };
        assert!(!shows_in_feed(&blank));
        let subject_only = MessageRecord {
            subject: Some("Hello".to_owned()),
            ..blank.clone()
        };
        assert!(shows_in_feed(&subject_only));
    }

    #[tokio::test]
    async fn a_thread_is_its_root_then_its_replies() {
        let (addr, cookie) = start_channels(true, |_| {}).await;
        let thread = get_json(
            addr,
            &format!("{GENERAL_PATH}/posts/demo-harbor-launch"),
            &cookie,
        )
        .await;
        assert_eq!(thread["subject"], "Launch week plan");
        assert_eq!(
            ids(&thread["messages"]),
            [
                "demo-harbor-launch",
                "demo-harbor-launch-lea",
                "demo-harbor-launch-jonas",
                "demo-harbor-launch-priya",
                "demo-harbor-launch-me"
            ]
        );
        for path in [
            format!("{GENERAL_PATH}/posts/demo-harbor-launch-lea"),
            format!("{GENERAL_PATH}/posts/nope"),
            "/api/channels/nope/posts/demo-harbor-launch".to_owned(),
        ] {
            assert!(
                status_of(addr, &path, &cookie)
                    .await
                    .starts_with("http/1.1 404"),
                "{path}"
            );
        }
        let sync = format!("{GENERAL_PATH}/posts/demo-harbor-launch/sync");
        let (status, body) = write(addr, "POST", &sync, &cookie, "").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(body, r#"{"synced":false}"#);
    }

    #[tokio::test]
    async fn a_post_goes_out_once_with_its_subject() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_teams(&fake).await;
        let path = format!("{LIVE_PATH}/posts");
        let body = r#"{"text":"**hi**","subject":"  Plan  ","id":"one"}"#;
        let (status, answer) = write(addr, "POST", &path, &cookie, body).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        assert_eq!(answer, r#"{"id":"m9001"}"#);
        assert_eq!(write(addr, "POST", &path, &cookie, body).await.0, status);
        let posted: Vec<String> = fake
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("post subject="))
            .collect();
        assert_eq!(posted, [r#"post subject=Some("Plan")"#]);
        let stored = store
            .messages_by_id(LIVE_CHANNEL, &["m9001".to_owned()])
            .unwrap();
        assert!(
            stored["m9001"].body_html.contains("hi"),
            "{}",
            stored["m9001"].body_html
        );
        let (status, _) = write(addr, "POST", &path, &cookie, r#"{"text":"hi","id":"two"}"#).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        assert!(fake.calls().iter().any(|call| call == "post subject=None"));
        let unknown = "/api/channels/nope/posts";
        let hi = r#"{"text":"hi","id":"three"}"#;
        let (status, _) = write(addr, "POST", unknown, &cookie, hi).await;
        assert!(status.starts_with("HTTP/1.1 404"), "{status}");
    }

    #[tokio::test]
    async fn a_bad_post_is_400_and_the_demo_answers_503() {
        let (addr, cookie) = start_channels(true, |_| {}).await;
        let path = format!("{GENERAL_PATH}/posts");
        let huge = format!(r#"{{"text":"{}"}}"#, "a".repeat(MAX_TEXT_CHARS + 1));
        let long_subject = format!(
            r#"{{"text":"hi","subject":"{}"}}"#,
            "s".repeat(MAX_SUBJECT_CHARS + 1)
        );
        let long_id = format!(
            r#"{{"text":"hi","id":"{}"}}"#,
            "i".repeat(MAX_SEND_ID_BYTES + 1)
        );
        for (body, error) in [
            (r#"{"text":" "}"#, "text"),
            ("nope", "text"),
            (huge.as_str(), "text"),
            (long_subject.as_str(), "subject"),
            (long_id.as_str(), "id"),
        ] {
            let (status, answer) = write(addr, "POST", &path, &cookie, body).await;
            assert!(status.starts_with("HTTP/1.1 400"), "{status}");
            assert_eq!(answer, format!(r#"{{"error":"{error}"}}"#));
        }
        let fine = format!(
            r#"{{"text":"hi","subject":"  {}  "}}"#,
            "s".repeat(MAX_SUBJECT_CHARS)
        );
        let (status, _) = write(addr, "POST", &path, &cookie, &fine).await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
        let reply = format!("{GENERAL_PATH}/posts/demo-harbor-launch/replies");
        let (status, _) = write(addr, "POST", &reply, &cookie, r#"{"text":"hi"}"#).await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
    }

    #[tokio::test]
    async fn a_reply_goes_to_the_thread_of_a_stored_root() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_teams(&fake).await;
        let path = format!("{LIVE_PATH}/posts/{LIVE_ROOT}/replies");
        let body = r#"{"text":"agreed","id":"r1"}"#;
        let (status, answer) = write(addr, "POST", &path, &cookie, body).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}: {answer}");
        assert_eq!(answer, r#"{"id":"m9002"}"#);
        write(addr, "POST", &path, &cookie, body).await;
        let replies: Vec<String> = fake
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("reply to") || call.starts_with("chatsvc post"))
            .collect();
        assert_eq!(replies, [format!("reply to {LIVE_ROOT}")]);
        let stored = store
            .messages_by_id(LIVE_CHANNEL, &["m9002".to_owned()])
            .unwrap();
        assert!(stored.contains_key("m9002"));
        // The fake answers a reply without its root, so a stored reply is made here.
        let mut reply = store
            .messages_by_id(LIVE_CHANNEL, &[LIVE_ROOT.to_owned()])
            .unwrap()
            .remove(LIVE_ROOT)
            .unwrap();
        reply.message_id = "reply-1".to_owned();
        reply.reply_to_id = Some(LIVE_ROOT.to_owned());
        store.upsert_messages(&[reply]).unwrap();
        // Not a root: a reply id, an unknown one, an unknown channel.
        for path in [
            format!("{LIVE_PATH}/posts/reply-1/replies"),
            format!("{LIVE_PATH}/posts/nope/replies"),
            format!("/api/channels/nope/posts/{LIVE_ROOT}/replies"),
        ] {
            let (status, _) = write(addr, "POST", &path, &cookie, r#"{"text":"hi"}"#).await;
            assert!(status.starts_with("HTTP/1.1 404"), "{path}: {status}");
        }
        let (status, _) = write(addr, "POST", &path, &cookie, r#"{"text":""}"#).await;
        assert!(status.starts_with("HTTP/1.1 400"), "{status}");
    }

    #[tokio::test]
    async fn a_thread_sync_reads_its_replies() {
        let fake = Arc::new(Fake::default());
        let mut reply = crate::web::fake::message(7, 7, "<p>late reply</p>");
        reply.reply_to_id = Some(LIVE_ROOT.to_owned());
        *fake.thread_replies.lock().unwrap() = vec![reply];
        let (addr, cookie, _) = start_teams(&fake).await;
        let thread = format!("{LIVE_PATH}/posts/{LIVE_ROOT}");
        let (status, body) = write(addr, "POST", &format!("{thread}/sync"), &cookie, "").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}: {body}");
        assert_eq!(body, r#"{"synced":true}"#);
        let read = get_json(addr, &thread, &cookie).await;
        assert_eq!(ids(&read["messages"]), [LIVE_ROOT, "m0007"]);
    }

    #[tokio::test]
    async fn notifications_are_set_in_teams() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_teams(&fake).await;
        let path = format!("{LIVE_PATH}/notifications");
        let body = r#"{"level":"banner","include_replies":true}"#;
        let (status, _) = write(addr, "PUT", &path, &cookie, body).await;
        assert!(status.starts_with("HTTP/1.1 204"), "{status}");
        assert!(
            fake.calls()
                .contains(&format!("channel notifications {LIVE_CHANNEL} banner true"))
        );
        let off = r#"{"level":"off","include_replies":true}"#;
        write(addr, "PUT", &path, &cookie, off).await;
        assert!(
            fake.calls()
                .contains(&format!("channel notifications {LIVE_CHANNEL} off false"))
        );
        write(addr, "PUT", &path, &cookie, body).await;
        let listed = get_json(addr, "/api/teams", &cookie).await;
        let private: Vec<&Value> = listed["teams"][0]["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|channel| &channel["private"])
            .collect();
        assert_eq!(private, [false, true]);
        let team = store.sidebar().unwrap().teams.remove(0);
        assert_eq!(
            team.channel_notifications(LIVE_CHANNEL).level,
            ChannelNotificationLevel::BannerAndFeed
        );
        for body in [r#"{"level":"loud","include_replies":true}"#, "{}", "nope"] {
            let (status, answer) = write(addr, "PUT", &path, &cookie, body).await;
            assert!(status.starts_with("HTTP/1.1 400"), "{body}: {status}");
            assert_eq!(answer, r#"{"error":"level"}"#);
        }
        let unknown = "/api/channels/nope/notifications";
        let (status, _) = write(addr, "PUT", unknown, &cookie, body).await;
        assert!(status.starts_with("HTTP/1.1 404"), "{status}");
        let (addr, cookie) = start_channels(true, |_| {}).await;
        let path = format!("{GENERAL_PATH}/notifications");
        let (status, _) = write(addr, "PUT", &path, &cookie, body).await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
    }

    /// Reactions with an emoji of the pack work on a post as on a chat message.
    #[tokio::test]
    async fn a_pack_emoji_reacts_to_a_post() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_teams(&fake).await;
        let emoji = json!({"name": "party", "data": PNG, "source": "upload"}).to_string();
        let (status, answer) = write(addr, "POST", "/api/custom-emoji", &cookie, &emoji).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}: {answer}");
        let path =
            format!("/api/chats/19%3Ageneral%40thread.tacv2/messages/{LIVE_ROOT}/custom-reactions");
        let (status, _) = write(addr, "PUT", &path, &cookie, r#"{"name":"party","id":"r1"}"#).await;
        assert!(status.starts_with("HTTP/1.1 204"), "{status}");
        let calls = fake.calls();
        let sent = |start: &str| calls.iter().any(|call| call.starts_with(start));
        assert!(
            sent(&format!("ams upload {LIVE_CHANNEL} party.png")),
            "{calls:?}"
        );
        assert!(
            sent(&format!("set_reaction channel:-:{LIVE_ROOT} tlcustom-")),
            "{calls:?}"
        );
    }

    #[tokio::test]
    async fn files_are_fixtures_in_the_demo() {
        let (addr, cookie) = start_channels(true, |_| {}).await;
        let files = get_json(addr, &format!("{GENERAL_PATH}/files"), &cookie).await;
        let files = files["files"].as_array().unwrap();
        let names: Vec<&str> = files
            .iter()
            .map(|file| file["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["Brand assets", "Launch checklist.docx", "Budget 2027.xlsx"]
        );
        assert_eq!(files[0]["folder"], true);
        assert_eq!(files[1]["folder"], false);
        assert_eq!(files[1]["size"], 48_213);
        assert_eq!(files[1]["modified_by"], "Mara Lindqvist");
        assert!(
            files[1]["url"]
                .as_str()
                .unwrap()
                .starts_with("https://example.com/")
        );
        assert!(files[1]["modified_at"].as_str().is_some());
        let unknown = "/api/channels/nope/files";
        assert!(
            status_of(addr, unknown, &cookie)
                .await
                .starts_with("http/1.1 404")
        );
        // Not the demo, and not signed in.
        let (addr, cookie) = start_channels(false, |_| {}).await;
        let path = format!("{GENERAL_PATH}/files");
        assert!(
            status_of(addr, &path, &cookie)
                .await
                .starts_with("http/1.1 503")
        );
    }

    #[test]
    fn only_https_file_links_are_given() {
        let entry = DriveEntry {
            web_url: "javascript:alert(1)".to_owned(),
            ..demo_files().remove(1)
        };
        let answer = files_json(&[entry]);
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(https("http://example.com"), None);
        assert_eq!(https("https://example.com"), Some("https://example.com"));
    }

    #[tokio::test]
    async fn tabs_open_their_own_https_link_or_the_teams_one() {
        let (addr, cookie) = start_channels(true, |store| {
            let mut layout = demo_layout();
            layout[0].channels[0].tabs.push(ChannelTabRecord {
                tab_id: "demo-tab-wiki".to_owned(),
                name: "Wiki".to_owned(),
                definition_id: "com.microsoft.teamspace.tab.wiki".to_owned(),
                open_url: Some("http://example.com/wiki".to_owned()),
            });
            store.replace_team_layout(&layout).unwrap();
        })
        .await;
        let tabs = get_json(addr, &format!("{GENERAL_PATH}/tabs"), &cookie).await;
        assert_eq!(
            tabs["tabs"],
            json!([
                {"id": "demo-tab-roadmap", "name": "Roadmap", "url": "https://example.com/roadmap"},
                {"id": "demo-tab-wiki", "name": "Wiki",
                 "url": teams_core::channel_tab_link(GENERAL, "demo-tab-wiki", "Wiki")},
            ])
        );
        let design = "/api/channels/19%3Ademo-harbor-design%40thread.tacv2/tabs";
        assert_eq!(get_json(addr, design, &cookie).await, json!({"tabs": []}));
    }

    #[tokio::test]
    async fn channel_sync_and_read_reuse_the_chat_routes() {
        let (addr, cookie) = start_channels(true, |_| {}).await;
        let (status, body) =
            write(addr, "POST", &format!("{GENERAL_PATH}/sync"), &cookie, "").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(body, r#"{"synced":false}"#);
        let (status, _) = write(addr, "POST", &format!("{GENERAL_PATH}/read"), &cookie, "").await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
    }
}
