//! Writes on a chat of the list: create, rename, mute, hide, leave, members, sections, and the
//! older chats.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use chatsvc::HistoryShare;
use serde::Deserialize;
use serde_json::{Value, json};
use store::{ChatRecord, MemberRecord};
use teams_core::FolderChange;

use super::{Calls, listed, one_on_one_with, teams};
use crate::web::api::{
    changed, error, failed, json, not_found, refused, sent_answer, write_failed,
};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, send_once};
use crate::web::{Change, WebState};

const MAX_PEOPLE: usize = 250;
const MAX_USER_ID_BYTES: usize = 200;
const MAX_NAME_CHARS: usize = 256;
const MAX_HISTORY_DAYS: u64 = 365;

fn bad(what: &str) -> Response {
    error(StatusCode::BAD_REQUEST, what)
}

fn is_group(chat: &ChatRecord) -> bool {
    chat.kind == "group"
}

/// A group name Teams takes: `None` when it would refuse it.
fn topic(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && chatsvc::topic_problem(text).is_none()).then_some(text)
}

/// A section name: trimmed, 1..=256 characters.
fn folder_name(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text.chars().count() <= MAX_NAME_CHARS).then(|| text.to_owned())
}

fn user_id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_USER_ID_BYTES
}

fn send_id_ok(id: Option<&String>) -> bool {
    id.is_none_or(|id| id.len() <= MAX_SEND_ID_BYTES)
}

#[derive(Deserialize)]
struct NewChat {
    people: Vec<String>,
    topic: Option<String>,
    id: Option<String>,
}

/// `POST /api/chats` `{"people", "topic"?, "id"}`: a one-on-one chat, or a group. The one-on-one
/// chat the store has is given as it is: what Teams answers for it would replace its row with one
/// that has no preview, time or unread messages.
pub(super) async fn create(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(NewChat {
        people,
        topic: name,
        id,
    }) = serde_json::from_slice(&body)
    else {
        return bad("people");
    };
    if people.is_empty() || people.len() > MAX_PEOPLE || !people.iter().all(|id| user_id_ok(id)) {
        return bad("people");
    }
    let name = match name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        None => None,
        Some(_) if people.len() < 2 => return bad("topic"),
        Some(name) => match topic(name) {
            Some(name) => Some(name.to_owned()),
            None => return bad("topic"),
        },
    };
    if !send_id_ok(id.as_ref()) {
        return bad("id");
    }
    if let [person] = &people[..] {
        match one_on_one_with(&state.store, person) {
            Ok(Some(id)) => return sent_answer(Sent::Yes { id }),
            Ok(None) => {}
            Err(problem) => return failed(problem),
        }
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = async move {
        let made = match (&people[..], &name) {
            ([person], None) => {
                let made = teams.create_one_on_one(person).await;
                if let Ok(chat) = &made {
                    show_again(&*teams, chat).await;
                }
                made
            }
            _ => teams.create_group(&people, name.as_deref()).await,
        };
        Sent::from(made)
    };
    sent_answer(send_once(&state, "", id, work).await)
}

