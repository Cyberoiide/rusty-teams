//! Scheduled send: `GET` and `POST /api/chats/{id}/scheduled`, `PATCH` and `DELETE
//! /api/chats/{id}/scheduled/{sid}`. Teams keeps them and sends them at their time.

use std::sync::Arc;

use agent_source::message_html::send_html;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Local, NaiveTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use teams_core::{Draft, ScheduledDraft, html_to_spans};

use super::super::custom_emoji;
use super::{Calls, MAX_TEXT_CHARS, plain_text, teams};
use crate::web::WebState;
use crate::web::api::{error, json, not_found, refused, sent_answer, time, write_failed};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, send_once};

/// The demo chat with scheduled messages.
const DEMO_CHAT: &str = "19:demo-release@thread.v2";

/// `at` of the page: RFC 3339 with its offset, a minute to a year ahead of `now`.
fn parse_at(at: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let at = DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc);
    (at >= now + Duration::minutes(1) && at <= now + Duration::days(365)).then_some(at)
}

fn draft_json(id: &str, at: DateTime<Utc>, text: &str, editable: bool) -> Value {
    json!({"id": id, "at": time(at), "text": text, "editable": editable})
}

/// The page edits a scheduled message as plain text: only one whose text, sent again, shows the
/// same. Formatting, mentions, pictures and files, also of one made in Teams, would be lost.
fn editable(draft: &ScheduledDraft) -> bool {
    // The spans leave attachments out.
    if draft.has_files || draft.html.contains("<attachment") {
        return false;
    }
    let again = send_html(&Draft::from_markdown(&plain_text(&draft.html)).to_html());
    html_to_spans(&again) == html_to_spans(&draft.html)
}

/// Tomorrow at 09:00 and in three days, in the server's time zone.
fn demo_list(chat: &str) -> Value {
    if chat != DEMO_CHAT {
        return json!([]);
    }
    let now = Local::now();
    let nine = NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default();
    let tomorrow = (now.date_naive() + Duration::days(1))
        .and_time(nine)
        .and_local_timezone(Local)
        .earliest()
        .map_or_else(|| Utc::now() + Duration::days(1), |at| at.to_utc());
    json!([
        draft_json(
            "demo-scheduled-1",
            tomorrow,
            "Good morning! The release notes are ready for review.",
            true
        ),
        draft_json(
            "demo-scheduled-2",
            Utc::now() + Duration::days(3),
            "Reminder: the retro moves to Friday.",
            true
        ),
    ])
}

/// `GET /api/chats/{id}/scheduled` → `[{ "id", "at", "text" }]` of this chat, by time.
pub async fn list(State(state): State<Arc<WebState>>, Path(chat_id): Path<String>) -> Response {
    if state.demo {
        return json(demo_list(&chat_id));
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.scheduled_list().await {
        Ok(drafts) => json(
            drafts
                .iter()
                .filter(|draft| draft.inner_thread_id == chat_id)
                .map(|draft| {
                    let text = plain_text(&draft.html);
                    draft_json(&draft.id, draft.send_at, &text, editable(draft))
                })
                .collect(),
        ),
        Err(problem) => write_failed("scheduled list", &problem),
    }
}

#[derive(Deserialize)]
struct Scheduled {
    text: String,
    at: Option<String>,
    id: Option<String>,
    /// Refused: Teams' scheduled drafts are made here without any.
    #[serde(default)]
    mentions: Vec<Value>,
}

/// The text as it goes out, or the answer to a body that is not one.
fn read(
    state: &WebState,
    body: &Bytes,
) -> std::result::Result<(String, Option<DateTime<Utc>>, Scheduled), Response> {
    let Ok(scheduled) = serde_json::from_slice::<Scheduled>(body) else {
        return Err(error(StatusCode::BAD_REQUEST, "text"));
    };
    let text = scheduled.text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
        return Err(error(StatusCode::BAD_REQUEST, "text"));
    }
    if !scheduled.mentions.is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, "mentions"));
    }
    let at = match &scheduled.at {
        Some(at) => match parse_at(at, Utc::now()) {
            Some(at) => Some(at),
            None => return Err(error(StatusCode::BAD_REQUEST, "at")),
        },
        None => None,
    };
    if scheduled
        .id
        .as_ref()
        .is_some_and(|id| id.len() > MAX_SEND_ID_BYTES)
    {
        return Err(error(StatusCode::BAD_REQUEST, "id"));
    }
    let html = send_html(&Draft::from_markdown(text).to_html());
    // A scheduled draft names no AMS objects, so the others could not see the pictures.
    match custom_emoji::has_codes(state, &html) {
        Ok(false) => Ok((html, at, scheduled)),
        Ok(true) => Err(error(StatusCode::BAD_REQUEST, "custom emoji")),
        Err(failure) => Err(sent_answer(Sent::No(failure))),
    }
}

