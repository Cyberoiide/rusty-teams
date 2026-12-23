//! Meeting recaps of a chat: the recordings, and one with its transcript. Meeting content: never
//! logged, never stored, never kept in memory, and every answer says `no-store`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use chatsvc::transcripts::merge_consecutive_turns;
use chatsvc::{Occurrence, Recap, RecordingDetails, TranscriptError, TranscriptTurn};
use chrono::Utc;
use serde_json::{Value, json};

use super::{demo, no_store};
use crate::web::WebState;
use crate::web::api::{error, json, not_found, refused, time};
use crate::web::teams::Failure;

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

/// `GET /api/chats/{id}/recaps`: the recordings of a meeting chat, newest first.
pub(super) async fn list(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
) -> Response {
    let occurrences = if state.demo {
        Ok(demo::occurrences(&chat_id, Utc::now()))
    } else {
        let Some(session) = state.session.get() else {
            return no_store(refused(Failure::NotSignedIn));
        };
        Recap::new(session).occurrences(&chat_id).await
    };
    no_store(match occurrences {
        Ok(occurrences) => {
            let recaps: Vec<Value> = occurrences.iter().map(recap_json).collect();
            json(json!({ "recaps": recaps }))
        }
        Err(TranscriptError::NoRecording) => json(json!({ "recaps": [] })),
        Err(problem) => recap_failed("recaps", &problem),
    })
}

/// `GET /api/chats/{id}/recaps/{mid}`: one recording, `mid` the id of its message, with its
/// transcript when it has one.
pub(super) async fn one(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    no_store(if state.demo {
        demo_one(&chat_id, &message_id)
    } else {
        match state.session.get() {
            Some(session) => live_one(&Recap::new(session), &chat_id, &message_id).await,
            None => refused(Failure::NotSignedIn),
        }
    })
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

async fn live_one(recap: &Recap<'_>, chat_id: &str, message_id: &str) -> Response {
    let occurrences = match recap.occurrences(chat_id).await {
        Ok(occurrences) => occurrences,
        Err(TranscriptError::NoRecording) => return not_found(),
        Err(problem) => return recap_failed("recaps", &problem),
    };
    let Some(occurrence) = occurrences
        .iter()
        .find(|found| found.message_id == message_id)
    else {
        return not_found();
    };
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
