//! Presence dots and my own status: `GET /api/presence`, `GET`/`PUT /api/status/own`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chatsvc::{ForcedAvailability, ForcedKind, PresenceStatus, StatusNote};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use teams_core::{Activity, Availability, Presence};

use super::{Calls, people, teams};
use crate::web::WebState;
use crate::web::api::{error, json, refused, time, write_failed};
use crate::web::teams::Failure;

const MAX_NOTE_CHARS: usize = 280;
const RESET: &str = "reset";

/// Invented: the demo people's dots.
const DEMO_PRESENCE: [(&str, &str); 5] = [
    ("demo-me", "available"),
    ("demo-mara", "available"),
    ("demo-priya", "busy"),
    ("demo-jonas", "away"),
    ("demo-lea", "oof"),
];

/// The dot the page draws, as `shown_presence` in `crates/app-state/src/data.rs`.
fn dot(presence: Presence) -> &'static str {
    if presence.activity == Some(Activity::OutOfOffice) {
        return "oof";
    }
    match presence.availability {
        Availability::Available => "available",
        Availability::Busy => "busy",
        Availability::DoNotDisturb => "dnd",
        Availability::Away => "away",
        Availability::Offline => "offline",
        Availability::Unknown => "unknown",
    }
}

/// The dot of everyone in `people` the engine knows.
pub(super) fn dots(state: &WebState, teams: &dyn Calls) -> Map<String, Value> {
    people(&state.store)
        .into_iter()
        .filter_map(|user| {
            let dot = dot(teams.presence(&user)?);
            Some((user, json!(dot)))
        })
        .collect()
}

/// `GET /api/presence`: the partners of the one-on-one chats and me, from what the engine knows.
pub(super) async fn presence(State(state): State<Arc<WebState>>) -> Response {
    if state.demo {
        let dots: Map<String, Value> = DEMO_PRESENCE
            .iter()
            .map(|(user, dot)| ((*user).to_owned(), json!(dot)))
            .collect();
        return json(Value::Object(dots));
    }
    let dots = teams(&state).map(|teams| dots(&state, &*teams));
    json(Value::Object(dots.unwrap_or_default()))
}

fn own_json(status: &PresenceStatus) -> Value {
    let note = status
        .note
        .as_ref()
        .map(|note| json!({"text": note.text, "show_when_messaged": note.show_when_messaged, "expires_at": note.expires_at.map(time)}));
    json!({
        "availability": status.availability,
        "activity": status.activity,
        "forced": status.forced.is_some(),
        "note": note,
    })
}

