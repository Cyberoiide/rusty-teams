//! Call history, and links that open calls and meetings in Teams. Nothing here runs a call: every
//! button of the page opens Teams' own screen (SCOPE.md section 4).
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them. Names in the
//! history come from other people: data for the page, never a log line. A link from a pasted text
//! or from Teams is parsed and never fetched.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use store::ChatRecord;
use teams_core::{
    BoxFuture, CallDirection, CallLogEntry, CallOutcome, Result, find_meeting_link,
    meeting_code_from_id,
};

use super::for_engines;
use crate::web::WebState;
use crate::web::api::{error, failed, json, not_found, refused, sent_answer, time, write_failed};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, lock, send_once};

mod demo;

/// The only hosts whose links the page opens.
const TEAMS_HOSTS: [&str; 2] = ["teams.microsoft.com", "teams.cloud.microsoft"];
/// Teams' call screen: `createTeamsDeepLinkForCall` of the Teams JavaScript library
/// (packages/teams-js/src/internal/deepLinkUtilities.ts), on the web host.
const CALL_LINK: &str = "https://teams.microsoft.com/l/call/0/0";
const MEETUP_LINK: &str = "https://teams.microsoft.com/l/meetup-join";
/// As `encodeURIComponent`, which the Teams library uses for each address.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');
const ORGID_PREFIX: &str = "8:orgid:";
const MEETING_KIND: &str = "meeting";
const ONE_ON_ONE_KIND: &str = "oneOnOne";
// shortcut: Teams rings at most 20 people from a chat; past that the page offers nothing, a
// meeting is the way. Upgrade when Teams documents another number.
const MAX_CALLED: usize = 20;
/// Graph requests for addresses at once.
const MAX_ASKS: usize = 5;
/// A pasted invitation is a few lines; more is not one.
const MAX_PASTED_CHARS: usize = 4000;
const MAX_PASSCODE_CHARS: usize = 64;
/// As the desktop app names it (calls.chrome.meet_now).
const MEET_NOW_SUBJECT: &str = "Meet now";
// Desktop strings of calls.model.
const MEETING: &str = "Meeting";
const UNKNOWN: &str = "Unknown";

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/calls", get(history))
            .route("/api/chats/{id}/call-links", get(call_links))
            .route("/api/meetings/now", post(meet_now))
            .route("/api/meetings/resolve", post(resolve))
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn call_log(&self) -> BoxFuture<'_, Result<Vec<CallLogEntry>>>;
    /// The join link Teams keeps for a meeting chat.
    fn join_url<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Option<String>>>;
}
for_engines!(impl Calls {
    fn call_log(&self) -> BoxFuture<'_, Result<Vec<CallLogEntry>>> {
        Box::pin(self.list_call_logs())
    }
    fn join_url<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        // A meeting without a link joins from its organizer in the desktop app only.
        Box::pin(async move { Ok(self.meeting_join(chat).await?.and_then(|meeting| meeting.url)) })
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    #[cfg(test)]
    if let Some(fake) = state.ext::<tests::InPlace>().teams.get() {
        return Some(fake.clone());
    }
    Some(state.engine.get()?.clone())
}

/// The services that need the session, not the engine. A trait, so the tests have one without
/// Teams.
trait Services: Send + Sync {
    /// Makes a meeting and gives its join link.
    fn meet_now<'a>(&'a self, subject: &'a str) -> BoxFuture<'a, Result<String>>;
    /// The address Teams calls a person by: the mail, else the sign-in name.
    fn address<'a>(&'a self, user_id: &'a str) -> BoxFuture<'a, Result<Option<String>>>;
}

/// What the desktop app uses: the calendar service for Meet now (`create_meet_now`), one Graph
/// request per address (`user_mail`, as call/launcher.rs).
struct Spaces(::session::Session);

impl Services for Spaces {
    fn meet_now<'a>(&'a self, subject: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            Ok(chatsvc::Calendar::new(&self.0)
                .create_meet_now(subject)
                .await?)
        })
    }

    fn address<'a>(&'a self, user_id: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move { Ok(graph::Graph::new(self.0.clone()).user_mail(user_id).await?) })
    }
}

