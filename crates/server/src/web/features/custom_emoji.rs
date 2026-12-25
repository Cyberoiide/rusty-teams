//! The user's own emoji pack, and custom emoji others send: the formats teams-lite writes and
//! reads, so both clients draw each other's emoji.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use store::MessageRecord;
use teams_core::{BoxFuture, ImageRef, Remote, Result};

use super::for_engines;
use crate::web::api::{
    changed, error, failed, json, no_picture, not_found, picture, query, refused, sent_answer,
    write_failed,
};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, send_once};
use crate::web::{Change, WebState};

mod demo;
mod import;
mod pack;

pub use import::import;
use pack::*;

const TABLE: &str = "CREATE TABLE IF NOT EXISTS custom_emoji (
    name         TEXT PRIMARY KEY,
    alias_of     TEXT NOT NULL DEFAULT '',
    content_type TEXT NOT NULL DEFAULT '',
    bytes        BLOB,
    width        INTEGER NOT NULL DEFAULT 0,
    height       INTEGER NOT NULL DEFAULT 0,
    source       TEXT NOT NULL DEFAULT '',
    added_ms     INTEGER NOT NULL DEFAULT 0
);";
/// The art as base64 in JSON, with room to spare.
const MAX_BODY_BYTES: usize = 256 * 1024;
const KEY_PREFIX: &str = "tlcustom-";
const UNNAMED: &str = "custom emoji";
/// How long to wait for a picture another request is fetching: `IN_FLIGHT_TRIES` x `IN_FLIGHT_WAIT`.
const IN_FLIGHT_TRIES: usize = 5;
const IN_FLIGHT_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route(
                "/api/custom-emoji",
                get(list)
                    .post(add)
                    .delete(remove)
                    .layer(DefaultBodyLimit::max(MAX_BODY_BYTES)),
            )
            .route("/api/custom-emoji/remote", get(remote))
            .route("/api/custom-emoji/{name}/art", get(art))
            .route(
                "/api/chats/{id}/messages/{mid}/custom-reactions",
                put(add_reaction).delete(remove_reaction),
            )
    }

    fn tables(&self) -> &'static str {
        TABLE
    }

    fn demo(&self, state: &Arc<WebState>) -> store::Result<()> {
        demo::fill(state)
    }

    fn decorate(&self, _: &Arc<WebState>, _: &MessageRecord, message: &mut Map<String, Value>) {
        if let Some(spans) = message.get_mut("spans") {
            let mut emoji = 0;
            let only_emoji = mark_art(spans, &mut emoji);
            if only_emoji && emoji > 0 {
                message.insert("jumbo".into(), Value::Bool(true));
            }
        }
        let reactions = message.get_mut("reactions").and_then(Value::as_array_mut);
        for reaction in reactions.into_iter().flatten() {
            let Some(reaction) = reaction.as_object_mut() else {
                continue;
            };
            let emoji = reaction.get("emoji").and_then(Value::as_str);
            let Some((url, name)) = emoji.and_then(parse_key) else {
                continue;
            };
            let label = json!(name.unwrap_or(UNNAMED));
            reaction.insert("custom".into(), Value::Bool(true));
            reaction.insert("label".into(), label);
            if let Some(url) = url.filter(|url| chatsvc::is_ams_object_url(url)) {
                reaction.insert("art".into(), json!(art_path(&url)));
            }
        }
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    /// Puts `bytes` in AMS, readable by the members of `chat`; gives the object id.
    fn upload_emoji<'a>(
        &'a self,
        chat: &'a str,
        bytes: &'a [u8],
        filename: &'a str,
    ) -> BoxFuture<'a, Result<String>>;
    fn react_custom<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        key: &'a str,
        on: bool,
    ) -> BoxFuture<'a, Result<()>>;
    /// Reads the picture at `url` into the store's image cache. `false`: another fetch of it is
    /// still running.
    fn fetch_emoji<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<bool>>;
}

