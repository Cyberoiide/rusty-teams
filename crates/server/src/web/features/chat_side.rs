//! What sits beside a chat: shared files, links and pictures, pins, a person's card, meeting
//! recaps with their transcripts, and Copilot's answers about the chat.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

mod demo;
mod recaps;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::middleware::map_response;
use axum::response::Response;
use axum::routing::{get, post};
use chatsvc::{MessageEvent, PinnedMessage, RealtimeEvent, StatusKind};
use serde::Deserialize;
use serde_json::{Value, json};
use store::MessageRecord;
use teams_core::{Availability, BoxFuture, CoreEvent, ImageKind, PersonProfile, Result};

use super::composer::{copilot_refused, plain_text};
use super::for_engines;
use super::message_content;
use crate::web::api::{
    changed, error, failed, json, not_found, query, refused, time, write_failed,
};
use crate::web::spans::segment;
use crate::web::teams::{Failure, lock};
use crate::web::{Change, WebState};

/// The messages the Shared tab looks through: `ITEM_SCAN_LIMIT` of the desktop.
const SHARED_SCAN_LIMIT: usize = 5000;
/// Messages read at a time when `/shared` has a `limit`.
const SHARED_PAGE: usize = 200;
const MAX_SHARED_LIMIT: usize = 50;
const MAX_PERSON_ID_BYTES: usize = 512;
const MAX_PROMPT_CHARS: usize = 2000;

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/chats/{id}/shared", get(shared))
            .route("/api/chats/{id}/pins", get(pins))
            .route("/api/people/{id}/profile", get(profile))
            .route("/api/chats/{id}/recaps", get(recaps::list))
            .route("/api/chats/{id}/recaps/{mid}", get(recaps::one))
            .route("/api/chats/{id}/copilot", post(copilot))
            .layer(map_response(no_store))
    }

    fn demo(&self, state: &Arc<WebState>) -> store::Result<()> {
        demo::add(&state.store)
    }

    fn realtime(&self, state: &Arc<WebState>, event: &RealtimeEvent) {
        match event {
            // The engine tells `PinsChanged` for a pin event; `core_event` takes it from there.
            RealtimeEvent::Message(event) => {
                if let Some(teams) = teams(state) {
                    teams.handle_pin_event(event);
                }
            }
            // Pin events may have been missed meanwhile.
            RealtimeEvent::Status(status)
                if matches!(status.kind, StatusKind::Connected | StatusKind::MessageLoss) =>
            {
                lock(&state.ext::<Pins>().0).forget(None);
            }
            _ => {}
        }
    }

    fn core_event(&self, state: &Arc<WebState>, event: &CoreEvent) {
        if let CoreEvent::PinsChanged { conversation_id } = event {
            lock(&state.ext::<Pins>().0).forget(Some(conversation_id));
            changed(
                state,
                Change::Event {
                    kind: "pins",
                    data: json!({ "chat": conversation_id }),
                },
            );
        }
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn chat_pins<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<PinnedMessage>>>;
    fn handle_pin_event(&self, event: &MessageEvent);
    fn person_profile<'a>(&'a self, user: &'a str) -> BoxFuture<'a, Result<PersonProfile>>;
    fn ask_copilot<'a>(&'a self, chat: &'a str, prompt: &'a str) -> BoxFuture<'a, Result<String>>;
}