/// `None` before sign-in and in demo mode.
fn services(state: &WebState) -> Option<Arc<dyn Services>> {
    #[cfg(test)]
    if let Some(fake) = state.ext::<tests::InPlace>().services.get() {
        return Some(fake.clone());
    }
    Some(Arc::new(Spaces(state.session.get()?.clone())))
}

/// The link as the page may open it: `https`, a Teams host, no user, no port. `None` for any other.
pub(crate) fn teams_link(text: &str) -> Option<String> {
    let url = Url::parse(text.trim()).ok()?;
    let host = url.host_str()?;
    let teams = url.scheme() == "https"
        && TEAMS_HOSTS.contains(&host)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    teams.then(|| url.to_string())
}

/// Teams' call screen for these people, with the camera on for `video`.
fn call_link(addresses: &[String], video: bool) -> String {
    let users: Vec<String> = addresses
        .iter()
        .map(|address| utf8_percent_encode(address, COMPONENT).to_string())
        .collect();
    let camera = if video { "&withVideo=true" } else { "" };
    format!("{CALL_LINK}?users={}{camera}", users.join(","))
}

/// `GET /api/calls`: the call history, newest first. Reads only, marks nothing read.
async fn history(State(state): State<Arc<WebState>>) -> Response {
    let entries = if state.demo {
        demo::call_log(chrono::Utc::now())
    } else {
        let Some(teams) = teams(&state) else {
            return refused(Failure::NotSignedIn);
        };
        match teams.call_log().await {
            Ok(entries) => entries,
            Err(problem) => return write_failed("call history", &problem),
        }
    };
    let chats = match state.store.sidebar() {
        Ok(sidebar) => sidebar.chats,
        Err(problem) => return failed(problem),
    };
    let me = me(&state);
    let calls: Vec<Value> = entries
        .iter()
        .map(|entry| row(entry, &chats, me.as_deref()))
        .collect();
    json(json!({"calls": calls}))
}

/// One line of the history, as `call_rows` of app-state/src/call/history.rs: the name, what
/// happened, and the chat a tap opens.
/// A log that names the user as the other side gives no person: Call back would reach someone else.
fn row(entry: &CallLogEntry, chats: &[ChatRecord], me: Option<&str>) -> Value {
    let user_id = entry
        .peer_id
        .as_deref()
        .and_then(|mri| mri.strip_prefix(ORGID_PREFIX))
        .filter(|id| !entry.is_meeting && !is_me(id, me));
    let meeting_chat = entry
        .thread_id
        .as_deref()
        .filter(|_| entry.is_meeting)
        .and_then(|id| chats.iter().find(|chat| chat.id == id));
    let title = if entry.is_meeting {
        meeting_chat.map_or_else(|| MEETING.to_owned(), ChatRecord::display_title)
    } else {
        entry
            .peer_name
            .clone()
            .or_else(|| known_name(chats, user_id?))
            .unwrap_or_else(|| UNKNOWN.to_owned())
    };
    let chat = match user_id {
        Some(user_id) => one_on_one(chats, user_id, me),
        None => meeting_chat,
    };
    json!({
        "id": entry.call_id,
        "started": time(entry.started_at),
        "missed": entry.missed(),
        "meeting": entry.is_meeting,
        "incoming": entry.direction == CallDirection::Incoming,
        "title": title,
        "subline": subline(entry),
        "user_id": user_id,
        "chat": chat.map(|chat| &chat.id),
    })
}

fn known_name(chats: &[ChatRecord], user_id: &str) -> Option<String> {
    chats
        .iter()
        .flat_map(|chat| &chat.members)
        .find(|member| {
            member
                .user_id
                .as_deref()
                .is_some_and(|id| same_user(id, user_id))
                && !member.display_name.is_empty()
        })
        .map(|member| member.display_name.clone())
}

/// The 1:1 chat with that person, never the user's own notes chat.
fn one_on_one<'a>(
    chats: &'a [ChatRecord],
    user_id: &str,
    me: Option<&str>,
) -> Option<&'a ChatRecord> {
    chats.iter().find(|chat| {
        let has = |id: &str| {
            chat.members.iter().any(|member| {
                member
                    .user_id
                    .as_deref()
                    .is_some_and(|one| same_user(one, id))
            })
        };
        chat.kind == ONE_ON_ONE_KIND && !is_me(user_id, me) && has(user_id)
    })
}

