use std::net::SocketAddr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{TimeZone, Utc};
use teams_core::{MeetingLink, parse_meeting_link};

use store::Store;

use super::*;
use crate::web::testing::{demo_store, get, get_json, serve, start_demo, state_on, write};

/// What a test puts in place of Teams.
#[derive(Default)]
pub(super) struct InPlace {
    pub(super) teams: OnceLock<Arc<dyn Calls>>,
    pub(super) services: OnceLock<Arc<dyn Services>>,
}

const MARA_CHAT: &str = "19:demo-mara@unq.gbl.spaces";
const RELEASE_CHAT: &str = "19:demo-release@thread.v2";
const WEEKLY_CHAT: &str = "19:meeting_demo-weekly@thread.v2";
const JOIN: &str = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_ZDk5%40thread.v2/0?context=%7b%22Tid%22%3a%22t%22%2c%22Oid%22%3a%22o%22%7d";

fn path(chat: &str) -> String {
    format!(
        "/api/chats/{}/call-links",
        utf8_percent_encode(chat, COMPONENT)
    )
}

#[test]
fn only_https_teams_links_without_user_or_port_are_opened() {
    for good in [
        "https://teams.microsoft.com/l/call/0/0?users=a%40example.com",
        "https://teams.cloud.microsoft/meet/123",
        "https://TEAMS.microsoft.com:443/meet/1",
    ] {
        assert!(teams_link(good).is_some(), "{good}");
    }
    for bad in [
        "http://teams.microsoft.com/meet/1",
        "https://teams.microsoft.com:8443/meet/1",
        "https://user@teams.microsoft.com/meet/1",
        "https://teams.microsoft.com@evil.example/meet/1",
        "https://teams.microsoft.com.evil.example/meet/1",
        "https://evil.example/teams.microsoft.com",
        "https://teams.microsoft.com./meet/1",
        "https://teams.live.com/meet/1",
        "javascript:alert(1)",
        "teams.microsoft.com/meet/1",
        "",
    ] {
        assert_eq!(teams_link(bad), None, "{bad}");
    }
}

#[test]
fn a_call_link_lists_every_address_as_the_teams_library_writes_it() {
    let people = ["ada@example.com".to_owned(), "b,o&x@example.com".to_owned()];
    assert_eq!(
        call_link(&people, false),
        "https://teams.microsoft.com/l/call/0/0?users=ada%40example.com,b%2Co%26x%40example.com"
    );
    assert!(call_link(&people[..1], true).ends_with("users=ada%40example.com&withVideo=true"));
    assert!(teams_link(&call_link(&people, true)).is_some());
}

#[test]
fn a_pasted_link_or_meeting_id_gives_a_teams_link_and_nothing_else() {
    let pasted = format!("Join the meeting: {JOIN}. See you!");
    assert_eq!(
        meeting_target(&pasted, "").unwrap(),
        teams_link(JOIN).unwrap()
    );
    assert_eq!(
        meeting_target("234 567 890 123", " ab12 ").unwrap(),
        "https://teams.microsoft.com/meet/234567890123?p=ab12"
    );
    for (text, problem) in [
        ("https://evil.example/meet/234567890123", "host"),
        ("see http://teams.microsoft.com/meet/234567890123", "host"),
        ("https://teams.live.com/meet/9345678901", "host"),
        // A Teams (free) meeting ID.
        ("93 456 789 012", "host"),
        ("https://teams.microsoft.com/l/chat/0/0", "link"),
        ("not a meeting", "id"),
        ("", "id"),
    ] {
        assert_eq!(meeting_target(text, ""), Err(problem), "{text}");
    }
}

fn logged(direction: CallDirection, outcome: CallOutcome, seconds: Option<i64>) -> CallLogEntry {
    CallLogEntry {
        call_id: "c".into(),
        started_at: Utc.with_ymd_and_hms(2026, 10, 9, 8, 0, 0).unwrap(),
        duration_seconds: seconds,
        direction,
        outcome,
        is_meeting: false,
        peer_id: Some("8:orgid:u1".into()),
        peer_name: None,
        thread_id: None,
    }
}

