//! Search of the list: `GET /api/search` (chats, people, messages) and `GET /api/people`. Both
//! read the store, and the directory when signed in; neither marks anything read.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use serde_json::{Value, json};
use store::{HIGHLIGHT_END, HIGHLIGHT_START};

use super::{chat_row, teams};
use crate::web::WebState;
use crate::web::api::{error, failed, json, query, time};

const MAX_SEARCH_CHARS: usize = 200;
const MAX_PEOPLE_CHARS: usize = 100;
const SEARCH_CHATS: usize = 8;
const SEARCH_PEOPLE: usize = 8;
const SEARCH_MESSAGES: usize = 20;
const PEOPLE: usize = 20;
/// The directory can take a minute, for a new token. Search has chats and messages to show
/// meanwhile; the people search has little without it.
const SEARCH_WAIT: Duration = Duration::from_secs(2);
const PEOPLE_WAIT: Duration = Duration::from_secs(10);

/// `q` trimmed, with 1..=`max` characters.
fn text_of(uri: &Uri, max: usize) -> Option<String> {
    let text = query(uri, "q")?;
    let text = text.trim();
    (1..=max)
        .contains(&text.chars().count())
        .then(|| text.to_owned())
}

/// The store's snippet as plain parts; `hit` marks what matched.
fn snippet(text: &str) -> Vec<Value> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut hit = false;
    for character in text.chars() {
        match character {
            HIGHLIGHT_START | HIGHLIGHT_END => {
                if !part.is_empty() {
                    parts.push(json!({"text": std::mem::take(&mut part), "hit": hit}));
                }
                hit = character == HIGHLIGHT_START;
            }
            _ => part.push(character),
        }
    }
    if !part.is_empty() {
        parts.push(json!({"text": part, "hit": hit}));
    }
    parts
}

/// `GET /api/search?q=`
pub(super) async fn search(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let Some(text) = text_of(&uri, MAX_SEARCH_CHARS) else {
        return error(StatusCode::BAD_REQUEST, "q");
    };
    let store = &state.store;
    let (chats, hits) = match (
        store.search_conversations(&text, SEARCH_CHATS),
        store.search_messages(&text, None, SEARCH_MESSAGES),
    ) {
        (Ok(chats), Ok(hits)) => (chats, hits),
        (Err(problem), _) | (_, Err(problem)) => return failed(problem),
    };
    let me = store.meta("me_user_id").ok().flatten();
    let chats: Vec<Value> = chats
        .iter()
        .filter_map(|hit| store.chat(&hit.conversation_id).ok().flatten())
        .map(|chat| chat_row(store, &chat, me.as_deref()))
        .collect();
    // Channels are not in the chat list: their messages are left out.
    let messages: Vec<Value> = hits
        .iter()
        .filter_map(|hit| {
            let chat = store.chat(&hit.conversation_id).ok().flatten()?;
            Some(json!({
                "chat_id": hit.conversation_id,
                "chat_title": chat.display_title(),
                "message_id": hit.message_id,
                "sender": hit.sender_name,
                "at": time(hit.created_at),
                "snippet": snippet(&hit.snippet),
            }))
        })
        .collect();
    let (people, partial) = people(&state, &text, SEARCH_PEOPLE, SEARCH_WAIT).await;
    json(json!({"chats": chats, "people": people, "partial": partial, "messages": messages}))
}

/// `GET /api/people?q=`
pub(super) async fn people_route(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let Some(text) = text_of(&uri, MAX_PEOPLE_CHARS) else {
        return error(StatusCode::BAD_REQUEST, "q");
    };
    let (people, partial) = people(&state, &text, PEOPLE, PEOPLE_WAIT).await;
    json(json!({"people": people, "partial": partial}))
}

fn person(id: &str, name: &str, mail: Option<&str>, title: Option<&str>) -> Value {
    json!({"id": id, "name": name, "mail": mail, "title": title})
}

