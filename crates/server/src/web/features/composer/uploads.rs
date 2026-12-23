//! Files and pictures of the next send: `POST /api/chats/{id}/uploads` and its `DELETE`.
//!
//! A file goes to OneDrive at once and is shared at the send. A picture stays in this server's
//! memory and goes out with the message as a hosted image. Both are kept here under an upload id
//! for a day at most.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use teams_core::{HostedImage, UploadedFile};

use super::{Calls, teams};
use crate::web::WebState;
use crate::web::api::{error, not_found, refused, sent_answer};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, lock, send_once};

/// The largest file or picture, decoded.
pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
/// Base64 of the largest upload, and its JSON around it.
pub const BODY_LIMIT: usize = MAX_UPLOAD_BYTES * 4 / 3 + 64 * 1024;
/// Pictures held in memory, all chats together.
const MAX_PICTURE_BYTES_HELD: usize = 200 * 1024 * 1024;
const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_NAME_CHARS: usize = 255;
/// Files and pictures of one message.
pub const MAX_UPLOADS: usize = 10;
const TOO_BIG: &str = "too big";
/// The pictures of all chats waiting for a send fill the memory kept for them.
const FULL: &str = "uploads full";

/// What the page uploaded, by upload id.
#[derive(Default)]
pub struct Uploads(Mutex<HashMap<String, Upload>>);

struct Upload {
    chat: String,
    created: Instant,
    held: Held,
}

enum Held {
    Picture(HostedImage),
    File(UploadedFile),
    /// Taken by a send. Kept so that a repeat of that send still finds it and gets the answer of
    /// the first.
    Sent,
}

/// The uploads of one send.
pub struct Taken {
    pub pictures: Vec<HostedImage>,
    pub files: Vec<UploadedFile>,
}

/// The uploads of every chat, without those older than a day: their files leave OneDrive.
fn fresh(state: &WebState) -> Arc<Uploads> {
    let uploads = state.ext::<Uploads>();
    let expired: Vec<Upload> = {
        let mut held = lock(&uploads.0);
        let old: Vec<String> = held
            .iter()
            .filter(|(_, upload)| upload.created.elapsed() >= KEPT_FOR)
            .map(|(id, _)| id.clone())
            .collect();
        old.iter().filter_map(|id| held.remove(id)).collect()
    };
    for upload in expired {
        discard_later(state, upload.held);
    }
    uploads
}

/// A file taken out of the map leaves OneDrive in its own task: a page that goes away does not
/// leave it behind.
fn discard_later(state: &WebState, held: Held) {
    let (Held::File(file), Some(teams)) = (held, teams(state)) else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        if let Err(problem) = teams.discard(&file).await {
            log::warn!("web upload not removed: {}", crate::loggable(&problem));
        }
    });
}

/// Every id is a different upload of `chat`, still there or taken by a send.
pub fn belong(state: &WebState, chat: &str, ids: &[String]) -> bool {
    if ids.len() > MAX_UPLOADS {
        return false;
    }
    let uploads = fresh(state);
    let held = lock(&uploads.0);
    ids.iter().enumerate().all(|(index, id)| {
        !ids[..index].contains(id) && held.get(id).is_some_and(|upload| upload.chat == chat)
    })
}

/// Takes the uploads for a send: all of them, or none when one is gone or sent already.
pub fn take(state: &WebState, chat: &str, ids: &[String]) -> Option<Taken> {
    let uploads = fresh(state);
    let mut held = lock(&uploads.0);
    let ready = ids.iter().all(|id| {
        held.get(id)
            .is_some_and(|upload| upload.chat == chat && !matches!(upload.held, Held::Sent))
    });
    if !ready {
        return None;
    }
    let mut taken = Taken {
        pictures: Vec::new(),
        files: Vec::new(),
    };
    for id in ids {
        let upload = held.get_mut(id)?;
        match std::mem::replace(&mut upload.held, Held::Sent) {
            Held::Picture(picture) => taken.pictures.push(picture),
            Held::File(file) => taken.files.push(file),
            Held::Sent => {}
        }
    }
    Some(taken)
}

/// After a send that did not go out: its files leave OneDrive and its pictures this server.
pub async fn forget(state: &WebState, teams: &dyn Calls, ids: &[String], taken: Taken) {
    {
        let uploads = state.ext::<Uploads>();
        let mut held = lock(&uploads.0);
        for id in ids {
            held.remove(id);
        }
    }
    for file in &taken.files {
        if let Err(problem) = teams.discard(file).await {
            log::warn!("web upload not removed: {}", crate::loggable(&problem));
        }
    }
}

