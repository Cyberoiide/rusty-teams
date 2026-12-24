//! Notification sounds: one the user uploads for each kind of notification, and the notifications
//! the open pages hear of, so they play the sound of each.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS,
};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use super::activity_push::Kind;
use crate::web::api::{changed, error, failed, json, not_found};
use crate::web::teams::lock;
use crate::web::{Change, WebState};

const TABLES: &str = "CREATE TABLE IF NOT EXISTS notify_sounds (
    kind         TEXT PRIMARY KEY,
    content_type TEXT NOT NULL,
    bytes        BLOB NOT NULL,
    added_ms     INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS notify_sound_settings (
    id    INTEGER PRIMARY KEY CHECK (id = 1),
    meme  INTEGER NOT NULL,
    muted INTEGER NOT NULL
);";
const MAX_SOUND_BYTES: usize = 512 * 1024;
/// Less is a header with no sound after it: the page could never play it, and would try on every
/// notification.
const MIN_SOUND_BYTES: usize = 64;
/// The sound as base64 in JSON, with room to spare.
const MAX_BODY_BYTES: usize = MAX_SOUND_BYTES / 3 * 4 + 4096;
/// What `recent` keeps: a page that was away a moment still finds the text of what it heard of.
const RECENT: usize = 20;
const RECENT_FOR: Duration = Duration::from_secs(10 * 60);
/// The files `import` looks for, in this order: `<kind>.<extension>`.
const EXTENSIONS: [&str; 4] = ["mp3", "wav", "ogg", "m4a"];
/// A sound is never run as a page, nor sniffed into one.
const SOUND_CSP: &str = "default-src 'none'";

pub const UNKNOWN_KIND: &str = "There is no notification of that kind.";
pub const BAD_TYPE: &str = "A sound must be an MP3, WAV, OGG or M4A file.";
pub const TOO_HEAVY: &str = "A sound must be 512 KB or smaller.";
pub const UNREADABLE: &str = "The file could not be read.";

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/notify-sounds", get(list))
            .route("/api/notify-sounds/settings", put(set_settings))
            .route("/api/notify-sounds/recent", get(recent))
            .route(
                "/api/notify-sounds/{kind}",
                put(upload)
                    .delete(remove)
                    .layer(DefaultBodyLimit::max(MAX_BODY_BYTES)),
            )
            .route("/api/notify-sounds/{kind}/audio", get(audio))
    }

    fn tables(&self) -> &'static str {
        TABLES
    }
}

/// One notification, as the open pages hear of it.
pub struct Told {
    /// The tag of the notification: `<chat>/<message id>`, or `activity/<activity id>`.
    pub id: String,
    pub kind: Kind,
    /// The chat of a message; `None` for an activity.
    pub chat: Option<String>,
    pub title: String,
    /// The text, or "New message" where the preview is off or the status unknown.
    pub body: String,
    pub href: String,
}

/// The notifications told lately, newest first.
#[derive(Default)]
struct Recent(Mutex<VecDeque<(Instant, Value)>>);

impl Recent {
    fn kept(&self) -> std::sync::MutexGuard<'_, VecDeque<(Instant, Value)>> {
        let mut kept = lock(&self.0);
        kept.truncate(RECENT);
        while kept
            .back()
            .is_some_and(|(at, _)| at.elapsed() >= RECENT_FOR)
        {
            kept.pop_back();
        }
        kept
    }
}

/// A notification passed every rule: kept for `GET /api/notify-sounds/recent`, and told to the open
/// pages as `Change::Event { kind: "notify", data: {"id", "kind", "chat"} }`. `id` is
/// [`Told::id`], `kind` a key of [`Kind`] (`message`, `urgent`, `mention`, `reaction`, `call`,
/// `alert`) and `chat` the chat's id or `null`. No text in the event: a page that wants the
/// title, body and address finds them in `recent` by `id`.
pub fn told(state: &WebState, told: Told) {
    let kind = told.kind.key();
    let item = json!({
        "id": told.id,
        "kind": kind,
        "chat": told.chat,
        "title": told.title,
        "body": told.body,
        "href": told.href,
    });
    let recent = state.ext::<Recent>();
    let mut kept = recent.kept();
    kept.push_front((Instant::now(), item));
    kept.truncate(RECENT);
    drop(kept);
    let data = json!({"id": told.id, "kind": kind, "chat": told.chat});
    changed(
        state,
        Change::Event {
            kind: "notify",
            data,
        },
    );
}