#[test]
fn the_line_under_a_call_says_what_happened_as_the_desktop_app() {
    use CallDirection::{Incoming, Outgoing};
    use CallOutcome::{Accepted, Declined, Missed};
    assert_eq!(subline(&logged(Incoming, Missed, None)), "Missed call");
    assert_eq!(
        subline(&logged(Incoming, Declined, Some(3))),
        "Declined call"
    );
    assert_eq!(
        subline(&logged(Outgoing, Accepted, Some(252))),
        "Outgoing \u{b7} 4m 12s"
    );
    assert_eq!(subline(&logged(Incoming, Accepted, None)), "Incoming");
    let meeting = CallLogEntry {
        is_meeting: true,
        ..logged(Incoming, Accepted, Some(2280))
    };
    assert_eq!(subline(&meeting), "Meeting \u{b7} 38m");
    for (seconds, label) in [
        (42, "42s"),
        (600, "10m"),
        (3600, "1h"),
        (3900, "1h 5m"),
        (-5, "0s"),
    ] {
        assert_eq!(duration_label(seconds), label);
    }
}

#[test]
fn a_call_takes_its_name_and_chat_from_the_stored_chats() {
    let chat = ChatRecord {
        id: "19:one@unq.gbl.spaces".into(),
        kind: ONE_ON_ONE_KIND.into(),
        members: vec![store::MemberRecord {
            user_id: Some("u1".into()),
            display_name: "Ada Lovelace".into(),
        }],
        ..Default::default()
    };
    let entry = logged(CallDirection::Incoming, CallOutcome::Missed, None);
    let row = row(&entry, std::slice::from_ref(&chat), Some("me"));
    assert_eq!(row["title"], "Ada Lovelace");
    assert_eq!(row["chat"], chat.id);
    assert_eq!(row["missed"], true);
    let stranger = CallLogEntry {
        peer_id: Some("8:orgid:u2".into()),
        ..entry
    };
    let row = super::row(&stranger, std::slice::from_ref(&chat), Some("me"));
    assert_eq!(
        (row["title"].as_str(), row["chat"].as_str()),
        (Some(UNKNOWN), None)
    );
    // A log naming the user as the other side: no person, and not the 1:1 chat they are in.
    let own = CallLogEntry {
        peer_id: Some("8:orgid:me".into()),
        peer_name: Some("Dana Demo".into()),
        ..stranger
    };
    let chat = ChatRecord {
        members: vec![member("me", "Dana Demo"), member("u1", "Ada Lovelace")],
        ..chat
    };
    let row = super::row(&own, std::slice::from_ref(&chat), Some("me"));
    assert_eq!(
        (row["user_id"].as_str(), row["chat"].as_str()),
        (None, None),
        "{row}"
    );
    // The same, with the GUIDs in another case.
    let upper = CallLogEntry {
        peer_id: Some("8:orgid:ME".into()),
        ..own
    };
    let row = super::row(&upper, std::slice::from_ref(&chat), Some("Me"));
    assert_eq!(row["user_id"], Value::Null, "{row}");
    let ada = CallLogEntry {
        peer_id: Some("8:orgid:U1".into()),
        peer_name: None,
        ..upper
    };
    let chat_id = chat.id.clone();
    let row = super::row(&ada, &[chat], Some("ME"));
    assert_eq!(
        (row["title"].as_str(), row["chat"].as_str()),
        (Some("Ada Lovelace"), Some(chat_id.as_str()))
    );
    let two = ChatRecord {
        members: vec![member("me", "Dana Demo"), member("u1", "Ada")],
        ..Default::default()
    };
    assert_eq!(
        called(&two, "ME"),
        [("u1", "Ada")],
        "the user is never called"
    );
}

fn member(id: &str, name: &str) -> store::MemberRecord {
    store::MemberRecord {
        user_id: Some(id.into()),
        display_name: name.into(),
    }
}