/// The members of stored chats whose name holds `text`, then the directory's, at most `max`, each
/// once, never me. The directory gives the store's people their mail and title, which tell two of
/// one name apart. One that fails, or takes longer than `wait`, leaves the store's as they are; true
/// says that it is still looking.
async fn people(state: &WebState, text: &str, max: usize, wait: Duration) -> (Vec<Value>, bool) {
    let needle = text.to_lowercase();
    let me = state.store.meta("me_user_id").ok().flatten();
    let mut seen: HashSet<String> = me.into_iter().collect();
    let mut found = Vec::new();
    let mut partial = false;
    let chats = state.store.sidebar().map(|sidebar| sidebar.chats);
    for member in chats.iter().flatten().flat_map(|chat| &chat.members) {
        let Some(id) = member.user_id.as_deref() else {
            continue;
        };
        if !member.is_bot()
            && member.display_name.to_lowercase().contains(&needle)
            && seen.insert(id.to_owned())
        {
            found.push(person(id, &member.display_name, None, None));
        }
    }
    if let Some(teams) = teams(state) {
        // In its own task: it goes on after the wait, and the engine keeps its answer for the next
        // search of the same text.
        let query = text.to_owned();
        let asked = tokio::spawn(async move { teams.search_people(&query).await });
        match tokio::time::timeout(wait, asked).await {
            Ok(Ok(Ok(users))) => {
                for user in users {
                    let mail = user.mail.as_deref().or(user.user_principal_name.as_deref());
                    let Some(name) = user.display_name.as_deref().or(mail) else {
                        continue;
                    };
                    let title = user.job_title.as_deref();
                    if seen.insert(user.id.clone()) {
                        found.push(person(&user.id, name, mail, title));
                    } else if let Some(known) = found.iter_mut().find(|row| row["id"] == user.id) {
                        known["mail"] = json!(mail);
                        known["title"] = json!(title);
                    }
                }
            }
            Ok(Ok(Err(problem))) => {
                log::debug!("directory search failed: {}", crate::loggable(&problem));
            }
            Ok(Err(_)) => log::debug!("directory search ended"),
            Err(_) => partial = true,
        }
    }
    found.truncate(max);
    (found, partial)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{Fake, chat_engine};
    use crate::web::testing::{get, get_json, start_demo, start_live, state_on};

    #[test]
    fn snippets_split_into_plain_parts() {
        let parts = snippet("...see \u{1}tacos\u{2} at \u{1}noon\u{2}");
        assert_eq!(
            parts,
            [
                json!({"text": "...see ", "hit": false}),
                json!({"text": "tacos", "hit": true}),
                json!({"text": " at ", "hit": false}),
                json!({"text": "noon", "hit": true}),
            ]
        );
        assert_eq!(snippet(""), Vec::<Value>::new());
        assert_eq!(snippet("plain"), [json!({"text": "plain", "hit": false})]);
    }

    #[tokio::test]
    async fn a_query_is_1_to_200_characters() {
        let (addr, cookie) = start_demo().await;
        let long = "a".repeat(MAX_SEARCH_CHARS + 1);
        let people = "a".repeat(MAX_PEOPLE_CHARS + 1);
        for path in [
            "/api/search".to_owned(),
            "/api/search?q=".to_owned(),
            "/api/search?q=%20%20".to_owned(),
            format!("/api/search?q={long}"),
            "/api/people?q=".to_owned(),
            format!("/api/people?q={people}"),
        ] {
            let (status, _, _) = get(addr, &path, &cookie).await;
            assert!(status.starts_with("http/1.1 400"), "{path}: {status}");
        }
        get_json(addr, &format!("/api/search?q={}", "a".repeat(200)), &cookie).await;
    }

    #[tokio::test]
    async fn the_demo_store_is_searched() {
        let (addr, cookie) = start_demo().await;
        let found = get_json(addr, "/api/search?q=tacos", &cookie).await;
        let message = &found["messages"][0];
        assert_eq!(message["chat_id"], "19:demo-lunch@thread.v2");
        assert_eq!(message["chat_title"], "Lunch crew");
        assert_eq!(message["sender"], "Dana Demo");
        assert!(
            message["snippet"]
                .as_array()
                .unwrap()
                .contains(&json!({"text": "Tacos", "hit": true}))
        );
        let found = get_json(addr, "/api/search?q=lunch", &cookie).await;
        assert_eq!(found["chats"][0]["title"], "Lunch crew");
        assert_eq!(found["chats"][0]["unread_count"], 0);
        let lea = get_json(addr, "/api/search?q=lea", &cookie).await;
        assert_eq!(
            lea["people"],
            json!([{"id": "demo-lea", "name": "Lea Schneider", "mail": null, "title": null}])
        );
        // Never me, even by my own name.
        let me = get_json(addr, "/api/people?q=dana", &cookie).await;
        assert_eq!(me["people"], json!([]));
    }

    #[tokio::test]
    async fn people_come_from_the_store_then_the_directory_once() {
        let fake = Arc::new(Fake::default());
        let user = |id: &str, name: &str, mail: Option<&str>| -> graph::User {
            serde_json::from_value(
                json!({"id": id, "displayName": name, "mail": mail, "jobTitle": "Engineer"}),
            )
            .unwrap()
        };
        *fake.directory_users.lock().unwrap() = vec![
            user("user-ada", "Ada Example", Some("ada@example.com")),
            user("user-adam", "Adam Example", Some("adam@example.com")),
        ];
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let found = get_json(addr, "/api/people?q=ada", &cookie).await;
        assert_eq!(
            found["people"],
            json!([
                {"id": "user-ada", "name": "Ada Example", "mail": "ada@example.com", "title": "Engineer"},
                {"id": "user-adam", "name": "Adam Example", "mail": "adam@example.com", "title": "Engineer"},
            ])
        );
        assert_eq!(found["partial"], false);
        assert!(fake.calls().contains(&"search ada".to_owned()));
    }

    #[tokio::test]
    async fn a_slow_directory_is_told_and_answers_the_next_time() {
        let fake = Arc::new(Fake::default());
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let state = state_on(engine.store().clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.directory_gate.lock().unwrap() = Some(gate.clone());
        let wait = Duration::from_millis(20);
        let (_, partial) = people(&state, "example", PEOPLE, wait).await;
        assert!(partial);
        gate.notify_one();
        tokio::time::sleep(wait).await;
        let (_, partial) = people(&state, "example", PEOPLE, PEOPLE_WAIT).await;
        assert!(!partial);
        // The first search went on, and its answer was kept.
        assert_eq!(
            fake.calls()
                .iter()
                .filter(|call| *call == "search example")
                .count(),
            1
        );
    }
}
