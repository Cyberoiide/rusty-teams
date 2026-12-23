//! The calendar: events, invites and answers.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them. What is in an
//! event comes from other people: it is data for the page and never a log line.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use chatsvc::ical::resolve_tzid;
use chatsvc::{
    Attendee, Calendar, CalendarEvent, EventAttendee, NewEvent, Repeat, Reply, ResponseType,
    ShowAs, apply_event_details, new_event_body,
};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use teams_core::{BoxFuture, Result, Span, html_to_spans};

use super::for_engines;
use crate::web::api::{
    changed, error, json, not_found, query, refused, sent_answer, time, write_failed,
};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, send_once};
use crate::web::{Change, WebState, spans};

mod demo;

const MAX_RANGE_DAYS: i64 = 100;
const MAX_TITLE_CHARS: usize = 255;
const MAX_NOTE_CHARS: usize = 20_000;
const MAX_ATTENDEES: usize = 200;
const MAX_ADDRESS_CHARS: usize = 254;

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/calendar", get(list).post(create))
            // The event id goes in the query or the body: a proxy may refuse a `%2F` in a path.
            .route("/api/calendar/event", get(details))
            .route("/api/calendar/response", post(respond))
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {}
for_engines!(impl Calls {});

/// The calendar of the user's mailbox. A trait, so the tests have one without Teams.
trait Mailbox: Send + Sync {
    fn view(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<CalendarEvent>>>;
    fn details<'a>(&'a self, id: &'a str, uid: Option<&'a str>) -> BoxFuture<'a, Result<Value>>;
    /// Its name as the mailbox stores it: Windows or IANA.
    fn time_zone(&self) -> BoxFuture<'_, Option<String>>;
    /// Gives the id of the event.
    fn create(&self, body: Value) -> BoxFuture<'_, Result<String>>;
    fn respond<'a>(
        &'a self,
        id: &'a str,
        uid: Option<&'a str>,
        reply: Reply,
        notify: bool,
    ) -> BoxFuture<'a, Result<()>>;
}

struct Outlook(::session::Session);

impl Mailbox for Outlook {
    fn view(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<CalendarEvent>>> {
        Box::pin(async move { Ok(Calendar::new(&self.0).calendar_view(from, to).await?) })
    }

    fn details<'a>(&'a self, id: &'a str, uid: Option<&'a str>) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { Ok(Calendar::new(&self.0).event_details(id, uid).await?) })
    }

    fn time_zone(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            match graph::Graph::new(self.0.clone()).working_hours().await {
                Ok(hours) => hours.time_zone,
                Err(problem) => {
                    let problem = crate::loggable(&problem.into());
                    log::warn!("web calendar: time zone not read, using UTC: {problem}");
                    None
                }
            }
        })
    }

    fn create(&self, body: Value) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move { Ok(Calendar::new(&self.0).create_event_body(body).await?.id) })
    }

    fn respond<'a>(
        &'a self,
        id: &'a str,
        uid: Option<&'a str>,
        reply: Reply,
        notify: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let calendar = Calendar::new(&self.0);
            Ok(calendar.respond(id, uid, reply, notify, "").await?)
        })
    }
}

/// `None` before sign-in and in demo mode.
fn mailbox(state: &WebState) -> Option<Arc<dyn Mailbox>> {
    #[cfg(test)]
    if let Some(fake) = state.ext::<tests::InPlace>().0.get() {
        return Some(fake.clone());
    }
    Some(Arc::new(Outlook(state.session.get()?.clone())))
}

/// `GET /api/calendar?from=<RFC 3339>&to=<RFC 3339>`
async fn list(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let moment = |key| DateTime::parse_from_rfc3339(&query(&uri, key)?).ok();
    let Some(from) = moment("from") else {
        return error(StatusCode::BAD_REQUEST, "from");
    };
    let in_range =
        |to: &DateTime<FixedOffset>| *to > from && *to - from <= Duration::days(MAX_RANGE_DAYS);
    let Some(to) = moment("to").filter(in_range) else {
        return error(StatusCode::BAD_REQUEST, "to");
    };
    let events = if state.demo {
        demo::events(from, to, Utc::now())
    } else {
        let Some(mailbox) = mailbox(&state) else {
            return refused(Failure::NotSignedIn);
        };
        match mailbox.view(from.to_utc(), to.to_utc()).await {
            Ok(events) => events,
            Err(problem) => return write_failed("calendar", &problem),
        }
    };
    let events: Vec<Value> = events.iter().map(event_json).collect();
    json(json!({"events": events}))
}

