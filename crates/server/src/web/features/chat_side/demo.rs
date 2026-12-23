//! The demo of this feature: a meeting chat with a file, a link, a picture and two pins, the cards
//! of its people, its recaps (crates/app-base/src/demo_recap.rs) and a Copilot answer. All
//! invented: no host but example.com and the demo's own.

use chatsvc::{Occurrence, RecordingDetails, TranscriptTurn};
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use store::Store;
use teams_core::{Availability, OrgPerson, PersonProfile};

use crate::demo::{Chat, JONAS, MARA, ME, NO_REACTIONS, PRIYA, add_chat, save_messages};

pub const CHAT_ID: &str = "demo-chat-side-standup";
const TOBIAS: (&str, &str) = ("demo-tobias", "Tobias Klein");
/// The pinned messages, the first on top of the banner: "We ship on Friday", then the release notes.
pub const PINNED: [&str; 2] = ["demo-chat-side-standup-6", "demo-chat-side-standup-2"];
pub const COPILOT_ANSWER: &str =
    "Summary: the team agreed to ship on Friday. Open item: Mara needs the staging certificate.";

const CHAT: Chat = Chat {
    id: CHAT_ID,
    kind: "meeting",
    title: "Daily standup",
    others: &[JONAS, PRIYA, MARA, TOBIAS],
    // Below "Weekly planning" of chat_list: its test takes the first meeting chat of the list.
    newest_ago: 4400,
    unread: false,
    lines: &[
        (
            &JONAS,
            "Today's agenda is in the deck.<attachment id=\"demo-standup-agenda\"></attachment>",
            NO_REACTIONS,
        ),
        (
            &PRIYA,
            "The release notes draft is up: <a href=\"https://example.com/release-notes\">https://example.com/release-notes</a>",
            NO_REACTIONS,
        ),
        (
            &MARA,
            "Still blocked on the staging certificate.",
            NO_REACTIONS,
        ),
        (
            &TOBIAS,
            "The sprint board after today:<br><img src=\"https://demo.invalid/images/standup-board.png\" alt=\"sprint board\" width=\"640\" height=\"360\">",
            NO_REACTIONS,
        ),
        (&ME, "I will ping IT about the certificate.", NO_REACTIONS),
        (&JONAS, "We ship on Friday. Thanks all!", NO_REACTIONS),
    ],
};

pub fn add(store: &Store) -> store::Result<()> {
    let mut messages = add_chat(store, &CHAT)?;
    if let Some(agenda) = messages.first_mut() {
        agenda.attachments_json = json!([
            {"content_type": "reference", "id": "demo-standup-agenda", "name": "Standup agenda.pptx",
             "url": "https://files.example.com/standup/Standup%20agenda.pptx",
             "size": 1_200_000, "text": null}
        ])
        .to_string();
    }
    // Again, with the file; the picture's placeholder comes with it.
    save_messages(store, &messages)
}

pub fn pins(chat_id: &str) -> Vec<String> {
    if chat_id != CHAT_ID {
        return Vec::new();
    }
    PINNED.iter().map(|id| (*id).to_owned()).collect()
}

/// Id, name, title, department, availability.
const PEOPLE: [(&str, &str, &str, &str, Availability); 5] = [
    (
        ME.0,
        ME.1,
        "Engineering manager",
        "Platform",
        Availability::Available,
    ),
    (
        JONAS.0,
        JONAS.1,
        "Team lead",
        "Platform",
        Availability::Away,
    ),
    (
        PRIYA.0,
        PRIYA.1,
        "Software engineer",
        "Platform",
        Availability::Busy,
    ),
    (
        MARA.0,
        MARA.1,
        "Site reliability engineer",
        "Operations",
        Availability::Available,
    ),
    (
        TOBIAS.0,
        TOBIAS.1,
        "Technical writer",
        "Documentation",
        Availability::Available,
    ),
];

