//! What the web app needs whatever its features are: status, message pages, sync, read marks,
//! avatars and images, and the answers every route builds on. Every route here sits behind the
//! session layer. Nothing here logs message content.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, SecondsFormat, Utc};
use mcp::{SourceError, TeamsSource};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use store::{MemberRecord, MessageRecord, Store};
use teams_core::{ReactionInfo, ReactionSummary};

use super::teams::{self, Failure, Read, Sent};
use super::{Change, WebState, features, spans};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
const DEFAULT_EDGE: u32 = 1200;
const MIN_EDGE: u32 = 64;
const MAX_EDGE: u32 = 2048;
/// Reads of older history for one request, when what Teams answers has nothing to show.
pub(crate) const MAX_OLDER_READS: usize = 3;
const UNKNOWN_USER: &str = "Unknown user";
/// A reaction by someone nobody can name, as in the activity feed.
const UNKNOWN_REACTOR: &str = "Unknown";
/// Pictures are other people's bytes: never run as a page, never sniffed into one.
const PICTURE_CSP: &str = "default-src 'none'";
/// A GIF past these is scaled to a still frame instead: past the limits of
/// `agent_source::image_scale`, or a canvas large enough to kill a phone's tab.
const MAX_GIF_BYTES: usize = 3_750_000;
const MAX_GIF_EDGE: u32 = 2048;

