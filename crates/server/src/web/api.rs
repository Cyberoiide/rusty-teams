//! The read API of the web app: status, the chat list, message pages, avatars and images. Every
//! route here sits behind the session layer. Nothing here logs message content.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use agent_source::message_html::send_html;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, SecondsFormat, Utc};
use mcp::{SourceError, TeamsSource};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{Value, json};
use store::{ChatRecord, FolderRecord, MessageRecord, Store};
use teams_core::{ChatSection, Draft, MessageExtras};

use super::spans::{self, segment};
use super::{Change, WebState};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
const DEFAULT_EDGE: u32 = 1200;
const MIN_EDGE: u32 = 64;
const MAX_EDGE: u32 = 2048;
const FACES: usize = 2;
const FAVORITES: &str = "Favorites";
const OTHER_CHATS: &str = "Other chats";
const MUTED: &str = "Muted";
const OTHERS_ID: &str = "others";
const MUTED_ID: &str = "muted_chats";
const MAX_TEXT_CHARS: usize = 28_000;
const DELETED: &str = "Message deleted";
const UNKNOWN_USER: &str = "Unknown user";
/// Pictures are other people's bytes: never run as a page, never sniffed into one.
const PICTURE_CSP: &str = "default-src 'none'";

fn json(value: Value) -> Response {
    ([(CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        json!({"error": message}).to_string(),
    )
        .into_response()
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not found")
}

fn failed(problem: store::Error) -> Response {
    log::error!("web api: {problem}");
    error(StatusCode::INTERNAL_SERVER_ERROR, "store")
}

fn time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The decoded value of `key` in the query. `+` stays a plus, so a raw RFC 3339 offset works.
fn query(uri: &Uri, key: &str) -> Option<String> {
    uri.query()?.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        (name == key).then(|| percent_decode_str(value).decode_utf8_lossy().into_owned())
    })
}

/// `GET /api/status`
pub async fn status(State(state): State<Arc<WebState>>) -> Response {
    let signed_in = (state.signed_in)().await;
    let meta = |key: &str| state.store.meta(key).ok().flatten();
    let me = meta("me_user_id")
        .map(|id| json!({"id": id, "name": meta("me_display_name").unwrap_or_default()}));
    json(json!({"teams_signed_in": signed_in, "me": me}))
}

