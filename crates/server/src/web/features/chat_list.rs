//! The chat list: `GET /api/sidebar` and its sections, and what the list does with a chat:
//! create, change, leave, members, sections, search, presence, own status, quick views.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

mod chats;
mod quick;
mod search;
mod status;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use chatsvc::{
    ForcedAvailability, HistoryShare, PresenceStatus, PresenceUpdate, RealtimeEvent, StatusNote,
    TrouterEndpoint,
};
use serde_json::{Map, Value, json};
use store::{ChatRecord, FolderRecord, MemberRecord, MessageImportance, Store};
use teams_core::{
    BoxFuture, ChatSection, CoreEvent, FolderChange, Presence, Remote as _, Result, SavedMessage,
};
use tokio::time::Instant;

use super::for_engines;
use crate::web::api::{changed, failed, json, time, write_failed};
use crate::web::spans::segment;
use crate::web::teams::lock;
use crate::web::{Change, WebState};

const FACES: usize = 2;
const FAVORITES: &str = "Favorites";
const OTHER_CHATS: &str = "Other chats";
const MUTED: &str = "Muted";
const OTHERS_ID: &str = "others";
/// The `kind` of each section for the page; folder is one the user made.
const FAVORITES_KIND: &str = "favorites";
const FOLDER_KIND: &str = "folder";
const OTHERS_KIND: &str = "others";
const MUTED_KIND: &str = "muted";
const MUTED_ID: &str = "muted_chats";
const DELETED: &str = "Message deleted";
/// How often `keep_presence` looks at what is due.
const PRESENCE_TICK: Duration = Duration::from_secs(60);
/// `PUSHED_PRESENCE_MAX_AGE` in `crates/app-state/src/data.rs`.
const PRESENCE_READ: Duration = Duration::from_secs(5 * 60);
/// `PRESENCE_RESUBSCRIBE` in `crates/app-state/src/backend.rs`.
const PRESENCE_RENEW: Duration = Duration::from_secs(30 * 60);
const PRESENCE_RETRY_MAX: Duration = Duration::from_secs(60 * 60);

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/sidebar", get(sidebar))
            .route("/api/search", get(search::search))
            .route("/api/people", get(search::people_route))
            .route("/api/chats", post(chats::create))
            .route("/api/chats/older", get(chats::older))
            .route("/api/chats/{id}", patch(chats::change).delete(chats::leave))
            .route(
                "/api/chats/{id}/members",
                get(chats::members).post(chats::add_members),
            )
            .route(
                "/api/chats/{id}/members/{user}",
                axum::routing::delete(chats::remove_member),
            )
            .route("/api/folders", post(chats::create_folder))
            .route(
                "/api/folders/{folder}",
                patch(chats::rename_folder).delete(chats::delete_folder),
            )
            .route(
                "/api/folders/{folder}/chats/{id}",
                put(chats::move_chat).delete(chats::unfile_chat),
            )
            .route("/api/presence", get(status::presence))
            .route("/api/status/own", get(status::own).put(status::set_own))
            .route("/api/saved", get(quick::saved))
            .route("/api/mentions", get(quick::mentions))
    }

    fn demo(&self, state: &Arc<WebState>) -> store::Result<()> {
        crate::demo::add_chat(&state.store, &quick::MEETING)?;
        Ok(())
    }

    fn start(&self, state: &Arc<WebState>) {
        let Some(teams) = teams(state) else {
            return;
        };
        let people = unwatched_people(state);
        tokio::spawn(keep_presence(state.clone(), teams.clone()));
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(problem) = teams.refresh_own_status().await {
                log::debug!("own status not read: {}", crate::loggable(&problem));
            }
            watch(&state, &*teams, people).await;
        });
    }

    fn realtime(&self, state: &Arc<WebState>, event: &RealtimeEvent) {
        let Some(teams) = teams(state) else {
            return;
        };
        match event {
            RealtimeEvent::Presence(updates) => {
                teams.apply_presence(updates);
                if teams.concerns_me(updates) {
                    tokio::spawn(async move {
                        let _ = teams.refresh_own_status().await;
                    });
                }
            }
            RealtimeEvent::Endpoint(endpoint) => {
                let endpoint = endpoint.clone();
                tokio::spawn(async move {
                    if let Err(problem) = teams.presence_endpoint(endpoint).await {
                        log::debug!("presence not subscribed: {}", crate::loggable(&problem));
                    }
                });
            }
            _ => {}
        }
    }

    fn core_event(&self, state: &Arc<WebState>, event: &CoreEvent) {
        match event {
            CoreEvent::PresenceChanged | CoreEvent::PresenceStatusChanged(_) => {
                tell_dots(state, false);
            }
            // A new 1:1 chat that Teams keeps under another thread id: open pages move to it.
            CoreEvent::ChatRekeyed { old_id, new_id, .. } => {
                let data = json!({"from": old_id, "to": new_id});
                changed(
                    state,
                    Change::Event {
                        kind: "rekeyed",
                        data,
                    },
                );
                changed(state, Change::List);
            }
            CoreEvent::SidebarChanged => {
                let Some(teams) = teams(state) else {
                    return;
                };
                let people = unwatched_people(state);
                if !people.is_empty() {
                    let state = state.clone();
                    tokio::spawn(async move { watch(&state, &*teams, people).await });
                }
            }
            _ => {}
        }
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn create_one_on_one<'a>(&'a self, user: &'a str) -> BoxFuture<'a, Result<String>>;
    fn create_group<'a>(
        &'a self,
        users: &'a [String],
        topic: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String>>;
    fn search_people<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<Vec<graph::User>>>;
    fn set_chat_muted<'a>(&'a self, chat: &'a str, muted: bool) -> BoxFuture<'a, Result<()>>;
    fn hide_chat<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>>;
    fn unhide_chat<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>>;
    /// Whether Teams keeps the chat out of the list.
    fn is_hidden<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<bool>>;
    fn rename_chat<'a>(&'a self, chat: &'a str, topic: &'a str) -> BoxFuture<'a, Result<()>>;
    fn leave_chat<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>>;
    fn add_chat_members<'a>(
        &'a self,
        chat: &'a str,
        people: &'a [MemberRecord],
        share: HistoryShare,
    ) -> BoxFuture<'a, Result<()>>;
    fn remove_chat_member<'a>(&'a self, chat: &'a str, user: &'a str) -> BoxFuture<'a, Result<()>>;
    fn change_folders(&self, change: FolderChange) -> BoxFuture<'_, Result<()>>;
    fn move_to_folder<'a>(&'a self, chat: &'a str, folder: &'a str) -> BoxFuture<'a, Result<()>>;
    fn remove_from_folder<'a>(
        &'a self,
        chat: &'a str,
        folder: &'a str,
    ) -> BoxFuture<'a, Result<()>>;
    fn refresh_own_status(&self) -> BoxFuture<'_, Result<PresenceStatus>>;
    fn set_own_availability(&self, forced: Option<ForcedAvailability>)
    -> BoxFuture<'_, Result<()>>;
    fn set_own_status_note(&self, note: Option<StatusNote>) -> BoxFuture<'_, Result<()>>;
    fn presence(&self, user: &str) -> Option<Presence>;
    fn refresh_presence<'a>(&'a self, users: &'a [String]) -> BoxFuture<'a, Result<()>>;
    fn watch_presence<'a>(&'a self, users: &'a [String]) -> BoxFuture<'a, Result<()>>;
    fn apply_presence(&self, updates: &[PresenceUpdate]);
    fn concerns_me(&self, updates: &[PresenceUpdate]) -> bool;
    fn presence_endpoint(&self, endpoint: TrouterEndpoint) -> BoxFuture<'_, Result<()>>;
    fn resubscribe_presence(&self) -> BoxFuture<'_, Result<()>>;
    fn list_saved(&self) -> BoxFuture<'_, Result<Vec<SavedMessage>>>;
    fn load_older_chats(&self) -> BoxFuture<'_, Result<usize>>;
    fn has_older_chats(&self) -> bool;
}

