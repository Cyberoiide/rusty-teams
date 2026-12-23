//! Files, cards, forwards, previews, subjects and videos in a message.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

mod card;
mod demo;
mod video;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::get;
use serde_json::{Map, Value, json};
use store::{MessageRecord, Store};
use teams_core::{
    BoxFuture, CoreEvent, FileKind, ForwardState, ImageRef, Result, StoredImage,
    is_account_image_url,
};
use tokio::sync::broadcast;

use self::card::{Cards, is_https, is_web};
use super::for_engines;
use crate::loggable;
use crate::web::WebState;
use crate::web::api::{error, failed, json, not_found, picture, query, time, write_failed};
use crate::web::spans::{record_spans, segment};

/// A picture that another request is fetching is waited for this long.
const PICTURE_WAIT: Duration = Duration::from_secs(30);
/// Loop components are listed with the files, not drawn as a card.
const LOOP_CARD_TYPE: &str = "application/vnd.microsoft.card.fluidEmbedCard";

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route(
                "/api/chats/{id}/messages/{mid}/preview-image",
                get(preview_image),
            )
            .route("/api/chats/{id}/messages/{mid}/card-image", get(card_image))
            .route(
                "/api/chats/{id}/messages/{mid}/videos/{vid}",
                get(video::video),
            )
            .route("/api/chats/{id}/messages/{mid}/link", get(link))
    }

    fn demo(&self, state: &Arc<WebState>) -> store::Result<()> {
        demo::add(&state.store)
    }

    fn decorate(
        &self,
        _: &Arc<WebState>,
        record: &MessageRecord,
        message: &mut Map<String, Value>,
    ) {
        if record.deleted {
            return;
        }
        let mut add = |key: &str, value: Value| {
            let empty = value.is_null() || value.as_array().is_some_and(Vec::is_empty);
            if !empty {
                message.insert(key.to_owned(), value);
            }
        };
        let subject = record.subject.as_deref().map(str::trim);
        add("subject", json!(subject.filter(|text| !text.is_empty())));
        add("files", files(record));
        add("forwarded", forwarded(record));
        add("link_preview", link_preview(record));
        add("videos", videos(record));
        add("cards", cards(record).0);
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn fetch_image<'a>(&'a self, image: &'a ImageRef) -> BoxFuture<'a, Result<()>>;
    fn fetch_public_image<'a>(&'a self, image: &'a ImageRef) -> BoxFuture<'a, Result<()>>;
    fn stored_image(&self, key: &str) -> Option<StoredImage>;
    fn message_link<'a>(&'a self, chat: &'a str, message: &'a str)
    -> BoxFuture<'a, Result<String>>;
    /// For `ImagesChanged` of a picture another request fetches.
    fn image_events(&self) -> broadcast::Receiver<CoreEvent>;
}

for_engines!(impl Calls {
    fn fetch_image<'a>(&'a self, image: &'a ImageRef) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.fetch_image(image).await.map(|_| ()) })
    }
    fn fetch_public_image<'a>(&'a self, image: &'a ImageRef) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.fetch_public_image(image).await.map(|_| ()) })
    }
    fn stored_image(&self, key: &str) -> Option<StoredImage> {
        self.image(key)
    }
    fn message_link<'a>(&'a self, chat: &'a str, message: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.message_link(chat, message))
    }
    fn image_events(&self) -> broadcast::Receiver<CoreEvent> {
        self.subscribe()
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

fn base(record: &MessageRecord) -> String {
    format!(
        "/api/chats/{}/messages/{}",
        segment(&record.conversation_id),
        segment(&record.message_id)
    )
}

fn file_kind(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Word => "word",
        FileKind::Excel => "excel",
        FileKind::PowerPoint => "powerpoint",
        FileKind::Pdf => "pdf",
        FileKind::Image => "image",
        FileKind::Video => "video",
        FileKind::Archive => "archive",
        FileKind::Loop => "loop",
        FileKind::Other => "other",
    }
}

fn files(record: &MessageRecord) -> Value {
    let files: Vec<Value> = teams_core::files(record)
        .iter()
        .map(|file| {
            json!({
                "name": file.name,
                "kind": file_kind(file.kind),
                "size": file.size,
                "url": Some(&file.open_url).filter(|url| is_https(url)),
            })
        })
        .collect();
    json!(files)
}