/// The card of someone in the demo chat; `None` for anyone else.
pub fn profile(user_id: &str) -> Option<PersonProfile> {
    let &(id, name, title, department, availability) =
        PEOPLE.iter().find(|person| person.0 == user_id)?;
    let person = |(id, name, title, ..): (&str, &str, &str, &str, Availability)| OrgPerson {
        id: id.to_owned(),
        display_name: Some(name.to_owned()),
        job_title: Some(title.to_owned()),
    };
    let me = id == ME.0;
    Some(PersonProfile {
        user_id: id.to_owned(),
        display_name: Some(name.to_owned()),
        job_title: Some(title.to_owned()),
        department: Some(department.to_owned()),
        company: Some("Example Corp".to_owned()),
        office_location: Some("Building 2, floor 3".to_owned()),
        email: Some(format!(
            "{}@example.com",
            name.to_lowercase().replace(' ', ".")
        )),
        user_principal_name: None,
        work_phones: vec!["+1 555 0100".to_owned()],
        mobile_phone: None,
        manager: (!me).then(|| person(PEOPLE[0])),
        direct_reports: if me {
            PEOPLE[1..].iter().copied().map(person).collect()
        } else {
            Vec::new()
        },
        time_zone: Some("Europe/Berlin".to_owned()),
        availability: Some(availability),
        status_message: (id == MARA.0).then(|| "Waiting on the staging certificate".to_owned()),
        out_of_office: None,
        work_location: None,
    })
}

const ORGANIZER_ID: &str = ME.0;
const OCCURRENCE_DAYS: [i64; 3] = [0, 1, 2];
const RECORDING_URL: &str = "https://recordings.example.com/standup";
const SHORT_EXPIRY_DAYS: i64 = 5;
const LONG_EXPIRY_DAYS: i64 = 58;

const LINES: [(&str, f64, &str); 7] = [
    (
        "Jonas Ortega",
        4.0,
        "Morning everyone. Quick round, then we are done in ten.",
    ),
    (
        "Priya Nair",
        21.0,
        "Yesterday I finished the export flow. Today I pick up the retry logic.",
    ),
    (
        "Mara Lindqvist",
        49.0,
        "I am blocked on the staging certificate. Can someone ping IT?",
    ),
    (
        "Jonas Ortega",
        63.0,
        "I will ping them right after this. Anything else on the release?",
    ),
    (
        "Tobias Klein",
        88.0,
        "The release notes are drafted, I need a second pair of eyes.",
    ),
    ("Priya Nair", 104.0, "I can review them before lunch."),
    (
        "Jonas Ortega",
        121.0,
        "Great. Thanks all, see you tomorrow.",
    ),
];

/// Newest first, as `Recap::occurrences` gives them.
pub fn occurrences(chat_id: &str, now: DateTime<Utc>) -> Vec<Occurrence> {
    if chat_id != CHAT_ID {
        return Vec::new();
    }
    OCCURRENCE_DAYS
        .into_iter()
        .map(|days_ago| Occurrence {
            message_id: format!("demo-recap-{days_ago}"),
            started_at: Some(now - Duration::days(days_ago) - Duration::hours(1)),
            recording_url: format!("{RECORDING_URL}-{days_ago}.mp4"),
            recording_name: Some(format!("Daily standup-{days_ago}-Meeting Recording.mp4")),
            duration_seconds: Some(920 + days_ago.unsigned_abs() * 65),
            organizer_id: Some(ORGANIZER_ID.to_owned()),
            audio_only: false,
        })
        .collect()
}

/// The newest has a long expiry, the oldest is audio only, the middle one has no transcript.
pub fn details(occurrence: &Occurrence, now: DateTime<Utc>) -> RecordingDetails {
    let id = &occurrence.message_id;
    let expiry = if id.ends_with('0') {
        LONG_EXPIRY_DAYS
    } else {
        SHORT_EXPIRY_DAYS
    };
    RecordingDetails {
        item_url: occurrence.recording_url.clone(),
        audio_only: id.ends_with('2'),
        transcript_only: false,
        duration_seconds: occurrence.duration_seconds,
        expires_at: Some(now + Duration::days(expiry) - Duration::minutes(1)),
        transcript_id: (!id.ends_with('1')).then(|| "demo-transcript".to_owned()),
    }
}

pub fn transcript() -> Vec<TranscriptTurn> {
    LINES
        .iter()
        .map(|(speaker, start_seconds, text)| TranscriptTurn {
            speaker: (*speaker).to_owned(),
            start_seconds: *start_seconds,
            end_seconds: start_seconds + 12.0,
            text: (*text).to_owned(),
        })
        .collect()
}
