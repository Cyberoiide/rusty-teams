use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Mutex, OnceLock};

use chatsvc::parse_calendar_events;
use tokio::sync::Notify;
use tokio::sync::broadcast::Receiver;

use super::*;
use crate::web::teams::lock;
use crate::web::testing::{demo_store, get, get_json, serve, start, start_demo, state_on, write};

/// The mailbox a test puts in place of the real one.
#[derive(Default)]
pub(super) struct InPlace(pub(super) OnceLock<Arc<dyn Mailbox>>);

#[derive(Clone, Copy)]
enum Problem {
    Status(u16),
    Broken,
    SignedOut,
}

#[derive(Default)]
struct Fake {
    events: Vec<CalendarEvent>,
    entries: HashMap<&'static str, Value>,
    zone: Option<&'static str>,
    problem: Mutex<Option<Problem>>,
    /// The next write waits for it.
    gate: Mutex<Option<Arc<Notify>>>,
    ranges: Mutex<Vec<(DateTime<Utc>, DateTime<Utc>)>>,
    reads: Mutex<Vec<(String, Option<String>)>>,
    writes: Mutex<Vec<Value>>,
}

impl Fake {
    fn answer(&self) -> Result<()> {
        let problem = match *lock(&self.problem) {
            None => return Ok(()),
            Some(Problem::Status(status)) => {
                ::session::Error::api(status, "https://example.invalid", Value::Null)
            }
            Some(Problem::Broken) => ::session::Error::Cdp("gone".to_owned()),
            Some(Problem::SignedOut) => ::session::Error::LoginRequired("x".to_owned()),
        };
        Err(chatsvc::Error::from(problem).into())
    }

    async fn write(&self, write: Value) -> Result<()> {
        lock(&self.writes).push(write);
        let gate = lock(&self.gate).take();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        self.answer()
    }

    fn fail(&self, problem: Option<Problem>) {
        *lock(&self.problem) = problem;
    }

    fn written(&self) -> Vec<Value> {
        lock(&self.writes).clone()
    }
}

impl Mailbox for Fake {
    fn view(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<CalendarEvent>>> {
        lock(&self.ranges).push((from, to));
        Box::pin(async move { self.answer().map(|()| self.events.clone()) })
    }

    fn details<'a>(&'a self, id: &'a str, uid: Option<&'a str>) -> BoxFuture<'a, Result<Value>> {
        lock(&self.reads).push((id.to_owned(), uid.map(str::to_owned)));
        Box::pin(async move {
            self.answer()?;
            let missing = || ::session::Error::api(404, "https://example.invalid", Value::Null);
            let entry = self.entries.get(id).cloned();
            Ok(entry.ok_or_else(|| chatsvc::Error::from(missing()))?)
        })
    }

    fn time_zone(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move { self.zone.map(str::to_owned) })
    }

    fn create(&self, body: Value) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move { self.write(body).await.map(|()| "made".to_owned()) })
    }

    fn respond<'a>(
        &'a self,
        id: &'a str,
        uid: Option<&'a str>,
        reply: Reply,
        notify: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.write(json!([id, uid, format!("{reply:?}"), notify])))
    }
}

async fn start_fake(fake: Fake) -> (SocketAddr, String, Arc<Fake>, Receiver<Change>) {
    let fake = Arc::new(fake);
    let state = state_on(Arc::new(demo_store()));
    assert!(state.ext::<InPlace>().0.set(fake.clone()).is_ok());
    let news = state.changes.subscribe();
    let (addr, cookie) = serve(state).await;
    (addr, cookie, fake, news)
}

/// Whether open pages were told of the calendar since the last call.
fn told_pages(news: &mut Receiver<Change>) -> bool {
    std::iter::from_fn(|| news.try_recv().ok())
        .filter(|change| matches!(change, Change::Event { kind: "calendar", data } if *data == json!({})))
        .count()
        == 1
}

const DAY: &str = "/api/calendar?from=2026-12-23T00:00:00%2B01:00&to=2026-12-24T00:00:00%2B01:00";