/// `POST /api/chats/{id}/scheduled` `{ "text", "at", "id" }` → 201 `{"id"}`.
pub async fn create(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    let (html, at, scheduled) = match read(&state, &body) {
        Ok(read) => read,
        Err(answer) => return answer,
    };
    let Some(at) = at else {
        return error(StatusCode::BAD_REQUEST, "at");
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = {
        let chat_id = chat_id.clone();
        async move {
            let made = teams.schedule(&chat_id, &html, at).await;
            Sent::from(made.map(|draft| draft.id))
        }
    };
    sent_answer(send_once(&state, &chat_id, scheduled.id, work).await)
}

/// The scheduled message `id` of `chat`.
async fn find(
    teams: &dyn Calls,
    chat: &str,
    id: &str,
) -> teams_core::Result<Option<ScheduledDraft>> {
    let drafts = teams.scheduled_list().await?;
    Ok(drafts
        .into_iter()
        .find(|draft| draft.id == id && draft.inner_thread_id == chat))
}

/// `PATCH /api/chats/{id}/scheduled/{sid}` `{ "text", "at"? }` → 200 `{"id"}`.
pub async fn edit(
    State(state): State<Arc<WebState>>,
    Path((chat_id, draft_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let (html, at, _) = match read(&state, &body) {
        Ok(read) => read,
        Err(answer) => return answer,
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let draft = match find(&*teams, &chat_id, &draft_id).await {
        Ok(Some(draft)) => draft,
        Ok(None) => return not_found(),
        Err(problem) => return write_failed("scheduled edit", &problem),
    };
    if !editable(&draft) {
        return error(StatusCode::CONFLICT, "edit in teams");
    }
    // Teams takes the time of the draft sent with the text.
    let draft = ScheduledDraft {
        send_at: at.unwrap_or(draft.send_at),
        ..draft
    };
    match teams.edit_scheduled(&draft, &html).await {
        Ok(edited) => json(json!({"id": edited.id})),
        Err(problem) => write_failed("scheduled edit", &problem),
    }
}

/// `DELETE /api/chats/{id}/scheduled/{sid}` → 204.
pub async fn cancel(
    State(state): State<Arc<WebState>>,
    Path((chat_id, draft_id)): Path<(String, String)>,
) -> Response {
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match find(&*teams, &chat_id, &draft_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(problem) => return write_failed("scheduled cancel", &problem),
    }
    match teams.cancel_scheduled_draft(&draft_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(problem) => write_failed("scheduled cancel", &problem),
    }
}

#[cfg(test)]
mod tests {
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{CHAT, Fake};
    use crate::web::testing::{LIVE, get_json, post, start_demo, start_live, write};

    #[test]
    fn at_needs_an_offset_and_a_time_ahead() {
        let now = DateTime::parse_from_rfc3339("2026-12-23T10:00:00Z")
            .unwrap()
            .to_utc();
        assert_eq!(
            parse_at("2026-12-24T09:00:00+01:00", now),
            Some(
                DateTime::parse_from_rfc3339("2026-12-24T08:00:00Z")
                    .unwrap()
                    .to_utc()
            )
        );
        assert!(parse_at("2026-12-23T10:01:00Z", now).is_some());
        for refused in [
            "2026-12-24T09:00:00",
            "2026-12-24 09:00",
            "tomorrow",
            "2026-12-23T10:00:30Z",
            "2026-12-22T09:00:00+01:00",
            "2027-12-24T09:00:00Z",
        ] {
            assert_eq!(parse_at(refused, now), None, "{refused}");
        }
    }

    #[tokio::test]
    async fn the_demo_has_two_scheduled_messages_in_one_chat() {
        let (addr, cookie) = start_demo().await;
        let path = "/api/chats/19%3Ademo-release%40thread.v2/scheduled";
        let list = get_json(addr, path, &cookie).await;
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 2);
        let at = |index: usize| {
            DateTime::parse_from_rfc3339(list[index]["at"].as_str().unwrap())
                .unwrap()
                .to_utc()
        };
        assert!(Utc::now() < at(0) && at(0) < at(1));
        assert!(!list[0]["text"].as_str().unwrap().is_empty());
        let other = get_json(addr, "/api/chats/demo-1/scheduled", &cookie).await;
        assert_eq!(other, json!([]));
        // Writes need Teams.
        let at = (Utc::now() + Duration::days(1)).to_rfc3339();
        let body = format!(r#"{{"text":"hi","at":"{at}"}}"#);
        assert!(
            write(addr, "POST", path, &cookie, &body)
                .await
                .0
                .starts_with("HTTP/1.1 503")
        );
        let one = format!("{path}/demo-scheduled-1");
        assert!(
            write(addr, "PATCH", &one, &cookie, &body)
                .await
                .0
                .starts_with("HTTP/1.1 503")
        );
        assert!(
            write(addr, "DELETE", &one, &cookie, "")
                .await
                .0
                .starts_with("HTTP/1.1 503")
        );
    }

    #[tokio::test]
    async fn a_scheduled_message_goes_to_teams_once() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        for (body, code) in [
            (
                r#"{"text":"hi","at":"2026-12-24T09:00:00"}"#.to_owned(),
                "at",
            ),
            (r#"{"text":"hi"}"#.to_owned(), "at"),
            (
                r#"{"text":" ","at":"2030-01-01T09:00:00Z"}"#.to_owned(),
                "text",
            ),
            (
                r#"{"text":"@A","at":"2030-01-01T09:00:00Z","mentions":[{"id":"u"}]}"#.to_owned(),
                "mentions",
            ),
        ] {
            let (status, answer) = post(addr, &cookie, "scheduled", &body).await;
            assert!(status.starts_with("HTTP/1.1 400"), "{body}: {status}");
            assert_eq!(answer, format!(r#"{{"error":"{code}"}}"#));
        }
        let at = Utc::now() + Duration::days(1);
        let body = format!(
            r#"{{"text":"**hi**","at":"{}","id":"s1"}}"#,
            at.to_rfc3339()
        );
        let (status, answer) = post(addr, &cookie, "scheduled", &body).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        assert_eq!(answer, r#"{"id":"d1"}"#);
        assert_eq!(
            post(addr, &cookie, "scheduled", &body).await.1,
            r#"{"id":"d1"}"#
        );
        let scheduled = fake.scheduled.lock().unwrap().clone();
        assert_eq!(scheduled.len(), 1);
        assert_eq!(scheduled[0].0, CHAT);
        assert!(scheduled[0].1.contains("<b>hi</b>"), "{}", scheduled[0].1);
        assert_eq!(scheduled[0].2.timestamp(), at.timestamp());
    }

    #[test]
    fn a_scheduled_message_with_a_file_is_not_edited_here() {
        let draft = |html: &str, has_files| ScheduledDraft {
            id: "d1".to_owned(),
            client_message_id: "1".to_owned(),
            inner_thread_id: CHAT.to_owned(),
            send_at: Utc::now(),
            html: html.to_owned(),
            delivery_state: None,
            has_files,
        };
        assert!(editable(&draft("<p>see you</p>", false)));
        assert!(!editable(&draft("<p>see you</p>", true)));
        let attached = r#"<p>see you</p><attachment id="f1"></attachment>"#;
        assert!(!editable(&draft(attached, false)));
    }

    /// Plain text can be edited here; formatting, mentions or pictures would be lost: in Teams.
    #[tokio::test]
    async fn only_a_plain_scheduled_message_is_edited_here() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let at = (Utc::now() + Duration::days(1)).to_rfc3339();
        for (id, text) in [("p1", "see you"), ("p2", "**see** you")] {
            let body = format!(r#"{{"text":"{text}","at":"{at}","id":"{id}"}}"#);
            let (status, _) = post(addr, &cookie, "scheduled", &body).await;
            assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        }
        let list = get_json(addr, &format!("{LIVE}/scheduled"), &cookie).await;
        let editable: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (item["id"].clone(), item["editable"].clone()))
            .collect();
        assert_eq!(
            editable,
            [(json!("d1"), json!(true)), (json!("d2"), json!(false))]
        );
        let body = r#"{"text":"see you later"}"#;
        let (status, _) = write(
            addr,
            "PATCH",
            &format!("{LIVE}/scheduled/d1"),
            &cookie,
            body,
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        let (status, answer) = write(
            addr,
            "PATCH",
            &format!("{LIVE}/scheduled/d2"),
            &cookie,
            body,
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 409"), "{status}");
        assert_eq!(answer, r#"{"error":"edit in teams"}"#);
        let kept = fake.scheduled.lock().unwrap().clone();
        assert!(kept[0].1.contains("see you later"), "{}", kept[0].1);
        assert!(kept[1].1.contains("<b>see</b>"), "{}", kept[1].1);
    }
}