/// Bytes of the pictures held, and `adding` more, stay within `cap`.
fn fits(held: usize, adding: usize, cap: usize) -> bool {
    held.checked_add(adding).is_some_and(|total| total <= cap)
}

fn picture_bytes(held: &HashMap<String, Upload>) -> usize {
    held.values()
        .map(|upload| match &upload.held {
            Held::Picture(picture) => picture.bytes.len(),
            Held::File(_) | Held::Sent => 0,
        })
        .sum()
}

/// What the bytes are, when they are a picture a message can show.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// A file name OneDrive and the message can carry: no path, no control characters.
fn good_name(name: &str) -> bool {
    let length = name.chars().count();
    (1..=MAX_NAME_CHARS).contains(&length)
        && !name.trim().is_empty()
        && !name.trim_matches('.').is_empty()
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
}

fn new_upload_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

#[derive(Deserialize)]
struct NewUpload {
    id: Option<String>,
    name: String,
    kind: String,
    data: String,
}

/// `POST /api/chats/{id}/uploads` `{ "id", "name", "kind": "file" | "picture", "data" }` → 201
/// `{"id": upload id}`. A file is in OneDrive after it, unshared; a picture only here.
pub async fn upload(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return error(StatusCode::PAYLOAD_TOO_LARGE, TOO_BIG);
        }
        Err(_) => return error(StatusCode::BAD_REQUEST, "uploads"),
    };
    let Ok(upload) = serde_json::from_slice::<NewUpload>(&body) else {
        return error(StatusCode::BAD_REQUEST, "uploads");
    };
    drop(body);
    if upload
        .id
        .as_ref()
        .is_some_and(|id| id.len() > MAX_SEND_ID_BYTES)
    {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    if !good_name(&upload.name) {
        return error(StatusCode::BAD_REQUEST, "name");
    }
    let Ok(bytes) = STANDARD.decode(upload.data.as_bytes()) else {
        return error(StatusCode::BAD_REQUEST, "uploads");
    };
    if bytes.len() > MAX_UPLOAD_BYTES {
        return error(StatusCode::PAYLOAD_TOO_LARGE, TOO_BIG);
    }
    if bytes.is_empty() {
        return error(StatusCode::BAD_REQUEST, "uploads");
    }
    let (state2, chat) = (state.clone(), chat_id.clone());
    let keep = move |held: Held| {
        let id = new_upload_id();
        let upload = Upload {
            chat,
            created: Instant::now(),
            held,
        };
        lock(&fresh(&state2).0).insert(id.clone(), upload);
        Sent::Yes { id }
    };
    let sent = match upload.kind.as_str() {
        "picture" => {
            let Some(content_type) = sniff(&bytes) else {
                return error(StatusCode::BAD_REQUEST, "picture");
            };
            let held = picture_bytes(&lock(&fresh(&state).0));
            if !fits(held, bytes.len(), MAX_PICTURE_BYTES_HELD) {
                return error(StatusCode::PAYLOAD_TOO_LARGE, FULL);
            }
            let picture = HostedImage {
                content_type: content_type.to_owned(),
                bytes: Arc::new(bytes),
            };
            let work = async move { keep(Held::Picture(picture)) };
            send_once(&state, "", upload.id, work).await
        }
        "file" => {
            let Some(teams) = teams(&state) else {
                return refused(Failure::NotSignedIn);
            };
            let name = upload.name;
            let work = async move {
                match teams.upload(&chat_id, &name, &bytes).await {
                    Ok(file) => keep(Held::File(file)),
                    Err(problem) => Sent::from(Err(problem)),
                }
            };
            send_once(&state, "", upload.id, work).await
        }
        _ => return error(StatusCode::BAD_REQUEST, "uploads"),
    };
    sent_answer(sent)
}