fn forwarded(record: &MessageRecord) -> Value {
    let forwards: Vec<Value> = teams_core::forwards(record)
        .iter()
        .map(|forward| {
            let spans = teams_core::html_to_spans(&forward.content_html);
            json!({
                "sender_name": forward.sender_name,
                "sender_id": forward.sender_id,
                "at": forward.sent_at.map(time),
                "state": match forward.state {
                    ForwardState::Ready => "ready",
                    ForwardState::Loading => "loading",
                    ForwardState::Unavailable => "unavailable",
                },
                "spans": record_spans(record, &spans),
            })
        })
        .collect();
    json!(forwards)
}

fn link_preview(record: &MessageRecord) -> Value {
    let Some(preview) = teams_core::link_preview(record).filter(|preview| is_web(&preview.url))
    else {
        return Value::Null;
    };
    let image = preview
        .image_url
        .as_ref()
        .map(|_| format!("{}/preview-image", base(record)));
    json!({
        "url": preview.url,
        "domain": preview.domain(),
        "title": preview.title,
        "description": preview.description,
        "image": image,
        "width": preview.image_width,
        "height": preview.image_height,
    })
}

fn videos(record: &MessageRecord) -> Value {
    let base = base(record);
    let videos: Vec<Value> = teams_core::images(record)
        .iter()
        .filter(|image| image.video_url().is_some())
        .map(|image| {
            let id = segment(&image.id);
            json!({
                "id": image.id,
                "poster": format!("{base}/images/{id}"),
                "src": format!("{base}/videos/{id}"),
                "width": image.width,
                "height": image.height,
            })
        })
        .collect();
    json!(videos)
}

/// The cards of a message, and the URLs of the pictures they route through `card-image`.
fn cards(record: &MessageRecord) -> (Value, Vec<String>) {
    let mut cards = Cards::new(&record.conversation_id, &record.message_id);
    let drawn: Vec<Value> = teams_core::attachments(record)
        .iter()
        .filter(|attachment| attachment.is_card())
        .filter_map(|attachment| match attachment.adaptive_card() {
            Some(card) => Some(cards.card(&card)),
            None if attachment.content_type.as_deref() == Some(LOOP_CARD_TYPE) => None,
            None => attachment.card_text().map(|text| Cards::fallback(&text)),
        })
        .collect();
    (json!(drawn), cards.urls)
}

/// The stored message, `Err` with the answer when it is unknown or deleted.
pub(super) fn find_message(
    state: &WebState,
    chat: &str,
    message: &str,
) -> std::result::Result<MessageRecord, Response> {
    let ids = [message.to_owned()];
    match state.store.messages_by_id(chat, &ids) {
        Ok(mut found) => found
            .remove(message)
            .filter(|record| !record.deleted)
            .ok_or_else(not_found),
        Err(problem) => Err(failed(problem)),
    }
}

/// The stored bytes of `image`, fetched first when they are not. `None` when Teams failed or the
/// fetch another request runs did not end within `wait`.
pub(super) async fn load(
    teams: &dyn Calls,
    image: &ImageRef,
    public: bool,
    wait: Duration,
) -> Option<StoredImage> {
    let key = image.key();
    let mut events = teams.image_events();
    if let Some(stored) = teams.stored_image(key) {
        return Some(stored);
    }
    let fetched = if public {
        teams.fetch_public_image(image).await
    } else {
        teams.fetch_image(image).await
    };
    if let Err(problem) = fetched {
        log::warn!("web picture not fetched: {}", loggable(&problem));
        return None;
    }
    if let Some(stored) = teams.stored_image(key) {
        return Some(stored);
    }
    let _ = tokio::time::timeout(wait, async {
        loop {
            match events.recv().await {
                Ok(CoreEvent::ImagesChanged { keys }) if keys.iter().any(|known| known == key) => {
                    return;
                }
                Err(broadcast::error::RecvError::Closed) => return,
                _ => {}
            }
        }
    })
    .await;
    teams.stored_image(key)
}

/// A picture through the engine, or only what the store holds without one.
async fn serve_picture(state: &WebState, image: &ImageRef, public: bool) -> Response {
    let Some(teams) = teams(state) else {
        return stored(&state.store, image.key());
    };
    match load(&*teams, image, public, PICTURE_WAIT).await {
        Some(found) => picture(found.bytes, picture_type(&found.content_type)),
        None => error(StatusCode::BAD_GATEWAY, "image"),
    }
}