fn event_json(event: &CalendarEvent) -> Value {
    let days = event.all_day.then(|| all_day_dates(event));
    let organizer = organizer_json(event);
    json!({
        "id": event.object_id,
        "uid": event.ical_uid,
        "master": event.series_master_id,
        "subject": event.subject,
        "start": time(event.start),
        "end": time(event.end),
        "all_day": event.all_day,
        "first_day": days.map(|(first, _)| first.to_string()),
        "end_day": days.map(|(_, end)| end.to_string()),
        "cancelled": event.cancelled,
        "online": event.online,
        "join_url": event.join_url,
        "can_respond": event.response != ResponseType::Organizer
            && !organizer.is_null()
            && !event.cancelled,
        "organizer": organizer,
        "response": response_name(event.response),
        "show_as": match event.show_as {
            ShowAs::Free => "free",
            ShowAs::Tentative => "tentative",
            ShowAs::Busy => "busy",
            ShowAs::OutOfOffice => "oof",
            ShowAs::WorkingElsewhere => "elsewhere",
        },
        "location": event.location,
        "series": event.series,
    })
}

/// The first day and the day after the last one, as `all_day_dates` of
/// app-call-model/src/week_grid.rs: the midnights may be those of another zone.
// shortcut: midnights of zones past +12 give the day before, add the offset of the page when an
// event is seen to come with them.
fn all_day_dates(event: &CalendarEvent) -> (NaiveDate, NaiveDate) {
    let nearest_midnight = |time: DateTime<Utc>| (time + Duration::hours(12)).date_naive();
    let first = nearest_midnight(event.start);
    let end = nearest_midnight(event.end);
    (first, end.max(first + Duration::days(1)))
}

fn organizer_json(event: &CalendarEvent) -> Value {
    match &event.organizer_name {
        Some(name) => json!({"name": name, "mail": event.organizer_address}),
        None => Value::Null,
    }
}

fn response_name(response: ResponseType) -> &'static str {
    match response {
        ResponseType::Organizer => "organizer",
        ResponseType::Accepted => "accepted",
        ResponseType::Tentative => "tentative",
        ResponseType::Declined => "declined",
        ResponseType::NotResponded => "none",
    }
}

/// `GET /api/calendar/event?id=<event id>&uid=<ical uid>`: what the list does not have.
async fn details(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let Some(id) = query(&uri, "id").filter(|id| !id.is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "event");
    };
    if state.demo {
        return match demo::details(&id) {
            Some(entry) => {
                let event = described(&entry);
                json(details_json(&event, &entry, body_spans(&event)))
            }
            None => not_found(),
        };
    }
    let Some(mailbox) = mailbox(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let uid = query(&uri, "uid").filter(|uid| !uid.is_empty());
    let entry = match mailbox.details(&id, uid.as_deref()).await {
        Ok(entry) => entry,
        Err(problem) => return write_failed("calendar event", &problem),
    };
    let event = described(&entry);
    let mut body = body_spans(&event);
    // An occurrence often comes without the text of its series.
    if body.is_empty()
        && let Some(master) = &event.series_master_id
        && let Ok(master) = mailbox.details(master, None).await
    {
        body = body_spans(&described(&master));
    }
    json(details_json(&event, &entry, body))
}

fn described(entry: &Value) -> CalendarEvent {
    let mut event = CalendarEvent::default();
    apply_event_details(&mut event, entry);
    event
}