for_engines!(impl Calls {
    fn upload_emoji<'a>(
        &'a self,
        chat: &'a str,
        bytes: &'a [u8],
        filename: &'a str,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let uploaded = self.remote().upload_ams_image(chat, bytes, filename).await?;
            Ok(uploaded.object_id)
        })
    }
    fn react_custom<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        key: &'a str,
        on: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if !on {
                return self.unset_reaction(chat, message, key).await;
            }
            self.post_reaction(chat, message, key).await?;
            // The reaction is set. An error here would have the user react a second time.
            if let Err(problem) = self.refresh_message(chat, message).await {
                log::warn!(
                    "message not read after a custom reaction: {}",
                    crate::loggable(&problem)
                );
            }
            Ok(())
        })
    }
    fn fetch_emoji<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            let image = ImageRef {
                id: String::new(),
                url: url.to_owned(),
                width: None,
                height: None,
                alt: None,
            };
            let path = self.fetch_image(&image).await?;
            Ok(path.is_some() || self.store().has_image(url)?)
        })
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// Rewrites a message on its way out: `:name:` of the pack becomes the picture teams-lite reads,
/// uploaded to `conversation`. Every message with text of the user goes through here before it is
/// sent or saved: sends, replies, edits and channel posts. Gives the HTML and the ids of the AMS
/// objects it shows, which the send passes on as `amsreferences`. An error means nothing was sent.
pub async fn outgoing_html(
    state: &Arc<WebState>,
    conversation: &str,
    html: String,
) -> std::result::Result<(String, Vec<String>), Failure> {
    let found = match art_in(state, &html) {
        Ok(found) => found,
        Err(problem) => {
            log::error!("web custom emoji: {problem}");
            return Err(Failure::Teams);
        }
    };
    if found.is_empty() {
        return Ok((html, Vec::new()));
    }
    let Some(teams) = teams(state) else {
        return Err(Failure::NotSignedIn);
    };
    with_art(&*teams, conversation, &html, &found).await
}

/// Whether `outgoing_html` would put a picture into `html`: for a write that cannot carry one, and
/// must not post a bare `:name:` in its place.
pub fn has_codes(state: &WebState, html: &str) -> std::result::Result<bool, Failure> {
    match art_in(state, html) {
        Ok(found) => Ok(!found.is_empty()),
        Err(problem) => {
            log::error!("web custom emoji: {problem}");
            Err(Failure::Teams)
        }
    }
}

/// Each `:name:` of the text of `html` the pack holds, by the name typed, in order.
fn art_in(state: &WebState, html: &str) -> rusqlite::Result<Vec<(String, PackArt)>> {
    let mut typed: Vec<String> = Vec::new();
    each_code(html, |name| {
        if !typed.iter().any(|seen| seen == name) {
            typed.push(name.to_owned());
        }
        None
    });
    let db = state.db();
    let mut found = Vec::new();
    for name in typed {
        if let Some(art) = pack_art(&db, &name)? {
            found.push((name, art));
        }
    }
    Ok(found)
}

/// Uploads each art of `found` once, then writes it into `html`.
async fn with_art(
    teams: &dyn Calls,
    conversation: &str,
    html: &str,
    found: &[(String, PackArt)],
) -> std::result::Result<(String, Vec<String>), Failure> {
    let mut uploaded: HashMap<&str, String> = HashMap::new();
    let mut ids = Vec::new();
    for (_, art) in found {
        if uploaded.contains_key(art.name.as_str()) {
            continue;
        }
        let filename = format!("{}.{}", art.name, extension(&art.content_type));
        let id = upload(teams, conversation, &art.bytes, &filename).await?;
        if !ids.contains(&id) {
            ids.push(id.clone());
        }
        uploaded.insert(&art.name, id);
    }
    let html = each_code(html, |typed| {
        let art = &found.iter().find(|(name, _)| name == typed)?.1;
        Some(markup(&art.name, uploaded.get(art.name.as_str())?))
    });
    Ok((html, ids))
}

/// The object id, checked before it goes into HTML or a reaction key.
async fn upload(
    teams: &dyn Calls,
    chat: &str,
    bytes: &[u8],
    filename: &str,
) -> std::result::Result<String, Failure> {
    match teams.upload_emoji(chat, bytes, filename).await {
        Ok(id) if is_object_id(&id) => Ok(id),
        Ok(_) => {
            log::warn!("web custom emoji upload gave an unexpected object id");
            Err(Failure::Teams)
        }
        Err(problem) => {
            log::warn!(
                "web custom emoji upload failed: {}",
                crate::loggable(&problem)
            );
            Err(Failure::from(&problem))
        }
    }
}

fn is_object_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
}

fn object_url(id: &str) -> String {
    chatsvc::ams::image_view_url(id)
}