/// `GET /api/sidebar`
pub async fn sidebar(State(state): State<Arc<WebState>>) -> Response {
    let store = &state.store;
    let (sidebar, folders) = match (store.sidebar(), store.folders()) {
        (Ok(sidebar), Ok(folders)) => (sidebar, folders),
        (Err(problem), _) | (_, Err(problem)) => return failed(problem),
    };
    let me = store.meta("me_user_id").ok().flatten();
    let muted_section = teams_core::stored_section_settings(store).enabled(ChatSection::Muted);
    let sections: Vec<Value> = sections(&sidebar.chats, &folders, muted_section)
        .into_iter()
        .map(|section| {
            let chats: Vec<Value> = section
                .chats
                .iter()
                .map(|chat| chat_row(chat, me.as_deref()))
                .collect();
            json!({"id": section.id, "title": section.title, "chats": chats})
        })
        .collect();
    json(json!({ "sections": sections }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderKind {
    Favorites,
    UserCreated,
    Recent,
    Meeting,
    Muted,
}

/// As `folder_kind` in `crates/app-state/src/data.rs`.
fn folder_kind(kind: &str) -> FolderKind {
    let lowered = kind.to_ascii_lowercase();
    if lowered.contains("favorite") {
        FolderKind::Favorites
    } else if lowered.contains("recent") {
        FolderKind::Recent
    } else if lowered.contains("meeting") {
        FolderKind::Meeting
    } else if lowered.contains("muted") {
        FolderKind::Muted
    } else {
        FolderKind::UserCreated
    }
}

struct Section<'a> {
    id: String,
    title: String,
    chats: Vec<&'a ChatRecord>,
}

/// The Chat list sections in the desktop order: a port of `build_sections` in
/// `crates/app-state/src/sidebar_model.rs` for chats only (no channels in folders, no paging).
/// Folders come in the server order; Other chats sits where the Recent folder is, else after
/// them; the Muted section only when the user turned it on.
fn sections<'a>(
    chats: &'a [ChatRecord],
    folders: &[FolderRecord],
    muted_section: bool,
) -> Vec<Section<'a>> {
    // Before the first folder read, the app shows an empty Favorites folder.
    let fallback = [FolderRecord {
        id: "favorites".to_owned(),
        name: String::new(),
        kind: "Favorites".to_owned(),
        expanded: true,
        conversation_ids: Vec::new(),
    }];
    let folders = if folders.is_empty() {
        &fallback[..]
    } else {
        folders
    };
    let by_id: HashMap<&str, &ChatRecord> =
        chats.iter().map(|chat| (chat.id.as_str(), chat)).collect();
    let mut placed: HashSet<&str> = HashSet::new();
    let mut built: Vec<Option<Section>> = folders
        .iter()
        .map(|folder| {
            let title = match folder_kind(&folder.kind) {
                FolderKind::Favorites if folder.name.trim().is_empty() => FAVORITES.to_owned(),
                FolderKind::Favorites | FolderKind::UserCreated => folder.name.clone(),
                FolderKind::Recent | FolderKind::Meeting | FolderKind::Muted => return None,
            };
            let chats = folder
                .conversation_ids
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).copied())
                .filter(|chat| placed.insert(chat.id.as_str()))
                .collect();
            Some(Section {
                id: folder.id.clone(),
                title,
                chats,
            })
        })
        .collect();
    let (muted, rest): (Vec<&ChatRecord>, Vec<&ChatRecord>) = chats
        .iter()
        .filter(|chat| !placed.contains(chat.id.as_str()))
        .partition(|chat| chat.muted && muted_section);
    let folder_id = |kind: FolderKind, fallback: &str| {
        folders
            .iter()
            .find(|folder| folder_kind(&folder.kind) == kind)
            .map_or_else(|| fallback.to_owned(), |folder| folder.id.clone())
    };
    let mut others = Some(Section {
        id: folder_id(FolderKind::Recent, OTHERS_ID),
        title: OTHER_CHATS.to_owned(),
        chats: rest,
    });
    let mut muted = (!muted.is_empty()).then(|| Section {
        id: folder_id(FolderKind::Muted, MUTED_ID),
        title: MUTED.to_owned(),
        chats: muted,
    });
    let mut sections = Vec::new();
    for (folder, section) in folders.iter().zip(&mut built) {
        match folder_kind(&folder.kind) {
            FolderKind::Favorites | FolderKind::UserCreated => sections.extend(section.take()),
            FolderKind::Recent => sections.extend(others.take()),
            FolderKind::Meeting => {}
            FolderKind::Muted => sections.extend(muted.take()),
        }
    }
    sections.extend(others);
    sections.extend(muted);
    sections
}

/// The people a chat shows: everyone but me, all of them in the notes chat.
fn others<'a>(
    chat: &'a ChatRecord,
    me: Option<&'a str>,
) -> impl Iterator<Item = &'a store::MemberRecord> {
    let notes = teams_core::is_notes_chat(&chat.id);
    chat.members.iter().filter(move |member| {
        notes
            || match (member.user_id.as_deref(), me) {
                (Some(user_id), Some(me)) => user_id != me,
                _ => true,
            }
    })
}