fn details_json(event: &CalendarEvent, entry: &Value, body: Vec<Span>) -> Value {
    let attendees: Vec<Value> = event
        .attendees
        .iter()
        .filter(|attendee| !is_organizer(event, attendee))
        .map(|attendee| {
            json!({
                "name": attendee.name,
                "mail": attendee.address,
                "response": response_name(attendee.response),
                "required": attendee.required,
            })
        })
        .collect();
    json!({
        "location": event.location,
        "join_url": event.join_url,
        "organizer": organizer_json(event),
        "series": event.series,
        "master": event.series_master_id,
        "attendees": attendees,
        "body": spans::to_json(&body, "", ""),
        "zone": entry["originalStartTimeZone"].as_str().and_then(shown_zone),
    })
}

/// `is_organizer` of app/src/views/calendar_event_dialog.rs: Outlook lists the organizer among the
/// attendees, often without the organizer response.
fn is_organizer(event: &CalendarEvent, attendee: &EventAttendee) -> bool {
    if attendee.response == ResponseType::Organizer {
        return true;
    }
    match (&attendee.address, &event.organizer_address) {
        (Some(address), Some(organizer)) => address.eq_ignore_ascii_case(organizer),
        _ => event.organizer_name.as_deref() == Some(attendee.name.as_str()),
    }
}

fn body_spans(event: &CalendarEvent) -> Vec<Span> {
    let html = event.body_html.as_deref().unwrap_or_default();
    let spans = html_to_spans(html);
    if spans.is_empty() {
        let preview = event.body_preview.clone();
        return preview.map(Span::Text).into_iter().collect();
    }
    spans
}

/// The IANA name of a zone. `None` for UTC too: many programs write it without meaning it.
fn shown_zone(name: &str) -> Option<&'static str> {
    let zone = resolve_tzid(name)?.name();
    let utc = matches!(
        zone.strip_prefix("Etc/").unwrap_or(zone),
        "UTC" | "UCT" | "Universal" | "Zulu" | "GMT" | "GMT0" | "GMT+0" | "GMT-0" | "Greenwich"
    );
    (!utc).then_some(zone)
}

#[derive(Deserialize)]
struct NewMeeting {
    id: String,
    title: String,
    all_day: bool,
    /// With its offset; a date for an all-day event.
    start: String,
    /// The day after the last one for an all-day event.
    end: String,
    attendees: Vec<Invitee>,
    teams: bool,
    note: String,
}

#[derive(Deserialize)]
struct Invitee {
    name: String,
    mail: String,
}

/// `POST /api/calendar`: a new event, with invitations to its attendees.
async fn create(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(meeting) = serde_json::from_slice::<NewMeeting>(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    let event = match new_event(&meeting) {
        Ok(event) => event,
        Err(field) => return error(StatusCode::BAD_REQUEST, field),
    };
    let Some(mailbox) = mailbox(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let id = meeting.id.clone();
    let work = {
        let state = state.clone();
        async move {
            let zone = mailbox.time_zone().await;
            let body = event_body(&meeting, event, zone);
            told(&state, Sent::from(mailbox.create(body).await))
        }
    };
    sent_answer(send_once(&state, "", Some(id), work).await)
}

/// Tells open pages of a write that worked.
fn told(state: &WebState, sent: Sent) -> Sent {
    if matches!(sent, Sent::Yes { .. }) {
        changed(
            state,
            Change::Event {
                kind: "calendar",
                data: json!({}),
            },
        );
    }
    sent
}

fn is_send_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_SEND_ID_BYTES
}

/// The event in UTC, or the name of the first field that is wrong. The days of an all-day event
/// are midnights in UTC.
fn new_event(meeting: &NewMeeting) -> std::result::Result<NewEvent, &'static str> {
    if !is_send_id(&meeting.id) {
        return Err("id");
    }
    let subject = meeting.title.trim();
    if subject.is_empty() || subject.chars().count() > MAX_TITLE_CHARS {
        return Err("title");
    }
    let moment = |text: &str| {
        if meeting.all_day {
            let day = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
            Some(day.and_time(NaiveTime::MIN).and_utc())
        } else {
            Some(DateTime::parse_from_rfc3339(text).ok()?.to_utc())
        }
    };
    let start = moment(&meeting.start).ok_or("start")?;
    let end = moment(&meeting.end)
        .filter(|end| *end > start)
        .ok_or("end")?;
    let invitees = &meeting.attendees;
    if invitees.len() > MAX_ATTENDEES || !invitees.iter().all(|one| is_address(&one.mail)) {
        return Err("attendees");
    }
    if meeting.note.chars().count() > MAX_NOTE_CHARS {
        return Err("note");
    }
    let mut seen = HashSet::new();
    let attendees = invitees
        .iter()
        .filter(|invitee| seen.insert(invitee.mail.to_lowercase()))
        .map(|invitee| Attendee {
            name: invitee.name.clone(),
            address: invitee.mail.clone(),
        })
        .collect();
    Ok(NewEvent {
        subject: subject.to_owned(),
        start,
        end,
        local_start: start.naive_utc(),
        local_end: end.naive_utc(),
        time_zone_name: None,
        day_shift: 0,
        attendees,
        repeat: Repeat::Never,
        details: meeting.note.clone(),
        show_as: ShowAs::Busy,
        rooms: Vec::new(),
        location: None,
    })
}

