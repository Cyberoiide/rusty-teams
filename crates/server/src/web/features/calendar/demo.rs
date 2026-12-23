//! Invented events for `--demo`: nothing here comes from a real account.

use chatsvc::{CalendarEvent, ResponseType, ShowAs};
use chrono::{DateTime, Datelike, Days, Duration, FixedOffset, NaiveDate, NaiveTime, Utc, Weekday};
use serde_json::{Value, json};

use crate::demo::{JONAS, LEA, MARA, ME, PRIYA};

const STANDUP: &str = "demo-standup";
const DESIGN_BODY: &str = r#"<html><body><h2>Agenda</h2><ul><li>New sidebar</li><li>Open questions</li></ul><p>Drafts: <a href="https://example.com/design/drafts">Design drafts</a></p><script>alert(1)</script><img src="https://example.invalid/pixel.png" onerror="alert(2)"><p><a href="javascript:alert(3)">Old drafts</a></p></body></html>"#;

/// The events between `from` and `to`, around the day of `now` in the offset of `from`.
pub fn events(
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
    now: DateTime<Utc>,
) -> Vec<CalendarEvent> {
    let offset = *from.offset();
    // Everything is on the wall clock first, written as UTC: all-day events stay so.
    let wall_clock = |at: DateTime<FixedOffset>| at.with_timezone(&offset).naive_local().and_utc();
    let (from, to) = (wall_clock(from), wall_clock(to));
    let mut events: Vec<CalendarEvent> = from
        .date_naive()
        .iter_days()
        .take_while(|day| *day <= to.date_naive())
        .filter(|day| !matches!(day.weekday(), Weekday::Sat | Weekday::Sun))
        .map(standup)
        .chain(single_events(now.with_timezone(&offset).date_naive()))
        .filter(|event| event.start < to && event.end > from)
        .collect();
    for event in events.iter_mut().filter(|event| !event.all_day) {
        let ahead = Duration::seconds(offset.local_minus_utc().into());
        event.start -= ahead;
        event.end -= ahead;
    }
    events.sort_by_key(|event| (event.start, event.end));
    events
}

/// The answer of Graph for one event, whatever its day is.
pub fn details(id: &str) -> Option<Value> {
    let event = if id.starts_with(STANDUP) {
        standup(NaiveDate::default())
    } else {
        single_events(NaiveDate::default())
            .into_iter()
            .find(|event| event.object_id == id)?
    };
    let (attendees, body, zone) = match id {
        "demo-design" => (design_attendees(), DESIGN_BODY, "UTC"),
        "demo-planning" => (
            json!([]),
            "<p>Plan the next two weeks.</p>",
            "Eastern Standard Time",
        ),
        "demo-release" => (json!([]), "<p>On call for the release.</p>", "UTC"),
        "demo-customer" => (
            json!([]),
            "<p>They host the call on their own system.</p>",
            "UTC",
        ),
        _ if event.series => (
            json!([]),
            "<p>What you did, what you do next, what blocks you.</p>",
            "UTC",
        ),
        _ => (json!([]), "", "UTC"),
    };
    Some(json!({
        "location": {"displayName": event.location},
        "organizer": {"emailAddress": {
            "name": event.organizer_name,
            "address": event.organizer_address,
        }},
        "onlineMeeting": {"joinUrl": event.join_url},
        "seriesMasterId": event.series_master_id,
        "attendees": attendees,
        "body": {"contentType": "html", "content": body},
        "originalStartTimeZone": zone,
    }))
}

fn design_attendees() -> Value {
    let attendee = |name: &str, mail: &str, response: &str, kind: &str| {
        json!({
            "type": kind,
            "status": {"response": response},
            "emailAddress": {"name": name, "address": mail},
        })
    };
    json!([
        attendee(MARA.1, &mail(MARA.1), "none", "required"),
        attendee(ME.1, &mail(ME.1), "none", "required"),
        attendee(JONAS.1, &mail(JONAS.1), "accepted", "required"),
        attendee(PRIYA.1, &mail(PRIYA.1), "tentativelyAccepted", "required"),
        attendee(LEA.1, &mail(LEA.1), "declined", "required"),
        attendee("Alex Kim", "alex.kim@example.com", "accepted", "required"),
        attendee("Alex Kim", "alex.kim2@example.com", "none", "optional"),
        attendee("Room 4", "room4@example.com", "accepted", "resource"),
    ])
}