/// `GET /api/status/own`
pub(super) async fn own(State(state): State<Arc<WebState>>) -> Response {
    if state.demo {
        let status = PresenceStatus {
            availability: "Available".to_owned(),
            ..PresenceStatus::default()
        };
        return json(own_json(&status));
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.refresh_own_status().await {
        Ok(status) => json(own_json(&status)),
        Err(problem) => write_failed("own status", &problem),
    }
}

#[derive(Deserialize)]
struct Note {
    text: String,
    #[serde(default)]
    show_when_messaged: bool,
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum OwnChange {
    Availability(String),
    Note(Option<Note>),
}

/// What a `PUT /api/status/own` body asks; `None` for one Teams has no such change for.
fn own_change(body: &[u8]) -> Option<OwnChange> {
    let change = serde_json::from_slice(body).ok()?;
    match &change {
        OwnChange::Availability(code) if code != RESET => {
            ForcedKind::from_code(code)?;
        }
        OwnChange::Note(Some(note)) => {
            let count = note.text.trim().chars().count();
            if count == 0 || count > MAX_NOTE_CHARS {
                return None;
            }
        }
        _ => {}
    }
    Some(change)
}

/// `PUT /api/status/own` `{"availability": "<code>" | "reset"}` or `{"note": {...} | null}`
pub(super) async fn set_own(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Some(change) = own_change(&body) else {
        return error(StatusCode::BAD_REQUEST, "status");
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let result = match change {
        OwnChange::Availability(code) => {
            let forced = ForcedKind::from_code(&code).map(|kind| ForcedAvailability {
                kind,
                expires_at: None,
            });
            teams.set_own_availability(forced).await
        }
        OwnChange::Note(note) => {
            let note = note.map(|note| StatusNote {
                text: note.text.trim().to_owned(),
                show_when_messaged: note.show_when_messaged,
                expires_at: note.expires_at,
            });
            teams.set_own_status_note(note).await
        }
    };
    // The engine reads the status back, and its event redraws the dots.
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(problem) => write_failed("own status", &problem),
    }
}

#[cfg(test)]
mod tests {
    use chatsvc::{PresenceUpdate, RealtimeEvent, TrouterEndpoint};
    use store::{ChatRecord, MemberRecord};
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{Fake, chat_engine};
    use crate::web::features::Feature as _;
    use crate::web::testing::{get_json, serve, start_demo, start_live, state_on, write};

    #[test]
    fn dots_follow_the_desktop() {
        let seen = |availability, activity| {
            dot(Presence {
                availability,
                activity,
            })
        };
        assert_eq!(seen(Availability::Available, None), "available");
        assert_eq!(seen(Availability::Busy, Some(Activity::InACall)), "busy");
        assert_eq!(
            seen(Availability::DoNotDisturb, Some(Activity::Presenting)),
            "dnd"
        );
        assert_eq!(seen(Availability::Away, None), "away");
        assert_eq!(seen(Availability::Offline, None), "offline");
        assert_eq!(seen(Availability::Unknown, None), "unknown");
        assert_eq!(
            seen(Availability::Available, Some(Activity::OutOfOffice)),
            "oof"
        );
    }

    #[test]
    fn own_changes_are_checked() {
        assert!(own_change(br#"{"availability":"Busy"}"#).is_some());
        assert!(own_change(br#"{"availability":"reset"}"#).is_some());
        assert!(own_change(br#"{"note":null}"#).is_some());
        assert!(own_change(br#"{"note":{"text":"Out"}}"#).is_some());
        let at = br#"{"note":{"text":"Out","expires_at":"2026-12-24T08:00:00Z"}}"#;
        assert!(own_change(at).is_some());
        let long = format!(
            r#"{{"note":{{"text":"{}"}}}}"#,
            "a".repeat(MAX_NOTE_CHARS + 1)
        );
        for refused in [
            &br#"{"availability":"Sleeping"}"#[..],
            br#"{"note":{"text":"  "}}"#,
            br#"{"note":{"text":"Out","expires_at":"soon"}}"#,
            br#"{"availability":"Busy","note":null}"#,
            br#"{}"#,
            long.as_bytes(),
        ] {
            assert!(
                own_change(refused).is_none(),
                "{}",
                String::from_utf8_lossy(refused)
            );
        }
    }

    #[tokio::test]
    async fn the_demo_has_dots_and_an_available_me() {
        let (addr, cookie) = start_demo().await;
        let dots = get_json(addr, "/api/presence", &cookie).await;
        assert_eq!(dots["demo-priya"], "busy");
        assert_eq!(dots["demo-me"], "available");
        let own = get_json(addr, "/api/status/own", &cookie).await;
        assert_eq!(
            own,
            json!({"availability": "Available", "activity": null, "forced": false, "note": null})
        );
        for (body, want) in [
            (r#"{"availability":"Busy"}"#, "HTTP/1.1 503"),
            (r#"{"note":null}"#, "HTTP/1.1 503"),
            (r#"{"availability":"Nope"}"#, "HTTP/1.1 400"),
        ] {
            let (status, _) = write(addr, "PUT", "/api/status/own", &cookie, body).await;
            assert!(status.starts_with(want), "{body}: {status}");
        }
    }

    #[tokio::test]
    async fn my_status_is_read_and_set() {
        let fake = Arc::new(Fake::default());
        *fake.own_status_answer.lock().unwrap() = PresenceStatus {
            availability: "Busy".to_owned(),
            activity: Some("InAMeeting".to_owned()),
            note: Some(StatusNote {
                text: "Planning day".to_owned(),
                show_when_messaged: true,
                expires_at: None,
            }),
            ..PresenceStatus::default()
        };
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let own = get_json(addr, "/api/status/own", &cookie).await;
        assert_eq!(
            own,
            json!({"availability": "Busy", "activity": "InAMeeting", "forced": false,
                   "note": {"text": "Planning day", "show_when_messaged": true, "expires_at": null}})
        );
        for body in [
            r#"{"availability":"DoNotDisturb"}"#,
            r#"{"availability":"reset"}"#,
            r#"{"note":{"text":" Back at 2 ","expires_at":"2026-12-24T08:00:00Z"}}"#,
            r#"{"note":null}"#,
            r#"{"note":{"text":"Ask Mara","show_when_messaged":true}}"#,
        ] {
            let (status, _) = write(addr, "PUT", "/api/status/own", &cookie, body).await;
            assert!(status.starts_with("HTTP/1.1 204"), "{body}: {status}");
        }
        let forced = fake.availability_puts.lock().unwrap().clone();
        assert_eq!(
            forced,
            [
                Some(ForcedAvailability {
                    kind: ForcedKind::DoNotDisturb,
                    expires_at: None
                }),
                None
            ]
        );
        let notes = fake.note_puts.lock().unwrap().clone();
        assert_eq!(notes[0].as_ref().unwrap().text, "Back at 2");
        assert!(!notes[0].as_ref().unwrap().show_when_messaged);
        assert!(notes[0].as_ref().unwrap().expires_at.is_some());
        assert_eq!(notes[1], None);
        assert!(notes[2].as_ref().unwrap().show_when_messaged);
    }

    /// The web app over a fake Teams, with one one-on-one chat, with Ada.
    async fn with_ada(fake: &Arc<Fake>) -> Arc<WebState> {
        let engine = chat_engine(fake, SyncConfig::default()).await;
        let store = engine.store().clone();
        store
            .upsert_chats(&[ChatRecord {
                id: "19:ada@unq.gbl.spaces".to_owned(),
                kind: "oneOnOne".to_owned(),
                members: vec![
                    MemberRecord {
                        user_id: Some("user-ada".to_owned()),
                        display_name: "Ada Example".to_owned(),
                    },
                    MemberRecord {
                        user_id: Some(crate::web::fake::ME.to_owned()),
                        display_name: "Me Myself".to_owned(),
                    },
                ],
                ..ChatRecord::default()
            }])
            .unwrap();
        let state = state_on(store);
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        state
    }

    /// `start` watches the partners, an endpoint subscribes them, a pushed presence shows.
    #[tokio::test]
    async fn presence_is_watched_and_pushed() {
        let fake = Arc::new(Fake::default());
        let state = with_ada(&fake).await;
        let mut changes = state.changes.subscribe();
        let feature = super::super::Feature;
        feature.start(&state);
        let endpoint = TrouterEndpoint {
            endpoint_id: "endpoint-1".to_owned(),
            trouter_uri: "https://trouter.invalid/1".to_owned(),
        };
        let wait = std::time::Duration::from_millis(20);
        // `start` remembers the people at once, before its own task runs.
        assert!(super::super::unwatched_people(&state).is_empty());
        for _ in 0..100 {
            feature.realtime(&state, &RealtimeEvent::Endpoint(endpoint.clone()));
            if !fake.presence_subscriptions.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(wait).await;
        }
        let subscribed = fake.presence_subscriptions.lock().unwrap().clone();
        assert!(subscribed[0].1.contains(&"user-ada".to_owned()));
        assert!(subscribed[0].1.contains(&crate::web::fake::ME.to_owned()));
        let update = PresenceUpdate {
            user_id: "user-ada".to_owned(),
            availability: "DoNotDisturb".to_owned(),
            activity: None,
        };
        feature.realtime(&state, &RealtimeEvent::Presence(vec![update]));
        feature.core_event(&state, &teams_core::CoreEvent::PresenceChanged);
        let told = loop {
            match changes.recv().await.unwrap() {
                crate::web::Change::Event { kind, data } => break (kind, data),
                _ => continue,
            }
        };
        assert_eq!(told.0, "presence");
        assert_eq!(told.1["user-ada"], "dnd");
        // The same again is no news.
        while changes.try_recv().is_ok() {}
        feature.core_event(&state, &teams_core::CoreEvent::PresenceChanged);
        assert!(changes.try_recv().is_err());
        let (addr, cookie) = serve(state).await;
        let dots = get_json(addr, "/api/presence", &cookie).await;
        assert_eq!(dots["user-ada"], "dnd");
    }

    #[tokio::test(start_paused = true)]
    async fn presence_is_renewed_and_read_again_while_a_page_is_open() {
        let fake = Arc::new(Fake::default());
        let state = with_ada(&fake).await;
        let teams = super::super::teams(&state).unwrap();
        let endpoint = TrouterEndpoint {
            endpoint_id: "endpoint-1".to_owned(),
            trouter_uri: "https://trouter.invalid/1".to_owned(),
        };
        teams.presence_endpoint(endpoint).await.unwrap();
        teams
            .watch_presence(&["user-ada".to_owned()])
            .await
            .unwrap();
        fake.presence_answers.lock().unwrap().push(graph::Presence {
            user_id: "user-ada".to_owned(),
            availability: "Busy".to_owned(),
            activity: None,
        });
        let minutes =
            |minutes: u64| tokio::time::sleep(std::time::Duration::from_secs(minutes * 60));
        tokio::spawn(super::super::keep_presence(state.clone(), teams.clone()));
        minutes(29).await;
        assert_eq!(teams.presence("user-ada"), None, "no page is open");
        assert_eq!(fake.presence_subscriptions.lock().unwrap().len(), 1);
        let mut page = state.changes.subscribe();
        minutes(3).await;
        assert_eq!(fake.presence_subscriptions.lock().unwrap().len(), 2);
        let crate::web::Change::Event { kind, data } = page.try_recv().unwrap() else {
            panic!("not an event");
        };
        assert_eq!((kind, &data["user-ada"]), ("presence", &json!("busy")));
        // Then every five minutes, not every minute.
        assert!(page.try_recv().is_err());
        minutes(5).await;
        assert!(page.try_recv().is_ok());
        assert!(page.try_recv().is_err());
    }
}