fn stored(store: &Store, key: &str) -> Response {
    match store.image(key) {
        Ok(Some(image)) => picture(image.bytes, picture_type(&image.content_type)),
        Ok(None) => not_found(),
        Err(problem) => failed(problem),
    }
}

/// Another host said what its bytes are: anything but a picture would be a page of this origin
/// (a form, a refresh), and an SVG is a document too. Those go out as plain bytes.
fn picture_type(kind: &str) -> &str {
    let lower = kind.trim().to_ascii_lowercase();
    let picture = lower.starts_with("image/") && !lower.starts_with("image/svg");
    if picture {
        kind
    } else {
        "application/octet-stream"
    }
}

/// Whether the server may fetch a public picture from the host of `url`: a domain name (no
/// address literal, no `localhost`) whose addresses are all public. shortcut: the engine looks
/// the name up again when it fetches, so a name that changes its answer in between (DNS
/// rebinding) gets through; upgrade by fetching from the checked address in core.
async fn is_public_host(url: &str) -> bool {
    let Some(host) = reqwest::Url::parse(url).ok().and_then(|parsed| {
        parsed
            .domain()
            .map(|domain| domain.trim_end_matches('.').to_ascii_lowercase())
    }) else {
        return false;
    };
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") {
        return false;
    }
    match resolve(&host).await {
        Ok(addresses) => !addresses.is_empty() && addresses.into_iter().all(is_public_address),
        Err(_) => false,
    }
}

#[cfg(not(test))]
async fn resolve(host: &str) -> std::io::Result<Vec<IpAddr>> {
    let found = tokio::net::lookup_host((host, 443)).await?;
    Ok(found.map(|address| address.ip()).collect())
}

/// The tests ask no real DNS.
#[cfg(test)]
async fn resolve(host: &str) -> std::io::Result<Vec<IpAddr>> {
    match host {
        "example.com" => Ok(vec![IpAddr::from([93, 184, 215, 14])]),
        "inside.example.com" => Ok(vec![
            IpAddr::from([93, 184, 215, 14]),
            IpAddr::from([10, 0, 0, 5]),
        ]),
        _ => Err(std::io::ErrorKind::NotFound.into()),
    }
}

fn is_public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || a == 0
                // Shared address space (RFC 6598).
                || (a == 100 && (64..128).contains(&b)))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_public_address(IpAddr::V4(v4)),
            None => {
                let first = v6.segments()[0];
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    // Unique local fc00::/7 and link-local fe80::/10.
                    || (first & 0xfe00) == 0xfc00
                    || (first & 0xffc0) == 0xfe80)
            }
        },
    }
}

/// `GET /api/chats/{id}/messages/{mid}/preview-image`
async fn preview_image(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    let record = match find_message(&state, &chat_id, &message_id) {
        Ok(record) => record,
        Err(answer) => return answer,
    };
    // Core keeps only pictures of the Teams link image proxy.
    match teams_core::link_preview(&record).and_then(|preview| preview.image()) {
        Some(image) => serve_picture(&state, &image, false).await,
        None => not_found(),
    }
}

/// `GET /api/chats/{id}/messages/{mid}/card-image?u=<URL>`: only a picture the message's cards
/// show, so a page cannot make the server fetch a URL of its own.
async fn card_image(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
    uri: Uri,
) -> Response {
    let record = match find_message(&state, &chat_id, &message_id) {
        Ok(record) => record,
        Err(answer) => return answer,
    };
    let Some(url) = query(&uri, "u") else {
        return not_found();
    };
    if !cards(&record).1.contains(&url) {
        return not_found();
    }
    let public = !is_account_image_url(&url);
    if public && !is_https(&url) {
        return not_found();
    }
    // Without an engine only the store answers: nothing is fetched.
    if public && teams(&state).is_some() && !is_public_host(&url).await {
        return not_found();
    }
    // The desktop's key for a card picture.
    let image = ImageRef {
        id: format!("card-{url}"),
        url,
        width: None,
        height: None,
        alt: None,
    };
    serve_picture(&state, &image, public).await
}