fn meeting() -> Value {
    json!({
        "id": "send-1", "title": " Planning ", "all_day": false,
        "start": "2026-12-23T10:00:00+01:00", "end": "2026-12-23T10:30:00+01:00",
        "attendees": [{"name": "Ada Example", "mail": "ada@example.com"}],
        "teams": true, "note": "Agenda",
    })
}

fn with(mut body: Value, changes: Value) -> Value {
    for (key, value) in changes.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

async fn send(addr: SocketAddr, cookie: &str, body: &Value) -> (String, String) {
    write(addr, "POST", "/api/calendar", cookie, &body.to_string()).await
}

fn entry(fields: Value) -> Value {
    with(
        json!({
            "objectId": "e", "subject": "Design review",
            "startTime": "2026-12-23T09:00:00Z", "endTime": "2026-12-23T10:00:00Z",
            "organizerName": "Mara Lindqvist", "organizerAddress": "mara@example.com",
            "myResponseType": "Accepted", "showAs": "Busy",
        }),
        fields,
    )
}

fn one_event(fields: Value) -> Value {
    event_json(&parse_calendar_events(&json!([entry(fields)]))[0])
}

#[tokio::test]
async fn a_bad_range_is_400() {
    let (addr, cookie, fake, _) = start_fake(Fake::default()).await;
    let day = "2026-12-23T00:00:00Z";
    for (asked, code) in [
        (format!("to={day}"), "from"),
        (format!("from=today&to={day}"), "from"),
        (format!("from={day}"), "to"),
        (format!("from={day}&to=2026-12-24"), "to"),
        (format!("from={day}&to={day}"), "to"),
        (format!("from={day}&to=2026-12-22T00:00:00Z"), "to"),
        (format!("from={day}&to=2027-04-03T00:00:00Z"), "to"),
    ] {
        let (status, _, body) = get(addr, &format!("/api/calendar?{asked}"), &cookie).await;
        assert!(status.starts_with("http/1.1 400"), "{asked}: {status}");
        assert_eq!(body, json!({"error": code}).to_string().as_bytes());
    }
    assert!(lock(&fake.ranges).is_empty());
    let longest = format!("/api/calendar?from={day}&to=2027-04-02T00:00:00Z");
    assert_eq!(
        get_json(addr, &longest, &cookie).await,
        json!({"events": []})
    );
}

#[tokio::test]
async fn the_list_asks_for_the_range_of_the_page() {
    let events = parse_calendar_events(&json!([entry(json!({}))]));
    let fake = Fake {
        events,
        ..Fake::default()
    };
    let (addr, cookie, fake, _) = start_fake(fake).await;
    let raw = DAY.replace("%2B", "+");
    for path in [DAY, &raw] {
        let listed = get_json(addr, path, &cookie).await;
        assert_eq!(listed["events"][0]["id"], "e");
    }
    let utc = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
    let range = (utc("2026-12-22T23:00:00Z"), utc("2026-12-23T23:00:00Z"));
    assert_eq!(*lock(&fake.ranges), [range, range]);
    for (problem, status, code) in [
        (Problem::Status(403), "http/1.1 502", "teams"),
        (Problem::SignedOut, "http/1.1 503", "teams not signed in"),
    ] {
        fake.fail(Some(problem));
        for path in [DAY, "/api/calendar/event?id=e"] {
            let (got, _, body) = get(addr, path, &cookie).await;
            assert!(got.starts_with(status), "{path}: {got}");
            assert_eq!(body, json!({"error": code}).to_string().as_bytes());
        }
    }
}

#[tokio::test]
async fn without_a_session_everything_is_503() {
    let (addr, cookie) = start(demo_store()).await;
    for path in [DAY, "/api/calendar/event?id=e"] {
        let (status, _, _) = get(addr, path, &cookie).await;
        assert!(status.starts_with("http/1.1 503"), "{path}: {status}");
    }
    let reply = r#"{"id":"r","event":"e","response":"accept","notify":true,"uid":null}"#;
    let new = meeting().to_string();
    for (path, body) in [
        ("/api/calendar", new.as_str()),
        ("/api/calendar/response", reply),
    ] {
        let (status, body) = write(addr, "POST", path, &cookie, body).await;
        assert!(status.starts_with("HTTP/1.1 503"), "{path}: {status}");
        assert_eq!(body, r#"{"error":"teams not signed in"}"#);
    }
}

#[test]
fn a_timed_event_has_every_field() {
    let link = "https://example.com/join";
    let fields = json!({
        "iCalUid": "uid", "seriesMasterId": "master", "eventType": "occurrence",
        "skypeTeamsMeetingUrl": link, "location": "Room 4", "showAs": "WorkingElsewhere",
        "myResponseType": "TentativelyAccepted",
    });
    assert_eq!(
        one_event(fields),
        json!({
            "id": "e", "uid": "uid", "master": "master", "subject": "Design review",
            "start": "2026-12-23T09:00:00.000Z", "end": "2026-12-23T10:00:00.000Z",
            "all_day": false, "first_day": null, "end_day": null,
            "cancelled": false, "online": true, "join_url": link,
            "organizer": {"name": "Mara Lindqvist", "mail": "mara@example.com"},
            "response": "tentative", "can_respond": true,
            "show_as": "elsewhere", "location": "Room 4", "series": true,
        })
    );
}

#[test]
fn an_all_day_event_is_dates() {
    for (start, end, first_day, end_day) in [
        ("2026-12-23T00", "2026-12-25T00", "2026-12-23", "2026-12-25"),
        // Midnights of -8 and of +12.
        ("2026-12-23T08", "2026-12-24T08", "2026-12-23", "2026-12-24"),
        ("2026-12-22T12", "2026-12-23T12", "2026-12-23", "2026-12-24"),
        // Those of +13 on the 23rd are nearer to the 22nd: the known limit of `all_day_dates`.
        ("2026-12-22T11", "2026-12-23T11", "2026-12-22", "2026-12-23"),
        // At least one day.
        ("2026-12-23T00", "2026-12-23T00", "2026-12-23", "2026-12-24"),
    ] {
        let event = one_event(json!({
            "isAllDayEvent": true,
            "startTime": format!("{start}:00:00Z"),
            "endTime": format!("{end}:00:00Z"),
        }));
        assert_eq!(event["all_day"], true);
        assert_eq!(event["first_day"], first_day, "{start}");
        assert_eq!(event["end_day"], end_day, "{start}");
    }
}

#[test]
fn only_an_invitation_of_someone_can_be_answered() {
    assert_eq!(one_event(json!({}))["can_respond"], true);
    let own = one_event(json!({"myResponseType": "Organizer"}));
    assert_eq!(
        (&own["response"], &own["can_respond"]),
        (&json!("organizer"), &json!(false))
    );
    let cancelled = one_event(json!({"isCancelled": true}));
    assert_eq!(
        (&cancelled["cancelled"], &cancelled["can_respond"]),
        (&json!(true), &json!(false))
    );
    let nobody = one_event(json!({"organizerName": null}));
    assert_eq!(
        (&nobody["organizer"], &nobody["can_respond"]),
        (&Value::Null, &json!(false))
    );
}

fn details_of(entry: Value) -> Value {
    let event = described(&entry);
    details_json(&event, &entry, body_spans(&event))
}

#[test]
fn details_have_the_people_without_the_organizer_and_the_rooms() {
    let attendee = |name: &str, mail: &str, response: &str, kind: &str| {
        json!({
            "type": kind, "status": {"response": response},
            "emailAddress": {"name": name, "address": mail},
        })
    };
    let details = details_of(json!({
        "location": {"displayName": "Room 4"},
        "organizer": {"emailAddress": {"name": "Mara", "address": "mara@example.com"}},
        "onlineMeeting": {"joinUrl": "https://example.com/join"},
        "type": "singleInstance",
        "attendees": [
            attendee("Mara Lindqvist", "MARA@example.com", "none", "required"),
            attendee("Someone", "someone@example.com", "organizer", "required"),
            attendee("Ada", "ada@example.com", "accepted", "required"),
            attendee("Ben", "ben@example.com", "tentativelyAccepted", "optional"),
            attendee("Cleo", "cleo@example.com", "declined", "required"),
            attendee("Dan", "", "notResponded", "required"),
            attendee("Room 4", "room4@example.com", "accepted", "resource"),
        ],
        "bodyPreview": "Only a <b>preview</b>",
    }));
    let person = |name: &str, mail: Value, response: &str, required: bool| json!({"name": name, "mail": mail, "response": response, "required": required});
    assert_eq!(
        details,
        json!({
            "location": "Room 4", "join_url": "https://example.com/join",
            "organizer": {"name": "Mara", "mail": "mara@example.com"},
            "series": false, "master": null,
            "attendees": [
                person("Ada", json!("ada@example.com"), "accepted", true),
                person("Ben", json!("ben@example.com"), "tentative", false),
                person("Cleo", json!("cleo@example.com"), "declined", true),
                person("Dan", Value::Null, "none", true),
            ],
            "body": [{"t": "text", "v": "Only a <b>preview</b>"}],
            "zone": null,
        })
    );
    // Without addresses the name tells who the organizer is.
    let named = details_of(json!({
        "organizer": {"emailAddress": {"name": "Mara"}},
        "attendees": [{"name": "Mara"}, {"name": "Ada"}],
    }));
    assert_eq!(named["attendees"].as_array().unwrap().len(), 1);
    assert_eq!(named["body"], json!([]));
}

#[test]
fn a_hostile_body_is_only_text() {
    let html = r#"<style>p{}</style><p>hi<script>alert(1)</script><a href="javascript:alert(2)">x</a><img src="https://example.com/i.png" onerror="alert(3)"><a href="https://example.com/a">y</a></p>"#;
    let details = details_of(json!({"body": {"contentType": "html", "content": html}}));
    let body = details["body"].to_string();
    for banned in ["script", "alert", "onerror", "img", "<", "p{}"] {
        assert!(!body.contains(banned), "{banned}: {body}");
    }
    assert!(body.contains("https://example.com/a"), "{body}");
}

#[test]
fn the_zone_is_shown_when_it_says_something() {
    for (name, shown) in [
        ("Eastern Standard Time", Some("America/New_York")),
        ("Asia/Tokyo", Some("Asia/Tokyo")),
        ("UTC", None),
        ("Etc/UTC", None),
        ("Etc/GMT", None),
        ("Zulu", None),
        ("tzone://Microsoft/Custom", None),
        ("", None),
    ] {
        let details = details_of(json!({"originalStartTimeZone": name}));
        assert_eq!(details["zone"], json!(shown), "{name}");
    }
}

/// Graph ids hold `/`, `+` and `=`: in the query they arrive whole.
#[tokio::test]
async fn an_event_id_with_slashes_is_read_from_the_query() {
    let id = "AAMk/a+b==";
    let fake = Fake {
        entries: HashMap::from([(id, json!({"location": {"displayName": "Room 9"}}))]),
        ..Fake::default()
    };
    let (addr, cookie, fake, _) = start_fake(fake).await;
    let path = "/api/calendar/event?id=AAMk%2Fa%2Bb%3D%3D&uid=u";
    assert_eq!(get_json(addr, path, &cookie).await["location"], "Room 9");
    assert_eq!(*lock(&fake.reads), [(id.to_owned(), Some("u".to_owned()))]);
    for path in ["/api/calendar/event", "/api/calendar/event?id="] {
        let (status, _, body) = get(addr, path, &cookie).await;
        assert!(status.starts_with("http/1.1 400"), "{path}: {status}");
        assert_eq!(body, br#"{"error":"event"}"#);
    }
}

#[tokio::test]
async fn an_occurrence_without_a_body_has_that_of_its_series() {
    let body = |text: &str| json!({"contentType": "html", "content": text});
    let occurrence = |text: &str, master: &str| json!({"type": "occurrence", "seriesMasterId": master, "body": body(text)});
    let fake = Fake {
        entries: HashMap::from([
            ("empty", occurrence("<html><body></body></html>", "master")),
            ("own", occurrence("<p>Own</p>", "master")),
            ("orphan", occurrence("", "gone")),
            (
                "master",
                json!({"body": body("<p>Series</p>"), "location": {"displayName": "Old"}}),
            ),
        ]),
        ..Fake::default()
    };
    let (addr, cookie, fake, _) = start_fake(fake).await;
    for (path, text) in [
        ("empty&uid=u%201", json!([{"t": "text", "v": "Series"}])),
        ("own", json!([{"t": "text", "v": "Own"}])),
        ("orphan&uid=", json!([])),
    ] {
        let details = get_json(addr, &format!("/api/calendar/event?id={path}"), &cookie).await;
        assert_eq!(details["body"], text, "{path}");
        assert_eq!(
            details["location"],
            Value::Null,
            "only the body is the master's"
        );
        assert_eq!(details["series"], true);
    }
    let read = |id: &str, uid: Option<&str>| (id.to_owned(), uid.map(str::to_owned));
    assert_eq!(
        *lock(&fake.reads),
        [
            read("empty", Some("u 1")),
            read("master", None),
            read("own", None),
            read("orphan", None),
            read("gone", None),
        ]
    );
}

#[tokio::test]
async fn a_bad_new_event_names_the_field() {
    let (addr, cookie, fake, _) = start_fake(Fake::default()).await;
    let person = |mail: &str| json!([{"name": "Ada", "mail": mail}]);
    let many: Vec<Value> = (0..=MAX_ATTENDEES)
        .map(|n| json!({"name": "Ada", "mail": format!("ada{n}@example.com")}))
        .collect();
    let mut bad = vec![
        (json!({"note": null}), "body"),
        (json!({"teams": "yes"}), "body"),
        (json!({"attendees": [{"name": "Ada"}]}), "body"),
        (json!({"id": ""}), "id"),
        (json!({"id": "x".repeat(MAX_SEND_ID_BYTES + 1)}), "id"),
        (json!({"title": " \n"}), "title"),
        (json!({"title": "x".repeat(MAX_TITLE_CHARS + 1)}), "title"),
        (json!({"start": "2026-12-23T10:00:00"}), "start"),
        (json!({"start": "2026-12-23"}), "start"),
        (json!({"end": "soon"}), "end"),
        (json!({"end": "2026-12-23T09:00:00Z"}), "end"),
        (json!({"all_day": true}), "start"),
        (json!({"all_day": true, "start": "2026-12-23"}), "end"),
        (
            json!({"all_day": true, "start": "2026-12-23", "end": "2026-12-23"}),
            "end",
        ),
        (json!({"attendees": many}), "attendees"),
        (json!({"note": "x".repeat(MAX_NOTE_CHARS + 1)}), "note"),
    ];
    for mail in [
        "",
        "ada",
        "@example.com",
        "ada@",
        "ada@localhost",
        "ada@example.",
        "a@b@example.com",
        "ada @example.com",
        "ada@example.com,ben@example.com",
        "ada@example.com;b",
        "\"a\"@example.com",
        "Ada <ada@example.com>",
        "ada@example.com\n",
        "ada\u{0}@example.com",
    ] {
        bad.push((json!({"attendees": person(mail)}), "attendees"));
    }
    let long = format!("{}@example.com", "a".repeat(MAX_ADDRESS_CHARS));
    bad.push((json!({"attendees": person(&long)}), "attendees"));
    for (changes, code) in bad {
        let (status, body) = send(addr, &cookie, &with(meeting(), changes.clone())).await;
        assert!(status.starts_with("HTTP/1.1 400"), "{changes}: {status}");
        assert_eq!(body, json!({"error": code}).to_string(), "{changes}");
    }
    let (status, body) = write(addr, "POST", "/api/calendar", &cookie, "nope").await;
    assert!(status.starts_with("HTTP/1.1 400"), "{status}");
    assert_eq!(body, r#"{"error":"body"}"#);
    assert!(fake.written().is_empty());
    // The limits themselves are fine.
    let most = json!({
        "id": "x".repeat(MAX_SEND_ID_BYTES),
        "title": "é".repeat(MAX_TITLE_CHARS),
        "note": "é".repeat(MAX_NOTE_CHARS),
        "attendees": many[1..],
    });
    let (status, _) = send(addr, &cookie, &with(meeting(), most)).await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    assert!(is_address("o'brien+work@mail.example.com"));
}

/// The body Graph gets for `meeting()` with `changes`, in a mailbox of `zone`.
fn graph_body(changes: Value, zone: Option<&str>) -> Value {
    let meeting: NewMeeting = serde_json::from_value(with(meeting(), changes)).unwrap();
    let event = new_event(&meeting).unwrap();
    event_body(&meeting, event, zone.map(str::to_owned))
}

#[test]
fn a_new_event_is_written_in_the_zone_of_the_mailbox() {
    let zone = "W. Europe Standard Time";
    let at = |time: &str, zone: &str| json!({"dateTime": time, "timeZone": zone});
    let winter = json!({
        "subject": "Planning",
        "start": at("2026-12-23T10:00:00", zone),
        "end": at("2026-12-23T10:30:00", zone),
        "attendees": [{
            "type": "required",
            "emailAddress": {"address": "ada@example.com", "name": "Ada Example"},
        }],
        "isOnlineMeeting": true,
        "onlineMeetingProvider": "teamsForBusiness",
        "showAs": "busy",
        "body": {"contentType": "text", "content": "Agenda"},
        "transactionId": "send-1",
    });
    assert_eq!(graph_body(json!({}), Some(zone)), winter);
    // The page may be in another zone than the mailbox.
    let summer = json!({"start": "2026-07-01T04:00:00-04:00", "end": "2026-07-01T05:00:00-04:00"});
    let body = graph_body(summer, Some(zone));
    assert_eq!(body["start"], at("2026-07-01T10:00:00", zone));
    assert_eq!(body["end"], at("2026-07-01T11:00:00", zone));
    for unknown in [None, Some("tzone://Microsoft/Custom")] {
        let body = graph_body(json!({}), unknown);
        assert_eq!(body["start"], at("2026-12-23T09:00:00", "UTC"));
        assert_eq!(body["end"], at("2026-12-23T09:30:00", "UTC"));
    }
    let plain = graph_body(
        json!({"teams": false, "note": " ", "attendees": []}),
        Some(zone),
    );
    let mut expected = winter;
    expected["isOnlineMeeting"] = json!(false);
    expected["attendees"] = json!([]);
    let fields = expected.as_object_mut().unwrap();
    fields.remove("onlineMeetingProvider");
    fields.remove("body");
    assert_eq!(plain, expected);
}

#[test]
fn a_new_all_day_event_is_midnights_of_the_mailbox() {
    let days = json!({"all_day": true, "start": "2026-12-23", "end": "2026-12-25"});
    for (mailbox, zone) in [
        (Some("Tokyo Standard Time"), "Tokyo Standard Time"),
        (Some("Eastern Standard Time"), "Eastern Standard Time"),
        (Some("Mars"), "UTC"),
        (None, "UTC"),
    ] {
        let body = graph_body(days.clone(), mailbox);
        assert_eq!(body["isAllDay"], true);
        assert_eq!(body["showAs"], "free");
        assert_eq!(body["isOnlineMeeting"], true);
        assert_eq!(
            body["start"],
            json!({"dateTime": "2026-12-23T00:00:00", "timeZone": zone})
        );
        assert_eq!(
            body["end"],
            json!({"dateTime": "2026-12-25T00:00:00", "timeZone": zone})
        );
    }
}

#[test]
fn an_address_is_invited_once() {
    let twice = json!([
        {"name": "Ada", "mail": "Ada@example.com"},
        {"name": "Ben", "mail": "ben@example.com"},
        {"name": "Ada again", "mail": "ada@Example.com"},
    ]);
    let body = graph_body(json!({"attendees": twice}), None);
    let invited: Vec<&Value> = body["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|attendee| &attendee["emailAddress"]["address"])
        .collect();
    assert_eq!(invited, ["Ada@example.com", "ben@example.com"]);
}

const OUTCOMES: [(Option<Problem>, &str, &str); 6] = [
    (Some(Problem::Status(403)), "HTTP/1.1 502", "not sent"),
    (Some(Problem::Status(404)), "HTTP/1.1 502", "not sent"),
    (Some(Problem::Status(500)), "HTTP/1.1 504", "maybe sent"),
    (Some(Problem::Broken), "HTTP/1.1 504", "maybe sent"),
    (
        Some(Problem::SignedOut),
        "HTTP/1.1 503",
        "teams not signed in",
    ),
    (None, "HTTP/1.1 201", ""),
];

/// Each outcome of a write to `path`, with one request to Teams each. `made` is the id it answers.
async fn check_outcomes(path: &str, body: Value, made: &str) {
    let (addr, cookie, fake, mut news) = start_fake(Fake::default()).await;
    for (index, (problem, status, code)) in OUTCOMES.into_iter().enumerate() {
        fake.fail(problem);
        let body = with(body.clone(), json!({"id": format!("send-{index}")}));
        let (got, answer) = write(addr, "POST", path, &cookie, &body.to_string()).await;
        assert!(got.starts_with(status), "{code}: {got}");
        let expected = match problem {
            Some(_) => json!({"error": code}),
            None => json!({"id": made}),
        };
        assert_eq!(answer, expected.to_string());
        assert_eq!(fake.written().len(), index + 1, "{code}: never tried again");
        assert_eq!(told_pages(&mut news), problem.is_none(), "{code}");
    }
}

#[tokio::test]
async fn a_new_event_is_sent_not_sent_or_maybe_sent() {
    check_outcomes("/api/calendar", meeting(), "made").await;
}

#[tokio::test]
async fn an_answer_is_sent_not_sent_or_maybe_sent() {
    let answer =
        json!({"id": "", "event": "AAMk/1+x=", "response": "accept", "notify": true, "uid": null});
    check_outcomes("/api/calendar/response", answer, "AAMk/1+x=").await;
}

/// Also when the repeated request has other attendees: the id names the send.
#[tokio::test]
async fn a_repeated_new_event_is_made_once() {
    let gate = Arc::new(Notify::new());
    let fake = Fake {
        zone: Some("W. Europe Standard Time"),
        gate: Mutex::new(Some(gate.clone())),
        ..Fake::default()
    };
    let (addr, cookie, fake, mut news) = start_fake(fake).await;
    let body = meeting();
    let release = async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        gate.notify_one();
    };
    let (first, repeated, ()) = tokio::join!(
        send(addr, &cookie, &body),
        send(addr, &cookie, &body),
        release
    );
    assert!(first.0.starts_with("HTTP/1.1 201"), "{}", first.0);
    assert_eq!(first, repeated);
    let others = json!({"attendees": [{"name": "Ben", "mail": "ben@example.com"}]});
    let changed = with(body.clone(), others);
    assert_eq!(first, send(addr, &cookie, &changed).await);
    let written = fake.written();
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["start"]["timeZone"], "W. Europe Standard Time");
    assert!(told_pages(&mut news), "told once");
    send(addr, &cookie, &with(body, json!({"id": "send-2"}))).await;
    assert_eq!(fake.written().len(), 2);
}

#[tokio::test]
async fn an_answer_goes_out_as_asked() {
    let (addr, cookie, fake, _) = start_fake(Fake::default()).await;
    let path = "/api/calendar/response";
    let answer = json!({"id": "r", "event": "e", "response": "accept", "notify": true, "uid": "u"});
    for (changes, code) in [
        (json!({"event": null}), "body"),
        (json!({"event": ""}), "event"),
        (json!({"notify": null}), "body"),
        (json!({"uid": 7}), "body"),
        (json!({"id": ""}), "id"),
        (json!({"id": "x".repeat(MAX_SEND_ID_BYTES + 1)}), "id"),
        (json!({"response": "maybe"}), "response"),
        (json!({"response": "Accept"}), "response"),
    ] {
        let body = with(answer.clone(), changes).to_string();
        let (status, body) = write(addr, "POST", path, &cookie, &body).await;
        assert!(status.starts_with("HTTP/1.1 400"), "{status}");
        assert_eq!(body, json!({"error": code}).to_string());
    }
    assert!(fake.written().is_empty());
    for changes in [
        json!({"id": "1"}),
        json!({"id": "2", "response": "tentative", "notify": false, "uid": null}),
        json!({"id": "3", "response": "decline", "uid": ""}),
        // The same request again.
        json!({"id": "3", "response": "decline", "uid": ""}),
    ] {
        let body = with(answer.clone(), changes).to_string();
        let (status, _) = write(addr, "POST", path, &cookie, &body).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    }
    assert_eq!(
        fake.written(),
        [
            json!(["e", "u", "Accept", true]),
            json!(["e", null, "Tentative", false]),
            json!(["e", null, "Decline", true]),
        ]
    );
}

#[test]
fn the_demo_is_on_the_wall_clock_of_the_page() {
    // A Wednesday; late in the evening in UTC, already Thursday at +13.
    let now: DateTime<Utc> = "2026-12-23T20:00:00Z".parse().unwrap();
    for (offset, today) in [
        ("-08:00", 23),
        ("+00:00", 23),
        ("+05:30", 24),
        ("+13:00", 24),
    ] {
        let at = |day: u32| {
            DateTime::parse_from_rfc3339(&format!("2026-12-{day}T00:00:00{offset}")).unwrap()
        };
        let clock = |time: DateTime<Utc>| {
            let local = time.with_timezone(at(today).offset());
            local.format("%d %H:%M").to_string()
        };
        let events = demo::events(at(today), at(today + 1), now);
        let subjects: Vec<&str> = events.iter().map(|event| event.subject.as_str()).collect();
        assert_eq!(
            subjects,
            [
                "Team standup",
                "Design review",
                "Budget check",
                "Coffee with Lea",
                "Lunch talk",
                "Roadmap sync",
                "Vendor check-in",
            ],
            "{offset}"
        );
        assert_eq!(clock(events[1].start), format!("{today} 10:00"));
        // The second half of the night, and nothing of the evening before.
        let after = demo::events(at(today + 2), at(today + 3), now);
        let night = after.iter().find(|event| event.object_id == "demo-release");
        assert_eq!(clock(night.unwrap().end), format!("{} 02:00", today + 2));
        assert!(after.iter().all(|event| !event.all_day), "{offset}");
        let offsite = demo::events(at(today + 4), at(today + 5), now);
        let offsite = offsite.iter().find(|event| event.all_day).unwrap();
        let first = event_json(offsite)["first_day"].clone();
        assert_eq!(first, format!("2026-12-{}", today + 3));
    }
}

#[tokio::test]
async fn the_demo_has_a_calendar() {
    let (addr, cookie) = start_demo().await;
    let today = Utc::now().date_naive();
    let end = today + Duration::days(21);
    let path = format!("/api/calendar?from={today}T00:00:00Z&to={end}T00:00:00Z");
    let listed = get_json(addr, &path, &cookie).await;
    let events = listed["events"].as_array().unwrap();
    let find = |subject: &str| {
        let found = events.iter().find(|event| event["subject"] == subject);
        found.unwrap_or_else(|| panic!("no {subject}"))
    };
    assert_eq!(find("Team standup")["series"], true);
    assert_eq!(find("Roadmap sync")["can_respond"], false);
    assert_eq!(find("Vendor check-in")["cancelled"], true);
    assert_eq!(find("Lunch talk")["response"], "declined");
    assert_eq!(find("Company holiday")["show_as"], "free");
    assert_eq!(
        find("Customer call")["join_url"],
        "https://meet.example.com/abc"
    );
    // Every event of the list has details.
    for event in events {
        let id = event["id"].as_str().unwrap();
        let path = format!(
            "/api/calendar/event?id={}",
            percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC)
        );
        let details = get_json(addr, &path, &cookie).await;
        for key in ["location", "join_url", "organizer", "series", "master"] {
            assert_eq!(details[key], event[key], "{path} {key}");
        }
    }
    let design = get_json(addr, "/api/calendar/event?id=demo-design", &cookie).await;
    let answers: Vec<&str> = design["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|attendee| attendee["response"].as_str().unwrap())
        .collect();
    let expected = [
        "none",
        "accepted",
        "tentative",
        "declined",
        "accepted",
        "none",
    ];
    assert_eq!(answers, expected);
    assert!(!design.to_string().contains("script"), "{design}");
    assert_eq!(design["body"][0]["t"], "h");
    let planning = get_json(addr, "/api/calendar/event?id=demo-planning", &cookie).await;
    assert_eq!(planning["zone"], "America/New_York");
    let (status, _, _) = get(addr, "/api/calendar/event?id=nope", &cookie).await;
    assert!(status.starts_with("http/1.1 404"), "{status}");
    let (status, _) = send(addr, &cookie, &meeting()).await;
    assert!(status.starts_with("HTTP/1.1 503"), "{status}");
}
