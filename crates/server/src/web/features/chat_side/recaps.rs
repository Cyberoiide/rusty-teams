//! Meeting recaps of a chat: the recordings, and one with its transcript. Meeting content: never
//! logged or stored, and every answer says `no-store`. Only the list of recordings (ids, names,
//! recording URLs) is kept in memory for a few minutes; a transcript never is.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use chatsvc::transcripts::merge_consecutive_turns;
use chatsvc::{Occurrence, Recap, RecordingDetails, TranscriptError, TranscriptTurn};
use chrono::Utc;
use serde_json::{Value, json};

use super::demo;
use crate::web::WebState;
use crate::web::api::{error, failed, json, not_found, refused, time};
use crate::web::teams::{Failure, lock};

/// Why a recap has no transcript: `"none"`, `"no access"` or `"failed"`.
type Transcript = std::result::Result<Vec<TranscriptTurn>, &'static str>;

fn recap_json(occurrence: &Occurrence) -> Value {
    json!({
        "id": occurrence.message_id,
        "started_at": occurrence.started_at.map(time),
        "duration": occurrence.duration_seconds,
        "name": occurrence.recording_name,
        "audio_only": occurrence.audio_only,
    })
}

fn details_json(
    occurrence: &Occurrence,
    details: &RecordingDetails,
    transcript: Transcript,
) -> Value {
    let mut recap = recap_json(occurrence);
    recap["duration"] = json!(details.duration_seconds);
    recap["audio_only"] = json!(details.audio_only);
    recap["expires_in_days"] = json!(
        details
            .expires_at
            .map(|at| chatsvc::days_until_expiry(at, Utc::now()))
    );
    recap["recording_url"] =
        json!(Some(&occurrence.recording_url).filter(|url| url.starts_with("https://")));
    let (turns, problem) = match transcript {
        Ok(turns) => (Some(turns), None),
        Err(problem) => (None, Some(problem)),
    };
    recap["transcript"] = json!(turns.map(|turns| {
        turns
            .iter()
            .map(|turn| {
                json!({
                    "speaker": turn.speaker,
                    // Whole seconds: the page shows m:ss.
                    "start": turn.start_seconds.max(0.0) as u64,
                    "text": turn.text,
                })
            })
            .collect::<Vec<_>>()
    }));
    recap["transcript_problem"] = json!(problem);
    recap
}

/// The class of a failure, for the log: never the text of what failed.
fn class(problem: &TranscriptError) -> String {
    match problem {
        TranscriptError::NoRecording => "no recording".to_owned(),
        TranscriptError::NoTranscript => "no transcript".to_owned(),
        TranscriptError::AccessDenied => "no access".to_owned(),
        TranscriptError::Request(inner) => format!("request: {}", crate::loggable_session(inner)),
    }
}

/// A failure other than a missing recording, which each route answers itself.
fn recap_failed(what: &str, problem: &TranscriptError) -> Response {
    log::warn!("web {what} failed: {}", class(problem));
    match problem {
        TranscriptError::AccessDenied => error(StatusCode::FORBIDDEN, "no access"),
        TranscriptError::Request(inner) if crate::needs_sign_in(inner) => {
            refused(Failure::NotSignedIn)
        }
        _ => refused(Failure::Teams),
    }
}

/// How long the recordings of a chat are kept: listing them pages through the whole meeting chat.
const OCCURRENCES_FRESH: Duration = Duration::from_secs(5 * 60);

/// The recordings of each chat as last listed: ids, names and recording URLs, never a transcript.
#[derive(Default)]
struct Occurrences(Mutex<HashMap<String, (Instant, Vec<Occurrence>)>>);

async fn occurrences(
    state: &WebState,
    recap: &Recap<'_>,
    chat_id: &str,
) -> std::result::Result<Vec<Occurrence>, TranscriptError> {
    if let Some(found) = kept(state, chat_id) {
        return Ok(found);
    }
    let found = recap.occurrences(chat_id).await?;
    keep(state, chat_id, &found, Instant::now());
    Ok(found)
}

/// The recording of `message_id`: from the kept list, else `list`ed once, as one newer than the
/// kept list may be.
async fn occurrence(
    state: &WebState,
    chat_id: &str,
    message_id: &str,
    list: impl AsyncFnOnce() -> std::result::Result<Vec<Occurrence>, TranscriptError>,
) -> std::result::Result<Option<Occurrence>, TranscriptError> {
    let pick =
        |listed: Vec<Occurrence>| listed.into_iter().find(|one| one.message_id == message_id);
    if let Some(found) = kept(state, chat_id).and_then(pick) {
        return Ok(Some(found));
    }
    let listed = list().await?;
    keep(state, chat_id, &listed, Instant::now());
    Ok(pick(listed))
}

/// A chat that is not in the store is asked nothing about.
fn unknown(state: &WebState, chat_id: &str) -> Option<Response> {
    match state.store.chat(chat_id) {
        Ok(Some(_)) => None,
        Ok(None) => Some(not_found()),
        Err(problem) => Some(failed(problem)),
    }
}

/// The list of `chat_id` when it is younger than `OCCURRENCES_FRESH`.
fn kept(state: &WebState, chat_id: &str) -> Option<Vec<Occurrence>> {
    let kept = state.ext::<Occurrences>();
    let kept = lock(&kept.0);
    let (at, found) = kept.get(chat_id)?;
    (at.elapsed() < OCCURRENCES_FRESH).then(|| found.clone())
}