for_engines!(impl Calls {
    fn create_one_on_one<'a>(&'a self, user: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.create_one_on_one(user))
    }
    fn create_group<'a>(
        &'a self,
        users: &'a [String],
        topic: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.create_group(users, topic))
    }
    fn search_people<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<Vec<graph::User>>> {
        Box::pin(self.search_people(query))
    }
    fn set_chat_muted<'a>(&'a self, chat: &'a str, muted: bool) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.set_chat_muted(chat, muted))
    }
    fn hide_chat<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.hide_chat(chat))
    }
    fn unhide_chat<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.unhide_chat(chat))
    }
    fn is_hidden<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            let states = self.remote().chat_states().await?;
            Ok(states.iter().any(|state| {
                state.id == chat
                    && (state.hidden == Some(true)
                        || state.hidden_at_ms.is_some()
                        || state.history_cleared_ms.is_some())
            }))
        })
    }
    fn rename_chat<'a>(&'a self, chat: &'a str, topic: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.rename_chat(chat, topic))
    }
    fn leave_chat<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.leave_chat(chat))
    }
    fn add_chat_members<'a>(
        &'a self,
        chat: &'a str,
        people: &'a [MemberRecord],
        share: HistoryShare,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.add_chat_members(chat, people, share))
    }
    fn remove_chat_member<'a>(
        &'a self,
        chat: &'a str,
        user: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.remove_chat_member(chat, user))
    }
    fn change_folders(&self, change: FolderChange) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.change_folders(change))
    }
    fn move_to_folder<'a>(&'a self, chat: &'a str, folder: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.move_to_folder(chat, folder, None))
    }
    fn remove_from_folder<'a>(
        &'a self,
        chat: &'a str,
        folder: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.remove_from_folder(chat, folder))
    }
    fn refresh_own_status(&self) -> BoxFuture<'_, Result<PresenceStatus>> {
        Box::pin(self.refresh_own_status())
    }
    fn set_own_availability(
        &self,
        forced: Option<ForcedAvailability>,
    ) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.set_own_availability(forced))
    }
    fn set_own_status_note(&self, note: Option<StatusNote>) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.set_own_status_note(note))
    }
    fn presence(&self, user: &str) -> Option<Presence> {
        self.presence(user)
    }
    fn refresh_presence<'a>(&'a self, users: &'a [String]) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.refresh_presence(users))
    }
    fn watch_presence<'a>(&'a self, users: &'a [String]) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.watch_presence(users))
    }
    fn apply_presence(&self, updates: &[PresenceUpdate]) {
        self.apply_presence(updates)
    }
    fn concerns_me(&self, updates: &[PresenceUpdate]) -> bool {
        self.concerns_me(updates)
    }
    fn presence_endpoint(&self, endpoint: TrouterEndpoint) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.presence_endpoint(endpoint))
    }
    fn resubscribe_presence(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.resubscribe_presence())
    }
    fn list_saved(&self) -> BoxFuture<'_, Result<Vec<SavedMessage>>> {
        Box::pin(self.list_saved())
    }
    fn load_older_chats(&self) -> BoxFuture<'_, Result<usize>> {
        Box::pin(self.load_older_chats())
    }
    fn has_older_chats(&self) -> bool {
        self.has_older_chats()
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// The answer to a write that changes the list: 204, and open pages fetch the list again.
fn listed(state: &WebState, what: &str, result: Result<()>) -> Response {
    match result {
        Ok(()) => {
            changed(state, Change::List);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(problem) => write_failed(what, &problem),
    }
}

/// The people whose presence is watched, so a list change asks Teams only for new ones.
#[derive(Default)]
struct Watched(Mutex<HashSet<String>>);

fn unwatched_people(state: &WebState) -> Vec<String> {
    let watched = state.ext::<Watched>();
    let mut watched = lock(&watched.0);
    people(&state.store)
        .into_iter()
        .filter(|user| watched.insert(user.clone()))
        .collect()
}

async fn watch(state: &WebState, teams: &dyn Calls, users: Vec<String>) {
    if users.is_empty() {
        return;
    }
    if let Err(problem) = teams.watch_presence(&users).await {
        log::debug!("presence not watched: {}", crate::loggable(&problem));
        // The engine forgot them too: the next list change tries again.
        let watched = state.ext::<Watched>();
        let mut watched = lock(&watched.0);
        for user in &users {
            watched.remove(user);
        }
    }
    if let Err(problem) = teams.refresh_presence(&users).await {
        log::debug!("presence not read: {}", crate::loggable(&problem));
    }
}

/// When a call of `keep_presence` is made next.
struct Due {
    every: Duration,
    at: Instant,
    refused: u32,
}

impl Due {
    fn new(every: Duration) -> Self {
        Due {
            every,
            at: Instant::now() + every,
            refused: 0,
        }
    }

    fn now(&self) -> bool {
        Instant::now() >= self.at
    }

    /// The next one after its interval; while Teams refuses, after 10, 20, 40, then 60 minutes.
    fn done(&mut self, what: &str, result: Result<()>) {
        let wait = match result {
            Ok(()) => {
                self.refused = 0;
                self.every
            }
            Err(problem) => {
                log::debug!("presence not {what}: {}", crate::loggable(&problem));
                self.refused = (self.refused + 1).min(4);
                (PRESENCE_READ * 2_u32.pow(self.refused)).min(PRESENCE_RETRY_MAX)
            }
        };
        self.at = Instant::now() + wait;
    }
}

/// Teams forgets a presence subscription that is not renewed, and pushes get lost: renews it, and
/// while a page is open reads everyone's presence again and tells the page all of it.
async fn keep_presence(state: Arc<WebState>, teams: Arc<dyn Calls>) {
    let mut renew = Due::new(PRESENCE_RENEW);
    let mut read = Due::new(PRESENCE_READ);
    let mut tell = Due::new(PRESENCE_READ);
    loop {
        tokio::time::sleep(PRESENCE_TICK).await;
        if renew.now() {
            renew.done("renewed", teams.resubscribe_presence().await);
        }
        // Each open page listens to the changes.
        if state.changes.receiver_count() == 0 {
            continue;
        }
        if read.now() {
            let result = teams.refresh_presence(&people(&state.store)).await;
            read.done("read again", result);
        }
        // Whatever the read said: a page may have missed a change.
        if tell.now() {
            tell_dots(&state, true);
            tell.done("told", Ok(()));
        }
    }
}

/// The dots the open pages were told.
#[derive(Default)]
struct Told(Mutex<Map<String, Value>>);

/// Sends the open pages the dots that changed since the last time, or all of them.
fn tell_dots(state: &WebState, all: bool) {
    let Some(teams) = teams(state) else {
        return;
    };
    let told = state.ext::<Told>();
    // Before the dots are read, or an older reading could be told last.
    let mut told = lock(&told.0);
    let mut dots = status::dots(state, &*teams);
    if !all {
        dots.retain(|user, dot| told.get(user) != Some(dot));
    }
    if dots.is_empty() {
        return;
    }
    told.extend(dots.clone());
    changed(
        state,
        Change::Event {
            kind: "presence",
            data: Value::Object(dots),
        },
    );
}

/// Whose presence the page shows: my own, and the other person of every stored one-on-one chat.
fn people(store: &Store) -> Vec<String> {
    let me = store.meta("me_user_id").ok().flatten();
    let Ok(sidebar) = store.sidebar() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    sidebar
        .chats
        .iter()
        .filter_map(|chat| partner(chat, me.as_deref()))
        .chain(me.clone())
        .filter(|user| seen.insert(user.clone()))
        .collect()
}

/// The one-on-one chat with `user`, as `existing_one_on_one` in `crates/app-state/src/data.rs`.
fn one_on_one_with(store: &Store, user: &str) -> store::Result<Option<String>> {
    let me = store.meta("me_user_id")?;
    let chats = store.sidebar()?.chats;
    let found = chats
        .into_iter()
        .find(|chat| partner(chat, me.as_deref()).as_deref() == Some(user));
    Ok(found.map(|chat| chat.id))
}

fn partner(chat: &ChatRecord, me: Option<&str>) -> Option<String> {
    if !chat.kind.eq_ignore_ascii_case("oneOnOne") {
        return None;
    }
    others(chat, me).find_map(|member| member.user_id.clone())
}

/// `GET /api/sidebar`
async fn sidebar(State(state): State<Arc<WebState>>) -> Response {
    let store = &state.store;
    let (sidebar, folders) = match (store.sidebar(), store.folders()) {
        (Ok(sidebar), Ok(folders)) => (sidebar, folders),
        (Err(problem), _) | (_, Err(problem)) => return failed(problem),
    };
    let me = store.meta("me_user_id").ok().flatten();
    let muted_section = teams_core::stored_section_settings(store)
        .unwrap_or_default()
        .enabled(ChatSection::Muted);
    let more = teams(&state).is_some_and(|teams| teams.has_older_chats());
    let sections: Vec<Value> = sections(&sidebar.chats, &folders, muted_section)
        .into_iter()
        .map(|section| {
            let chats: Vec<Value> = section
                .chats
                .iter()
                .map(|chat| chat_row(store, chat, me.as_deref()))
                .collect();
            json!({
                "id": section.id,
                "title": section.title,
                "kind": section.kind,
                "more": more && section.kind == OTHERS_KIND,
                "chats": chats,
            })
        })
        .collect();
    json(json!({ "sections": sections }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderKind {
    Favorites,
    UserCreated,
    Recent,
    Meeting,
    Muted,
}

/// As `folder_kind` in `crates/app-state/src/data.rs`.
fn folder_kind(kind: &str) -> FolderKind {
    let lowered = kind.to_ascii_lowercase();
    if lowered.contains("favorite") {
        FolderKind::Favorites
    } else if lowered.contains("recent") {
        FolderKind::Recent
    } else if lowered.contains("meeting") {
        FolderKind::Meeting
    } else if lowered.contains("muted") {
        FolderKind::Muted
    } else {
        FolderKind::UserCreated
    }
}

struct Section<'a> {
    id: String,
    title: String,
    kind: &'static str,
    chats: Vec<&'a ChatRecord>,
}

/// The Chat list sections in the desktop order: a port of `build_sections` in
/// `crates/app-state/src/sidebar_model.rs` for chats only (no channels in folders, no paging).
/// Folders come in the server order; Other chats sits where the Recent folder is, else after
/// them; the Muted section only when the user turned it on.
fn sections<'a>(
    chats: &'a [ChatRecord],
    folders: &[FolderRecord],
    muted_section: bool,
) -> Vec<Section<'a>> {
    // Before the first folder read, the app shows an empty Favorites folder.
    let fallback = [FolderRecord {
        id: "favorites".to_owned(),
        name: String::new(),
        kind: "Favorites".to_owned(),
        expanded: true,
        conversation_ids: Vec::new(),
    }];
    let folders = if folders.is_empty() {
        &fallback[..]
    } else {
        folders
    };
    let by_id: HashMap<&str, &ChatRecord> =
        chats.iter().map(|chat| (chat.id.as_str(), chat)).collect();
    let mut placed: HashSet<&str> = HashSet::new();
    let mut built: Vec<Option<Section>> = folders
        .iter()
        .map(|folder| {
            let (title, kind) = match folder_kind(&folder.kind) {
                FolderKind::Favorites if folder.name.trim().is_empty() => {
                    (FAVORITES.to_owned(), FAVORITES_KIND)
                }
                FolderKind::Favorites => (folder.name.clone(), FAVORITES_KIND),
                FolderKind::UserCreated => (folder.name.clone(), FOLDER_KIND),
                FolderKind::Recent | FolderKind::Meeting | FolderKind::Muted => return None,
            };
            let chats = folder
                .conversation_ids
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).copied())
                .filter(|chat| placed.insert(chat.id.as_str()))
                .collect();
            Some(Section {
                id: folder.id.clone(),
                title,
                kind,
                chats,
            })
        })
        .collect();
    let (muted, rest): (Vec<&ChatRecord>, Vec<&ChatRecord>) = chats
        .iter()
        .filter(|chat| !placed.contains(chat.id.as_str()))
        .partition(|chat| chat.muted && muted_section);
    let folder_id = |kind: FolderKind, fallback: &str| {
        folders
            .iter()
            .find(|folder| folder_kind(&folder.kind) == kind)
            .map_or_else(|| fallback.to_owned(), |folder| folder.id.clone())
    };
    let mut others = Some(Section {
        id: folder_id(FolderKind::Recent, OTHERS_ID),
        title: OTHER_CHATS.to_owned(),
        kind: OTHERS_KIND,
        chats: rest,
    });
    let mut muted = (!muted.is_empty()).then(|| Section {
        id: folder_id(FolderKind::Muted, MUTED_ID),
        title: MUTED.to_owned(),
        kind: MUTED_KIND,
        chats: muted,
    });
    let mut sections = Vec::new();
    for (folder, section) in folders.iter().zip(&mut built) {
        match folder_kind(&folder.kind) {
            FolderKind::Favorites | FolderKind::UserCreated => sections.extend(section.take()),
            FolderKind::Recent => sections.extend(others.take()),
            FolderKind::Meeting => {}
            FolderKind::Muted => sections.extend(muted.take()),
        }
    }
    sections.extend(others);
    sections.extend(muted);
    sections
}