/// The one-on-one chat with this person may be one that was hidden: the next read of the list would
/// drop it again. The chat is there whatever comes of this.
async fn show_again(teams: &dyn Calls, chat: &str) {
    let shown = match teams.is_hidden(chat).await {
        Ok(true) => teams.unhide_chat(chat).await,
        Ok(false) => Ok(()),
        Err(problem) => Err(problem),
    };
    if let Err(problem) = shown {
        log::warn!("web unhide failed: {}", crate::loggable(&problem));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ChatChange {
    Name(String),
    Muted(bool),
    Hidden(bool),
}

/// `PATCH /api/chats/{id}` with exactly one of `{"name"}`, `{"muted"}`, `{"hidden"}`.
pub(super) async fn change(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    // An enum reads one key only: none, several or another one is refused.
    let Ok(change) = serde_json::from_slice::<ChatChange>(&body) else {
        return bad("change");
    };
    let chat = match state.store.chat(&chat_id) {
        Ok(chat) => chat,
        Err(problem) => return failed(problem),
    };
    // The store drops a chat on hide, so its undo names a chat the store does not have.
    if chat.is_none() && !matches!(change, ChatChange::Hidden(false)) {
        return not_found();
    }
    if let ChatChange::Name(name) = &change {
        if topic(name).is_none() {
            return bad("name");
        }
        if !chat.as_ref().is_some_and(is_group) {
            return bad("not a group");
        }
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let (what, result) = match &change {
        ChatChange::Name(name) => (
            "rename",
            teams
                .rename_chat(&chat_id, topic(name).unwrap_or_default())
                .await,
        ),
        ChatChange::Muted(muted) => ("mute", teams.set_chat_muted(&chat_id, *muted).await),
        ChatChange::Hidden(true) => ("hide", teams.hide_chat(&chat_id).await),
        ChatChange::Hidden(false) => ("unhide", teams.unhide_chat(&chat_id).await),
    };
    listed(&state, what, result)
}

/// The stored group chat `chat_id`, or the answer when there is none.
fn stored_group(state: &WebState, chat_id: &str) -> Result<ChatRecord, Response> {
    match state.store.chat(chat_id) {
        Ok(Some(chat)) if is_group(&chat) => Ok(chat),
        Ok(Some(_)) => Err(bad("not a group")),
        Ok(None) => Err(not_found()),
        Err(problem) => Err(failed(problem)),
    }
}

/// `DELETE /api/chats/{id}`: leaves a group chat.
pub(super) async fn leave(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
) -> Response {
    if let Err(answer) = stored_group(&state, &chat_id) {
        return answer;
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    listed(&state, "leave", teams.leave_chat(&chat_id).await)
}

/// `GET /api/chats/{id}/members`: from the store, me first, then by name.
pub(super) async fn members(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
) -> Response {
    let chat = match state.store.chat(&chat_id) {
        Ok(Some(chat)) => chat,
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem),
    };
    let me = state.store.meta("me_user_id").ok().flatten();
    let mut members: Vec<(bool, &MemberRecord)> = chat
        .members
        .iter()
        .map(|member| (me.is_some() && member.user_id == me, member))
        .collect();
    members.sort_by_cached_key(|(mine, member)| (!mine, member.display_name.to_lowercase()));
    let members: Vec<Value> = members
        .into_iter()
        .map(
            |(mine, member)| json!({"id": member.user_id, "name": member.display_name, "me": mine}),
        )
        .collect();
    json(json!({"members": members, "group": is_group(&chat)}))
}

#[derive(Deserialize)]
struct Person {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct NewMembers {
    people: Vec<Person>,
    history: Option<Value>,
    id: Option<String>,
}

/// `"none"` (or nothing), `"all"`, or a number of days 1..=365.
fn history(value: Option<&Value>) -> Option<HistoryShare> {
    match value {
        None => Some(HistoryShare::None),
        Some(Value::String(text)) if text == "none" => Some(HistoryShare::None),
        Some(Value::String(text)) if text == "all" => Some(HistoryShare::All),
        Some(value) => {
            let days = value
                .as_u64()
                .filter(|days| (1..=MAX_HISTORY_DAYS).contains(days))?;
            Some(HistoryShare::Days(u32::try_from(days).ok()?))
        }
    }
}

/// `POST /api/chats/{id}/members` `{"people": [{"id", "name"}], "history", "id"}`: new members see
/// no history unless the page names some.
pub(super) async fn add_members(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    let Ok(NewMembers {
        people,
        history: shared,
        id,
    }) = serde_json::from_slice(&body)
    else {
        return bad("people");
    };
    let fits =
        |person: &Person| user_id_ok(&person.id) && person.name.chars().count() <= MAX_NAME_CHARS;
    if people.is_empty() || people.len() > MAX_PEOPLE || !people.iter().all(fits) {
        return bad("people");
    }
    let Some(share) = history(shared.as_ref()) else {
        return bad("history");
    };
    if !send_id_ok(id.as_ref()) {
        return bad("id");
    }
    if let Err(answer) = stored_group(&state, &chat_id) {
        return answer;
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let people: Vec<MemberRecord> = people
        .into_iter()
        .map(|person| MemberRecord {
            user_id: Some(person.id),
            display_name: person.name,
        })
        .collect();
    let work = {
        let chat_id = chat_id.clone();
        async move {
            let added = teams.add_chat_members(&chat_id, &people, share).await;
            Sent::from(added.map(|()| chat_id))
        }
    };
    sent_answer(send_once(&state, &chat_id, id, work).await)
}

/// `DELETE /api/chats/{id}/members/{user}`
pub(super) async fn remove_member(
    State(state): State<Arc<WebState>>,
    Path((chat_id, user)): Path<(String, String)>,
) -> Response {
    if let Err(answer) = stored_group(&state, &chat_id) {
        return answer;
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    listed(
        &state,
        "remove member",
        teams.remove_chat_member(&chat_id, &user).await,
    )
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

fn name_of(body: &[u8]) -> Option<String> {
    let Name { name } = serde_json::from_slice(body).ok()?;
    folder_name(&name)
}

async fn folders(state: &WebState, what: &str, change: FolderChange) -> Response {
    let Some(teams) = teams(state) else {
        return refused(Failure::NotSignedIn);
    };
    listed(state, what, teams.change_folders(change).await)
}

#[derive(Deserialize)]
struct NewFolder {
    name: String,
    id: Option<String>,
}

/// `POST /api/folders` `{"name", "id"}`: 201 with an empty id, as Teams does not say which one is
/// new.
pub(super) async fn create_folder(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(NewFolder { name, id }) = serde_json::from_slice(&body) else {
        return bad("name");
    };
    let Some(name) = folder_name(&name) else {
        return bad("name");
    };
    if !send_id_ok(id.as_ref()) {
        return bad("id");
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = async move {
        let made = teams.change_folders(FolderChange::Create { name }).await;
        Sent::from(made.map(|()| String::new()))
    };
    sent_answer(send_once(&state, "", id, work).await)
}

/// `PATCH /api/folders/{folder}` `{"name"}`
pub(super) async fn rename_folder(
    State(state): State<Arc<WebState>>,
    Path(folder_id): Path<String>,
    body: Bytes,
) -> Response {
    let Some(name) = name_of(&body) else {
        return bad("name");
    };
    let change = FolderChange::Rename { folder_id, name };
    folders(&state, "rename section", change).await
}

/// `DELETE /api/folders/{folder}`
pub(super) async fn delete_folder(
    State(state): State<Arc<WebState>>,
    Path(folder_id): Path<String>,
) -> Response {
    folders(&state, "delete section", FolderChange::Delete { folder_id }).await
}

/// `PUT /api/folders/{folder}/chats/{id}`
pub(super) async fn move_chat(
    State(state): State<Arc<WebState>>,
    Path((folder, chat_id)): Path<(String, String)>,
) -> Response {
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let moved = teams.move_to_folder(&chat_id, &folder).await;
    listed(&state, "move to section", moved)
}

/// `DELETE /api/folders/{folder}/chats/{id}`
pub(super) async fn unfile_chat(
    State(state): State<Arc<WebState>>,
    Path((folder, chat_id)): Path<(String, String)>,
) -> Response {
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let removed = teams.remove_from_folder(&chat_id, &folder).await;
    listed(&state, "remove from section", removed)
}

/// `GET /api/chats/older`: the next page of older chats, as the list scrolls to its end.
pub(super) async fn older(State(state): State<Arc<WebState>>) -> Response {
    let Some(teams) = teams(&state) else {
        return json(json!({"loaded": 0, "more": false}));
    };
    match teams.load_older_chats().await {
        Ok(loaded) => {
            if loaded > 0 {
                changed(&state, Change::List);
            }
            json(json!({"loaded": loaded, "more": teams.has_older_chats()}))
        }
        Err(problem) => write_failed("older chats", &problem),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{CHAT, ME};
    use crate::web::testing::{LIVE, get_json, start_demo, start_live, write};

    const LUNCH: &str = "/api/chats/19%3Ademo-lunch%40thread.v2";
    const MARA: &str = "/api/chats/19%3Ademo-mara%40unq.gbl.spaces";

    fn status(answer: &(String, String)) -> &str {
        &answer.0[9..12]
    }

    #[test]
    fn history_is_none_unless_named() {
        assert_eq!(history(None), Some(HistoryShare::None));
        assert_eq!(history(Some(&json!("none"))), Some(HistoryShare::None));
        assert_eq!(history(Some(&json!("all"))), Some(HistoryShare::All));
        assert_eq!(history(Some(&json!(7))), Some(HistoryShare::Days(7)));
        assert_eq!(history(Some(&json!(365))), Some(HistoryShare::Days(365)));
        for refused in [
            json!(0),
            json!(366),
            json!(-1),
            json!(1.5),
            json!("7"),
            json!(null),
        ] {
            assert_eq!(history(Some(&refused)), None, "{refused}");
        }
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(topic("  Team  "), Some("Team"));
        assert_eq!(topic("  "), None);
        assert_eq!(topic("a:b"), None);
        assert_eq!(topic(&"a".repeat(251)), None);
        assert_eq!(folder_name(" Work "), Some("Work".to_owned()));
        assert_eq!(folder_name(&"é".repeat(256)), Some("é".repeat(256)));
        assert_eq!(folder_name(&"a".repeat(257)), None);
        assert_eq!(folder_name(" "), None);
    }

    #[tokio::test]
    async fn bad_writes_are_400_and_good_ones_503_in_demo() {
        let (addr, cookie) = start_demo().await;
        let huge: Vec<String> = (0..=MAX_PEOPLE).map(|n| format!("u{n}")).collect();
        let huge = json!({ "people": huge }).to_string();
        let long_id = json!({"people": ["a".repeat(MAX_USER_ID_BYTES + 1)]}).to_string();
        let cases: &[(&str, &str, &str, &str)] = &[
            ("POST", "/api/chats", "nope", "400"),
            ("POST", "/api/chats", r#"{"people":[]}"#, "400"),
            ("POST", "/api/chats", r#"{"people":[""]}"#, "400"),
            ("POST", "/api/chats", &huge, "400"),
            ("POST", "/api/chats", &long_id, "400"),
            (
                "POST",
                "/api/chats",
                r#"{"people":["a"],"topic":"T"}"#,
                "400",
            ),
            (
                "POST",
                "/api/chats",
                r#"{"people":["a","b"],"topic":"a:b"}"#,
                "400",
            ),
            ("POST", "/api/chats", r#"{"people":["a"]}"#, "503"),
            (
                "POST",
                "/api/chats",
                r#"{"people":["a","b"],"topic":" T "}"#,
                "503",
            ),
            ("PATCH", LUNCH, "{}", "400"),
            ("PATCH", LUNCH, r#"{"muted":true,"hidden":true}"#, "400"),
            ("PATCH", LUNCH, r#"{"pinned":true}"#, "400"),
            ("PATCH", LUNCH, r#"{"name":"  "}"#, "400"),
            ("PATCH", MARA, r#"{"name":"Mara"}"#, "400"),
            ("PATCH", "/api/chats/nope", r#"{"muted":true}"#, "404"),
            ("PATCH", "/api/chats/nope", r#"{"hidden":false}"#, "503"),
            ("PATCH", LUNCH, r#"{"muted":true}"#, "503"),
            ("PATCH", LUNCH, r#"{"hidden":true}"#, "503"),
            ("PATCH", LUNCH, r#"{"name":"Tacos"}"#, "503"),
            ("DELETE", MARA, "", "400"),
            ("DELETE", "/api/chats/nope", "", "404"),
            ("DELETE", LUNCH, "", "503"),
            (
                "POST",
                "/api/chats/19%3Ademo-lunch%40thread.v2/members",
                "{}",
                "400",
            ),
            (
                "POST",
                "/api/chats/19%3Ademo-lunch%40thread.v2/members",
                r#"{"people":[{"id":"a","name":"A"}],"history":0}"#,
                "400",
            ),
            (
                "POST",
                "/api/chats/19%3Ademo-mara%40unq.gbl.spaces/members",
                r#"{"people":[{"id":"a","name":"A"}]}"#,
                "400",
            ),
            (
                "POST",
                "/api/chats/19%3Ademo-lunch%40thread.v2/members",
                r#"{"people":[{"id":"a","name":"A"}],"history":"all"}"#,
                "503",
            ),
            (
                "DELETE",
                "/api/chats/19%3Ademo-lunch%40thread.v2/members/demo-lea",
                "",
                "503",
            ),
            ("POST", "/api/folders", r#"{"name":" "}"#, "400"),
            ("POST", "/api/folders", r#"{"name":"Work"}"#, "503"),
            ("PATCH", "/api/folders/demo-folder-atlas", "{}", "400"),
            (
                "PATCH",
                "/api/folders/demo-folder-atlas",
                r#"{"name":"A"}"#,
                "503",
            ),
            ("DELETE", "/api/folders/demo-folder-atlas", "", "503"),
            ("PUT", "/api/folders/demo-folder-atlas/chats/c", "", "503"),
            (
                "DELETE",
                "/api/folders/demo-folder-atlas/chats/c",
                "",
                "503",
            ),
        ];
        for (method, path, body, want) in cases {
            let answer = write(addr, method, path, &cookie, body).await;
            assert_eq!(status(&answer), *want, "{method} {path} {body}");
        }
        let older = get_json(addr, "/api/chats/older", &cookie).await;
        assert_eq!(older, json!({"loaded": 0, "more": false}));
    }

    #[tokio::test]
    async fn members_come_from_the_store_me_first() {
        let (addr, cookie) = start_demo().await;
        let lunch = get_json(addr, &format!("{LUNCH}/members"), &cookie).await;
        assert_eq!(
            lunch,
            json!({"group": true, "members": [
                {"id": "demo-me", "name": "Dana Demo", "me": true},
                {"id": "demo-lea", "name": "Lea Schneider", "me": false},
                {"id": "demo-priya", "name": "Priya Nair", "me": false},
            ]})
        );
        let mara = get_json(addr, &format!("{MARA}/members"), &cookie).await;
        assert_eq!(mara["group"], false);
        let (status, _, _) =
            crate::web::testing::get(addr, "/api/chats/nope/members", &cookie).await;
        assert!(status.starts_with("http/1.1 404"), "{status}");
    }

    #[tokio::test]
    async fn chats_are_made_one_on_one_or_as_a_group() {
        let fake = Arc::new(crate::web::fake::Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let one = write(
            addr,
            "POST",
            "/api/chats",
            &cookie,
            r#"{"people":["user-ada"],"id":"a"}"#,
        )
        .await;
        assert_eq!(
            one,
            (
                "HTTP/1.1 201 Created".to_owned(),
                r#"{"id":"19:new@thread.v2"}"#.to_owned()
            )
        );
        let group = write(
            addr,
            "POST",
            "/api/chats",
            &cookie,
            r#"{"people":["user-ada","user-bob"],"topic":" Plans ","id":"b"}"#,
        )
        .await;
        assert_eq!(group.1, r#"{"id":"19:group@thread.v2"}"#);
        let calls = fake.calls();
        assert!(
            calls.contains(&format!("one_on_one {ME} user-ada")),
            "{calls:?}"
        );
        assert!(
            calls.contains(&format!("group {ME} user-ada,user-bob Some(\"Plans\")")),
            "{calls:?}"
        );
        assert!(store.chat("19:group@thread.v2").unwrap().is_some());
        assert!(
            !calls.iter().any(|call| call.starts_with("hidden at")),
            "{calls:?}"
        );
        // The same send id again makes nothing new.
        write(
            addr,
            "POST",
            "/api/chats",
            &cookie,
            r#"{"people":["user-ada"],"id":"a"}"#,
        )
        .await;
        let made = fake
            .calls()
            .iter()
            .filter(|call| call.starts_with("one_on_one"))
            .count();
        assert_eq!(made, 1);
    }

    #[tokio::test]
    async fn a_hidden_one_on_one_is_shown_again() {
        let fake = Arc::new(crate::web::fake::Fake::default());
        fake.hidden_states
            .lock()
            .unwrap()
            .push(("19:new@thread.v2".to_owned(), true));
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let body = r#"{"people":["user-ada"],"id":"a"}"#;
        let made = write(addr, "POST", "/api/chats", &cookie, body).await;
        assert_eq!(made.1, r#"{"id":"19:new@thread.v2"}"#);
        let calls = fake.calls();
        assert!(
            calls.contains(&"hidden at 19:new@thread.v2 none".to_owned()),
            "{calls:?}"
        );
    }

    #[tokio::test]
    async fn the_one_on_one_there_is_stays_as_it_is() {
        let fake = Arc::new(crate::web::fake::Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let member = |id: &str| MemberRecord {
            user_id: Some(id.to_owned()),
            display_name: id.to_owned(),
        };
        let ada = ChatRecord {
            id: "19:ada@unq.gbl.spaces".to_owned(),
            kind: "oneOnOne".to_owned(),
            last_message_preview: Some("See you there".to_owned()),
            unread: true,
            members: vec![member("user-ada"), member(ME)],
            ..ChatRecord::default()
        };
        store.upsert_chats(std::slice::from_ref(&ada)).unwrap();
        let before = store.chat(&ada.id).unwrap();
        let body = r#"{"people":["user-ada"],"id":"a"}"#;
        let made = write(addr, "POST", "/api/chats", &cookie, body).await;
        assert_eq!(status(&made), "201");
        assert_eq!(made.1, json!({"id": ada.id}).to_string());
        assert_eq!(store.chat(&ada.id).unwrap(), before);
        assert!(
            !fake
                .calls()
                .iter()
                .any(|call| call.starts_with("one_on_one"))
        );
    }

    #[tokio::test]
    async fn a_chat_is_muted_hidden_unhidden_and_left() {
        let fake = Arc::new(crate::web::fake::Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let patch = |body: &'static str| {
            let cookie = cookie.clone();
            async move { write(addr, "PATCH", LIVE, &cookie, body).await }
        };
        assert_eq!(status(&patch(r#"{"muted":true}"#).await), "204");
        assert!(store.chat(CHAT).unwrap().unwrap().muted);
        // The fake has no rename: what Teams refuses is a 502.
        assert_eq!(status(&patch(r#"{"name":"Plans"}"#).await), "502");
        assert_eq!(status(&patch(r#"{"hidden":true}"#).await), "204");
        assert!(store.chat(CHAT).unwrap().is_none());
        assert_eq!(status(&patch(r#"{"hidden":false}"#).await), "204");
        let calls = fake.calls();
        for call in [
            format!("mute {CHAT} true"),
            format!("hidden at {CHAT} now"),
            format!("hidden at {CHAT} none"),
        ] {
            assert!(calls.contains(&call), "{call}: {calls:?}");
        }
        assert!(store.chat(CHAT).unwrap().is_some(), "unhidden");
        assert_eq!(
            status(&write(addr, "DELETE", LIVE, &cookie, "").await),
            "204"
        );
        assert!(fake.calls().contains(&format!("remove member {CHAT} {ME}")));
        assert!(store.chat(CHAT).unwrap().is_none());
    }

    #[tokio::test]
    async fn members_are_added_with_the_history_named_and_removed() {
        let fake = Arc::new(crate::web::fake::Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let members = format!("{LIVE}/members");
        let added = write(
            addr,
            "POST",
            &members,
            &cookie,
            r#"{"people":[{"id":"user-bob","name":"Bob Example"}],"id":"m1"}"#,
        )
        .await;
        assert_eq!(added.1, format!(r#"{{"id":"{CHAT}"}}"#));
        write(
            addr,
            "POST",
            &members,
            &cookie,
            r#"{"people":[{"id":"user-cy","name":"Cy"}],"history":7,"id":"m2"}"#,
        )
        .await;
        let calls = fake.calls();
        assert!(
            calls.contains(&format!("add members {CHAT} user-bob None")),
            "{calls:?}"
        );
        assert!(
            calls.contains(&format!("add members {CHAT} user-cy Days(7)")),
            "{calls:?}"
        );
        let names = |store: &store::Store| -> Vec<String> {
            let chat = store.chat(CHAT).unwrap().unwrap();
            chat.members
                .into_iter()
                .map(|member| member.display_name)
                .collect()
        };
        assert!(names(&store).contains(&"Bob Example".to_owned()));
        let gone = write(addr, "DELETE", &format!("{members}/user-bob"), &cookie, "").await;
        assert_eq!(status(&gone), "204");
        assert!(
            fake.calls()
                .contains(&format!("remove member {CHAT} user-bob"))
        );
        assert!(!names(&store).contains(&"Bob Example".to_owned()));
    }

    #[tokio::test]
    async fn sections_need_a_folder_source_and_older_chats_end() {
        let fake = Arc::new(crate::web::fake::Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        // The fake engine has no folder source: no clear answer, not a crash.
        let made = write(
            addr,
            "POST",
            "/api/folders",
            &cookie,
            r#"{"name":"Work","id":"f1"}"#,
        )
        .await;
        assert_eq!(status(&made), "504");
        let older = get_json(addr, "/api/chats/older", &cookie).await;
        assert_eq!(older, json!({"loaded": 0, "more": false}));
    }
}