/// One plain address: nothing a mail program could read as two, or as a name.
fn is_address(text: &str) -> bool {
    let Some((person, domain)) = text.split_once('@') else {
        return false;
    };
    !person.is_empty()
        && domain.contains('.')
        && domain.split('.').all(|label| !label.is_empty())
        && text.chars().count() <= MAX_ADDRESS_CHARS
        && !domain.contains('@')
        && !text.contains(|character: char| {
            character.is_whitespace() || character.is_control() || ",;\"<>".contains(character)
        })
}

/// The Graph body. `zone` is the mailbox's: an event kept in it moves with its summer time.
fn event_body(meeting: &NewMeeting, mut event: NewEvent, zone: Option<String>) -> Value {
    let zone = zone.and_then(|name| Some((resolve_tzid(&name)?, name)));
    if let Some((zone, name)) = &zone {
        event.local_start = event.start.with_timezone(zone).naive_local();
        event.local_end = event.end.with_timezone(zone).naive_local();
        event.time_zone_name = Some(name.clone());
    }
    let mut body = new_event_body(&event);
    // Graph drops a second create with the same one.
    body["transactionId"] = json!(meeting.id);
    if meeting.all_day {
        let zone = zone.map_or("UTC".to_owned(), |(_, name)| name);
        let midnight = |day: DateTime<Utc>| json!({"dateTime": day.format("%Y-%m-%dT00:00:00").to_string(), "timeZone": zone});
        body["isAllDay"] = json!(true);
        body["start"] = midnight(event.start);
        body["end"] = midnight(event.end);
        // As Outlook does.
        body["showAs"] = json!(ShowAs::Free.graph_value());
    }
    if !meeting.teams
        && let Some(fields) = body.as_object_mut()
    {
        fields.insert("isOnlineMeeting".to_owned(), json!(false));
        fields.remove("onlineMeetingProvider");
    }
    body
}

#[derive(Deserialize)]
struct Answer {
    id: String,
    event: String,
    response: String,
    notify: bool,
    uid: Option<String>,
}

/// `POST /api/calendar/response` `{"id", "event", "response", "notify", "uid"}`: the answer to an
/// invitation. Without `notify` the organizer is told nothing.
async fn respond(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(answer) = serde_json::from_slice::<Answer>(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    if answer.event.is_empty() {
        return error(StatusCode::BAD_REQUEST, "event");
    }
    if !is_send_id(&answer.id) {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    let reply = match answer.response.as_str() {
        "accept" => Reply::Accept,
        "tentative" => Reply::Tentative,
        "decline" => Reply::Decline,
        _ => return error(StatusCode::BAD_REQUEST, "response"),
    };
    let Some(mailbox) = mailbox(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let uid = answer.uid.filter(|uid| !uid.is_empty());
    let event_id = answer.event;
    let work = {
        let state = state.clone();
        async move {
            let done = mailbox
                .respond(&event_id, uid.as_deref(), reply, answer.notify)
                .await;
            told(&state, Sent::from(done.map(|()| event_id)))
        }
    };
    sent_answer(send_once(&state, "", Some(answer.id), work).await)
}

#[cfg(test)]
mod tests;