/// `GET /api/chats/{id}/messages/{mid}/link`: the Teams link of the message.
async fn link(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id)): Path<(String, String)>,
) -> Response {
    if let Err(answer) = find_message(&state, &chat_id, &message_id) {
        return answer;
    }
    let url = match teams(&state) {
        Some(teams) => match teams.message_link(&chat_id, &message_id).await {
            Ok(url) => url,
            Err(problem) => return write_failed("message link", &problem),
        },
        None => match state.store.chat(&chat_id) {
            Ok(Some(_)) => teams_core::chat_message_link(&chat_id, &message_id, None),
            Ok(None) => return not_found(),
            Err(problem) => return failed(problem),
        },
    };
    json(json!({ "url": url }))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use chrono::Utc;
    use teams_core::{LinkPreview, SyncConfig};

    use super::*;
    use crate::web::fake::{CHAT, Fake};
    use crate::web::testing::{LIVE, get, get_json, start_demo, start_live};

    const FILES: &str = "/api/chats/19%3Ademo-files%40thread.v2";

    fn record(body: &str, attachments: Value) -> MessageRecord {
        MessageRecord {
            conversation_id: CHAT.to_owned(),
            message_id: "m1".to_owned(),
            created_at: Utc::now(),
            body_html: body.to_owned(),
            attachments_json: attachments.to_string(),
            reactions_json: "[]".to_owned(),
            mentions_json: "[]".to_owned(),
            links_json: "[]".to_owned(),
            ..MessageRecord::default()
        }
    }

    async fn status(addr: SocketAddr, path: &str, cookie: &str) -> String {
        get(addr, path, cookie).await.0
    }

    fn ok(status: &str) -> bool {
        status.starts_with("http/1.1 200")
    }

    #[tokio::test]
    async fn the_demo_chat_shows_every_part() {
        let (addr, cookie) = start_demo().await;
        let page = get_json(addr, &format!("{FILES}/messages"), &cookie).await;
        let messages = page["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 6);
        let [files, subject, card, forward, link, clip] = &messages[..] else {
            unreachable!()
        };
        assert_eq!(
            files["files"],
            json!([
                {"name": "Roadmap.pptx", "kind": "powerpoint", "size": 2_400_000,
                 "url": "https://example.sharepoint.com/sites/launch/Shared%20Documents/Roadmap.pptx"},
                {"name": "Budget.xlsx", "kind": "excel", "size": 86_000,
                 "url": "https://example.sharepoint.com/sites/launch/Shared%20Documents/Budget.xlsx"}
            ])
        );
        assert!(files.get("cards").is_none() && files.get("subject").is_none());
        assert_eq!(subject["subject"], "Launch checklist");

        let card = &card["cards"][0];
        let kinds: Vec<&str> = card["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|action| action["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["toggle", "open", "bot"]);
        let items = card["items"].as_array().unwrap();
        assert_eq!(items.last().unwrap()["visible"], false);
        let src = items[1]["src"].as_str().unwrap();
        let (found, head, _) = get(addr, src, &cookie).await;
        assert!(ok(&found), "{found}");
        assert!(head.contains("content-type: image/png"), "{head}");
        let mid = segment(card_id(messages, 2));
        let stranger =
            format!("{FILES}/messages/{mid}/card-image?u=https%3A%2F%2Fexample.com%2Fother.png");
        assert!(
            status(addr, &stranger, &cookie)
                .await
                .starts_with("http/1.1 404")
        );
        let bare = format!("{FILES}/messages/{mid}/card-image");
        assert!(
            status(addr, &bare, &cookie)
                .await
                .starts_with("http/1.1 404")
        );

        let forward = &forward["forwarded"][0];
        assert_eq!(forward["sender_name"], "Lea Schneider");
        assert_eq!(forward["sender_id"], "demo-lea");
        assert_eq!(forward["state"], "ready");
        assert!(forward["at"].as_str().is_some());
        assert_eq!(
            forward["spans"][1],
            json!({"t": "b", "c": [{"t": "text", "v": "14th"}]})
        );

        let preview = &link["link_preview"];
        assert_eq!(preview["url"], "https://example.com/launch");
        assert_eq!(preview["domain"], "example.com");
        assert_eq!(preview["title"], "Launch");
        assert_eq!(
            (&preview["width"], &preview["height"]),
            (&json!(480), &json!(270))
        );
        let picture = preview["image"].as_str().unwrap();
        assert!(picture.ends_with("/preview-image"), "{picture}");
        assert!(ok(&status(addr, picture, &cookie).await));
        // A message without a preview has no picture.
        let none = format!("{FILES}/messages/{mid}/preview-image");
        assert!(
            status(addr, &none, &cookie)
                .await
                .starts_with("http/1.1 404")
        );

        let video = &clip["videos"][0];
        let poster = video["poster"].as_str().unwrap();
        assert!(
            clip["spans"]
                .to_string()
                .contains(&format!(r#""src":"{poster}""#)),
            "the body draws the poster"
        );
        assert!(ok(&status(addr, poster, &cookie).await));
        let played = status(addr, video["src"].as_str().unwrap(), &cookie).await;
        assert!(played.starts_with("http/1.1 503"), "{played}");
        let unknown = format!(
            "{FILES}/messages/{}/videos/nope",
            segment(card_id(messages, 5))
        );
        assert!(
            status(addr, &unknown, &cookie)
                .await
                .starts_with("http/1.1 404")
        );

        let link = get_json(addr, &format!("{FILES}/messages/{mid}/link"), &cookie).await;
        let url = link["url"].as_str().unwrap();
        assert!(
            url.starts_with("https://teams.microsoft.com/l/message/19:demo-files@thread.v2/"),
            "{url}"
        );
    }

    fn card_id(messages: &[Value], index: usize) -> &str {
        messages[index]["id"].as_str().unwrap()
    }

    #[tokio::test]
    async fn an_unknown_message_is_404_on_every_route() {
        let (addr, cookie) = start_demo().await;
        for path in [
            "/preview-image",
            "/card-image?u=https%3A%2F%2Fexample.com%2Fa.png",
            "/videos/0-x",
            "/link",
        ] {
            for chat in [FILES, "/api/chats/nope"] {
                let path = format!("{chat}/messages/nope{path}");
                let answer = status(addr, &path, &cookie).await;
                assert!(answer.starts_with("http/1.1 404"), "{path}: {answer}");
            }
        }
    }

    #[test]
    fn a_file_links_only_to_https() {
        let file = |url: &str| json!({"content_type": "reference", "id": url, "name": "notes.pdf", "url": url, "size": null});
        let record = record(
            "",
            json!([
                file("https://example.com/notes.pdf"),
                file("http://example.com/notes.pdf"),
                file("javascript:alert(1)")
            ]),
        );
        let urls: Vec<Value> = files(&record)
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["url"].clone())
            .collect();
        assert_eq!(
            urls,
            [
                json!("https://example.com/notes.pdf"),
                Value::Null,
                Value::Null
            ]
        );
        assert_eq!(files(&record)[0]["kind"], "pdf");
        assert_eq!(files(&record)[0]["size"], Value::Null);
    }

    #[test]
    fn a_forward_keeps_the_image_ids_of_the_message() {
        let picture = "https://example.com/images/forwarded.png";
        let record = record(
            r#"<attachment id="9"></attachment><p>mine</p>"#,
            json!([{
                "content_type": "forwardedMessageReference", "id": "9",
                "content": json!({
                    "originalMessageId": "9",
                    "originalMessageContent": format!("<p>first <img src=\"{picture}\" alt=\"forwarded\"></p>"),
                    "originalMessageSender": {"user": {"id": "demo-lea", "displayName": "Lea Schneider"}}
                }).to_string()
            }]),
        );
        let id = teams_core::images(&record)[0].id.clone();
        let spans = forwarded(&record)[0]["spans"].to_string();
        let src = format!(
            "/api/chats/19%3Achat%40thread.v2/messages/m1/images/{}",
            segment(&id)
        );
        assert!(spans.contains(&src), "{spans}");
        assert_eq!(forwarded(&record)[0]["at"], Value::Null);
    }

    #[test]
    fn decorate_adds_only_what_the_message_has() {
        let decorated = |record: &MessageRecord| {
            let state = crate::web::testing::state_on(Arc::new(Store::open_in_memory().unwrap()));
            let mut message = Map::new();
            super::super::Feature::decorate(&Feature, &state, record, &mut message);
            message
        };
        let mut plain = record("<p>hi</p>", json!([]));
        plain.subject = Some("  ".to_owned());
        assert!(decorated(&plain).is_empty());
        plain.subject = Some(" Plan ".to_owned());
        assert_eq!(decorated(&plain)["subject"], "Plan");
        plain.deleted = true;
        assert!(decorated(&plain).is_empty());
        let broken = record(
            "",
            json!([{"content_type": "application/vnd.microsoft.card.adaptive", "id": "c",
                    "content": "{\"type\":\"AdaptiveCard\"}", "text": "Card text"}]),
        );
        assert_eq!(
            decorated(&broken)["cards"],
            json!([Cards::fallback("Card text")])
        );
    }

    const CLIP_BODY: &str = r#"<p>clip</p><video src="https://eu-api.asm.skype.com/v1/objects/0-live-clip/views/video"></video>"#;

    /// One message of the fake chat with a preview, a card and a clip.
    async fn live() -> (Arc<Fake>, SocketAddr, String, Value, Arc<Store>) {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let mut message = record(
            &format!(r#"<a href="https://example.com/page">page</a>{CLIP_BODY}"#),
            json!([{
                "content_type": "application/vnd.microsoft.card.adaptive", "id": "c",
                "content": json!({"type": "AdaptiveCard", "body": [
                    {"type": "Image", "url": "https://example.com/card.png"},
                    {"type": "Image", "url": "https://example.com/broken.png"}
                ]}).to_string()
            }]),
        );
        message.links_json = LinkPreview {
            url: "https://example.com/page".to_owned(),
            title: Some("Page".to_owned()),
            description: Some("About it".to_owned()),
            image_url: Some(
                "https://eu-prod.asyncgw.teams.microsoft.com/urlp/v1/url/content?url=x".to_owned(),
            ),
            image_width: None,
            image_height: None,
        }
        .links_json();
        store.upsert_messages(&[message]).unwrap();
        let page = get_json(addr, &format!("{LIVE}/messages"), &cookie).await;
        let message = page["messages"][0].clone();
        (fake, addr, cookie, message, store)
    }

    #[tokio::test]
    async fn signed_in_pictures_come_from_teams() {
        let (fake, addr, cookie, message, _) = live().await;
        let preview = message["link_preview"]["image"].as_str().unwrap();
        let (found, head, body) = get(addr, preview, &cookie).await;
        assert!(ok(&found), "{found}");
        assert!(head.contains("content-type: image/png"), "{head}");
        assert!(body.starts_with(b"\x89PNG"));
        assert!(
            fake.hosted_requests
                .lock()
                .unwrap()
                .iter()
                .any(|url| url.contains("asyncgw"))
        );
        let card = message["cards"][0]["items"].as_array().unwrap();
        let src = card[0]["src"].as_str().unwrap();
        assert!(ok(&status(addr, src, &cookie).await));
        assert_eq!(
            *fake.external_requests.lock().unwrap(),
            ["https://example.com/card.png"]
        );
        // Stored now: no second request.
        assert!(ok(&status(addr, src, &cookie).await));
        assert_eq!(fake.external_requests.lock().unwrap().len(), 1);
        let failed = status(addr, card[1]["src"].as_str().unwrap(), &cookie).await;
        assert!(failed.starts_with("http/1.1 502"), "{failed}");
    }

    #[tokio::test]
    async fn a_clip_is_served_in_ranges() {
        let (_fake, addr, cookie, message, _) = live().await;
        let src = message["videos"][0]["src"].as_str().unwrap();
        let (whole, head, body) = get(addr, src, &cookie).await;
        assert!(ok(&whole), "{whole}");
        assert!(head.contains("accept-ranges: bytes"), "{head}");
        let len = body.len();
        let range = format!("{cookie}range: bytes=0-3\r\n");
        let (part, head, part_body) = get(addr, src, &range).await;
        assert!(part.starts_with("http/1.1 206"), "{part}");
        assert!(
            head.contains(&format!("content-range: bytes 0-3/{len}")),
            "{head}"
        );
        assert_eq!(part_body, body[..4]);
        let past = format!("{cookie}range: bytes={len}-\r\n");
        assert!(status(addr, src, &past).await.starts_with("http/1.1 416"));
    }

    #[tokio::test]
    async fn the_link_comes_from_the_engine() {
        let (_fake, addr, cookie, _, _) = live().await;
        let link = get_json(addr, &format!("{LIVE}/messages/m1/link"), &cookie).await;
        let url = link["url"].as_str().unwrap();
        assert!(url.contains("/l/message/19:chat@thread.v2/m1"), "{url}");
    }

    fn put(store: &Store, key: &str, bytes: &[u8], content_type: &str) {
        let image = store::ImageRecord {
            key: key.to_owned(),
            bytes: bytes.to_vec(),
            content_type: content_type.to_owned(),
            fetched_at: Utc::now(),
        };
        store.put_image(&image, 1 << 30).unwrap();
    }

    #[test]
    fn only_a_picture_keeps_its_type() {
        assert_eq!(picture_type("image/png"), "image/png");
        assert_eq!(picture_type("IMAGE/JPEG"), "IMAGE/JPEG");
        for kind in [
            "text/html",
            "image/svg+xml",
            "application/xhtml+xml",
            "",
            " text/html",
        ] {
            assert_eq!(picture_type(kind), "application/octet-stream", "{kind}");
        }
    }

    /// A host that answers a card picture with a page: its bytes go out as bytes, never as a page.
    #[tokio::test]
    async fn a_picture_answered_as_html_is_not_served_as_html() {
        let (_fake, addr, cookie, message, store) = live().await;
        put(
            &store,
            "https://example.com/card.png",
            b"<form action=x>",
            "text/html",
        );
        let src = message["cards"][0]["items"][0]["src"].as_str().unwrap();
        let (found, head, body) = get(addr, src, &cookie).await;
        assert!(ok(&found), "{found}");
        assert!(
            head.contains("content-type: application/octet-stream"),
            "{head}"
        );
        assert!(head.contains("x-content-type-options: nosniff"), "{head}");
        assert_eq!(body, b"<form action=x>");
    }

    #[test]
    fn private_addresses_are_not_public() {
        for address in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public_address(address.parse().unwrap()), "{address}");
        }
        for address in ["93.184.215.14", "8.8.8.8", "2606:4700::1111"] {
            assert!(is_public_address(address.parse().unwrap()), "{address}");
        }
    }

    #[tokio::test]
    async fn only_a_name_with_public_addresses_is_a_public_host() {
        for url in [
            "https://127.0.0.1/a.png",
            "https://[::1]/a.png",
            "https://localhost/a.png",
            "https://cam.localhost./a.png",
            "https://inside.example.com/a.png",
            "https://unknown.example.org/a.png",
            "not a url",
        ] {
            assert!(!is_public_host(url).await, "{url}");
        }
        assert!(is_public_host("https://example.com/a.png").await);
        assert!(is_public_host("https://EXAMPLE.com./a.png").await);
    }

    /// A card picture on this machine or its network is never fetched.
    #[tokio::test]
    async fn card_pictures_of_private_hosts_are_refused() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let urls = [
            "https://127.0.0.1/a.png",
            "https://[::1]/a.png",
            "https://localhost/a.png",
            "https://cam.localhost/a.png",
            "https://inside.example.com/a.png",
            "https://unknown.example.org/a.png",
        ];
        let images: Vec<Value> = urls
            .iter()
            .map(|url| json!({"type": "Image", "url": url}))
            .collect();
        store
            .upsert_messages(&[record(
                "<p>card</p>",
                json!([{
                    "content_type": "application/vnd.microsoft.card.adaptive", "id": "c",
                    "content": json!({"type": "AdaptiveCard", "body": images}).to_string()
                }]),
            )])
            .unwrap();
        let page = get_json(addr, &format!("{LIVE}/messages"), &cookie).await;
        let items = page["messages"][0]["cards"][0]["items"]
            .as_array()
            .unwrap()
            .clone();
        // Core's card parser already drops address literals and `localhost`.
        assert_eq!(items.len(), 2);
        for (item, url) in items.iter().zip(&urls[4..]) {
            let src = item["src"].as_str().unwrap();
            let refused = status(addr, src, &cookie).await;
            assert!(refused.starts_with("http/1.1 404"), "{url}: {refused}");
        }
        assert!(fake.external_requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_oversized_clip_is_refused_and_not_read_again() {
        let (_fake, addr, cookie, message, store) = live().await;
        let clip = "https://eu-api.asm.skype.com/v1/objects/0-live-clip/views/video";
        put(&store, clip, &[0; 2000], "");
        let src = message["videos"][0]["src"].as_str().unwrap();
        let refused = status(addr, src, &cookie).await;
        assert!(refused.starts_with("http/1.1 413"), "{refused}");
        // The store is not read again: a smaller clip there changes nothing.
        put(&store, clip, &[0; 10], "");
        let again = status(addr, src, &cookie).await;
        assert!(again.starts_with("http/1.1 413"), "{again}");
    }
}