/// What teams-lite writes for one emoji, byte for byte.
fn markup(name: &str, id: &str) -> String {
    format!(
        r#"<img itemtype="http://schema.skype.com/Emoji" itemid="{name}" alt=":{name}:" src="{}" width="20" height="20">"#,
        object_url(id)
    )
}

fn extension(content_type: &str) -> &'static str {
    match content_type {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// Calls `code` with each `:name:` in the text of `html`, outside tags and outside `code`, `pre`,
/// `blockquote` and links; markup it gives takes the place of the `:name:`. The rest is copied as
/// it is.
fn each_code(html: &str, mut code: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(html.len());
    // Open `code`, `pre`, `blockquote` and `a` elements.
    let mut skipped = 0usize;
    let mut rest = html;
    while !rest.is_empty() {
        let end = if rest.starts_with("<!--") {
            rest.find("-->").map_or(rest.len(), |at| at + 3)
        } else if rest.starts_with('<')
            && rest[1..]
                .starts_with(|next: char| next.is_ascii_alphabetic() || "/!?".contains(next))
        {
            let end = tag_end(rest);
            let tag = &rest[..end];
            let closing = tag.starts_with("</");
            let name: String = tag[if closing { 2 } else { 1 }..]
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_lowercase();
            if matches!(name.as_str(), "code" | "pre" | "blockquote" | "a") {
                if closing {
                    skipped = skipped.saturating_sub(1);
                } else if !tag.ends_with("/>") {
                    skipped += 1;
                }
            }
            end
        } else {
            // After the first character, which may be more than one byte.
            let first = rest.chars().next().map_or(1, char::len_utf8);
            let end = rest[first..].find('<').map_or(rest.len(), |at| at + first);
            if skipped == 0 {
                replace_codes(&rest[..end], &mut code, &mut out);
                rest = &rest[end..];
                continue;
            }
            end
        };
        out.push_str(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

/// The end of the tag at the start of `html`, after its `>`; quoted attribute values may hold one.
fn tag_end(html: &str) -> usize {
    let mut quote = None;
    for (at, character) in html.char_indices().skip(1) {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), _) if open == character => quote = None,
            (None, '>') => return at + 1,
            _ => {}
        }
    }
    html.len()
}

fn replace_codes(text: &str, code: &mut impl FnMut(&str) -> Option<String>, out: &mut String) {
    let mut rest = text;
    while let Some(start) = rest.find(':') {
        let after = &rest[start + 1..];
        let length = after
            .find(|character: char| !is_name_character(character))
            .unwrap_or(after.len());
        let name = &after[..length];
        if after[length..].starts_with(':')
            && is_name(name)
            && let Some(markup) = code(name)
        {
            out.push_str(&rest[..start]);
            out.push_str(&markup);
            rest = &after[length + 1..];
            continue;
        }
        // The closing colon of something else may open a code.
        out.push_str(&rest[..=start]);
        rest = after;
    }
    out.push_str(rest);
}

fn refusal(sentence: &str) -> Response {
    error(StatusCode::BAD_REQUEST, sentence)
}

/// `GET /api/custom-emoji`: the pack, sorted by name, without the bytes.
async fn list(State(state): State<Arc<WebState>>) -> Response {
    let listed = (|| -> rusqlite::Result<Vec<Value>> {
        let db = state.db();
        let mut statement = db.prepare(
            "SELECT name, alias_of, content_type, width, height, source, added_ms
             FROM custom_emoji ORDER BY name",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(json!({
                "name": row.get::<_, String>(0)?,
                "alias_of": row.get::<_, String>(1)?,
                "content_type": row.get::<_, String>(2)?,
                "width": row.get::<_, i64>(3)?,
                "height": row.get::<_, i64>(4)?,
                "source": row.get::<_, String>(5)?,
                "added_ms": row.get::<_, i64>(6)?,
            }))
        })?;
        rows.collect()
    })();
    match listed {
        Ok(emoji) => json(json!({"emoji": emoji})),
        Err(problem) => failed(problem.into()),
    }
}

/// `GET /api/custom-emoji/{name}/art`
async fn art(State(state): State<Arc<WebState>>, Path(name): Path<String>) -> Response {
    let found = pack_art(&state.db(), &name);
    match found {
        Ok(Some(art)) => picture(art.bytes, &art.content_type),
        Ok(None) => not_found(),
        Err(problem) => failed(problem.into()),
    }
}

