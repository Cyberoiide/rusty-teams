//! The chat list: `GET /api/sidebar` and its sections.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use serde_json::{Value, json};
use store::{ChatRecord, FolderRecord, Store};
use teams_core::ChatSection;

use super::for_engines;
use crate::web::WebState;
use crate::web::api::{failed, json, time};
use crate::web::spans::segment;

const FACES: usize = 2;
const FAVORITES: &str = "Favorites";
const OTHER_CHATS: &str = "Other chats";
const MUTED: &str = "Muted";
const OTHERS_ID: &str = "others";
const MUTED_ID: &str = "muted_chats";
const DELETED: &str = "Message deleted";

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new().route("/api/sidebar", get(sidebar))
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {}
for_engines!(impl Calls {});

/// The engine; `None` before sign-in and in demo mode.
#[allow(dead_code)]
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// `GET /api/sidebar`
async fn sidebar(State(state): State<Arc<WebState>>) -> Response {
    let store = &state.store;
    let (sidebar, folders) = match (store.sidebar(), store.folders()) {
        (Ok(sidebar), Ok(folders)) => (sidebar, folders),
        (Err(problem), _) | (_, Err(problem)) => return failed(problem),
    };
    let me = store.meta("me_user_id").ok().flatten();
    let muted_section = teams_core::stored_section_settings(store).enabled(ChatSection::Muted);
    let sections: Vec<Value> = sections(&sidebar.chats, &folders, muted_section)
        .into_iter()
        .map(|section| {
            let chats: Vec<Value> = section
                .chats
                .iter()
                .map(|chat| chat_row(chat, me.as_deref()))
                .collect();
            json!({"id": section.id, "title": section.title, "chats": chats})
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
            let title = match folder_kind(&folder.kind) {
                FolderKind::Favorites if folder.name.trim().is_empty() => FAVORITES.to_owned(),
                FolderKind::Favorites | FolderKind::UserCreated => folder.name.clone(),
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
        chats: rest,
    });
    let mut muted = (!muted.is_empty()).then(|| Section {
        id: folder_id(FolderKind::Muted, MUTED_ID),
        title: MUTED.to_owned(),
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
pub fn face_ids(store: &Store) -> Result<Vec<String>, store::Error> {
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

/// One chat-list row, with the preview rules of `preview_for` in `sidebar_model.rs`.
fn chat_row(chat: &ChatRecord, me: Option<&str>) -> Value {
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
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::web::testing::{demo_store, get_json, start};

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