pub(crate) fn json(value: Value) -> Response {
    ([(CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

pub(crate) fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        json!({"error": message}).to_string(),
    )
        .into_response()
}

pub(crate) fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not found")
}

pub(crate) fn failed(problem: store::Error) -> Response {
    log::error!("web api: {problem}");
    error(StatusCode::INTERNAL_SERVER_ERROR, "store")
}

pub(crate) fn time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The decoded value of `key` in the query. `+` stays a plus, so a raw RFC 3339 offset works.
pub(crate) fn query(uri: &Uri, key: &str) -> Option<String> {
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
    let teams = state.core();
    let read = || stored_page(store, &chat_id, before, limit, teams.is_some());
    let mut page = match read() {
        Ok(page) => page,
        Err(problem) => return failed(problem),
    };
    // The store ran out: ask Teams, which may answer pages that hold nothing to show.
    for _ in 0..MAX_OLDER_READS {
        let Some(teams) = teams.as_ref().filter(|_| page.ran_out) else {
            break;
        };
        if let Err(failure) = teams::read(&state, teams, Read::Older(chat_id.clone())).await {
            return refused(failure);
        }
        page = match read() {
            Ok(page) => page,
            Err(problem) => return failed(problem),
        };
    }
    let me = state.source.me_id();
    let messages: Vec<Value> = page
        .messages
        .iter()
        .map(|record| message_json(&state, record, me.as_deref(), &chat.members))
        .collect();
    json(json!({"messages": messages, "more": page.more}))
}

pub(crate) struct StoredPage {
    pub(crate) messages: Vec<MessageRecord>,
    /// There are older ones, stored or in Teams.
    pub(crate) more: bool,
    /// Nothing stored to show, and Teams has more.
    pub(crate) ran_out: bool,
}

/// Up to `limit` stored messages before `before`. `live`: Teams can be asked, so messages stored
/// before a gap wait until paging back reaches them, and `more` counts what Teams still has.
/// Else only the store counts.
pub(crate) fn stored_page(
    store: &Store,
    chat_id: &str,
    before: Option<DateTime<Utc>>,
    limit: usize,
    live: bool,
) -> Result<StoredPage, store::Error> {
    // One more than asked says whether older ones are left.
    let mut page = store.messages(chat_id, before, limit + 1)?;
    let mut left_in_teams = false;
    // The newest page of a chat never read is left to the sync the page asks for.
    let mut may_ask = before.is_some();
    if live {
        let sync = store.sync_state(chat_id)?;
        may_ask |= sync.is_some();
        let sync = sync.unwrap_or_default();
        // Not `without_islands`: it keeps old messages edited since, and paging back from one of
        // those would skip the gap.
        page.retain(|record| {
            sync.oldest_loaded
                .is_none_or(|oldest| record.created_at >= oldest)
        });
        left_in_teams = sync.has_more;
    }
    let left_in_store = page.len() > limit;
    if left_in_store {
        page.remove(0);
    }
    Ok(StoredPage {
        more: left_in_store || left_in_teams,
        ran_out: page.is_empty() && left_in_teams && may_ask,
        messages: page,
    })
}

/// One message for the page, with what the features add to it. `members` name the people of
/// roster notices.
pub(crate) fn message_json(
    state: &Arc<WebState>,
    record: &MessageRecord,
    me: Option<&str>,
    members: &[MemberRecord],
) -> Value {
    let source = &state.source;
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
    // Not `extras.reactions`: those have no people.
    let summaries = teams_core::reaction_summaries(record, me);
    let names = reactor_names(&state.store, &summaries, me);
    let reactions: Vec<Value> = summaries
        .iter()
        .zip(names)
        .map(|(reaction, names)| {
            json!({
                "emoji": reaction.emoji,
                // The name of an organisation's own emoji, whose `emoji` is a raw key.
                "label": chatsvc::custom_emoji(&reaction.emoji).map(|emoji| emoji.name),
                "count": reaction.count,
                "mine": reaction.mine,
                // Whether `set_reaction` takes it.
                "supported": source.reaction_supported(&reaction.emoji),
                "names": names,
            })
        })
        .collect();
    let body = if record.deleted {
        json!([])
    } else {
        spans::message_body(record)
    };
    let mut message = json!({
        "id": record.message_id,
        "sender_id": record.sender_id,
        "sender_name": record.sender_name,
        "at": time(record.created_at),
        "own": me.is_some() && record.sender_id.as_deref() == me,
        "edited": record.edited_at.is_some(),
        "deleted": record.deleted,
        "system": system_text(record, members),
        "spans": body,
        "reactions": reactions,
        "images": images,
    });
    if let Some(fields) = message.as_object_mut() {
        features::decorate(state, record, fields);
    }
    message
}

/// Who is behind each of `summaries`: "You" first, then the others as stored. A name Teams did
/// not send is the store's name for that user, as for a sender without one.
fn reactor_names(
    store: &Store,
    summaries: &[ReactionSummary],
    me: Option<&str>,
) -> Vec<Vec<String>> {
    fn stored(reactor: &ReactionInfo) -> Option<&str> {
        reactor.user_name.as_deref().filter(|name| !name.is_empty())
    }
    let unnamed: Vec<String> = summaries
        .iter()
        .flat_map(|summary| &summary.reactors)
        .filter(|reactor| stored(reactor).is_none())
        .filter_map(|reactor| reactor.user_id.clone())
        .collect();
    let found = store.display_names(&unnamed).unwrap_or_default();
    let is_me = |reactor: &ReactionInfo| me.is_some() && reactor.user_id.as_deref() == me;
    let name = |reactor: &ReactionInfo| {
        if is_me(reactor) {
            return "You".to_owned();
        }
        stored(reactor)
            .or_else(|| {
                let user_id = reactor.user_id.as_ref()?;
                found.get(user_id).map(String::as_str)
            })
            .unwrap_or(UNKNOWN_REACTOR)
            .to_owned()
    };
    summaries
        .iter()
        .map(|summary| {
            let mut reactors: Vec<&ReactionInfo> = summary.reactors.iter().collect();
            reactors.sort_by_key(|reactor| !is_me(reactor));
            reactors.into_iter().map(name).collect()
        })
        .collect()
}

/// A call or roster notice in Teams wording; `None` for a message someone wrote.
fn system_text(record: &MessageRecord, members: &[MemberRecord]) -> Option<String> {
    if let Some(event) = teams_core::call_event(record) {
        return Some(event.plain_text());
    }
    let event = teams_core::roster_event::roster_event(record)?;
    Some(event.text(|user_id, name| {
        name.map(str::to_owned)
            .or_else(|| {
                members
                    .iter()
                    .find(|member| member.user_id.is_some() && member.user_id.as_deref() == user_id)
                    .map(|member| member.display_name.clone())
            })
            .unwrap_or_else(|| UNKNOWN_USER.to_owned())
    }))
}

/// Another host said what its bytes are: anything but a picture would be a page of this origin
/// (a form, a refresh), and an SVG is a document too. Those go out as plain bytes.
fn picture_type(kind: &str) -> &str {
    let lower = kind.trim().to_ascii_lowercase();
    let picture = lower.starts_with("image/") && !lower.starts_with("image/svg");
    if picture {
        kind
    } else {
        "application/octet-stream"
    }
}

pub(crate) fn picture(bytes: Vec<u8>, content_type: &str) -> Response {
    let content_type = HeaderValue::from_str(picture_type(content_type))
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

/// 404 for a picture Teams has not got, which a page opened again within `cache` does not ask for.
pub(crate) fn no_picture(cache: &'static str) -> Response {
    let mut answer = not_found();
    answer
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    answer
}

/// `GET /api/avatars/{user_id}`: 404 without stored bytes, and the page draws initials.
pub async fn avatar(State(state): State<Arc<WebState>>, Path(user_id): Path<String>) -> Response {
    match state.store.avatar(&user_id) {
        Ok(Some(store::AvatarRecord {
            bytes: Some(bytes),
            content_type,
            ..
        })) => picture(bytes, &content_type),
        // Teams has no photo of them: a page opened again soon does not ask again. Shorter than
        // the hour after which the server tries a missing picture again.
        Ok(Some(_)) => no_picture("private, max-age=600"),
        // Not fetched yet: it may come any moment.
        Ok(None) => not_found(),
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
    if let Some(gif) = stored_gif(&state, found.key()) {
        return gif;
    }
    match state.source.image(&record, &found.id, edge).await {
        // The first request is the one that stores it.
        Ok(image) => stored_gif(&state, found.key())
            .unwrap_or_else(|| picture(image.bytes, &image.mime_type)),
        // Not connected (demo mode, or before sync starts): only what the store already holds.
        Err(SourceError::NotConnected) => cached(store, found.key()),
        Err(_) => error(StatusCode::BAD_GATEWAY, "image"),
    }
}

/// The stored bytes of a GIF as they are: scaling keeps only the first frame.
fn stored_gif(state: &WebState, key: &str) -> Option<Response> {
    let bytes = state.store.image(key).ok().flatten()?.bytes;
    let is_gif = bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a");
    if !is_gif || bytes.len() > MAX_GIF_BYTES {
        return None;
    }
    let (width, height) = state.source.image_dimensions(&bytes)?;
    (width.max(height) <= MAX_GIF_EDGE).then(|| picture(bytes, "image/gif"))
}

fn cached(store: &Store, key: &str) -> Response {
    match store.image(key) {
        Ok(Some(image)) => picture(image.bytes, &image.content_type),
        Ok(None) => not_found(),
        Err(problem) => failed(problem),
    }
}

/// The page's composer reads these texts: only an answer it knows means "not sent".
const NOT_SENT: &str = "not sent";
const MAYBE_SENT: &str = "maybe sent";

pub(crate) fn refused(failure: Failure) -> Response {
    match failure {
        Failure::NotSignedIn => error(StatusCode::SERVICE_UNAVAILABLE, "teams not signed in"),
        Failure::UnknownChat => not_found(),
        Failure::Teams => error(StatusCode::BAD_GATEWAY, "teams"),
        Failure::Mentions => error(StatusCode::BAD_REQUEST, "mentions"),
        Failure::NoId => error(StatusCode::BAD_REQUEST, "id"),
    }
}

/// A failed write: the log line carries the error class only, never message text.
pub(crate) fn write_failed(what: &str, problem: &teams_core::Error) -> Response {
    log::warn!("web {what} failed: {}", crate::loggable(problem));
    refused(Failure::from(problem))
}

/// The answer to a write that went through `send_once`: 201 is sent and 504 may have been sent;
/// the page may offer a second try after any other answer of this server.
pub(crate) fn sent_answer(sent: Sent) -> Response {
    match sent {
        Sent::Yes { id } => (
            StatusCode::CREATED,
            [(CONTENT_TYPE, "application/json")],
            json!({"id": id}).to_string(),
        )
            .into_response(),
        Sent::No(failure @ (Failure::NotSignedIn | Failure::Mentions | Failure::NoId)) => {
            refused(failure)
        }
        Sent::No(_) => error(StatusCode::BAD_GATEWAY, NOT_SENT),
        Sent::Maybe => error(StatusCode::GATEWAY_TIMEOUT, MAYBE_SENT),
    }
}

/// Tells open pages. Nobody listening is normal, so the result is dropped.
pub(crate) fn changed(state: &WebState, change: Change) {
    let _ = state.changes.send(change);
}

/// `POST /api/chats/{id}/sync`: reads the messages the store lacks from Teams. `synced` is false
/// while there is no Teams to ask (demo mode, or before sign-in); a failed read is an error.
pub async fn sync(State(state): State<Arc<WebState>>, Path(chat_id): Path<String>) -> Response {
    let Some(teams) = state.core() else {
        return json(json!({"synced": false}));
    };
    match teams::read(&state, &teams, Read::Newer(chat_id)).await {
        Ok(()) => json(json!({"synced": true})),
        Err(failure) => refused(failure),
    }
}

/// `POST /api/chats/{id}/read`
pub async fn mark_read(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
) -> Response {
    let Some(teams) = state.core() else {
        return refused(Failure::NotSignedIn);
    };
    match teams.mark_read(&chat_id).await {
        Ok(()) => {
            changed(&state, Change::List);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed("mark read", &problem),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use chrono::Duration;
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{Fake, numbered};
    use crate::web::spans::segment;
    use crate::web::testing::{
        LIVE, demo_store, get, get_json, post, serve, start, start_live, state_on, write,
    };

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
            json!([{"emoji": "\u{1F44D}", "label": null, "count": 2, "mine": false, "supported": true, "names": ["Jonas Ortega", "Lea Schneider"]}])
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
        assert!(head.contains("content-type: image/png"), "{head}");
        assert!(head.contains("x-content-type-options: nosniff"), "{head}");
        assert!(body.starts_with(b"\x89PNG"));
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
    async fn a_custom_emoji_reaction_has_a_label() {
        let store = demo_store();
        let key = "party-cat;0-demo-d1-0123456789abcdef";
        store
            .upsert_messages(&[MessageRecord {
                conversation_id: "19:demo-lunch@thread.v2".to_owned(),
                message_id: "custom-1".to_owned(),
                created_at: Utc::now(),
                body_html: "<p>hi</p>".to_owned(),
                attachments_json: "[]".to_owned(),
                reactions_json: json!([{"reaction_type": key, "user_id": "demo-lea", "user_name": "Lea Schneider"}])
                    .to_string(),
                mentions_json: "[]".to_owned(),
                links_json: "[]".to_owned(),
                ..MessageRecord::default()
            }])
            .unwrap();
        let (addr, cookie) = start(store).await;
        let path = "/api/chats/19%3Ademo-lunch%40thread.v2/messages?limit=1";
        let page = get_json(addr, path, &cookie).await;
        assert_eq!(
            page["messages"][0]["reactions"],
            json!([{"emoji": key, "label": "party-cat", "count": 1, "mine": false, "supported": false, "names": ["Lea Schneider"]}])
        );
    }

    /// The page shows who reacted: me first, a name Teams did not send looked up by user id.
    #[tokio::test]
    async fn a_reaction_names_the_people_behind_it() {
        let store = demo_store();
        let reactions = json!([
            {"reaction_type": "like", "user_id": "demo-lea", "user_name": "Lea Schneider"},
            {"reaction_type": "like", "user_id": "demo-me", "user_name": "Dana Demo"},
            {"reaction_type": "like", "user_id": "demo-jonas"},
            {"reaction_type": "like", "user_id": "demo-nobody", "user_name": ""},
            {"reaction_type": "like"}
        ]);
        store
            .upsert_messages(&[MessageRecord {
                conversation_id: "19:demo-lunch@thread.v2".to_owned(),
                message_id: "reacted-1".to_owned(),
                created_at: Utc::now(),
                body_html: "<p>hi</p>".to_owned(),
                attachments_json: "[]".to_owned(),
                reactions_json: reactions.to_string(),
                mentions_json: "[]".to_owned(),
                links_json: "[]".to_owned(),
                ..MessageRecord::default()
            }])
            .unwrap();
        let (addr, cookie) = start(store).await;
        let path = "/api/chats/19%3Ademo-lunch%40thread.v2/messages?limit=1";
        let page = get_json(addr, path, &cookie).await;
        let reaction = &page["messages"][0]["reactions"][0];
        assert_eq!(reaction["count"], 5);
        assert_eq!(
            reaction["names"],
            json!(["You", "Lea Schneider", "Jonas Ortega", "Unknown", "Unknown"])
        );
    }

    /// A signed-in browser that never answers: what is stored must do.
    struct SilentBrowser;

    impl ::session::Transport for SilentBrowser {
        fn check(&self) -> ::session::BoxFuture<'_, ::session::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn open(
            &self,
            _: ::session::App,
            _: bool,
        ) -> ::session::BoxFuture<'_, ::session::Result<Option<::session::OpenedTab>>> {
            Box::pin(async { Ok(None) })
        }

        fn wake(&self, _: ::session::App) -> ::session::BoxFuture<'_, ::session::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn diagnose(
            &self,
            _: &'static [::session::App],
        ) -> ::session::BoxFuture<'_, ::session::Result<::session::Diagnosis>> {
            Box::pin(async { Ok(::session::Diagnosis::default()) })
        }
    }

    #[tokio::test]
    async fn a_gif_keeps_its_frames() {
        let store = Arc::new(demo_store());
        let state = state_on(store.clone());
        let transport = Arc::new(SilentBrowser);
        let session =
            ::session::Session::with_transport(transport, ::session::SessionConfig::default())
                .await
                .unwrap();
        let engine = crate::Engine::new(graph::Graph::new(session), store.clone());
        assert!(state.source.set_engine(Arc::new(engine)));
        // Two 1 x 1 frames, red then blue.
        let frame = |color: [u8; 3]| {
            let mut bytes = b"\x21\xf9\x04\x00\x0a\x00\x00\x00".to_vec();
            bytes.extend(b"\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x80");
            bytes.extend(color);
            bytes.extend(b"\x00\x00\x00\x02\x02\x44\x01\x00");
            bytes
        };
        let mut gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        gif.extend(frame([255, 0, 0]));
        gif.extend(frame([0, 0, 255]));
        gif.push(b';');
        let mut too_big = gif.clone();
        too_big.resize(MAX_GIF_BYTES + 1, 0);
        let (addr, cookie) = serve(state).await;
        let page = get_json(addr, &format!("/api/chats/{RELEASE}/messages"), &cookie).await;
        let message = &page["messages"][2];
        let (chat, id) = ("19:demo-release@thread.v2", message["id"].as_str().unwrap());
        let record = store.messages_by_id(chat, &[id.to_owned()]).unwrap();
        let key = teams_core::images(&record[id])[0].key().to_owned();
        let image = message["images"][0]["id"].as_str().unwrap();
        let src = format!(
            "/api/chats/{RELEASE}/messages/{}/images/{image}",
            segment(id)
        );
        // A small file whose canvas is 4096 wide.
        let mut wide = gif.clone();
        wide[6..8].copy_from_slice(&4096u16.to_le_bytes());
        for (bytes, kind) in [
            (gif, "image/gif"),
            (too_big, "image/jpeg"),
            (wide, "image/png"),
        ] {
            let stored = store::ImageRecord {
                key: key.clone(),
                bytes: bytes.clone(),
                // Teams does not always say what it is.
                content_type: String::new(),
                fetched_at: Utc::now(),
            };
            store.put_image(&stored, 1 << 30).unwrap();
            let (status, head, body) = get(addr, &src, &cookie).await;
            assert!(status.starts_with("http/1.1 200"), "{status}");
            assert!(head.contains(&format!("content-type: {kind}")), "{head}");
            assert!(head.contains("x-content-type-options: nosniff"), "{head}");
            assert_eq!(body == bytes, kind == "image/gif");
        }
    }

    #[test]
    fn only_a_picture_keeps_its_type() {
        assert_eq!(picture_type("image/png"), "image/png");
        assert_eq!(picture_type("IMAGE/JPEG"), "IMAGE/JPEG");
        for kind in [
            "text/html",
            "image/svg+xml",
            "application/xhtml+xml",
            "",
            " text/html",
        ] {
            assert_eq!(picture_type(kind), "application/octet-stream", "{kind}");
        }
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
        store
            .upsert_avatar(&store::AvatarRecord {
                user_id: "demo-priya".to_owned(),
                bytes: None,
                content_type: String::new(),
                fetched_at: Utc::now(),
            })
            .unwrap();
        let (addr, cookie) = start(store).await;
        let (status, head, _) = get(addr, "/api/avatars/demo-jonas", &cookie).await;
        assert!(status.starts_with("http/1.1 404"), "{status}");
        // Not asked yet: the page must be able to ask again soon.
        assert!(!head.contains("cache-control"), "{head}");
        let (status, head, _) = get(addr, "/api/avatars/demo-priya", &cookie).await;
        assert!(status.starts_with("http/1.1 404"), "{status}");
        assert!(
            head.contains("cache-control: private, max-age=600"),
            "{head}"
        );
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

    fn numbers(page: &Value) -> Vec<u32> {
        ids(page)
            .iter()
            .map(|id| id.trim_start_matches('m').parse().unwrap())
            .collect()
    }

    /// Every message a page reaches by scrolling up, newest page first.
    async fn scroll_up(addr: SocketAddr, cookie: &str) -> Vec<Vec<u32>> {
        let mut pages = Vec::new();
        let mut path = format!("{LIVE}/messages?limit=50");
        loop {
            let page = get_json(addr, &path, cookie).await;
            pages.push(numbers(&page));
            if page["more"] == false {
                return pages;
            }
            let first = page["messages"][0]["at"].as_str().unwrap();
            path = format!("{LIVE}/messages?limit=50&before={first}");
        }
    }

    #[tokio::test]
    async fn a_sync_brings_what_the_store_lacks() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(numbered(3));
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let messages = format!("{LIVE}/messages");
        let stored = get_json(addr, &messages, &cookie).await;
        assert_eq!(stored, json!({"messages": [], "more": true}));
        assert_eq!(*fake.chat_calls.lock().unwrap(), 0, "the store answers");
        let (status, body) = post(addr, &cookie, "sync", "").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(body, r#"{"synced":true}"#);
        let synced = get_json(addr, &messages, &cookie).await;
        assert_eq!(numbers(&synced), [1, 2, 3]);
        assert_eq!(synced["more"], false);
        let (status, _) = post(addr, &cookie, "read", "").await;
        assert!(status.starts_with("HTTP/1.1 204"), "{status}");
        assert!(
            fake.calls()
                .iter()
                .any(|call| call.starts_with("read horizon"))
        );
    }

    #[tokio::test]
    async fn without_teams_a_sync_changes_nothing_and_is_no_error() {
        let (addr, cookie) = start(demo_store()).await;
        let path = format!("/api/chats/{RELEASE}/sync");
        let (status, body) = write(addr, "POST", &path, &cookie, "").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(body, r#"{"synced":false}"#);
    }

    #[tokio::test]
    async fn a_failed_sync_says_so() {
        let fake = Arc::new(Fake::default());
        *fake.chat_messages_fail.lock().unwrap() = true;
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (status, body) = post(addr, &cookie, "sync", "").await;
        assert!(status.starts_with("HTTP/1.1 502"), "{status}");
        assert_eq!(body, r#"{"error":"teams"}"#);
        // The next one is a new read, not the old answer.
        *fake.chat_messages_fail.lock().unwrap() = false;
        let (status, _) = post(addr, &cookie, "sync", "").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        let (status, _) = write(addr, "POST", "/api/chats/nope/sync", &cookie, "").await;
        assert!(status.starts_with("HTTP/1.1 404"), "{status}");
    }

    #[tokio::test]
    async fn requests_for_one_chat_share_a_sync() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(numbered(3));
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.chat_page_gate.lock().unwrap() = Some(gate.clone());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let held = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert_eq!(*fake.chat_calls.lock().unwrap(), 1);
            gate.notify_one();
        };
        let (one, two, three, ()) = tokio::join!(
            post(addr, &cookie, "sync", ""),
            post(addr, &cookie, "sync", ""),
            post(addr, &cookie, "sync", ""),
            held
        );
        for (status, body) in [one, two, three] {
            assert!(status.starts_with("HTTP/1.1 200"), "{status}");
            assert_eq!(body, r#"{"synced":true}"#);
        }
        // The two that joined read once more after it, together unless one came late.
        let calls = *fake.chat_calls.lock().unwrap();
        assert!((2..=3).contains(&calls), "{calls}");
    }

    /// A sync that joins one under way gets an answer from a read that started after it asked:
    /// the page marks the chat read on it.
    #[tokio::test]
    async fn a_joined_sync_also_has_what_arrived_before_it_asked() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(numbered(3));
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.chat_page_gate.lock().unwrap() = Some(gate.clone());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let first = tokio::spawn({
            let cookie = cookie.clone();
            async move { post(addr, &cookie, "sync", "").await }
        });
        // The first read has the chat's page and waits.
        while *fake.chat_calls.lock().unwrap() == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        fake.set_chat_messages(numbered(4));
        let second = tokio::spawn(async move { post(addr, &cookie, "sync", "").await });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        gate.notify_one();
        let (status, _) = second.await.unwrap();
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        let stored = store.messages(crate::web::fake::CHAT, None, 10).unwrap();
        assert_eq!(
            stored.len(),
            4,
            "the second answer comes after m4 is stored"
        );
        assert!(first.await.unwrap().0.starts_with("HTTP/1.1 200"));
    }

    #[tokio::test]
    async fn paging_back_goes_on_in_teams() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(numbered(120));
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        post(addr, &cookie, "sync", "").await;
        let pages = scroll_up(addr, &cookie).await;
        let expected: Vec<Vec<u32>> = vec![
            (71..=120).collect(),
            (21..=70).collect(),
            (1..=20).collect(),
        ];
        assert_eq!(pages, expected);
    }

    /// The server was down while more arrived than one catch-up reads: the messages stored before
    /// must not look like they follow the newest ones.
    #[tokio::test]
    async fn paging_back_leaves_no_gap() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(numbered(8));
        let config = SyncConfig {
            page_size: 10,
            max_catch_up_pages: 2,
            ..SyncConfig::default()
        };
        let (addr, cookie, _) = start_live(&fake, config).await;
        post(addr, &cookie, "sync", "").await;
        fake.set_chat_messages(numbered(60));
        post(addr, &cookie, "sync", "").await;
        let pages = scroll_up(addr, &cookie).await;
        assert_eq!(pages[0], (41..=60).collect::<Vec<u32>>());
        let mut all: Vec<u32> = pages.concat();
        all.sort_unstable();
        assert_eq!(all, (1..=60).collect::<Vec<u32>>());
    }

    #[tokio::test]
    async fn a_failed_older_read_is_not_the_end_of_the_chat() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(numbered(60));
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        post(addr, &cookie, "sync", "").await;
        let newest = get_json(addr, &format!("{LIVE}/messages"), &cookie).await;
        *fake.chat_messages_fail.lock().unwrap() = true;
        let first = newest["messages"][0]["at"].as_str().unwrap();
        let older = format!("{LIVE}/messages?before={first}");
        let (status, _, _) = get(addr, &older, &cookie).await;
        assert!(status.starts_with("http/1.1 502"), "{status}");
        *fake.chat_messages_fail.lock().unwrap() = false;
        let page = get_json(addr, &older, &cookie).await;
        assert_eq!(numbers(&page), (1..=10).collect::<Vec<u32>>());
    }
}