/// One chat-list row, with the preview rules of `preview_for` in `sidebar_model.rs`.
fn chat_row(chat: &ChatRecord, me: Option<&str>) -> Value {
    let sender_id = chat
        .last_message_sender_id
        .as_deref()
        .filter(|sender_id| !sender_id.is_empty());
    let text = chat
        .last_message_preview
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let own = sender_id.is_some() && sender_id == me;
    let one_on_one = chat.kind.eq_ignore_ascii_case("oneOnOne");
    let (preview, preview_sender, own_preview) = match text {
        _ if chat.last_message_deleted => (Some(DELETED), None, false),
        None => (None, None, false),
        Some(text) if sender_id.is_none() && teams_core::is_event_preview(text) => {
            (Some(text), None, false)
        }
        Some(text) => {
            let sender = chat
                .last_message_sender_name
                .as_deref()
                .and_then(|name| name.split_whitespace().next())
                .filter(|_| !own && !one_on_one);
            (Some(text), sender, own)
        }
    };
    let members: Vec<Value> = others(chat, me)
        .take(FACES)
        .map(|member| json!({"id": member.user_id, "name": member.display_name}))
        .collect();
    let picture = chat
        .picture_url
        .as_deref()
        .filter(|_| chat.kind == "group")
        .map(|url| {
            format!(
                "/api/avatars/{}",
                segment(&teams_core::chat_picture_key(url))
            )
        });
    json!({
        "id": chat.id,
        "title": chat.display_title(),
        "kind": chat.kind,
        "at": chat.preview_at.or(chat.last_message_at).map(time),
        "preview": preview,
        "preview_sender": preview_sender,
        "own_preview": own_preview,
        "unread": chat.unread,
        "muted": chat.muted,
        "members": members,
        "picture": picture,
    })
}

/// `GET /api/chats/{id}/messages?before=<RFC 3339>&limit=<1..100>`: oldest first.
pub async fn messages(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    uri: Uri,
) -> Response {
    let store = &state.store;
    let chat = match store.chat(&chat_id) {
        Ok(Some(chat)) => chat,
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem),
    };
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
    // One more than asked says whether older ones are left.
    let mut page = match store.messages(&chat_id, before, limit + 1) {
        Ok(page) => page,
        Err(problem) => return failed(problem),
    };
    let more = page.len() > limit;
    if more {
        page.remove(0);
    }
    let me = state.source.me_id();
    let messages: Vec<Value> = page
        .iter()
        .map(|record| message_json(state.source.as_ref(), record, me.as_deref(), &chat))
        .collect();
    json(json!({"messages": messages, "more": more}))
}

fn message_json(
    source: &dyn TeamsSource,
    record: &MessageRecord,
    me: Option<&str>,
    chat: &ChatRecord,
) -> Value {
    let extras = source.message_extras(record, me);
    let sizes = teams_core::images(record);
    let images: Vec<Value> = extras
        .images
        .iter()
        .map(|image| {
            let size = sizes.iter().find(|size| size.id == image.image_id);
            json!({
                "id": image.image_id,
                "alt": image.alt,
                "width": size.and_then(|size| size.width),
                "height": size.and_then(|size| size.height),
            })
        })
        .collect();
    let reactions: Vec<Value> = extras
        .reactions
        .iter()
        .map(|reaction| json!({"emoji": reaction.emoji, "count": reaction.count, "mine": reaction.mine}))
        .collect();
    let body = if record.deleted {
        json!([])
    } else {
        spans::message_body(record)
    };
    json!({
        "id": record.message_id,
        "sender_id": record.sender_id,
        "sender_name": record.sender_name,
        "at": time(record.created_at),
        "own": me.is_some() && record.sender_id.as_deref() == me,
        "edited": record.edited_at.is_some(),
        "deleted": record.deleted,
        "system": system_text(record, chat),
        "spans": body,
        "reactions": reactions,
        "images": images,
    })
}

/// A call or roster notice in Teams wording; `None` for a message someone wrote.
fn system_text(record: &MessageRecord, chat: &ChatRecord) -> Option<String> {
    if let Some(event) = teams_core::call_event(record) {
        return Some(event.plain_text());
    }
    let event = teams_core::roster_event::roster_event(record)?;
    Some(event.text(|user_id, name| {
        name.map(str::to_owned)
            .or_else(|| {
                chat.members
                    .iter()
                    .find(|member| member.user_id.is_some() && member.user_id.as_deref() == user_id)
                    .map(|member| member.display_name.clone())
            })
            .unwrap_or_else(|| UNKNOWN_USER.to_owned())
    }))
}