/// `DELETE /api/chats/{id}/uploads/{uid}` → 204: the chip was removed before the send. A file
/// leaves OneDrive.
pub async fn remove(
    State(state): State<Arc<WebState>>,
    Path((chat_id, upload_id)): Path<(String, String)>,
) -> Response {
    let removed = {
        let uploads = fresh(&state);
        let mut held = lock(&uploads.0);
        match held.get(&upload_id) {
            Some(upload) if upload.chat == chat_id => held.remove(&upload_id),
            _ => None,
        }
    };
    let Some(upload) = removed else {
        return not_found();
    };
    discard_later(&state, upload.held);
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::Fake;
    use crate::web::testing::{LIVE, post, start_demo, start_live, write};

    pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";
    const DEMO: &str = "/api/chats/demo-1/uploads";

    pub fn body(kind: &str, name: &str, bytes: &[u8]) -> String {
        crate::web::testing::with_id(&format!(
            r#"{{"kind":"{kind}","name":"{name}","data":"{}"}}"#,
            STANDARD.encode(bytes)
        ))
    }

    fn upload_id(answer: &str) -> String {
        let value: serde_json::Value = serde_json::from_str(answer).unwrap();
        value["id"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn a_picture_is_kept_in_the_demo_and_a_file_needs_teams() {
        let (addr, cookie) = start_demo().await;
        let (status, answer) =
            write(addr, "POST", DEMO, &cookie, &body("picture", "a.png", PNG)).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        let id = upload_id(&answer);
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        let (status, _) = write(addr, "POST", DEMO, &cookie, &body("file", "a.pdf", b"%PDF")).await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
        for (upload, code) in [
            (body("picture", "a.png", b"<svg/>"), "picture"),
            (body("picture", "", PNG), "name"),
            (body("picture", "a/b.png", PNG), "name"),
            (body("picture", "..", PNG), "name"),
            (body("picture", "a\\u0007.png", PNG), "name"),
            (body("picture", &"n".repeat(256), PNG), "name"),
            (body("picture", "a.png", b""), "uploads"),
            (body("song", "a.png", PNG), "uploads"),
            (
                r#"{"kind":"picture","name":"a.png","data":"%%%"}"#.to_owned(),
                "uploads",
            ),
        ] {
            let (status, answer) = write(addr, "POST", DEMO, &cookie, &upload).await;
            assert!(status.starts_with("HTTP/1.1 400"), "{upload}: {status}");
            assert_eq!(answer, format!(r#"{{"error":"{code}"}}"#), "{upload}");
        }
        // Removed: in another chat it is not there, then it is gone.
        let other = format!("/api/chats/demo-2/uploads/{id}");
        assert!(
            write(addr, "DELETE", &other, &cookie, "")
                .await
                .0
                .starts_with("HTTP/1.1 404")
        );
        let path = format!("{DEMO}/{id}");
        assert!(
            write(addr, "DELETE", &path, &cookie, "")
                .await
                .0
                .starts_with("HTTP/1.1 204")
        );
        assert!(
            write(addr, "DELETE", &path, &cookie, "")
                .await
                .0
                .starts_with("HTTP/1.1 404")
        );
    }

    #[test]
    fn pictures_held_stay_under_the_cap() {
        assert!(fits(0, MAX_UPLOAD_BYTES, MAX_PICTURE_BYTES_HELD));
        assert!(fits(10, 90, 100));
        assert!(!fits(11, 90, 100));
        assert!(!fits(usize::MAX, 1, usize::MAX));
        const { assert!(BODY_LIMIT > MAX_UPLOAD_BYTES / 3 * 4) };
    }

    #[test]
    fn only_pictures_sniff_as_pictures() {
        assert_eq!(sniff(PNG), Some("image/png"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(sniff(b"<svg onload=x>"), None);
        assert_eq!(sniff(b""), None);
    }

    #[tokio::test]
    async fn a_file_is_uploaded_then_shared_and_sent_with_the_message() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (status, answer) = post(
            addr,
            &cookie,
            "uploads",
            &body("file", "report.pdf", b"%PDF-1"),
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        let file = upload_id(&answer);
        let (status, answer) = post(addr, &cookie, "uploads", &body("picture", "a.png", PNG)).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        let picture = upload_id(&answer);
        // Not of this chat.
        let elsewhere = format!(r#"{{"text":"","uploads":["{file}"]}}"#);
        let (status, answer) = write(
            addr,
            "POST",
            "/api/chats/19%3Aother%40thread.v2/messages",
            &cookie,
            &elsewhere,
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 400"), "{status}");
        assert_eq!(answer, r#"{"error":"uploads"}"#);
        let twice = format!(r#"{{"text":"","uploads":["{file}","{file}"]}}"#);
        assert_eq!(
            post(addr, &cookie, "messages", &twice).await.1,
            r#"{"error":"uploads"}"#
        );

        let send = format!(r#"{{"text":"","id":"s1","uploads":["{file}","{picture}"]}}"#);
        let (status, _) = post(addr, &cookie, "messages", &send).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        let calls = fake.calls();
        let at = |prefix: &str| {
            calls
                .iter()
                .position(|call| call.starts_with(prefix))
                .unwrap_or_else(|| panic!("no {prefix} in {calls:?}"))
        };
        assert!(at("upload chat-files report.pdf 6") < at("share item-1"));
        assert!(at("share item-1") < at("ams upload"));
        assert!(at("ams upload") < at("chatsvc post"));
        assert!(!calls.iter().any(|call| call.starts_with("delete_file")));
        let posts = fake.chatsvc_posts.lock().unwrap().clone();
        assert!(
            posts[0].3.to_string().contains("report.pdf"),
            "{}",
            posts[0].3
        );
        assert!(posts[0].1.contains("AMSImage"), "{}", posts[0].1);
        // The repeat gets the first answer; another send cannot take them again.
        assert!(
            post(addr, &cookie, "messages", &send)
                .await
                .0
                .starts_with("HTTP/1.1 201")
        );
        let again = format!(r#"{{"text":"","id":"s2","uploads":["{file}"]}}"#);
        assert!(
            post(addr, &cookie, "messages", &again)
                .await
                .0
                .starts_with("HTTP/1.1 502")
        );
        assert_eq!(fake.chatsvc_posts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_send_that_fails_removes_its_file_from_onedrive() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (_, answer) = post(
            addr,
            &cookie,
            "uploads",
            &body("file", "report.pdf", b"%PDF-1"),
        )
        .await;
        let file = upload_id(&answer);
        // A refused mention takes no upload: the page keeps the chip.
        let refused = format!(
            r#"{{"text":"hi","uploads":["{file}"],"mentions":[{{"kind":"user","id":"u","text":"Ada"}}]}}"#
        );
        assert_eq!(
            post(addr, &cookie, "messages", &refused).await.1,
            r#"{"error":"mentions"}"#
        );
        *fake.failing_post.lock().unwrap() = Some(403);
        let send = format!(r#"{{"text":"hi","uploads":["{file}"]}}"#);
        let (status, _) = post(addr, &cookie, "messages", &send).await;
        assert!(status.starts_with("HTTP/1.1 502"), "{status}");
        assert!(
            fake.calls().contains(&"delete_file item-1".to_owned()),
            "{:?}",
            fake.calls()
        );
        // Gone with it: a new try needs a new upload.
        assert_eq!(
            post(addr, &cookie, "messages", &send).await.1,
            r#"{"error":"uploads"}"#
        );
    }

    #[tokio::test]
    async fn a_removed_file_leaves_onedrive() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let (_, answer) = post(
            addr,
            &cookie,
            "uploads",
            &body("file", "report.pdf", b"%PDF-1"),
        )
        .await;
        let path = format!("{LIVE}/uploads/{}", upload_id(&answer));
        assert!(
            write(addr, "DELETE", &path, &cookie, "")
                .await
                .0
                .starts_with("HTTP/1.1 204")
        );
        for _ in 0..100 {
            if fake.calls().contains(&"delete_file item-1".to_owned()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the file was not removed: {:?}", fake.calls());
    }

    /// A chip the page never sent nor removed: after a day its file leaves OneDrive.
    #[tokio::test]
    async fn an_abandoned_file_leaves_onedrive_after_a_day() {
        let fake = Arc::new(Fake::default());
        let engine = crate::web::fake::chat_engine(&fake, SyncConfig::default()).await;
        let state = crate::web::testing::state_on(engine.store().clone());
        assert!(state.engine.set(Arc::new(engine)).is_ok());
        let Some(created) = Instant::now().checked_sub(KEPT_FOR) else {
            return;
        };
        let file = UploadedFile {
            drive_id: "drive".into(),
            item_id: "item-9".into(),
            name: "report.pdf".into(),
            web_url: "https://example.invalid/report.pdf".into(),
            web_dav_url: None,
            etag: "\"{0000},1\"".into(),
            home_drive: false,
        };
        let held = Upload {
            chat: "c".into(),
            created,
            held: Held::File(file),
        };
        lock(&state.ext::<Uploads>().0).insert("old".into(), held);
        assert!(lock(&fresh(&state).0).is_empty());
        for _ in 0..100 {
            if fake.calls().contains(&"delete_file item-9".to_owned()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the file was not removed: {:?}", fake.calls());
    }
}