/// Keeps the list of `chat_id`, listed `at`, and lets go of the old ones.
fn keep(state: &WebState, chat_id: &str, found: &[Occurrence], at: Instant) {
    let kept = state.ext::<Occurrences>();
    let mut kept = lock(&kept.0);
    kept.retain(|_, (at, _)| at.elapsed() < OCCURRENCES_FRESH);
    kept.insert(chat_id.to_owned(), (at, found.to_vec()));
}

/// `GET /api/chats/{id}/recaps`: the recordings of a meeting chat, newest first.
pub(super) async fn list(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
) -> Response {
    if let Some(refusal) = unknown(&state, &chat_id) {
        return refusal;
    }
    let occurrences = if state.demo {
        Ok(demo::occurrences(&chat_id, Utc::now()))
    } else {
        let Some(session) = state.session.get() else {
            return refused(Failure::NotSignedIn);
        };
        occurrences(&state, &Recap::new(session), &chat_id).await
    };
    match occurrences {
        Ok(occurrences) => {
            let recaps: Vec<Value> = occurrences.iter().map(recap_json).collect();
            json(json!({ "recaps": recaps }))
        }
        Err(TranscriptError::NoRecording) => json(json!({ "recaps": [] })),
        Err(problem) => recap_failed("recaps", &problem),
    }
}

/// `GET /api/chats/{id}/recaps/{mid}`: one recording, `mid` the id of its message, with its
/// transcript when it has one.
pub(super) async fn one(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    if let Some(refusal) = unknown(&state, &chat_id) {
        return refusal;
    }
    if state.demo {
        demo_one(&chat_id, &message_id)
    } else {
        match state.session.get() {
            Some(session) => live_one(&state, &Recap::new(session), &chat_id, &message_id).await,
            None => refused(Failure::NotSignedIn),
        }
    }
}

fn demo_one(chat_id: &str, message_id: &str) -> Response {
    let now = Utc::now();
    let occurrences = demo::occurrences(chat_id, now);
    let Some(occurrence) = occurrences
        .iter()
        .find(|found| found.message_id == message_id)
    else {
        return not_found();
    };
    let details = demo::details(occurrence, now);
    let transcript = match details.transcript_id {
        Some(_) => Ok(merge_consecutive_turns(demo::transcript())),
        None => Err("none"),
    };
    json(details_json(occurrence, &details, transcript))
}

async fn live_one(
    state: &WebState,
    recap: &Recap<'_>,
    chat_id: &str,
    message_id: &str,
) -> Response {
    let list = async || recap.occurrences(chat_id).await;
    let occurrence = match occurrence(state, chat_id, message_id, list).await {
        Ok(Some(found)) => found,
        Ok(None) | Err(TranscriptError::NoRecording) => return not_found(),
        Err(problem) => return recap_failed("recaps", &problem),
    };
    let occurrence = &occurrence;
    let details = match recap.details(occurrence).await {
        Ok(details) => details,
        Err(TranscriptError::NoRecording) => return not_found(),
        Err(problem) => return recap_failed("recap", &problem),
    };
    let transcript = match details.transcript_id {
        None => Err("none"),
        Some(_) => match recap.transcript(&details).await {
            Ok(turns) => Ok(merge_consecutive_turns(turns)),
            Err(TranscriptError::NoTranscript) => Err("none"),
            Err(TranscriptError::AccessDenied) => Err("no access"),
            Err(problem) => {
                log::warn!("web transcript failed: {}", class(&problem));
                Err("failed")
            }
        },
    };
    json(details_json(occurrence, &details, transcript))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::testing::state_on;

    fn occurrence(id: &str) -> Occurrence {
        Occurrence {
            message_id: id.to_owned(),
            started_at: None,
            recording_url: format!("https://recordings.example.com/{id}.mp4"),
            recording_name: None,
            duration_seconds: None,
            organizer_id: None,
            audio_only: false,
        }
    }

    #[test]
    fn a_recording_list_is_kept_five_minutes_for_its_own_chat() {
        let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        keep(&state, "a", &[occurrence("r1")], Instant::now());
        assert_eq!(kept(&state, "a"), Some(vec![occurrence("r1")]));
        assert_eq!(kept(&state, "b"), None);
        let old = Instant::now()
            .checked_sub(OCCURRENCES_FRESH + Duration::from_secs(1))
            .unwrap();
        keep(&state, "b", &[occurrence("r2")], old);
        assert_eq!(kept(&state, "b"), None);
        assert_eq!(kept(&state, "a"), Some(vec![occurrence("r1")]));
    }

    #[tokio::test]
    async fn a_recording_is_listed_at_most_once_per_ask() {
        let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let lists = std::cell::Cell::new(0);
        let listing = |ids: &'static [&'static str]| {
            let lists = &lists;
            async move || {
                lists.set(lists.get() + 1);
                Ok(ids.iter().map(|id| occurrence(id)).collect())
            }
        };
        // Nothing kept: one list, also when it is not there.
        let found = super::occurrence(&state, "a", "r2", listing(&["r1"])).await;
        assert_eq!((found.unwrap(), lists.get()), (None, 1));
        // Kept: no list.
        let found = super::occurrence(&state, "a", "r1", listing(&["r1"])).await;
        assert_eq!((found.unwrap(), lists.get()), (Some(occurrence("r1")), 1));
        // Newer than the kept list: listed once more, and that list kept.
        let found = super::occurrence(&state, "a", "r2", listing(&["r2", "r1"])).await;
        assert_eq!((found.unwrap(), lists.get()), (Some(occurrence("r2")), 2));
        assert_eq!(kept(&state, "a").unwrap().len(), 2);
    }
}