fn picture(bytes: Vec<u8>, content_type: &str) -> Response {
    let content_type = HeaderValue::from_str(content_type)
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    (
        [
            (CONTENT_TYPE, content_type),
            (
                CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=86400"),
            ),
            (
                CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(PICTURE_CSP),
            ),
            (
                axum::http::header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        bytes,
    )
        .into_response()
}

/// `GET /api/avatars/{user_id}`: 404 without stored bytes, and the page draws initials.
pub async fn avatar(State(state): State<Arc<WebState>>, Path(user_id): Path<String>) -> Response {
    match state.store.avatar(&user_id) {
        Ok(Some(store::AvatarRecord {
            bytes: Some(bytes),
            content_type,
            ..
        })) => picture(bytes, &content_type),
        Ok(_) => not_found(),
        Err(problem) => failed(problem),
    }
}

/// `GET /api/chats/{id}/messages/{mid}/images/{image_id}?edge=<64..2048>`
pub async fn image(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id, image_id)): Path<(String, String, String)>,
    uri: Uri,
) -> Response {
    let edge = match query(&uri, "edge").map(|text| text.parse::<u32>()) {
        None => DEFAULT_EDGE,
        Some(Ok(edge)) => edge.clamp(MIN_EDGE, MAX_EDGE),
        Some(Err(_)) => return error(StatusCode::BAD_REQUEST, "edge"),
    };
    let store = &state.store;
    let record = match store.messages_by_id(&chat_id, std::slice::from_ref(&message_id)) {
        Ok(mut found) => found.remove(&message_id).filter(|record| !record.deleted),
        Err(problem) => return failed(problem),
    };
    let Some(record) = record else {
        return not_found();
    };
    let images = teams_core::images(&record);
    let found = images.iter().find(|image| image.id == image_id);
    let Some(found) = found else {
        return not_found();
    };
    match state.source.image(&record, &found.id, edge).await {
        Ok(image) => picture(image.bytes, &image.mime_type),
        // Not connected (demo mode, or before sync starts): only what the store already holds.
        Err(SourceError::NotConnected) => cached(store, found.key()),
        Err(_) => error(StatusCode::BAD_GATEWAY, "image"),
    }
}

fn cached(store: &Store, key: &str) -> Response {
    match store.image(key) {
        Ok(Some(image)) => picture(image.bytes, &image.content_type),
        Ok(None) => not_found(),
        Err(problem) => failed(problem),
    }
}

#[derive(Deserialize)]
struct NewMessage {
    text: String,
}

fn not_signed_in() -> Response {
    error(StatusCode::SERVICE_UNAVAILABLE, "teams not signed in")
}

/// A failed write: the log line carries the error class only, never message text.
fn write_failed(what: &str, problem: &teams_core::Error) -> Response {
    log::warn!("web {what} failed: {}", crate::loggable(problem));
    error(StatusCode::BAD_GATEWAY, "teams")
}

/// Tells open pages. Nobody listening is normal, so the result is dropped.
fn changed(state: &WebState, chat: Option<&str>) {
    let _ = state.changes.send(Change {
        chat: chat.map(str::to_owned),
    });
}

/// `POST /api/chats/{id}/messages` `{"text"}`: sent as the agent's direct writes are, with no
/// review and not through the agent hub.
pub async fn send_message(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    let Ok(NewMessage { text }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "text");
    };
    if text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS {
        return error(StatusCode::BAD_REQUEST, "text");
    }
    let Some(engine) = state.engine.get() else {
        return not_signed_in();
    };
    let html = send_html(&Draft::from_markdown(text.trim()).to_html());
    match engine
        .send_message_with_extras(&chat_id, &html, None, &[], &MessageExtras::default())
        .await
    {
        Ok(sent) => {
            changed(&state, Some(&chat_id));
            changed(&state, None);
            (
                StatusCode::CREATED,
                [(CONTENT_TYPE, "application/json")],
                json!({"id": sent.message_id}).to_string(),
            )
                .into_response()
        }
        Err(problem) => write_failed("send", &problem),
    }
}

/// `POST /api/chats/{id}/read`
pub async fn mark_read(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
) -> Response {
    let Some(engine) = state.engine.get() else {
        return not_signed_in();
    };
    match engine.mark_read(&chat_id).await {
        Ok(()) => {
            changed(&state, None);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed("mark read", &problem),
    }
}

/// `PUT /api/chats/{id}/messages/{mid}/reactions/{emoji}`
pub async fn set_reaction(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id, emoji)): Path<(String, String, String)>,
) -> Response {
    react(&state, &chat_id, &message_id, &emoji, true).await
}