/// A user's GUID in either case, as the desktop app compares them (call/target.rs).
fn same_user(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn is_me(user_id: &str, me: Option<&str>) -> bool {
    me.is_some_and(|me| same_user(user_id, me))
}

fn me(state: &WebState) -> Option<String> {
    if state.demo {
        return Some(crate::demo::ME_ID.to_owned());
    }
    state.store.meta("me_user_id").ok().flatten()
}

/// `subline` of app-state/src/call/history.rs: "Missed call", "Incoming · 4m 12s".
fn subline(entry: &CallLogEntry) -> String {
    if entry.missed() {
        return "Missed call".to_owned();
    }
    let kind = match (entry.is_meeting, entry.direction, entry.outcome) {
        (true, _, _) => MEETING,
        (false, CallDirection::Incoming, CallOutcome::Declined) => {
            return "Declined call".to_owned();
        }
        (false, CallDirection::Incoming, _) => "Incoming",
        (false, CallDirection::Outgoing, _) => "Outgoing",
    };
    match entry.duration_seconds {
        Some(seconds) => format!("{kind} \u{b7} {}", duration_label(seconds)),
        None => kind.to_owned(),
    }
}

/// `duration_label` of app-state/src/call/history.rs: "4m 12s", "38m", "1h 5m".
fn duration_label(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (hours, minutes, rest) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    match (hours, minutes, rest) {
        (0, 0, _) => format!("{rest}s"),
        (0, _, 0) => format!("{minutes}m"),
        (0, minutes, _) if minutes < 10 => format!("{minutes}m {rest}s"),
        (0, _, _) => format!("{minutes}m"),
        (_, 0, _) => format!("{hours}h"),
        _ => format!("{hours}h {minutes}m"),
    }
}

/// Addresses already asked for, by user id: the second call of a chat asks Teams nothing.
#[derive(Default)]
struct Addresses(Mutex<HashMap<String, String>>);

/// `GET /api/chats/{id}/call-links`: what the buttons of the chat's header open. A meeting chat
/// has `join`; another chat `audio` and `video`, with the names and number of the people they
/// call, or `too_many`. Reads only: a link does nothing until the user opens it.
async fn call_links(State(state): State<Arc<WebState>>, Path(chat_id): Path<String>) -> Response {
    let chat = match state.store.chat(&chat_id) {
        Ok(Some(chat)) => chat,
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem),
    };
    if chat.kind == MEETING_KIND {
        let join = if state.demo {
            Some(demo_join_link(&chat.id))
        } else {
            let Some(teams) = teams(&state) else {
                return refused(Failure::NotSignedIn);
            };
            match teams.join_url(&chat.id).await {
                Ok(join) => join,
                Err(problem) => return write_failed("meeting link", &problem),
            }
        };
        return json(json!({"join": join.as_deref().and_then(teams_link)}));
    }
    // Without it the user would be among the people called.
    let Some(me) = me(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let people = called(&chat, &me);
    let names: Vec<&str> = people.iter().map(|person| person.1).collect();
    let mut answer = json!({"people": people.len(), "names": names});
    if people.len() > MAX_CALLED {
        answer["too_many"] = json!(true);
    }
    if people.is_empty() || people.len() > MAX_CALLED {
        return json(answer);
    }
    let ids: Vec<String> = people.iter().map(|person| person.0.to_owned()).collect();
    let addresses = if state.demo {
        Some(ids.iter().map(|id| format!("{id}@example.com")).collect())
    } else {
        let Some(services) = services(&state) else {
            return refused(Failure::NotSignedIn);
        };
        match addresses(&state, services, ids).await {
            Ok(addresses) => addresses,
            Err(problem) => return write_failed("call link", &problem),
        }
    };
    // A person Teams gives no address for would be left out of the call: no link then.
    if let Some(addresses) = addresses {
        answer["audio"] = json!(call_link(&addresses, false));
        answer["video"] = json!(call_link(&addresses, true));
    }
    json(answer)
}

/// The people of the chat a call would ring: everyone but the user and bots, as (id, name).
fn called<'a>(chat: &'a ChatRecord, me: &str) -> Vec<(&'a str, &'a str)> {
    chat.members
        .iter()
        .filter(|member| !member.is_bot())
        .filter_map(|member| {
            let id = member.user_id.as_deref()?;
            (!same_user(id, me)).then_some((id, member.display_name.as_str()))
        })
        .collect()
}