/// A group of the user, a bot and `people` others.
fn group(id: &str, people: usize) -> ChatRecord {
    let mut members = vec![
        member(crate::demo::ME_ID, "Dana Demo"),
        member("28:bot-1", "Helper bot"),
    ];
    members.extend((1..=people).map(|n| member(&format!("p{n}"), &format!("Person {n}"))));
    ChatRecord {
        id: id.into(),
        kind: "group".into(),
        title: "Big group".into(),
        members,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_call_link_reaches_at_most_twenty_people_and_never_a_bot() {
    let (addr, cookie, fake, store) = start_fake(Fake::default()).await;
    store
        .upsert_chats(&[
            group("19:big@thread.v2", 21),
            group("19:twenty@thread.v2", 20),
        ])
        .unwrap();
    let big = get_json(addr, &path("19:big@thread.v2"), &cookie).await;
    assert_eq!(
        (big["people"].as_u64(), big["too_many"].as_bool()),
        (Some(21), Some(true))
    );
    assert_eq!((big.get("audio"), big.get("video")), (None, None));
    assert!(lock(&fake.asked).is_empty());
    let twenty = get_json(addr, &path("19:twenty@thread.v2"), &cookie).await;
    let audio = twenty["audio"].as_str().unwrap();
    let users = audio.strip_prefix(&format!("{CALL_LINK}?users=")).unwrap();
    let mut called: Vec<&str> = users.split(',').collect();
    called.sort_unstable();
    let mut wanted: Vec<String> = (1..=20).map(|n| format!("p{n}%40example.com")).collect();
    wanted.sort_unstable();
    assert_eq!(called, wanted, "{audio}");
    assert_eq!(twenty["people"], 20);
    let most = fake.most_at_once.load(Ordering::SeqCst);
    assert!((2..=MAX_ASKS).contains(&most), "{most} at once");
}

#[tokio::test]
async fn the_demo_history_marks_missed_calls_and_links_their_chats() {
    let (addr, cookie) = start_demo().await;
    let calls = get_json(addr, "/api/calls", &cookie).await["calls"].clone();
    assert_eq!(calls.as_array().unwrap().len(), 7);
    assert_eq!(calls[0]["title"], "Mara Lindqvist");
    assert_eq!(calls[0]["missed"], true);
    assert_eq!(calls[0]["subline"], "Missed call");
    assert_eq!(calls[0]["chat"], MARA_CHAT);
    assert_eq!(calls[3]["meeting"], true);
    assert_eq!(calls[3]["chat"], WEEKLY_CHAT);
    assert_eq!(calls[3]["title"], "Weekly planning");
    assert_eq!(calls[6]["title"], "Meeting");
    assert_eq!(calls[6]["chat"], Value::Null);
}

#[tokio::test]
async fn demo_call_links_open_teams_for_the_people_of_the_chat() {
    let (addr, cookie) = start_demo().await;
    let one = get_json(addr, &path(MARA_CHAT), &cookie).await;
    assert_eq!(one["people"], 1);
    assert_eq!(one["names"], json!(["Mara Lindqvist"]));
    assert_eq!(
        one["audio"],
        call_link(&["demo-mara@example.com".into()], false)
    );
    assert_eq!(
        one["video"],
        call_link(&["demo-mara@example.com".into()], true)
    );
    let group = get_json(addr, &path(RELEASE_CHAT), &cookie).await;
    assert_eq!(group["people"], 4);
    assert!(
        group["audio"]
            .as_str()
            .unwrap()
            .contains("demo-lea%40example.com")
    );
    let meeting = get_json(addr, &path(WEEKLY_CHAT), &cookie).await;
    let join = meeting["join"].as_str().unwrap();
    assert_eq!(teams_link(join).as_deref(), Some(join));
    let Some(MeetingLink::Thread(thread)) = parse_meeting_link(join) else {
        panic!("not a join link: {join}");
    };
    assert_eq!(thread.thread_id, WEEKLY_CHAT);
    let (status, _, _) = get(addr, &path("19:nobody@thread.v2"), &cookie).await;
    assert!(status.starts_with("http/1.1 404"), "{status}");
}

#[tokio::test]
async fn resolve_answers_a_link_or_says_why_not_and_meet_now_needs_teams() {
    let (addr, cookie) = start_demo().await;
    let ask = |body: Value| {
        let cookie = cookie.clone();
        async move {
            write(
                addr,
                "POST",
                "/api/meetings/resolve",
                &cookie,
                &body.to_string(),
            )
            .await
        }
    };
    let (status, body) = ask(json!({"text": JOIN})).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["url"],
        teams_link(JOIN).unwrap()
    );
    let (status, body) = ask(json!({"text": "https://evil.example/meet/1"})).await;
    assert!(status.starts_with("HTTP/1.1 400"), "{status}");
    assert!(body.contains("host"), "{body}");
    let (status, _) = ask(json!({"text": "x".repeat(MAX_PASTED_CHARS + 1)})).await;
    assert!(status.starts_with("HTTP/1.1 400"), "{status}");
    let (status, _) = write(addr, "POST", "/api/meetings/now", &cookie, r#"{"id":"n1"}"#).await;
    assert!(status.starts_with("HTTP/1.1 503"), "{status}");
}

#[derive(Default)]
struct Fake {
    made: AtomicUsize,
    asked: Mutex<Vec<String>>,
    link: Mutex<Option<String>>,
    /// Users Teams has no address for.
    nameless: Vec<&'static str>,
    asking: AtomicUsize,
    most_at_once: AtomicUsize,
}

impl Services for Fake {
    fn meet_now<'a>(&'a self, subject: &'a str) -> BoxFuture<'a, Result<String>> {
        assert_eq!(subject, MEET_NOW_SUBJECT);
        self.made.fetch_add(1, Ordering::SeqCst);
        let link = lock(&self.link).clone();
        Box::pin(async move {
            link.ok_or_else(|| {
                teams_core::Error::from(chatsvc::Error::from(::session::Error::Cdp("gone".into())))
            })
        })
    }

    fn address<'a>(&'a self, user_id: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        lock(&self.asked).push(user_id.to_owned());
        let address = (!self.nameless.contains(&user_id)).then(|| format!("{user_id}@example.com"));
        Box::pin(async move {
            let now = self.asking.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_at_once.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            self.asking.fetch_sub(1, Ordering::SeqCst);
            Ok(address)
        })
    }
}

impl Calls for Fake {
    fn call_log(&self) -> BoxFuture<'_, Result<Vec<CallLogEntry>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn join_url<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async { Ok(Some("https://evil.example/l/meetup-join/x".to_owned())) })
    }
}