for_engines!(impl Calls {
    fn chat_pins<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<PinnedMessage>>> {
        Box::pin(self.chat_pins(chat))
    }
    fn handle_pin_event(&self, event: &MessageEvent) {
        self.handle_pin_event(event)
    }
    fn person_profile<'a>(&'a self, user: &'a str) -> BoxFuture<'a, Result<PersonProfile>> {
        Box::pin(self.person_profile(user))
    }
    fn ask_copilot<'a>(&'a self, chat: &'a str, prompt: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.ask_copilot(chat, prompt))
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// Meeting content, Copilot answers, cards and what a chat holds stay out of every cache on the
/// way: every answer of this feature.
async fn no_store(mut answer: Response) -> Response {
    answer
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}

/// `GET /api/chats/{id}/shared?limit=<1..=50>&kind=files`: the files, links and pictures of the stored
/// messages, newest first, as `shared_items` of crates/app-base/src/channel_files.rs finds them.
/// With `limit`, each list holds at most that many and the scan stops once all three are full;
/// with `kind=files` only the files are given and counted.
async fn shared(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    uri: Uri,
) -> Response {
    let limit = match query(&uri, "limit").map(|text| text.parse::<usize>()) {
        None => usize::MAX,
        Some(Ok(limit @ 1..=MAX_SHARED_LIMIT)) => limit,
        Some(_) => return error(StatusCode::BAD_REQUEST, "limit"),
    };
    let files_only = match query(&uri, "kind").as_deref() {
        None => false,
        Some("files") => true,
        Some(_) => return error(StatusCode::BAD_REQUEST, "kind"),
    };
    match state.store.chat(&chat_id) {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(problem) => return failed(problem),
    }
    // shortcut: pages split at a time, so messages of the same millisecond at a page edge may be
    // missed with `limit`; page by id too if that ever matters.
    let page = if limit == usize::MAX {
        SHARED_SCAN_LIMIT
    } else {
        SHARED_PAGE
    };
    let (mut files, mut links, mut pictures) = (Vec::new(), Vec::new(), Vec::new());
    let (mut before, mut scanned) = (None, 0);
    while scanned < SHARED_SCAN_LIMIT
        && (files.len() < limit || !files_only && (links.len() < limit || pictures.len() < limit))
    {
        let mut records = match state.store.messages(&chat_id, before, page) {
            Ok(records) => records,
            Err(problem) => return failed(problem),
        };
        let full = records.len() == page;
        scanned += records.len();
        before = records.first().map(|record| record.created_at);
        records.retain(|record| !record.deleted);
        records.sort_by_key(|record| std::cmp::Reverse(record.created_at));
        for record in &records {
            add_shared(record, &mut files, &mut links, &mut pictures);
        }
        if !full || before.is_none() {
            break;
        }
    }
    for list in [&mut files, &mut links, &mut pictures] {
        list.truncate(limit);
    }
    if files_only {
        links.clear();
        pictures.clear();
    }
    json(json!({ "files": files, "links": links, "pictures": pictures }))
}

fn add_shared(
    record: &MessageRecord,
    files: &mut Vec<Value>,
    links: &mut Vec<Value>,
    pictures: &mut Vec<Value>,
) {
    let from = |mut item: Value| {
        item["message_id"] = json!(record.message_id);
        item["at"] = json!(time(record.created_at));
        item["author"] = json!(record.sender_name);
        item
    };
    if let Value::Array(found) = message_content::files(record) {
        files.extend(found.into_iter().map(from));
    }
    // `public_links` gives http and https links only, each once.
    links.extend(
        teams_core::public_links(record)
            .into_iter()
            .map(|url| from(json!({ "url": url }))),
    );
    pictures.extend(
        teams_core::images(record)
            .into_iter()
            .filter(|image| image.kind() == ImageKind::Inline && image.video_url().is_none())
            .map(|image| {
                from(json!({
                    "src": picture_src(record, &image.id),
                    "width": image.width,
                    "height": image.height,
                }))
            }),
    );
}

/// The address `api::image` serves a picture of a message at.
fn picture_src(record: &MessageRecord, image_id: &str) -> String {
    format!(
        "/api/chats/{}/messages/{}/images/{}",
        segment(&record.conversation_id),
        segment(&record.message_id),
        segment(image_id)
    )
}

/// The pinned message ids of each chat as Teams last gave them.
#[derive(Default)]
struct Pins(Mutex<PinCache>);

#[derive(Default)]
struct PinCache {
    chats: HashMap<String, Vec<String>>,
    /// Counts the times something was forgotten: an answer asked for before then is not kept.
    generation: u64,
}

impl PinCache {
    /// One chat, or all of them.
    fn forget(&mut self, chat: Option<&str>) {
        match chat {
            Some(chat) => {
                self.chats.remove(chat);
            }
            None => self.chats.clear(),
        }
        self.generation += 1;
    }
}

/// `GET /api/chats/{id}/pins`: the pinned messages in the order Teams gives them, the first one
/// on top of the banner. Teams is asked once per chat until its pins change.
async fn pins(State(state): State<Arc<WebState>>, Path(chat_id): Path<String>) -> Response {
    let ids = if state.demo {
        demo::pins(&chat_id)
    } else {
        let Some(teams) = teams(&state) else {
            return refused(Failure::NotSignedIn);
        };
        let cache = state.ext::<Pins>();
        let (known, generation) = {
            let cache = lock(&cache.0);
            (cache.chats.get(&chat_id).cloned(), cache.generation)
        };
        match known {
            Some(ids) => ids,
            None => match teams.chat_pins(&chat_id).await {
                Ok(found) => {
                    let ids: Vec<String> = found.into_iter().map(|pin| pin.message_id).collect();
                    let mut cache = lock(&cache.0);
                    if cache.generation == generation {
                        cache.chats.insert(chat_id.clone(), ids.clone());
                    }
                    ids
                }
                Err(problem) => return write_failed("pins", &problem),
            },
        }
    };
    let mut stored = match state.store.messages_by_id(&chat_id, &ids) {
        Ok(stored) => stored,
        Err(problem) => return failed(problem),
    };
    let pins: Vec<Value> = ids
        .into_iter()
        .map(|id| {
            let record = stored.remove(&id).filter(|record| !record.deleted);
            let record = record.as_ref();
            json!({
                "id": id,
                "author": record.and_then(|record| record.sender_name.clone()),
                "preview": record.and_then(|record| teams_core::preview_text(&record.body_html)),
                "at": record.map(|record| time(record.created_at)),
            })
        })
        .collect();
    json(json!({ "pins": pins }))
}

/// The dot of `dot` in features/chat_list/status.rs, without its out-of-office case: a card has
/// `out_of_office` for that.
fn availability_name(availability: Availability) -> &'static str {
    match availability {
        Availability::Available => "available",
        Availability::Busy => "busy",
        Availability::DoNotDisturb => "dnd",
        Availability::Away => "away",
        Availability::Offline => "offline",
        Availability::Unknown => "unknown",
    }
}

fn profile_json(profile: &PersonProfile) -> Value {
    let manager = profile.manager.as_ref().map(|manager| {
        json!({ "id": manager.id, "name": manager.display_name, "title": manager.job_title })
    });
    json!({
        "id": profile.user_id,
        "name": profile.display_name,
        "title": profile.job_title,
        "department": profile.department,
        "company": profile.company,
        "office": profile.office_location,
        "email": profile.email,
        "phones": profile.work_phones,
        "mobile": profile.mobile_phone,
        "manager": manager,
        "reports": profile.direct_reports.len(),
        "time_zone": profile.time_zone,
        "availability": profile.availability.map(availability_name),
        "status_note": profile.status_message,
        "out_of_office": profile.out_of_office,
    })
}

/// `GET /api/people/{id}/profile`: the card of a person, from the directory and presence.
async fn profile(State(state): State<Arc<WebState>>, Path(user_id): Path<String>) -> Response {
    if user_id.is_empty() || user_id.len() > MAX_PERSON_ID_BYTES {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    if state.demo {
        return match demo::profile(&user_id) {
            Some(profile) => json(profile_json(&profile)),
            None => not_found(),
        };
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.person_profile(&user_id).await {
        Ok(profile) => json(profile_json(&profile)),
        Err(problem) => write_failed("profile", &problem),
    }
}

#[derive(Deserialize)]
struct CopilotAsk {
    prompt: String,
}

/// `POST /api/chats/{id}/copilot` `{ "prompt" }` → `{ "text" }`: Copilot's answer about the chat
/// as plain text. Neither prompt nor answer is logged or kept.
async fn copilot(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    ask_copilot(&state, &chat_id, &body).await
}

async fn ask_copilot(state: &WebState, chat_id: &str, body: &[u8]) -> Response {
    let Ok(ask) = serde_json::from_slice::<CopilotAsk>(body) else {
        return error(StatusCode::BAD_REQUEST, "prompt");
    };
    let prompt = ask.prompt.trim();
    if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT_CHARS {
        return error(StatusCode::BAD_REQUEST, "prompt");
    }
    if state.demo {
        return json(json!({ "text": demo::COPILOT_ANSWER }));
    }
    let Some(teams) = teams(state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.ask_copilot(chat_id, prompt).await {
        // Copilot answers in markdown, as the desktop draws it in views/conversation/copilot.rs.
        Ok(answer) => json(json!({ "text": plain_text(&teams_core::markdown_to_html(&answer)) })),
        Err(problem) if copilot_refused(&problem) => {
            log::info!("web copilot refused: {}", crate::loggable(&problem));
            error(StatusCode::FORBIDDEN, "copilot off")
        }
        Err(problem) => write_failed("copilot", &problem),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use chatsvc::StatusEvent;
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::Fake;
    use crate::web::testing::{LIVE, get, get_json, post, start_demo, start_live, state_on, write};

    fn chat_path(rest: &str) -> String {
        format!("/api/chats/{}/{rest}", demo::CHAT_ID)
    }

    async fn status(addr: SocketAddr, path: &str, cookie: &str) -> String {
        get(addr, path, cookie).await.0
    }

    #[tokio::test]
    async fn chat_side_shared_lists_files_links_and_pictures_newest_first() {
        let (addr, cookie) = start_demo().await;
        let shared = get_json(addr, &chat_path("shared"), &cookie).await;
        let message = |index: usize| format!("{}-{index}", demo::CHAT_ID);
        let files = shared["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["name"], "Standup agenda.pptx");
        assert_eq!(files[0]["kind"], "powerpoint");
        assert_eq!(files[0]["size"], 1_200_000);
        assert_eq!(files[0]["message_id"], message(1));
        assert_eq!(files[0]["author"], "Jonas Ortega");
        assert!(files[0]["at"].as_str().is_some());
        assert_eq!(
            shared["links"],
            json!([{"url": "https://example.com/release-notes", "message_id": message(2),
                    "at": shared["links"][0]["at"], "author": "Priya Nair"}])
        );
        let pictures = shared["pictures"].as_array().unwrap();
        assert_eq!(pictures.len(), 1);
        assert_eq!(pictures[0]["message_id"], message(4));
        assert_eq!(
            (&pictures[0]["width"], &pictures[0]["height"]),
            (&json!(640), &json!(360))
        );
        let src = pictures[0]["src"].as_str().unwrap();
        let (found, head, body) = get(addr, src, &cookie).await;
        assert!(found.starts_with("http/1.1 200"), "{src}: {found}");
        assert!(head.contains("content-type: image/png"), "{head}");
        assert!(body.starts_with(b"\x89PNG"));
        // The message draws the same picture.
        let page = get_json(addr, &chat_path("messages"), &cookie).await;
        assert!(page.to_string().contains(&format!(r#""src":"{src}""#)));
        // Newest first: the picture (4) is newer than the link (2), the link than the file (1).
        let at = |value: &Value| value["at"].as_str().unwrap().to_owned();
        assert!(at(&pictures[0]) > at(&shared["links"][0]));
        assert!(at(&shared["links"][0]) > at(&files[0]));
        let unknown = status(addr, "/api/chats/nope/shared", &cookie).await;
        assert!(unknown.starts_with("http/1.1 404"), "{unknown}");
    }

    /// With a limit the scan goes back page by page until each list is full, and no further.
    #[tokio::test]
    async fn chat_side_shared_with_a_limit_pages_back_to_the_oldest_file() {
        let store = crate::web::testing::demo_store();
        demo::add(&store).unwrap();
        // 450 newer plain messages: the file is three pages back.
        let plain_id = format!("{}-3", demo::CHAT_ID);
        let plain = store
            .messages_by_id(demo::CHAT_ID, std::slice::from_ref(&plain_id))
            .unwrap()
            .remove(&plain_id)
            .unwrap();
        let newer: Vec<MessageRecord> = (0..450)
            .map(|index| MessageRecord {
                message_id: format!("plain-{index}"),
                created_at: chrono::Utc::now() + chrono::Duration::seconds(index),
                ..plain.clone()
            })
            .collect();
        crate::demo::save_messages(&store, &newer).unwrap();
        let (addr, cookie) = crate::web::testing::start(store).await;
        let shared = get_json(addr, &format!("{}?limit=1", chat_path("shared")), &cookie).await;
        assert_eq!(shared["files"].as_array().unwrap().len(), 1);
        assert_eq!(shared["files"][0]["name"], "Standup agenda.pptx");
        assert_eq!(shared["links"].as_array().unwrap().len(), 1);
        assert_eq!(shared["pictures"].as_array().unwrap().len(), 1);
        let files = format!("{}?kind=files&limit=3", chat_path("shared"));
        let files = get_json(addr, &files, &cookie).await;
        assert_eq!(files["files"][0]["name"], "Standup agenda.pptx");
        assert_eq!(
            (&files["links"], &files["pictures"]),
            (&json!([]), &json!([]))
        );
        for bad in ["limit=0", "limit=51", "limit=x", "kind=links"] {
            let path = format!("{}?{bad}", chat_path("shared"));
            let answer = status(addr, &path, &cookie).await;
            assert!(answer.starts_with("http/1.1 400"), "{bad}: {answer}");
        }
    }

    /// What a chat holds and a person's card stay out of caches too, refusals included.
    #[tokio::test]
    async fn chat_side_answers_are_not_stored() {
        let (addr, cookie) = start_demo().await;
        let paths = [
            chat_path("shared"),
            chat_path("pins"),
            "/api/people/demo-priya/profile".to_owned(),
            format!("{}?limit=0", chat_path("shared")),
        ];
        for path in paths {
            let (_, head, _) = get(addr, &path, &cookie).await;
            assert!(head.contains("cache-control: no-store"), "{path}: {head}");
        }
    }

    #[tokio::test]
    async fn chat_side_pins_of_the_demo_and_of_a_live_chat() {
        let (addr, cookie) = start_demo().await;
        let pins = get_json(addr, &chat_path("pins"), &cookie).await;
        let pins = pins["pins"].as_array().unwrap();
        assert_eq!(pins.len(), 2);
        assert_eq!(pins[0]["id"], demo::PINNED[0]);
        assert_eq!(pins[0]["author"], "Jonas Ortega");
        assert_eq!(pins[0]["preview"], "We ship on Friday. Thanks all!");
        assert_eq!(pins[1]["author"], "Priya Nair");
        assert!(pins[1]["at"].as_str().is_some());
        let other = get_json(addr, "/api/chats/19%3Ademo-lunch%40thread.v2/pins", &cookie).await;
        assert_eq!(other, json!({"pins": []}));
        // The fake Teams has no pins to give.
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (found, _, body) = get(addr, &format!("{LIVE}/pins"), &cookie).await;
        assert!(found.starts_with("http/1.1 502"), "{found}");
        assert_eq!(body, br#"{"error":"teams"}"#);
    }

    #[test]
    fn chat_side_pins_are_forgotten_when_they_change() {
        let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let mut page = state.changes.subscribe();
        let keep = |chat: &str| {
            lock(&state.ext::<Pins>().0)
                .chats
                .insert(chat.to_owned(), vec!["m1".to_owned()]);
        };
        keep("c1");
        keep("c2");
        let event = CoreEvent::PinsChanged {
            conversation_id: "c1".to_owned(),
        };
        super::super::Feature::core_event(&Feature, &state, &event);
        let chats: Vec<String> = lock(&state.ext::<Pins>().0).chats.keys().cloned().collect();
        assert_eq!(chats, ["c2"]);
        match page.try_recv() {
            Ok(Change::Event { kind, data }) => {
                assert_eq!(kind, "pins");
                assert_eq!(data, json!({"chat": "c1"}));
            }
            _ => panic!("the page is not told"),
        }
        let connected = RealtimeEvent::Status(StatusEvent {
            kind: StatusKind::Connected,
            detail: String::new(),
        });
        super::super::Feature::realtime(&Feature, &state, &connected);
        assert!(lock(&state.ext::<Pins>().0).chats.is_empty());
    }

    #[tokio::test]
    async fn chat_side_profile_of_a_demo_member() {
        let (addr, cookie) = start_demo().await;
        let card = get_json(addr, "/api/people/demo-priya/profile", &cookie).await;
        assert_eq!(card["name"], "Priya Nair");
        assert_eq!(card["email"], "priya.nair@example.com");
        assert_eq!(card["availability"], "busy");
        assert_eq!(card["manager"]["id"], crate::demo::ME_ID);
        assert_eq!(card["reports"], 0);
        assert!(card["phones"].is_array());
        let me = get_json(addr, "/api/people/demo-me/profile", &cookie).await;
        assert_eq!(me["manager"], Value::Null);
        assert_eq!(me["reports"], 4);
        let unknown = status(addr, "/api/people/demo-nobody/profile", &cookie).await;
        assert!(unknown.starts_with("http/1.1 404"), "{unknown}");
        let long = format!(
            "/api/people/{}/profile",
            "a".repeat(MAX_PERSON_ID_BYTES + 1)
        );
        let (bad, _, body) = get(addr, &long, &cookie).await;
        assert!(bad.starts_with("http/1.1 400"), "{bad}");
        assert_eq!(body, br#"{"error":"id"}"#);
        // The fake Teams has no directory.
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let failed = status(addr, "/api/people/demo-priya/profile", &cookie).await;
        assert!(failed.starts_with("http/1.1 502"), "{failed}");
    }

    #[tokio::test]
    async fn chat_side_recaps_of_the_demo_are_not_stored() {
        let (addr, cookie) = start_demo().await;
        let (found, head, body) = get(addr, &chat_path("recaps"), &cookie).await;
        assert!(found.starts_with("http/1.1 200"), "{found}");
        assert!(head.contains("cache-control: no-store"), "{head}");
        let list: Value = serde_json::from_slice(&body).unwrap();
        let recaps = list["recaps"].as_array().unwrap();
        assert_eq!(recaps.len(), 3);
        assert_eq!(recaps[0]["id"], "demo-recap-0");
        assert!(recaps[0]["started_at"].as_str() > recaps[1]["started_at"].as_str());
        assert_eq!(recaps[0]["duration"], 920);

        let (found, head, body) = get(addr, &chat_path("recaps/demo-recap-0"), &cookie).await;
        assert!(found.starts_with("http/1.1 200"), "{found}");
        assert!(head.contains("cache-control: no-store"), "{head}");
        let recap: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(recap["transcript_problem"], Value::Null);
        assert_eq!(recap["expires_in_days"], 58);
        assert!(
            recap["recording_url"]
                .as_str()
                .unwrap()
                .starts_with("https://")
        );
        let transcript = recap["transcript"].as_array().unwrap();
        assert_eq!(transcript.len(), 7);
        assert_eq!(transcript[1]["speaker"], "Priya Nair");
        assert_eq!(transcript[1]["start"], 21);

        let without = get_json(addr, &chat_path("recaps/demo-recap-1"), &cookie).await;
        assert_eq!(without["transcript"], Value::Null);
        assert_eq!(without["transcript_problem"], "none");
        assert_eq!(without["expires_in_days"], 5);
        let audio = get_json(addr, &chat_path("recaps/demo-recap-2"), &cookie).await;
        assert_eq!(audio["audio_only"], true);

        let (missing, head, _) = get(addr, &chat_path("recaps/nope"), &cookie).await;
        assert!(missing.starts_with("http/1.1 404"), "{missing}");
        assert!(head.contains("cache-control: no-store"), "{head}");
        let other = get_json(
            addr,
            "/api/chats/19%3Ademo-lunch%40thread.v2/recaps",
            &cookie,
        )
        .await;
        assert_eq!(other, json!({"recaps": []}));
        for path in [
            "/api/chats/nope/recaps",
            "/api/chats/nope/recaps/demo-recap-0",
        ] {
            assert!(
                status(addr, path, &cookie)
                    .await
                    .starts_with("http/1.1 404")
            );
        }
        // Signed in without a session for the recap services.
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (refused, head, _) = get(addr, &format!("{LIVE}/recaps"), &cookie).await;
        assert!(refused.starts_with("http/1.1 503"), "{refused}");
        assert!(head.contains("cache-control: no-store"), "{head}");
        // A chat it does not know is refused before any service is asked.
        for rest in ["recaps", "recaps/r1"] {
            let path = format!("/api/chats/19%3Anope%40thread.v2/{rest}");
            assert!(
                status(addr, &path, &cookie)
                    .await
                    .starts_with("http/1.1 404")
            );
        }
    }

    #[tokio::test]
    async fn chat_side_copilot_answers_the_demo_and_says_when_it_is_off() {
        let (addr, cookie) = start_demo().await;
        let path = chat_path("copilot");
        let (found, body) = write(addr, "POST", &path, &cookie, r#"{"prompt":"Sum up"}"#).await;
        assert!(found.starts_with("HTTP/1.1 200"), "{found}");
        assert_eq!(body, json!({"text": demo::COPILOT_ANSWER}).to_string());
        let huge = format!(r#"{{"prompt":"{}"}}"#, "a".repeat(MAX_PROMPT_CHARS + 1));
        for ask in [r#"{"prompt":"  "}"#, "{}", "nope", huge.as_str()] {
            let (found, body) = write(addr, "POST", &path, &cookie, ask).await;
            assert!(found.starts_with("HTTP/1.1 400"), "{found}");
            assert_eq!(body, r#"{"error":"prompt"}"#);
        }
        // The fake Teams has no Copilot, as an account without the licence.
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (found, body) = post(addr, &cookie, "copilot", r#"{"prompt":"Sum up"}"#).await;
        assert!(found.starts_with("HTTP/1.1 403"), "{found}");
        assert_eq!(body, r#"{"error":"copilot off"}"#);
    }

    #[test]
    fn chat_side_a_markdown_answer_becomes_plain_text() {
        let html = teams_core::markdown_to_html("**Summary**: ship on Friday.");
        assert_eq!(plain_text(&html), "Summary: ship on Friday.");
    }
}