/// The address of each, in order; `None` when Teams has none for one of them.
async fn addresses(
    state: &WebState,
    services: Arc<dyn Services>,
    ids: Vec<String>,
) -> Result<Option<Vec<String>>> {
    let known = state.ext::<Addresses>();
    let mut found: Vec<Option<String>> = ids
        .iter()
        .map(|id| lock(&known.0).get(id).cloned())
        .collect();
    let unknown: Vec<usize> = (0..ids.len())
        .filter(|index| found[*index].is_none())
        .collect();
    let mut unknown = unknown.into_iter();
    let mut asks = tokio::task::JoinSet::new();
    loop {
        while asks.len() < MAX_ASKS
            && let Some(index) = unknown.next()
        {
            let (services, id) = (services.clone(), ids[index].clone());
            asks.spawn(async move { (index, services.address(&id).await) });
        }
        let Some(asked) = asks.join_next().await else {
            break;
        };
        let Ok((index, address)) = asked else {
            return Ok(None);
        };
        let address = address?.filter(|address| !address.trim().is_empty());
        if let Some(address) = &address {
            lock(&known.0).insert(ids[index].clone(), address.clone());
        }
        found[index] = address;
    }
    Ok(found.into_iter().collect())
}

/// The join link of a demo meeting chat: invented ids, Teams' shape.
fn demo_join_link(chat_id: &str) -> String {
    let thread = utf8_percent_encode(chat_id, COMPONENT);
    let context = utf8_percent_encode(r#"{"Tid":"demo-tenant","Oid":"demo-organizer"}"#, COMPONENT);
    format!("{MEETUP_LINK}/{thread}/0?context={context}")
}

#[derive(Deserialize)]
struct MeetNow {
    id: String,
}

/// `POST /api/meetings/now` `{"id"}`: a new meeting, which nobody is invited to, and its link
/// `{"url"}`. Made once per id; after an unclear answer it may exist, which the page says.
async fn meet_now(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<MeetNow>(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    if request.id.is_empty() || request.id.len() > MAX_SEND_ID_BYTES {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    let Some(services) = services(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = async move { Sent::from(services.meet_now(MEET_NOW_SUBJECT).await) };
    match send_once(&state, "", Some(request.id), work).await {
        Sent::Yes { id: link } => match teams_link(&link) {
            Some(url) => json(json!({"url": url})),
            // Made, with a link the page does not open.
            None => error(StatusCode::BAD_GATEWAY, "link"),
        },
        other => sent_answer(other),
    }
}

#[derive(Deserialize)]
struct Lookup {
    text: String,
    #[serde(default)]
    passcode: String,
}

/// `POST /api/meetings/resolve` `{"text", "passcode"}`: the Teams link of a pasted meeting link,
/// or of a meeting ID and its passcode, as `{"url"}`. Parses only; the error names what is wrong:
/// `host` (a link elsewhere), `link` (a Teams link to no meeting), `id`.
async fn resolve(body: Bytes) -> Response {
    let Ok(lookup) = serde_json::from_slice::<Lookup>(&body) else {
        return error(StatusCode::BAD_REQUEST, "body");
    };
    if lookup.text.chars().count() > MAX_PASTED_CHARS
        || lookup.passcode.chars().count() > MAX_PASSCODE_CHARS
    {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    match meeting_target(&lookup.text, &lookup.passcode) {
        Ok(url) => json(json!({"url": url})),
        Err(problem) => error(StatusCode::BAD_REQUEST, problem),
    }
}

/// As `join_meeting_by_id` of app-state/src/call/join.rs: a meeting link anywhere in the text
/// wins, else the text is a meeting ID. Only a link on a Teams host comes back.
fn meeting_target(text: &str, passcode: &str) -> std::result::Result<String, &'static str> {
    if let Some((link, _)) = find_meeting_link(text) {
        return teams_link(&link).ok_or("host");
    }
    if text.contains("://") {
        let teams = text
            .split_whitespace()
            .any(|word| teams_link(word).is_some());
        return Err(if teams { "link" } else { "host" });
    }
    let code = meeting_code_from_id(text, passcode).ok_or("id")?;
    // A Teams (free) meeting is on another host.
    teams_link(&code.url).ok_or("host")
}

#[cfg(test)]
mod tests;