/// The sounds or switches changed: the other open pages read them again before their next sound.
fn tell_changed(state: &WebState) {
    changed(
        state,
        Change::Event {
            kind: "notify-sounds",
            data: Value::Null,
        },
    );
}

fn kind_of(key: &str) -> Option<Kind> {
    Kind::ALL.into_iter().find(|kind| kind.key() == key)
}

/// The type of a sound, read from its bytes: MP3, WAV, OGG or M4A.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [b'I', b'D', b'3', ..] => Some("audio/mpeg"),
        // An MPEG audio frame: eleven bits of sync, then a version and a layer that is not 0.
        [0xFF, second, ..] if second & 0xE0 == 0xE0 && second & 0x06 != 0 => Some("audio/mpeg"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'A',
            b'V',
            b'E',
            ..,
        ] => Some("audio/wav"),
        [b'O', b'g', b'g', b'S', ..] => Some("audio/ogg"),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => Some("audio/mp4"),
        _ => None,
    }
}

/// Why `bytes` cannot be a sound, or its type.
fn check(bytes: &[u8]) -> Result<&'static str, &'static str> {
    let content_type = sniff(bytes)
        .filter(|_| bytes.len() >= MIN_SOUND_BYTES)
        .ok_or(BAD_TYPE)?;
    if bytes.len() > MAX_SOUND_BYTES {
        return Err(TOO_HEAVY);
    }
    Ok(content_type)
}

/// Replaces the sound of `kind`.
fn keep(db: &Connection, kind: Kind, content_type: &str, bytes: &[u8]) -> rusqlite::Result<i64> {
    let added_ms = chrono::Utc::now().timestamp_millis();
    db.execute(
        "INSERT OR REPLACE INTO notify_sounds (kind, content_type, bytes, added_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![kind.key(), content_type, bytes, added_ms],
    )?;
    Ok(added_ms)
}

/// `meme` and `muted`; without a row, the defaults.
fn settings(db: &Connection) -> rusqlite::Result<(bool, bool)> {
    let kept = db
        .query_row(
            "SELECT meme, muted FROM notify_sound_settings WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(kept.unwrap_or((true, false)))
}

/// What `GET /api/notify-sounds` answers.
fn overview(db: &Connection) -> rusqlite::Result<Value> {
    let (meme, muted) = settings(db)?;
    let mut statement =
        db.prepare("SELECT kind, content_type, length(bytes), added_ms FROM notify_sounds")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            json!({
                "type": row.get::<_, String>(1)?,
                "bytes": row.get::<_, i64>(2)?,
                "version": row.get::<_, i64>(3)?,
            }),
        ))
    })?;
    let mut sounds = Map::new();
    for row in rows {
        let (kind, sound) = row?;
        if kind_of(&kind).is_some() {
            sounds.insert(kind, sound);
        }
    }
    Ok(json!({"meme": meme, "muted": muted, "sounds": sounds}))
}

fn refusal(sentence: &str) -> Response {
    error(StatusCode::BAD_REQUEST, sentence)
}

/// `GET /api/notify-sounds`: `{"meme", "muted", "sounds": {"<kind>": {"type", "bytes",
/// "version"}}}`, only the kinds that have a sound.
async fn list(State(state): State<Arc<WebState>>) -> Response {
    match overview(&state.db()) {
        Ok(value) => json(value),
        Err(problem) => failed(problem.into()),
    }
}

#[derive(Deserialize)]
struct Settings {
    meme: Option<bool>,
    muted: Option<bool>,
}