/// `DELETE /api/chats/{id}/messages/{mid}/reactions/{emoji}`
pub async fn unset_reaction(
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
    let Some(engine) = state.engine.get() else {
        return not_signed_in();
    };
    let value = crate::deliver::reaction_value(emoji);
    let done = if on {
        engine.set_reaction(chat_id, message_id, &value).await
    } else {
        engine.unset_reaction(chat_id, message_id, &value).await
    };
    match done {
        Ok(()) => {
            changed(state, Some(chat_id));
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed("reaction", &problem),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use agent_source::AppSource;
    use chrono::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::{OnceCell, broadcast};

    use super::*;
    use crate::web::{routes, session};

    async fn start(store: Store) -> (SocketAddr, String) {
        let store = Arc::new(store);
        let state = Arc::new(WebState {
            store: store.clone(),
            engine: OnceCell::new(),
            source: Arc::new(AppSource::new(store.clone())),
            token: "secret".to_owned(),
            changes: broadcast::channel(4).0,
            signed_in: Arc::new(|| Box::pin(async { false })),
        });
        let cookie = format!(
            "cookie: rt_session={}\r\n",
            session::key(&state.store).unwrap()
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, routes(state)).await });
        (addr, cookie)
    }

    fn demo_store() -> Store {
        let store = Store::open_in_memory().unwrap();
        crate::demo::fill(&store).unwrap();
        store
    }

    /// Status line, head (lowercased) and body.
    async fn get(addr: SocketAddr, path: &str, headers: &str) -> (String, String, Vec<u8>) {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        let split = answer
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let head = String::from_utf8_lossy(&answer[..split]).to_ascii_lowercase();
        let status = head.lines().next().unwrap_or_default().to_owned();
        (status, head, answer[split + 4..].to_vec())
    }

    async fn get_json(addr: SocketAddr, path: &str, cookie: &str) -> Value {
        let (status, _, body) = get(addr, path, cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{path}: {status}");
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn status_says_not_signed_in() {
        let (addr, cookie) = start(demo_store()).await;
        let status = get_json(addr, "/api/status", &cookie).await;
        assert_eq!(
            status,
            json!({"teams_signed_in": false, "me": {"id": "demo-me", "name": "Dana Demo"}})
        );
        let (signed_out, _, _) = get(addr, "/api/status", "").await;
        assert!(signed_out.starts_with("http/1.1 401"), "{signed_out}");
    }

    #[tokio::test]
    async fn sidebar_lists_demo_sections_in_order() {
        let (addr, cookie) = start(demo_store()).await;
        let sidebar = get_json(addr, "/api/sidebar", &cookie).await;
        let sections = sidebar["sections"].as_array().unwrap();
        let heads: Vec<(&str, &str)> = sections
            .iter()
            .map(|section| {
                (
                    section["title"].as_str().unwrap(),
                    section["chats"][0]["title"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            heads,
            [
                ("Favorites", "Mara Lindqvist"),
                ("Atlas", "Atlas core team"),
                ("Other chats", "Lunch crew"),
            ]
        );
        let lunch = &sections[2]["chats"][0];
        assert_eq!(lunch["preview"], "Twelve thirty works for me.");
        assert_eq!(lunch["preview_sender"], "Priya");
        assert_eq!(lunch["own_preview"], false);
        assert_eq!(
            lunch["members"],
            json!([{"id": "demo-lea", "name": "Lea Schneider"}, {"id": "demo-priya", "name": "Priya Nair"}])
        );
        let lea = sections[2]["chats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|chat| chat["title"] == "Lea Schneider")
            .unwrap();
        assert_eq!(lea["own_preview"], true);
        assert_eq!(lea["preview_sender"], Value::Null);
    }

    fn chat(id: &str, muted: bool) -> ChatRecord {
        ChatRecord {
            id: id.to_owned(),
            kind: "group".to_owned(),
            muted,
            ..ChatRecord::default()
        }
    }

    fn folder(id: &str, kind: &str, ids: &[&str]) -> FolderRecord {
        FolderRecord {
            id: id.to_owned(),
            name: id.to_owned(),
            kind: kind.to_owned(),
            expanded: true,
            conversation_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    fn layout(sections: &[Section]) -> Vec<(String, Vec<String>)> {
        sections
            .iter()
            .map(|section| {
                (
                    section.id.clone(),
                    section.chats.iter().map(|chat| chat.id.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn sections_follow_the_desktop_order() {
        let chats = [
            chat("a", false),
            chat("quiet", true),
            chat("b", false),
            chat("c", false),
        ];
        let owned = |list: &[(&str, &[&str])]| -> Vec<(String, Vec<String>)> {
            list.iter()
                .map(|(id, chats)| {
                    (
                        (*id).to_owned(),
                        chats.iter().map(|chat| (*chat).to_owned()).collect(),
                    )
                })
                .collect()
        };
        // No folders yet: the empty Favorites folder, then everything in Other chats.
        let fresh = sections(&chats, &[], false);
        assert_eq!(
            layout(&fresh),
            owned(&[("favorites", &[]), ("others", &["a", "quiet", "b", "c"])])
        );
        assert_eq!(fresh[0].title, "Favorites");
        let folders = [
            folder("muted-id", "MutedChats", &[]),
            folder("fav", "Favorites", &["c", "gone"]),
            folder("recent-id", "RecentChats", &[]),
            folder("work", "UserCreated", &["b", "c"]),
            folder("meeting-id", "MeetingChats", &[]),
        ];
        // A chat sits in the first folder that lists it; muted stays in Other chats by default.
        assert_eq!(
            layout(&sections(&chats, &folders, false)),
            owned(&[
                ("fav", &["c"]),
                ("recent-id", &["a", "quiet"]),
                ("work", &["b"]),
            ])
        );
        assert_eq!(
            layout(&sections(&chats, &folders, true)),
            owned(&[
                ("muted-id", &["quiet"]),
                ("fav", &["c"]),
                ("recent-id", &["a"]),
                ("work", &["b"]),
            ])
        );
        let titles: Vec<String> = sections(&chats, &folders, true)
            .into_iter()
            .map(|section| section.title)
            .collect();
        assert_eq!(titles, ["Muted", "fav", "Other chats", "work"]);
    }

    const RELEASE: &str = "19%3Ademo-release%40thread.v2";

    fn ids(page: &Value) -> Vec<String> {
        page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn messages_page_back() {
        let (addr, cookie) = start(demo_store()).await;
        let id = |n: u32| format!("19:demo-release@thread.v2-{n}");
        let newest = get_json(
            addr,
            &format!("/api/chats/{RELEASE}/messages?limit=2"),
            &cookie,
        )
        .await;
        assert_eq!(ids(&newest), [id(4), id(5)]);
        assert_eq!(newest["more"], true);
        let first_at = newest["messages"][0]["at"].as_str().unwrap();
        let older = get_json(
            addr,
            &format!("/api/chats/{RELEASE}/messages?limit=2&before={first_at}"),
            &cookie,
        )
        .await;
        assert_eq!(ids(&older), [id(2), id(3)]);
        assert_eq!(older["more"], true);
        let first_at = older["messages"][0]["at"].as_str().unwrap();
        let oldest = get_json(
            addr,
            &format!("/api/chats/{RELEASE}/messages?limit=2&before={first_at}"),
            &cookie,
        )
        .await;
        assert_eq!(ids(&oldest), [id(1)]);
        assert_eq!(oldest["more"], false);
        let all = get_json(addr, &format!("/api/chats/{RELEASE}/messages"), &cookie).await;
        let messages = all["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 5);
        let first = &messages[0];
        assert_eq!(first["sender_name"], "Mara Lindqvist");
        assert_eq!(first["own"], false);
        assert_eq!(first["system"], Value::Null);
        assert_eq!(
            first["reactions"],
            json!([{"emoji": "\u{1F44D}", "count": 2, "mine": false}])
        );
        assert_eq!(
            first["spans"][1],
            json!({"t": "b", "c": [{"t": "text", "v": "Thursday"}]})
        );
        assert_eq!(messages[3]["own"], true);
        let picture = &messages[2];
        assert_eq!(picture["reactions"][0]["mine"], true);
        let image_id = picture["images"][0]["id"].as_str().unwrap();
        assert_eq!(picture["images"][0]["alt"], "staging dashboard");
        let src = picture["spans"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|span| span["src"].as_str())
            .unwrap();
        assert!(src.ends_with(&format!("/images/{image_id}")), "{src}");
        let (status, head, body) = get(addr, src, &cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        assert!(head.contains("content-type: image/svg+xml"), "{head}");
        assert!(head.contains("x-content-type-options: nosniff"), "{head}");
        assert!(body.starts_with(b"<svg"));
        let (missing, _, _) = get(addr, &format!("{src}x"), &cookie).await;
        assert!(missing.starts_with("http/1.1 404"), "{missing}");
        let (bad, _, _) = get(
            addr,
            &format!("/api/chats/{RELEASE}/messages?before=yesterday"),
            &cookie,
        )
        .await;
        assert!(bad.starts_with("http/1.1 400"), "{bad}");
    }

    /// A forward puts its own pictures first in the image list: the body keeps their ids.
    #[tokio::test]
    async fn a_forward_keeps_the_image_ids_of_the_body() {
        let store = demo_store();
        let own = "https://demo.invalid/images/own.png";
        let forward = json!([{
            "content_type": "forwardedMessageReference",
            "name": null, "url": null, "text": null, "id": "9",
            "content": json!({
                "originalMessageId": "9",
                "originalMessageContent": "<p>first <img src=\"https://demo.invalid/images/forwarded.png\" alt=\"forwarded\"></p>",
                "originalConversationId": "19:demo-atlas@thread.v2",
                "originalSentDateTime": "2026-12-01T08:00:00.000+00:00",
                "originalMessageSender": {"user": {"id": "demo-mara", "displayName": "Mara Lindqvist"}}
            }).to_string()
        }]);
        store
            .upsert_messages(&[MessageRecord {
                conversation_id: "19:demo-lunch@thread.v2".to_owned(),
                message_id: "forward-1".to_owned(),
                sender_id: Some("demo-lea".to_owned()),
                sender_name: Some("Lea Schneider".to_owned()),
                created_at: Utc::now(),
                body_html: format!(
                    r#"<attachment id="9"></attachment><p>mine <img src="{own}" alt="own"></p>"#
                ),
                attachments_json: forward.to_string(),
                reactions_json: "[]".to_owned(),
                mentions_json: "[]".to_owned(),
                links_json: "[]".to_owned(),
                ..MessageRecord::default()
            }])
            .unwrap();
        store
            .put_image(
                &store::ImageRecord {
                    key: own.to_owned(),
                    bytes: b"<svg/>".to_vec(),
                    content_type: "image/svg+xml".to_owned(),
                    fetched_at: Utc::now(),
                },
                1 << 20,
            )
            .unwrap();
        let (addr, cookie) = start(store).await;
        let page = get_json(
            addr,
            "/api/chats/19%3Ademo-lunch%40thread.v2/messages?limit=1",
            &cookie,
        )
        .await;
        let message = &page["messages"][0];
        assert_eq!(message["id"], "forward-1");
        let listed: Vec<(&str, &str)> = message["images"]
            .as_array()
            .unwrap()
            .iter()
            .map(|image| {
                (
                    image["alt"].as_str().unwrap(),
                    image["id"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(listed[0].0, "forwarded");
        let own_id = listed[1].1;
        assert!(own_id.starts_with("1-"), "{own_id}");
        let src = message["spans"]
            .to_string()
            .split(r#""src":""#)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .map(str::to_owned)
            .unwrap();
        assert_eq!(
            src,
            format!("/api/chats/19%3Ademo-lunch%40thread.v2/messages/forward-1/images/{own_id}")
        );
        let (status, _, body) = get(addr, &src, &cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        assert_eq!(body, b"<svg/>");
    }

    #[tokio::test]
    async fn limit_is_clamped() {
        let store = demo_store();
        let start_at = Utc::now() - Duration::days(30);
        let many: Vec<MessageRecord> = (0..120)
            .map(|index| MessageRecord {
                conversation_id: "19:demo-release@thread.v2".to_owned(),
                message_id: format!("old-{index}"),
                created_at: start_at + Duration::minutes(index),
                body_html: "old".to_owned(),
                attachments_json: "[]".to_owned(),
                reactions_json: "[]".to_owned(),
                mentions_json: "[]".to_owned(),
                links_json: "[]".to_owned(),
                ..MessageRecord::default()
            })
            .collect();
        store.upsert_messages(&many).unwrap();
        let (addr, cookie) = start(store).await;
        let page = get_json(
            addr,
            &format!("/api/chats/{RELEASE}/messages?limit=1000"),
            &cookie,
        )
        .await;
        assert_eq!(page["messages"].as_array().unwrap().len(), 100);
        assert_eq!(page["more"], true);
        let default = get_json(addr, &format!("/api/chats/{RELEASE}/messages"), &cookie).await;
        assert_eq!(default["messages"].as_array().unwrap().len(), 50);
        let one = get_json(
            addr,
            &format!("/api/chats/{RELEASE}/messages?limit=0"),
            &cookie,
        )
        .await;
        assert_eq!(ids(&one), ["19:demo-release@thread.v2-5"]);
    }

    #[tokio::test]
    async fn avatar_404_without_record() {
        let store = demo_store();
        store
            .upsert_avatar(&store::AvatarRecord {
                user_id: "demo-mara".to_owned(),
                bytes: Some(b"jpeg bytes".to_vec()),
                content_type: "image/jpeg".to_owned(),
                fetched_at: Utc::now(),
            })
            .unwrap();
        let (addr, cookie) = start(store).await;
        let (status, _, _) = get(addr, "/api/avatars/demo-jonas", &cookie).await;
        assert!(status.starts_with("http/1.1 404"), "{status}");
        let (status, head, body) = get(addr, "/api/avatars/demo-mara", &cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        assert!(head.contains("content-type: image/jpeg"), "{head}");
        assert!(
            head.contains("cache-control: private, max-age=86400"),
            "{head}"
        );
        assert_eq!(body, b"jpeg bytes");
    }

    #[tokio::test]
    async fn unknown_chat_is_404() {
        let (addr, cookie) = start(demo_store()).await;
        for path in [
            "/api/chats/nope/messages",
            "/api/chats/nope/messages/1/images/0-00000000",
        ] {
            let (status, _, _) = get(addr, path, &cookie).await;
            assert!(status.starts_with("http/1.1 404"), "{path}: {status}");
        }
    }

    /// The status line and body of a write with a JSON body.
    async fn write(
        addr: SocketAddr,
        method: &str,
        path: &str,
        cookie: &str,
        body: &str,
    ) -> (String, String) {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{cookie}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
        (
            head.lines().next().unwrap_or_default().to_owned(),
            body.to_owned(),
        )
    }

    #[tokio::test]
    async fn send_before_sign_in_is_503() {
        let (addr, cookie) = start(demo_store()).await;
        let (status, body) = write(
            addr,
            "POST",
            "/api/chats/demo-1/messages",
            &cookie,
            r#"{"text":"hi"}"#,
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
        assert_eq!(body, r#"{"error":"teams not signed in"}"#);
        let (status, _) = write(addr, "POST", "/api/chats/demo-1/read", &cookie, "{}").await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
        let thumbs = "/api/chats/demo-1/messages/1/reactions/%F0%9F%91%8D";
        for method in ["PUT", "DELETE"] {
            let (status, _) = write(addr, method, thumbs, &cookie, "").await;
            assert!(status.starts_with("HTTP/1.1 503"), "{method}: {status}");
        }
    }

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
    async fn unsupported_reaction_is_400() {
        let (addr, cookie) = start(demo_store()).await;
        for method in ["PUT", "DELETE"] {
            let path = "/api/chats/demo-1/messages/1/reactions/not%20an%20emoji";
            let (status, _) = write(addr, method, path, &cookie, "").await;
            assert!(status.starts_with("HTTP/1.1 400"), "{method}: {status}");
        }
    }
}