/// `mara@example.com`
fn mail(name: &str) -> String {
    let first = name.split(' ').next().unwrap_or(name);
    format!("{}@example.com", first.to_lowercase())
}

fn join_url(id: &str) -> Option<String> {
    Some(format!(
        "https://teams.microsoft.com/l/meetup-join/19%3ameeting_{id}%40thread.v2/0?context=%7b%22Tid%22%3a%22demo-tenant%22%2c%22Oid%22%3a%22demo-organizer%22%7d"
    ))
}

/// An accepted event of `length` minutes, with a Teams link.
fn event(
    id: &str,
    subject: &str,
    organizer: (&str, &str),
    (day, hour, minute): (NaiveDate, i64, i64),
    length: i64,
) -> CalendarEvent {
    let start = day.and_time(NaiveTime::MIN).and_utc() + Duration::minutes(hour * 60 + minute);
    CalendarEvent {
        object_id: id.to_owned(),
        ical_uid: Some(format!("{id}-uid")),
        subject: subject.to_owned(),
        start,
        end: start + Duration::minutes(length),
        online: true,
        join_url: join_url(id),
        organizer_name: Some(organizer.1.to_owned()),
        organizer_address: Some(mail(organizer.1)),
        response: ResponseType::Accepted,
        ..CalendarEvent::default()
    }
}

fn standup(day: NaiveDate) -> CalendarEvent {
    CalendarEvent {
        object_id: format!("{STANDUP}-{day}"),
        series: true,
        series_master_id: Some(STANDUP.to_owned()),
        ..event(STANDUP, "Team standup", MARA, (day, 9, 0), 15)
    }
}

fn offline(event: CalendarEvent, location: Option<&str>) -> CalendarEvent {
    CalendarEvent {
        online: false,
        join_url: None,
        location: location.map(str::to_owned),
        ..event
    }
}

fn single_events(today: NaiveDate) -> Vec<CalendarEvent> {
    let in_days = |days| today + Days::new(days);
    let tomorrow = in_days(1);
    let next_monday = in_days(7 - u64::from(today.weekday().num_days_from_monday()));
    let day_minutes = 24 * 60;
    vec![
        CalendarEvent {
            response: ResponseType::NotResponded,
            location: Some("Room 4".to_owned()),
            ..event("demo-design", "Design review", MARA, (today, 10, 0), 60)
        },
        CalendarEvent {
            response: ResponseType::Tentative,
            show_as: ShowAs::Tentative,
            ..event("demo-budget", "Budget check", JONAS, (today, 10, 30), 60)
        },
        offline(
            event("demo-coffee", "Coffee with Lea", LEA, (today, 10, 45), 30),
            Some("Room 2"),
        ),
        CalendarEvent {
            response: ResponseType::Declined,
            show_as: ShowAs::Free,
            ..event("demo-lunch", "Lunch talk", LEA, (today, 12, 0), 45)
        },
        CalendarEvent {
            response: ResponseType::Organizer,
            ..event("demo-roadmap", "Roadmap sync", ME, (today, 14, 0), 45)
        },
        CalendarEvent {
            cancelled: true,
            show_as: ShowAs::Free,
            ..event("demo-vendor", "Vendor check-in", PRIYA, (today, 16, 0), 30)
        },
        CalendarEvent {
            join_url: Some("https://meet.example.com/abc".to_owned()),
            ..event(
                "demo-customer",
                "Customer call",
                PRIYA,
                (tomorrow, 11, 0),
                45,
            )
        },
        event("demo-planning", "Planning", PRIYA, (tomorrow, 15, 0), 60),
        offline(
            event(
                "demo-release",
                "Release night",
                JONAS,
                (tomorrow, 22, 0),
                4 * 60,
            ),
            None,
        ),
        CalendarEvent {
            all_day: true,
            ..offline(
                event(
                    "demo-offsite",
                    "Team offsite",
                    MARA,
                    (in_days(3), 0, 0),
                    2 * day_minutes,
                ),
                Some("Harbour House"),
            )
        },
        CalendarEvent {
            all_day: true,
            show_as: ShowAs::Free,
            organizer_name: None,
            organizer_address: None,
            ..offline(
                event(
                    "demo-holiday",
                    "Company holiday",
                    ME,
                    (next_monday + Days::new(2), 0, 0),
                    day_minutes,
                ),
                None,
            )
        },
    ]
}