/// The people a chat shows: everyone but me, all of them in the notes chat.
fn others<'a>(
    chat: &'a ChatRecord,
    me: Option<&'a str>,
) -> impl Iterator<Item = &'a store::MemberRecord> {
    let notes = teams_core::is_notes_chat(&chat.id);
    chat.members.iter().filter(move |member| {
        notes
            || match (member.user_id.as_deref(), me) {
                (Some(user_id), Some(me)) => user_id != me,
                _ => true,
            }
    })
}

/// The avatar key of a group's own picture.
fn picture_key(chat: &ChatRecord) -> Option<String> {
    let url = chat.picture_url.as_deref()?;
    (chat.kind == "group").then(|| teams_core::chat_picture_key(url))
}

/// The avatar keys of the faces and group pictures in the chat list, and my own.
pub fn face_ids(store: &Store) -> store::Result<Vec<String>> {
    let me = store.meta("me_user_id")?;
    let mut ids = Vec::new();
    for chat in store.sidebar()?.chats {
        match picture_key(&chat) {
            Some(key) => ids.push(key),
            None => ids.extend(
                others(&chat, me.as_deref())
                    .take(FACES)
                    .filter_map(|member| member.user_id.clone()),
            ),
        }
    }
    ids.extend(me);
    Ok(ids)
}