async fn start_fake(fake: Fake) -> (SocketAddr, String, Arc<Fake>, Arc<Store>) {
    let fake = Arc::new(fake);
    let store = Arc::new(demo_store());
    store.set_meta("me_user_id", crate::demo::ME_ID).unwrap();
    let state = state_on(store.clone());
    // The demo meeting chat comes from the chat list's demo.
    crate::web::features::demo(&state).unwrap();
    let place = state.ext::<InPlace>();
    assert!(place.services.set(fake.clone()).is_ok());
    assert!(place.teams.set(fake.clone()).is_ok());
    let (addr, cookie) = serve(state).await;
    (addr, cookie, fake, store)
}

#[tokio::test]
async fn meet_now_makes_one_meeting_per_id_and_gives_only_a_teams_link() {
    let (addr, cookie, fake, _) = start_fake(Fake::default()).await;
    *lock(&fake.link) = Some(JOIN.to_owned());
    let now = |id: &'static str| {
        let cookie = cookie.clone();
        async move {
            write(
                addr,
                "POST",
                "/api/meetings/now",
                &cookie,
                &json!({"id": id}).to_string(),
            )
            .await
        }
    };
    let ((first, body), (second, again)) = tokio::join!(now("n1"), now("n1"));
    assert!(
        first.starts_with("HTTP/1.1 200") && second.starts_with("HTTP/1.1 200"),
        "{first} {second}"
    );
    assert_eq!(
        (body.as_str(), fake.made.load(Ordering::SeqCst)),
        (again.as_str(), 1)
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["url"],
        teams_link(JOIN).unwrap()
    );
    *lock(&fake.link) = Some("https://evil.example/meet/1".to_owned());
    let (status, body) = now("n2").await;
    assert!(
        status.starts_with("HTTP/1.1 502") && body.contains("link"),
        "{status} {body}"
    );
    // An unclear answer: it may exist.
    *lock(&fake.link) = None;
    let (status, body) = now("n3").await;
    assert!(
        status.starts_with("HTTP/1.1 504") && body.contains("maybe sent"),
        "{status} {body}"
    );
    let (status, _) = write(addr, "POST", "/api/meetings/now", &cookie, r#"{"id":""}"#).await;
    assert!(status.starts_with("HTTP/1.1 400"), "{status}");
}

#[tokio::test]
async fn call_links_ask_each_address_once_and_give_none_when_one_is_missing() {
    let (addr, cookie, fake, _) = start_fake(Fake::default()).await;
    let group = get_json(addr, &path(RELEASE_CHAT), &cookie).await;
    assert_eq!(group["people"], 4);
    get_json(addr, &path(RELEASE_CHAT), &cookie).await;
    assert_eq!(lock(&fake.asked).len(), 4, "{:?}", lock(&fake.asked));
    assert!(!lock(&fake.asked).iter().any(|id| id == crate::demo::ME_ID));
    // A join link elsewhere is not given to the page.
    let meeting = get_json(addr, &path(WEEKLY_CHAT), &cookie).await;
    assert_eq!(meeting["join"], Value::Null);

    let (addr, cookie, _, _) = start_fake(Fake {
        nameless: vec!["demo-lea"],
        ..Fake::default()
    })
    .await;
    let group = get_json(addr, &path(RELEASE_CHAT), &cookie).await;
    assert_eq!(
        (group["people"].as_u64(), group.get("audio")),
        (Some(4), None)
    );
}