#[derive(Deserialize)]
struct NewEmoji {
    name: String,
    data: Option<String>,
    source: Option<String>,
    alias_of: Option<String>,
    url: Option<String>,
}

/// `POST /api/custom-emoji`: art (`data`), an alias (`alias_of`) or the art of an emoji a message
/// carries (`url`). 201, or 400 with the sentence the page shows.
async fn add(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(new) = serde_json::from_slice::<NewEmoji>(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    let name = new.name;
    if let Some(sentence) = name_problem(&name) {
        return refusal(sentence);
    }
    match exists(&state.db(), &name) {
        Ok(true) => return refusal(TAKEN),
        Ok(false) => {}
        Err(problem) => return failed(problem.into()),
    }
    let (bytes, source) = match (new.data, new.alias_of, new.url) {
        (Some(data), None, None) => {
            let source = new.source.unwrap_or_else(|| "upload".to_owned());
            if !matches!(source.as_str(), "upload" | "paste") {
                return error(StatusCode::BAD_REQUEST, "source");
            }
            let Ok(bytes) = STANDARD.decode(data.trim()) else {
                return refusal(BAD_TYPE);
            };
            (bytes, source)
        }
        (None, Some(target), None) => {
            let added = insert_alias(&state.db(), &name, &target, "upload", now_ms());
            return match added {
                Ok(0) => refusal(BAD_ALIAS),
                Ok(_) => created(&name),
                Err(problem) if is_conflict(&problem) => refusal(TAKEN),
                Err(problem) => failed(problem.into()),
            };
        }
        (None, None, Some(url)) => {
            if !chatsvc::is_ams_object_url(&url) {
                return error(StatusCode::BAD_REQUEST, "url");
            }
            match message_art(&state, &url).await {
                Ok(Some((bytes, _))) => (bytes, "message".to_owned()),
                Ok(None) => return refused(Failure::NotSignedIn),
                Err(answer) => return answer,
            }
        }
        _ => return error(StatusCode::BAD_REQUEST, "body"),
    };
    let art = match check_art(&bytes) {
        Ok(art) => art,
        Err(sentence) => return refusal(sentence),
    };
    let added = insert_art(&state.db(), &name, art, &bytes, &source, now_ms());
    match added {
        Ok(_) => created(&name),
        Err(problem) if is_conflict(&problem) => refusal(TAKEN),
        Err(problem) => failed(problem.into()),
    }
}

fn created(name: &str) -> Response {
    (StatusCode::CREATED, json(json!({"name": name}))).into_response()
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

/// `DELETE /api/custom-emoji` `{"name"}`: the emoji and the aliases that point at it.
async fn remove(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(Named { name }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    let removed = state.db().execute(
        "DELETE FROM custom_emoji WHERE name = ?1 OR alias_of = ?1",
        [&name],
    );
    match removed {
        Ok(0) => not_found(),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(problem) => failed(problem.into()),
    }
}

/// `GET /api/custom-emoji/remote?u=<url>`: the art of an emoji a message carries.
async fn remote(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let Some(url) = query(&uri, "u").filter(|url| chatsvc::is_ams_object_url(url)) else {
        return error(StatusCode::BAD_REQUEST, "u");
    };
    match message_art(&state, &url).await {
        Ok(Some((bytes, art))) => picture(bytes, art.content_type),
        Ok(None) => not_found(),
        Err(answer) => answer,
    }
}

/// The page's address of the art at an AMS `url`.
fn art_path(url: &str) -> String {
    format!(
        "/api/custom-emoji/remote?u={}",
        utf8_percent_encode(url, NON_ALPHANUMERIC)
    )
}

/// The views of `url` to try in turn: a GIF's `imgo` is a still JPEG, `content/imgpsh` the file.
fn views(url: &str) -> Vec<String> {
    match url.strip_suffix("/views/imgo") {
        Some(object) => vec![format!("{object}/content/imgpsh"), url.to_owned()],
        None => vec![url.to_owned()],
    }
}

/// Whether `url` is a view Teams scales itself. Any other may be the sender's file as uploaded, so
/// it is drawn only within the limits of a pack.
fn is_rendition(url: &str) -> bool {
    let Ok(url) = url.parse::<Uri>() else {
        return false;
    };
    let object = url.path().strip_prefix("/v1/objects/");
    object
        .and_then(|object| object.split_once("/views/"))
        .is_some_and(|(id, view)| {
            let plain = view
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
            is_object_id(id) && plain && (view == "imgo" || view.starts_with("imgt2"))
        })
}

fn cached_art(state: &WebState, key: &str) -> Option<(Vec<u8>, Art)> {
    let image = state.store.image(key).ok().flatten()?;
    let art = if is_rendition(key) {
        sniff(&image.bytes)?
    } else {
        check_art(&image.bytes).ok()?
    };
    Some((image.bytes, art))
}

/// The art at an AMS `url`, from the image cache or Teams. `None`: not cached and not signed in.
/// `Err` is the answer to give.
async fn message_art(
    state: &WebState,
    url: &str,
) -> std::result::Result<Option<(Vec<u8>, Art)>, Response> {
    let views = views(url);
    if let Some(found) = views.iter().find_map(|view| cached_art(state, view)) {
        return Ok(Some(found));
    }
    let Some(teams) = teams(state) else {
        return Ok(None);
    };
    fetched_art(state, &*teams, &views).await.map(Some)
}

/// The first of `views` Teams gives as art; a view another request is fetching is waited for.
async fn fetched_art(
    state: &WebState,
    teams: &dyn Calls,
    views: &[String],
) -> std::result::Result<(Vec<u8>, Art), Response> {
    let mut answer = error(StatusCode::BAD_GATEWAY, "image");
    let mut gone = true;
    for view in views {
        let mut waits = 0;
        let fetched = loop {
            match teams.fetch_emoji(view).await {
                Ok(false) if waits < IN_FLIGHT_TRIES => {
                    waits += 1;
                    tokio::time::sleep(IN_FLIGHT_WAIT).await;
                }
                other => break other,
            }
        };
        match fetched {
            Ok(_) => {
                if let Some(found) = cached_art(state, view) {
                    return Ok(found);
                }
                gone = false;
            }
            Err(problem) => {
                log::debug!(
                    "web custom emoji art not fetched: {}",
                    crate::loggable(&problem)
                );
                gone &= is_gone(&problem);
                answer = refused(Failure::from(&problem));
            }
        }
    }
    // No view of the object is left: the page draws the emoji's name instead. Kept briefly, as a
    // view published late (`chatsvc::links::fetch_image_view`) also answers 404 at first.
    Err(if gone {
        no_picture("private, max-age=60")
    } else {
        answer
    })
}

/// Teams refuses the object: it was deleted, or this account may not read it.
fn is_gone(problem: &teams_core::Error) -> bool {
    use teams_core::Error;
    match problem {
        Error::Graph(graph::Error::NotAMember) => true,
        Error::Graph(graph::Error::Session(session::Error::Api { status, .. })) => {
            matches!(status, 403 | 404 | 410)
        }
        _ => false,
    }
}

/// The picture and name of a `tlcustom-` reaction key; `None` for any other key.
/// `tlcustom-<objectUrl>#<name>`, `tlcustom-<objectUrl>`, or the oldest `tlcustom-<name>-<ID>`.
fn parse_key(key: &str) -> Option<(Option<String>, Option<&str>)> {
    let rest = key.strip_prefix(KEY_PREFIX)?;
    let (url, name) = if rest.contains("://") {
        match rest.split_once('#') {
            Some((url, name)) => (Some(url.to_owned()), Some(name)),
            None => (Some(rest.to_owned()), None),
        }
    } else {
        match rest.split_once("-0-") {
            Some((name, id)) => {
                let id = format!("0-{id}");
                (is_object_id(&id).then(|| object_url(&id)), Some(name))
            }
            None => (None, None),
        }
    };
    Some((url, name.filter(|name| is_name(name))))
}

/// Gives each emoji span with art of an AMS object its `art`, and whether `spans` hold nothing but
/// emoji, blank text and line breaks, counting the emoji.
fn mark_art(spans: &mut Value, emoji: &mut usize) -> bool {
    match spans {
        // Every item is marked, also after one that is not an emoji.
        Value::Array(items) => {
            let mut only = true;
            for item in items {
                only &= mark_art(item, emoji);
            }
            only
        }
        Value::Object(span) => {
            let kind = span.get("t").and_then(Value::as_str).unwrap_or_default();
            match kind {
                "emoji" => {
                    *emoji += 1;
                    let src = span.get("src").and_then(Value::as_str).unwrap_or_default();
                    if chatsvc::is_ams_object_url(src) {
                        let path = art_path(src);
                        span.insert("art".into(), Value::String(path));
                    }
                    true
                }
                "br" => true,
                "text" => span
                    .get("v")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.trim().is_empty()),
                _ => {
                    let mut only = true;
                    let mut nested = false;
                    for field in ["c", "items", "rows"] {
                        if let Some(children) = span.get_mut(field) {
                            nested = true;
                            only &= mark_art(children, emoji);
                        }
                    }
                    only && nested
                }
            }
        }
        _ => false,
    }
}

#[derive(Deserialize)]
struct NewReaction {
    name: Option<String>,
    key: Option<String>,
    /// Names this reaction, so the same request arriving twice reacts once.
    id: Option<String>,
}

/// Whether `key` is a `tlcustom-` key of a reaction on the stored message.
fn on_message(state: &WebState, chat: &str, message: &str, key: &str) -> store::Result<bool> {
    if !key.starts_with(KEY_PREFIX) {
        return Ok(false);
    }
    let found = state
        .store
        .messages_by_id(chat, std::slice::from_ref(&message.to_owned()))?;
    Ok(found.get(message).is_some_and(|record| {
        teams_core::reactions(record)
            .iter()
            .any(|reaction| reaction.reaction_type == key)
    }))
}

/// `PUT /api/chats/{id}/messages/{mid}/custom-reactions` `{"name", "id"}` reacts with an emoji of
/// the pack, uploaded to the chat; `{"key", "id"}` joins a reaction already on the message.
async fn add_reaction(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let Ok(NewReaction { name, key, id }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    if id.as_ref().is_some_and(|id| id.len() > MAX_SEND_ID_BYTES) {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    let art = match (name, key) {
        (Some(name), None) => match pack_art(&state.db(), &name) {
            Ok(Some(art)) => art,
            Ok(None) => return not_found(),
            Err(problem) => return failed(problem.into()),
        },
        (None, Some(key)) => {
            return match on_message(&state, &chat_id, &message_id, &key) {
                Ok(true) => join_reaction(&state, chat_id, message_id, key, id).await,
                Ok(false) => error(StatusCode::BAD_REQUEST, "key"),
                Err(problem) => failed(problem),
            };
        }
        _ => return error(StatusCode::BAD_REQUEST, "body"),
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = {
        let (chat_id, message_id) = (chat_id.clone(), message_id.clone());
        async move {
            let filename = format!("{}.{}", art.name, extension(&art.content_type));
            let object = match upload(&*teams, &chat_id, &art.bytes, &filename).await {
                Ok(object) => object,
                Err(failure) => return Sent::No(failure),
            };
            let key = format!("{KEY_PREFIX}{}#{}", object_url(&object), art.name);
            let reacted = teams.react_custom(&chat_id, &message_id, &key, true).await;
            Sent::from(reacted.map(|()| key))
        }
    };
    reacted(send_once(&state, &chat_id, id, work).await)
}

async fn join_reaction(
    state: &Arc<WebState>,
    chat_id: String,
    message_id: String,
    key: String,
    id: Option<String>,
) -> Response {
    let Some(teams) = teams(state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = {
        let chat_id = chat_id.clone();
        async move {
            let reacted = teams.react_custom(&chat_id, &message_id, &key, true).await;
            Sent::from(reacted.map(|()| key))
        }
    };
    reacted(send_once(state, &chat_id, id, work).await)
}

fn reacted(sent: Sent) -> Response {
    match sent {
        Sent::Yes { .. } => StatusCode::NO_CONTENT.into_response(),
        sent => sent_answer(sent),
    }
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

/// `DELETE /api/chats/{id}/messages/{mid}/custom-reactions` `{"key"}`
async fn remove_reaction(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let Ok(Key { key }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    match on_message(&state, &chat_id, &message_id, &key) {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::BAD_REQUEST, "key"),
        Err(problem) => return failed(problem),
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.react_custom(&chat_id, &message_id, &key, false).await {
        Ok(()) => {
            changed(&state, Change::Chat(chat_id));
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed("custom reaction", &problem),
    }
}

#[cfg(test)]
mod tests;