/// `PUT /api/notify-sounds/settings` `{"meme"?, "muted"?}`: answers as `GET /api/notify-sounds`.
async fn set_settings(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(wanted) = serde_json::from_slice::<Settings>(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    let db = state.db();
    let saved = settings(&db).and_then(|(meme, muted)| {
        db.execute(
            "INSERT OR REPLACE INTO notify_sound_settings (id, meme, muted) VALUES (1, ?1, ?2)",
            params![wanted.meme.unwrap_or(meme), wanted.muted.unwrap_or(muted)],
        )?;
        overview(&db)
    });
    drop(db);
    match saved {
        Ok(value) => {
            tell_changed(&state);
            json(value)
        }
        Err(problem) => failed(problem.into()),
    }
}

#[derive(Deserialize)]
struct Upload {
    data: String,
}

/// `PUT /api/notify-sounds/{kind}` `{"data": "<base64>"}`: replaces the sound of that kind.
/// Answers `{"kind", "type", "bytes", "version"}`, or 400 with the sentence the page shows.
async fn upload(
    State(state): State<Arc<WebState>>,
    Path(key): Path<String>,
    body: Bytes,
) -> Response {
    let Some(kind) = kind_of(&key) else {
        return refusal(UNKNOWN_KIND);
    };
    let Ok(Upload { data }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    let Ok(bytes) = STANDARD.decode(data.trim()) else {
        return refusal(BAD_TYPE);
    };
    let content_type = match check(&bytes) {
        Ok(content_type) => content_type,
        Err(sentence) => return refusal(sentence),
    };
    let kept = keep(&state.db(), kind, content_type, &bytes);
    if kept.is_ok() {
        tell_changed(&state);
    }
    match kept {
        Ok(version) => json(json!({
            "kind": kind.key(),
            "type": content_type,
            "bytes": bytes.len(),
            "version": version,
        })),
        Err(problem) => failed(problem.into()),
    }
}

/// `DELETE /api/notify-sounds/{kind}`: 204, also when there was none.
async fn remove(State(state): State<Arc<WebState>>, Path(key): Path<String>) -> Response {
    let Some(kind) = kind_of(&key) else {
        return refusal(UNKNOWN_KIND);
    };
    let removed = state
        .db()
        .execute("DELETE FROM notify_sounds WHERE kind = ?1", [kind.key()]);
    match removed {
        Ok(_) => {
            tell_changed(&state);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => failed(problem.into()),
    }
}

/// `GET /api/notify-sounds/{kind}/audio`: the sound, 404 when that kind has none.
async fn audio(State(state): State<Arc<WebState>>, Path(key): Path<String>) -> Response {
    let found = state
        .db()
        .query_row(
            "SELECT bytes FROM notify_sounds WHERE kind = ?1",
            [&key],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional();
    let bytes = match found {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem.into()),
    };
    let Some(content_type) = sniff(&bytes) else {
        return not_found();
    };
    (
        [
            (CONTENT_TYPE, content_type),
            (CACHE_CONTROL, "private, no-cache"),
            (CONTENT_SECURITY_POLICY, SOUND_CSP),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

/// `GET /api/notify-sounds/recent`: `{"items": [{"id", "kind", "chat", "title", "body",
/// "href"}]}`, newest first: at most 20, of the last 10 minutes.
async fn recent(State(state): State<Arc<WebState>>) -> Response {
    let items: Vec<Value> = state
        .ext::<Recent>()
        .kept()
        .iter()
        .map(|(_, item)| item.clone())
        .collect();
    json(json!({ "items": items }))
}

/// What an import did: the kinds it stored, and each file it refused with the reason.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub imported: Vec<&'static str>,
    pub refused: Vec<(String, &'static str)>,
}

/// `teams-server import-sounds`: for each kind, the first of `<kind>.mp3`, `.wav`, `.ogg` and
/// `.m4a` in `folder`, checked as an upload is, replaces the sound of that kind.
pub fn import(db: &Connection, folder: &std::path::Path) -> rusqlite::Result<Imported> {
    let mut done = Imported::default();
    for kind in Kind::ALL {
        let found = EXTENSIONS
            .iter()
            .map(|extension| format!("{}.{extension}", kind.key()))
            .find(|name| folder.join(name).is_file());
        let Some(name) = found else {
            continue;
        };
        let path = folder.join(&name);
        let checked = match std::fs::metadata(&path) {
            Ok(file) if file.len() > MAX_SOUND_BYTES as u64 => Err(TOO_HEAVY),
            Ok(_) => std::fs::read(&path)
                .map_err(|_| UNREADABLE)
                .and_then(|bytes| Ok((check(&bytes)?, bytes))),
            Err(_) => Err(UNREADABLE),
        };
        match checked {
            Ok((content_type, bytes)) => {
                keep(db, kind, content_type, &bytes)?;
                done.imported.push(kind.key());
            }
            Err(reason) => done.refused.push((name, reason)),
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests;