/// Cached messages from others after the last read, at least 1 when unread, and the importance
/// of the last one: `SyncEngine::unread_count` and `unread_importance` over the store alone.
fn unread(store: &Store, chat: &ChatRecord, me: Option<&str>) -> (usize, &'static str) {
    if !chat.unread {
        return (0, "normal");
    }
    let me = me.unwrap_or_default();
    let count = store
        .count_messages_after(&chat.id, chat.last_read_at, me)
        .unwrap_or(0)
        .max(1);
    let importance = store
        .unread_last_message_importance(&chat.id, chat.last_read_at, me)
        .unwrap_or_default();
    let importance = match importance {
        MessageImportance::Normal => "normal",
        MessageImportance::High => "high",
        MessageImportance::Urgent => "urgent",
    };
    (count, importance)
}

/// One chat-list row, with the preview rules of `preview_for` in `sidebar_model.rs`.
fn chat_row(store: &Store, chat: &ChatRecord, me: Option<&str>) -> Value {
    let sender_id = chat
        .last_message_sender_id
        .as_deref()
        .filter(|sender_id| !sender_id.is_empty());
    let text = chat
        .last_message_preview
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let own = sender_id.is_some() && sender_id == me;
    let one_on_one = chat.kind.eq_ignore_ascii_case("oneOnOne");
    let (preview, preview_sender, own_preview) = match text {
        _ if chat.last_message_deleted => (Some(DELETED), None, false),
        None => (None, None, false),
        Some(text) if sender_id.is_none() && teams_core::is_event_preview(text) => {
            (Some(text), None, false)
        }
        Some(text) => {
            let sender = chat
                .last_message_sender_name
                .as_deref()
                .and_then(|name| name.split_whitespace().next())
                .filter(|_| !own && !one_on_one);
            (Some(text), sender, own)
        }
    };
    let members: Vec<Value> = others(chat, me)
        .take(FACES)
        .map(|member| json!({"id": member.user_id, "name": member.display_name}))
        .collect();
    let picture = picture_key(chat).map(|key| format!("/api/avatars/{}", segment(&key)));
    let (unread_count, importance) = unread(store, chat, me);
    json!({
        "id": chat.id,
        "title": chat.display_title(),
        "kind": chat.kind,
        "at": chat.preview_at.or(chat.last_message_at).map(time),
        "preview": preview,
        "preview_sender": preview_sender,
        "own_preview": own_preview,
        "unread": chat.unread,
        "muted": chat.muted,
        "members": members,
        "picture": picture,
        "unread_count": unread_count,
        "importance": importance,
        "partner": partner(chat, me),
        "member_count": chat.members.len(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::web::testing::{demo_store, get_json, start};

    #[test]
    fn a_rekeyed_chat_is_told_to_the_page() {
        use crate::web::features::Feature as _;
        let state = crate::web::testing::state_on(Arc::new(demo_store()));
        let mut changes = state.changes.subscribe();
        let event = CoreEvent::ChatRekeyed {
            old_id: "19:a_b@unq.gbl.spaces".to_owned(),
            new_id: "19:real@thread.v2".to_owned(),
            kept_target_draft: false,
        };
        super::Feature.core_event(&state, &event);
        let Ok(Change::Event { kind, data }) = changes.try_recv() else {
            panic!("no event");
        };
        assert_eq!(kind, "rekeyed");
        assert_eq!(
            data,
            json!({"from": "19:a_b@unq.gbl.spaces", "to": "19:real@thread.v2"})
        );
        assert!(matches!(changes.try_recv(), Ok(Change::List)));
    }

    #[tokio::test]
    async fn sidebar_lists_demo_sections_in_order() {
        let (addr, cookie) = start(demo_store()).await;
        let sidebar = get_json(addr, "/api/sidebar", &cookie).await;
        let sections = sidebar["sections"].as_array().unwrap();
        let heads: Vec<(&str, &str)> = sections
            .iter()
            .map(|section| {
                (
                    section["title"].as_str().unwrap(),
                    section["chats"][0]["title"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            heads,
            [
                ("Favorites", "Mara Lindqvist"),
                ("Atlas", "Atlas core team"),
                ("Other chats", "Lunch crew"),
            ]
        );
        let lunch = &sections[2]["chats"][0];
        assert_eq!(lunch["preview"], "Twelve thirty works for me.");
        assert_eq!(lunch["preview_sender"], "Priya");
        assert_eq!(lunch["own_preview"], false);
        assert_eq!(
            lunch["members"],
            json!([{"id": "demo-lea", "name": "Lea Schneider"}, {"id": "demo-priya", "name": "Priya Nair"}])
        );
        let lea = sections[2]["chats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|chat| chat["title"] == "Lea Schneider")
            .unwrap();
        assert_eq!(lea["own_preview"], true);
        assert_eq!(lea["preview_sender"], Value::Null);
    }

    #[tokio::test]
    async fn rows_carry_unread_counts_importance_and_partners() {
        let store = demo_store();
        let priya = "19:demo-priya@unq.gbl.spaces";
        let mut urgent = store
            .messages(priya, None, 5)
            .unwrap()
            .into_iter()
            .max_by_key(|message| message.created_at)
            .unwrap();
        urgent.importance = MessageImportance::Urgent;
        store.upsert_messages(&[urgent]).unwrap();
        let (addr, cookie) = start(store).await;
        let sidebar = get_json(addr, "/api/sidebar", &cookie).await;
        let sections = sidebar["sections"].as_array().unwrap();
        let kinds: Vec<&str> = sections
            .iter()
            .map(|section| section["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["favorites", "folder", "others"]);
        assert!(sections.iter().all(|section| section["more"] == false));
        let rows: Vec<&Value> = sections
            .iter()
            .flat_map(|section| section["chats"].as_array().unwrap())
            .collect();
        let row = |title: &str| *rows.iter().find(|row| row["title"] == title).unwrap();
        let atlas = row("Atlas core team");
        assert_eq!(
            (
                &atlas["unread_count"],
                &atlas["importance"],
                &atlas["partner"]
            ),
            (&json!(3), &json!("normal"), &Value::Null)
        );
        assert_eq!(atlas["member_count"], 4);
        let priya = row("Priya Nair");
        assert_eq!(priya["unread_count"], 2);
        assert_eq!(priya["importance"], "urgent");
        assert_eq!(priya["partner"], "demo-priya");
        let lunch = row("Lunch crew");
        assert_eq!(
            (&lunch["unread_count"], &lunch["importance"]),
            (&json!(0), &json!("normal"))
        );
    }

    #[test]
    fn presence_is_mine_and_the_other_person_s_of_one_on_one_chats() {
        let found = people(&demo_store());
        for partner in [
            "demo-jonas",
            "demo-lea",
            "demo-mara",
            "demo-priya",
            "demo-me",
        ] {
            assert_eq!(
                found.iter().filter(|id| *id == partner).count(),
                1,
                "{partner}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn refused_presence_calls_wait_longer_each_time() {
        let mut due = Due::new(PRESENCE_RENEW);
        let minutes = |due: &Due| (due.at - Instant::now()).as_secs() / 60;
        assert_eq!(minutes(&due), 30);
        for wait in [10, 20, 40, 60, 60] {
            due.done("renewed", Err(teams_core::Error::Unsupported("test")));
            assert_eq!(minutes(&due), wait);
        }
        due.done("renewed", Ok(()));
        assert_eq!(minutes(&due), 30);
        due.done("renewed", Err(teams_core::Error::Unsupported("test")));
        assert_eq!(minutes(&due), 10);
    }

    fn chat(id: &str, muted: bool) -> ChatRecord {
        ChatRecord {
            id: id.to_owned(),
            kind: "group".to_owned(),
            muted,
            ..ChatRecord::default()
        }
    }

    fn folder(id: &str, kind: &str, ids: &[&str]) -> FolderRecord {
        FolderRecord {
            id: id.to_owned(),
            name: id.to_owned(),
            kind: kind.to_owned(),
            expanded: true,
            conversation_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    fn layout(sections: &[Section]) -> Vec<(String, Vec<String>)> {
        sections
            .iter()
            .map(|section| {
                (
                    section.id.clone(),
                    section.chats.iter().map(|chat| chat.id.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn sections_follow_the_desktop_order() {
        let chats = [
            chat("a", false),
            chat("quiet", true),
            chat("b", false),
            chat("c", false),
        ];
        let owned = |list: &[(&str, &[&str])]| -> Vec<(String, Vec<String>)> {
            list.iter()
                .map(|(id, chats)| {
                    (
                        (*id).to_owned(),
                        chats.iter().map(|chat| (*chat).to_owned()).collect(),
                    )
                })
                .collect()
        };
        // No folders yet: the empty Favorites folder, then everything in Other chats.
        let fresh = sections(&chats, &[], false);
        assert_eq!(
            layout(&fresh),
            owned(&[("favorites", &[]), ("others", &["a", "quiet", "b", "c"])])
        );
        assert_eq!(fresh[0].title, "Favorites");
        let folders = [
            folder("muted-id", "MutedChats", &[]),
            folder("fav", "Favorites", &["c", "gone"]),
            folder("recent-id", "RecentChats", &[]),
            folder("work", "UserCreated", &["b", "c"]),
            folder("meeting-id", "MeetingChats", &[]),
        ];
        // A chat sits in the first folder that lists it; muted stays in Other chats by default.
        assert_eq!(
            layout(&sections(&chats, &folders, false)),
            owned(&[
                ("fav", &["c"]),
                ("recent-id", &["a", "quiet"]),
                ("work", &["b"]),
            ])
        );
        assert_eq!(
            layout(&sections(&chats, &folders, true)),
            owned(&[
                ("muted-id", &["quiet"]),
                ("fav", &["c"]),
                ("recent-id", &["a"]),
                ("work", &["b"]),
            ])
        );
        let titles: Vec<String> = sections(&chats, &folders, true)
            .into_iter()
            .map(|section| section.title)
            .collect();
        assert_eq!(titles, ["Muted", "fav", "Other chats", "work"]);
        let kinds: Vec<&str> = sections(&chats, &folders, true)
            .into_iter()
            .map(|section| section.kind)
            .collect();
        assert_eq!(kinds, ["muted", "favorites", "others", "folder"]);
    }

    #[test]
    fn listed_faces_are_the_ones_the_list_draws() {
        let store = demo_store();
        store
            .upsert_chats(&[ChatRecord {
                picture_url: Some("https://demo.invalid/p".to_owned()),
                picture_known: true,
                ..chat("19:pictured@thread.v2", false)
            }])
            .unwrap();
        let ids = face_ids(&store).unwrap();
        assert!(ids.contains(&"demo-me".to_owned()));
        assert!(ids.contains(&"demo-mara".to_owned()));
        assert!(ids.contains(&teams_core::chat_picture_key("https://demo.invalid/p")));
    }
}
