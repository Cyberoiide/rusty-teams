//! The message box: `POST /api/chats/{id}/messages` with mentions, files, pictures, GIFs and
//! stickers, and what it needs before the send: uploads (`uploads.rs`), the @ list, the GIF and
//! sticker pickers (`fun.rs`), scheduled send (`scheduled.rs`) and Copilot's rewrite.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

mod fun;
mod scheduled;
mod uploads;

use std::sync::Arc;

use agent_source::message_html::send_html;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use store::MessageRecord;
use teams_core::{
    BoxFuture, ComposeAction, ComposeAdjustment, Draft, Gif, MentionCandidate, MentionInput,
    MessageExtras, PersonCandidate, PersonSource, Result, ScheduledDraft, UploadedFile,
    apply_mentions, html_to_spans,
};

use super::{custom_emoji, for_engines};
use crate::web::WebState;
use crate::web::api::{error, json, query, refused, sent_answer, write_failed};
use crate::web::teams::{Failure, MAX_SEND_ID_BYTES, Sent, send_once};

const MAX_TEXT_CHARS: usize = 28_000;
const MAX_MENTIONS: usize = 20;
/// A name or id of a mention past these is not one the @ list gave.
const MAX_MENTION_TEXT_CHARS: usize = 256;
const MAX_MENTION_ID_BYTES: usize = 512;
/// The @ list shows this many.
const MENTION_HITS: usize = 8;
/// A search box query past this is not typed.
const MAX_QUERY_CHARS: usize = 200;
const MAX_PROMPT_CHARS: usize = 2_000;

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route("/api/chats/{id}/messages", post(send_message))
            .route(
                "/api/chats/{id}/uploads",
                post(uploads::upload).layer(DefaultBodyLimit::max(uploads::BODY_LIMIT)),
            )
            .route("/api/chats/{id}/uploads/{uid}", delete(uploads::remove))
            .route("/api/chats/{id}/mentions", get(mentions))
            .route("/api/gifs", get(fun::gifs))
            .route("/api/stickers", get(fun::stickers))
            .route("/api/fun-image", get(fun::image))
            .route(
                "/api/chats/{id}/scheduled",
                get(scheduled::list).post(scheduled::create),
            )
            .route(
                "/api/chats/{id}/scheduled/{sid}",
                patch(scheduled::edit).delete(scheduled::cancel),
            )
            .route("/api/chats/{id}/rewrite", post(rewrite))
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    /// `extras.ams_references`: the AMS objects the message shows, from
    /// `custom_emoji::outgoing_html`.
    fn send<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        mentions: &'a [MentionInput],
        extras: &'a MessageExtras,
    ) -> BoxFuture<'a, Result<MessageRecord>>;
    /// To OneDrive (a chat) or the channel's folder, not shared yet.
    fn upload<'a>(
        &'a self,
        chat: &'a str,
        name: &'a str,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<UploadedFile>>;
    /// `Some` is the link the message carries instead of the file's own.
    fn share<'a>(
        &'a self,
        chat: &'a str,
        file: &'a UploadedFile,
    ) -> BoxFuture<'a, Result<Option<String>>>;
    fn discard<'a>(&'a self, file: &'a UploadedFile) -> BoxFuture<'a, Result<()>>;
    fn mention_list<'a>(
        &'a self,
        chat: &'a str,
        query: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MentionCandidate>>>;
    fn gifs<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<Vec<Gif>>>;
    fn schedule<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        at: DateTime<Utc>,
    ) -> BoxFuture<'a, Result<ScheduledDraft>>;
    /// Of every chat, by time.
    fn scheduled_list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<ScheduledDraft>>>;
    /// Sends `draft.send_at` with the new html.
    fn edit_scheduled<'a>(
        &'a self,
        draft: &'a ScheduledDraft,
        html: &'a str,
    ) -> BoxFuture<'a, Result<ScheduledDraft>>;
    fn cancel_scheduled_draft<'a>(&'a self, draft_id: &'a str) -> BoxFuture<'a, Result<()>>;
    /// Copilot's proposal as Teams HTML.
    fn rewrite<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        action: ComposeAction,
    ) -> BoxFuture<'a, Result<String>>;
}

for_engines!(impl Calls {
    fn send<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        mentions: &'a [MentionInput],
        extras: &'a MessageExtras,
    ) -> BoxFuture<'a, Result<MessageRecord>> {
        Box::pin(self.send_message_with_extras(chat, html, None, mentions, extras))
    }
    fn upload<'a>(
        &'a self,
        chat: &'a str,
        name: &'a str,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<UploadedFile>> {
        Box::pin(self.upload_attachment_file(chat, name, bytes, |_| {}))
    }
    fn share<'a>(
        &'a self,
        chat: &'a str,
        file: &'a UploadedFile,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(self.share_attachment(chat, file))
    }
    fn discard<'a>(&'a self, file: &'a UploadedFile) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.discard_attachment(file))
    }
    fn mention_list<'a>(
        &'a self,
        chat: &'a str,
        query: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MentionCandidate>>> {
        Box::pin(self.mention_candidates(chat, query, limit))
    }
    fn gifs<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<Vec<Gif>>> {
        Box::pin(self.search_gifs(query))
    }
    fn schedule<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        at: DateTime<Utc>,
    ) -> BoxFuture<'a, Result<ScheduledDraft>> {
        Box::pin(self.schedule_message(chat, None, html, at))
    }
    fn scheduled_list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<ScheduledDraft>>> {
        Box::pin(self.scheduled_messages())
    }
    fn edit_scheduled<'a>(
        &'a self,
        draft: &'a ScheduledDraft,
        html: &'a str,
    ) -> BoxFuture<'a, Result<ScheduledDraft>> {
        Box::pin(self.update_scheduled(draft, html))
    }
    fn cancel_scheduled_draft<'a>(&'a self, draft_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.cancel_scheduled(draft_id))
    }
    fn rewrite<'a>(
        &'a self,
        chat: &'a str,
        html: &'a str,
        action: ComposeAction,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.rewrite_draft(chat, html, action))
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

#[derive(Deserialize)]
struct NewMessage {
    #[serde(default)]
    text: String,
    /// Names this send, so the same request arriving twice sends once.
    id: Option<String>,
    #[serde(default)]
    mentions: Vec<Mention>,
    #[serde(default)]
    uploads: Vec<String>,
    #[serde(default)]
    objects: Vec<fun::Object>,
}

/// A pick of the @ list, as the page sends it.
#[derive(Deserialize)]
pub(super) struct Mention {
    kind: String,
    id: String,
    text: String,
}

/// `POST /api/chats/{id}/messages` `{"text", "id", "mentions", "uploads", "objects"}`: sent as
/// the agent's direct writes are, with no review and not through the agent hub. 201 is sent and
/// 504 may have been sent; the page may offer a second try after any other answer of this server.
async fn send_message(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    let Ok(message) = serde_json::from_slice::<NewMessage>(&body) else {
        return error(StatusCode::BAD_REQUEST, "text");
    };
    let text = message.text.trim();
    let attached = !message.uploads.is_empty() || !message.objects.is_empty();
    if (text.is_empty() && !attached) || text.chars().count() > MAX_TEXT_CHARS {
        return error(StatusCode::BAD_REQUEST, "text");
    }
    if message
        .id
        .as_ref()
        .is_some_and(|id| id.len() > MAX_SEND_ID_BYTES)
    {
        return error(StatusCode::BAD_REQUEST, "id");
    }
    let Some(objects) = fun::objects_html(&message.objects) else {
        return error(StatusCode::BAD_REQUEST, "objects");
    };
    let html = send_html(&(Draft::from_markdown(text).to_html() + &objects));
    let Some(mentions) = mention_inputs(&chat_id, &html, &message.mentions) else {
        return error(StatusCode::BAD_REQUEST, "mentions");
    };
    if !uploads::belong(&state, &chat_id, &message.uploads) {
        return error(StatusCode::BAD_REQUEST, "uploads");
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let work = {
        let (state, chat_id, ids) = (state.clone(), chat_id.clone(), message.uploads);
        async move {
            let (html, ams) = match custom_emoji::outgoing_html(&state, &chat_id, html).await {
                Ok(out) => out,
                Err(failure) => return Sent::No(failure),
            };
            // Before the uploads are taken: the page keeps its chips after this answer.
            if !placed(&html, &mentions) {
                return Sent::No(Failure::Mentions);
            }
            // A repeat of a send whose answer is forgotten finds its uploads gone: not sent again.
            let Some(taken) = uploads::take(&state, &chat_id, &ids) else {
                return Sent::No(Failure::Teams);
            };
            let sent = send_with(&*teams, &chat_id, &html, &mentions, ams, &taken).await;
            if matches!(sent, Sent::No(_)) {
                uploads::forget(&state, &*teams, &ids, taken).await;
            }
            sent
        }
    };
    sent_answer(send_once(&state, &chat_id, message.id, work).await)
}

/// Shares the files with the chat, then sends. Nothing is posted when a share fails.
async fn send_with(
    teams: &dyn Calls,
    chat: &str,
    html: &str,
    mentions: &[MentionInput],
    ams: Vec<String>,
    taken: &uploads::Taken,
) -> Sent {
    let mut files = Vec::new();
    for file in &taken.files {
        let link = match teams.share(chat, file).await {
            Ok(link) => link,
            Err(problem) => {
                log::warn!("web file share failed: {}", crate::loggable(&problem));
                return Sent::No(Failure::from(&problem));
            }
        };
        // `upload_attachment_file` gives only files that have one.
        let Some(mut reference) = file.reference() else {
            return Sent::No(Failure::Teams);
        };
        if let Some(link) = link.filter(|link| !link.is_empty()) {
            reference.content_url = link;
        }
        files.push(reference);
    }
    let extras = MessageExtras {
        ams_references: ams,
        images: taken.pictures.clone(),
        files,
        ..MessageExtras::default()
    };
    let sent = teams.send(chat, html, mentions, &extras).await;
    Sent::from(sent.map(|message| message.message_id))
}

/// `None` when one is not of the @ list or has no `@name` of its own in `html`: without it the
/// message would go out and tell nobody, or another person of that name.
pub(super) fn mention_inputs(
    chat: &str,
    html: &str,
    mentions: &[Mention],
) -> Option<Vec<MentionInput>> {
    if mentions.len() > MAX_MENTIONS {
        return None;
    }
    let inputs: Vec<MentionInput> = mentions
        .iter()
        .map(|mention| {
            let name = mention.text.as_str();
            let fits = !name.trim().is_empty()
                && name.chars().count() <= MAX_MENTION_TEXT_CHARS
                && !mention.id.is_empty()
                && mention.id.len() <= MAX_MENTION_ID_BYTES;
            if !fits {
                return None;
            }
            Some(match mention.kind.as_str() {
                "user" => MentionInput::user(&mention.id, name),
                "channel" => MentionInput::channel(&mention.id, name),
                "team" => MentionInput::team(&mention.id, name),
                // Everyone of this chat, whatever the page says.
                "everyone" => MentionInput::everyone(chat, name),
                "tag" => MentionInput::tag(&mention.id, name),
                // The engine finds the bot's app id when it sends.
                "bot" => MentionInput::bot(&mention.id, None, name),
                _ => return None,
            })
        })
        .collect::<Option<_>>()?;
    placed(html, &inputs).then_some(inputs)
}

/// Every mention finds its `@name`. Asked again after `outgoing_html`: a picture in place of its
/// `:name:` can take away the character that opened the mention, as in "x:wave:@Ada".
pub(super) fn placed(html: &str, mentions: &[MentionInput]) -> bool {
    apply_mentions(html, mentions).1.len() == mentions.len()
}

/// `q` of the query, or `None` when it is too long to be typed.
fn search_query(uri: &Uri) -> Option<String> {
    let q = query(uri, "q").unwrap_or_default();
    (q.chars().count() <= MAX_QUERY_CHARS).then_some(q)
}

/// `GET /api/chats/{id}/mentions?q=` → `[{ "kind", "id", "name", "detail" }]`, at most 8.
async fn mentions(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    uri: Uri,
) -> Response {
    let Some(q) = search_query(&uri) else {
        return error(StatusCode::BAD_REQUEST, "q");
    };
    if state.demo {
        return json(demo_mentions(&chat_id, &q));
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.mention_list(&chat_id, &q, MENTION_HITS).await {
        Ok(found) => json(found.iter().map(mention_json).collect()),
        Err(problem) => write_failed("mention search", &problem),
    }
}

fn mention_json(candidate: &MentionCandidate) -> Value {
    let (kind, id, detail) = match candidate {
        MentionCandidate::Person(person) => {
            let detail = [&person.job_title, &person.mail]
                .into_iter()
                .flatten()
                .find(|detail| !detail.is_empty());
            ("user", &person.user_id, detail.map_or("", String::as_str))
        }
        MentionCandidate::Channel { channel_id, .. } => ("channel", channel_id, ""),
        MentionCandidate::Team { team_id, .. } => ("team", team_id, ""),
        MentionCandidate::Everyone { chat_id } => ("everyone", chat_id, ""),
        MentionCandidate::Tag { tag_id, .. } => ("tag", tag_id, ""),
        MentionCandidate::Bot {
            bot_id,
            description,
            ..
        } => ("bot", bot_id, description.as_deref().unwrap_or_default()),
    };
    json!({"kind": kind, "id": id, "name": candidate.display_name(), "detail": detail})
}

/// Invented people of the demo, and Everyone of the chat.
fn demo_mentions(chat: &str, q: &str) -> Value {
    let person = |id: &str, name: &str, job: Option<&str>, mail: Option<&str>| {
        MentionCandidate::Person(PersonCandidate {
            user_id: id.to_owned(),
            display_name: name.to_owned(),
            mail: mail.map(str::to_owned),
            job_title: job.map(str::to_owned),
            source: PersonSource::Member,
        })
    };
    let all = [
        MentionCandidate::Everyone {
            chat_id: chat.to_owned(),
        },
        person("demo-ann", "Ann Other", Some("Product Manager"), None),
        person("demo-ben", "Ben Sample", None, Some("ben@example.com")),
        person("demo-cleo", "Cleo Example", None, None),
    ];
    let q = q.trim().trim_start_matches('@').to_lowercase();
    all.iter()
        .filter(|candidate| candidate.display_name().to_lowercase().contains(&q))
        .take(MENTION_HITS)
        .map(mention_json)
        .collect()
}

/// Teams HTML as the plain text a page shows.
pub(super) fn plain_text(html: &str) -> String {
    Draft::from_spans(&html_to_spans(html))
        .trimmed()
        .plain_text()
}

#[derive(Deserialize)]
struct RewriteAsk {
    text: String,
    action: String,
    prompt: Option<String>,
}

fn compose_action(action: &str, prompt: Option<&str>) -> Option<ComposeAction> {
    Some(match action {
        "rewrite" => ComposeAction::Rewrite,
        "proofread" => ComposeAction::Proofread,
        "concise" => ComposeAction::Adjust(ComposeAdjustment::Concise),
        "longer" => ComposeAction::Adjust(ComposeAdjustment::Longer),
        "casual" => ComposeAction::Adjust(ComposeAdjustment::Casual),
        "professional" => ComposeAction::Adjust(ComposeAdjustment::Professional),
        "confident" => ComposeAction::Adjust(ComposeAdjustment::Confident),
        "enthusiastic" => ComposeAction::Adjust(ComposeAdjustment::Enthusiastic),
        "custom" => {
            let prompt = prompt?.trim();
            if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT_CHARS {
                return None;
            }
            ComposeAction::Custom(prompt.to_owned())
        }
        _ => return None,
    })
}

/// Copilot answers without a licence as it does for a refused token: HTTP 401 or 403, or an
/// "Unauthorized" error in its socket answer (`compose_copilot::failure_reason`).
pub(super) fn copilot_refused(problem: &teams_core::Error) -> bool {
    use teams_core::Error;
    match problem {
        Error::Graph(graph::Error::Session(session::Error::Api { status, .. })) => {
            matches!(status, 401 | 403)
        }
        Error::Folders(text) => ["Unauthorized", "Forbidden", "icens"]
            .iter()
            .any(|word| text.contains(word)),
        Error::Unsupported(_) => true,
        _ => false,
    }
}

/// `POST /api/chats/{id}/rewrite` `{ "text", "action", "prompt"? }` → `{ "text" }`, Copilot's
/// proposal. Nothing is written: the page replaces the draft only when asked.
async fn rewrite(
    State(state): State<Arc<WebState>>,
    Path(chat_id): Path<String>,
    body: Bytes,
) -> Response {
    let Ok(ask) = serde_json::from_slice::<RewriteAsk>(&body) else {
        return error(StatusCode::BAD_REQUEST, "text");
    };
    let text = ask.text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
        return error(StatusCode::BAD_REQUEST, "text");
    }
    let Some(action) = compose_action(&ask.action, ask.prompt.as_deref()) else {
        return error(StatusCode::BAD_REQUEST, "action");
    };
    if state.demo {
        return json(json!({ "text": demo_rewrite(text) }));
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let html = Draft::from_markdown(text).to_html();
    match teams.rewrite(&chat_id, &html, action).await {
        Ok(proposal) => json(json!({ "text": plain_text(&proposal) })),
        Err(problem) if copilot_refused(&problem) => {
            log::info!("web rewrite refused: {}", crate::loggable(&problem));
            error(StatusCode::FORBIDDEN, "copilot off")
        }
        Err(problem) => write_failed("rewrite", &problem),
    }
}

/// As the desktop demo (`demo_rewrite` in `views/composer/rewrite.rs`): the draft, tidied.
fn demo_rewrite(text: &str) -> String {
    let trimmed = text.trim().trim_end_matches(['.', '!', '?']);
    let mut characters = trimmed.chars();
    let capitalized: String = characters
        .next()
        .map(|first| first.to_uppercase().chain(characters).collect())
        .unwrap_or_default();
    format!("{capitalized}.")
}

#[cfg(test)]
mod tests {
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::{CHAT, Fake};
    use crate::web::testing::{
        LIVE, demo_store, get, get_json, post, start, start_demo, start_live, write,
    };

    #[tokio::test]
    async fn empty_or_huge_text_is_400() {
        let (addr, cookie) = start(demo_store()).await;
        let huge = format!(r#"{{"text":"{}"}}"#, "a".repeat(MAX_TEXT_CHARS + 1));
        for body in [
            r#"{"text":""}"#,
            r#"{"text":"  \n"}"#,
            "{}",
            "nope",
            huge.as_str(),
        ] {
            let (status, _) =
                write(addr, "POST", "/api/chats/demo-1/messages", &cookie, body).await;
            assert!(status.starts_with("HTTP/1.1 400"), "{status}");
        }
        // The limit itself is fine: it only fails later, for lack of Teams.
        let limit = format!(r#"{{"text":"{}"}}"#, "é".repeat(MAX_TEXT_CHARS));
        let (status, _) = write(addr, "POST", "/api/chats/demo-1/messages", &cookie, &limit).await;
        assert!(status.starts_with("HTTP/1.1 503"), "{status}");
    }

    #[tokio::test]
    async fn a_send_is_sent_not_sent_or_maybe_sent() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let hi = r#"{"text":"hi"}"#;
        for (answer, status, body) in [
            (Some(403), "HTTP/1.1 502", r#"{"error":"not sent"}"#),
            (Some(500), "HTTP/1.1 504", r#"{"error":"maybe sent"}"#),
            (Some(0), "HTTP/1.1 504", r#"{"error":"maybe sent"}"#),
            (None, "HTTP/1.1 201", r#"{"id":"1727203440000"}"#),
        ] {
            let before = fake.calls().len();
            *fake.failing_post.lock().unwrap() = answer;
            let (got, text) = post(addr, &cookie, "messages", hi).await;
            assert!(got.starts_with(status), "{answer:?}: {got}");
            assert_eq!(text, body);
            let posts = fake.calls()[before..]
                .iter()
                .filter(|call| call.starts_with("chatsvc post"))
                .count();
            assert_eq!(posts, 1, "{answer:?} is never tried again");
        }
        let sent = store.messages(CHAT, None, 5).unwrap();
        assert_eq!(sent.len(), 1);
    }

    /// Chrome was seen to post three times on a connection that broke before the answer.
    #[tokio::test]
    async fn a_repeated_request_sends_once() {
        let fake = Arc::new(Fake::default());
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.post_gate.lock().unwrap() = Some(gate.clone());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let body = r#"{"text":"hi","id":"one"}"#;
        let release = async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            gate.notify_one();
        };
        let (first, repeated, ()) = tokio::join!(
            post(addr, &cookie, "messages", body),
            post(addr, &cookie, "messages", body),
            release
        );
        assert!(first.0.starts_with("HTTP/1.1 201"), "{}", first.0);
        assert_eq!(first, repeated);
        assert_eq!(first, post(addr, &cookie, "messages", body).await);
        assert_eq!(fake.chatsvc_posts.lock().unwrap().len(), 1);
        // The same text again on purpose is a new message.
        post(addr, &cookie, "messages", r#"{"text":"hi","id":"two"}"#).await;
        assert_eq!(fake.chatsvc_posts.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_dropped_connection_does_not_cancel_a_send() {
        let fake = Arc::new(Fake::default());
        let gate = Arc::new(tokio::sync::Notify::new());
        *fake.post_gate.lock().unwrap() = Some(gate.clone());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let phone =
            tokio::spawn(async move { post(addr, &cookie, "messages", r#"{"text":"hi"}"#).await });
        let wait = std::time::Duration::from_millis(20);
        while fake.post_gate.lock().unwrap().is_some() {
            tokio::time::sleep(wait).await;
        }
        phone.abort();
        assert!(phone.await.is_err());
        tokio::time::sleep(wait * 5).await;
        gate.notify_one();
        for _ in 0..100 {
            if !store.messages(CHAT, None, 5).unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(wait).await;
        }
        panic!("the message was not sent and stored");
    }

    /// What `custom_emoji::outgoing_html` names goes out as the message's `amsreferences`.
    #[tokio::test]
    async fn the_ams_objects_of_a_message_are_sent_with_it() {
        let fake = Arc::new(Fake::default());
        let engine = crate::web::fake::chat_engine(&fake, SyncConfig::default()).await;
        let ams = ["0-weu-d1-0123".to_owned()];
        let extras = MessageExtras {
            ams_references: ams.to_vec(),
            ..MessageExtras::default()
        };
        Calls::send(&engine, CHAT, "<p>hi</p>", &[], &extras)
            .await
            .unwrap();
        Calls::send(&engine, CHAT, "<p>hi</p>", &[], &MessageExtras::default())
            .await
            .unwrap();
        assert_eq!(*fake.ams_sent.lock().unwrap(), [ams.to_vec(), Vec::new()]);
    }

    #[tokio::test]
    async fn a_mention_goes_out_only_when_its_name_is_in_the_text() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let mention = |text: &str, kind: &str| {
            format!(
                r#"{{"text":"{text}","mentions":[{{"kind":"{kind}","id":"user-ada","text":"Ada Example"}}]}}"#
            )
        };
        for body in [
            mention("hi Ada Example", "user"),
            mention("hi @Ada", "user"),
            // Not bold for a space before the closing mark: the `@` follows a literal `*`.
            mention("**@Ada Example **", "user"),
            mention("`@Ada Example`", "user"),
            mention("hi @Ada Example", "robot"),
        ] {
            assert_eq!(
                post(addr, &cookie, "messages", &body).await.1,
                r#"{"error":"mentions"}"#,
                "{body}"
            );
        }
        let many: Vec<String> = (0..=MAX_MENTIONS)
            .map(|_| r#"{"kind":"user","id":"u","text":"A"}"#.to_owned())
            .collect();
        let body = format!(r#"{{"text":"@A","mentions":[{}]}}"#, many.join(","));
        assert_eq!(
            post(addr, &cookie, "messages", &body).await.1,
            r#"{"error":"mentions"}"#
        );
        // Two people of one name, one place: neither may take the other's.
        let two = |text: &str| {
            format!(
                r#"{{"text":"{text}","mentions":[{{"kind":"user","id":"a1","text":"Ada"}},{{"kind":"user","id":"a2","text":"Ada"}}]}}"#
            )
        };
        assert_eq!(
            post(addr, &cookie, "messages", &two("**@Ada **and @Ada"))
                .await
                .1,
            r#"{"error":"mentions"}"#
        );
        assert!(fake.chatsvc_posts.lock().unwrap().is_empty());
        // As the page's Bold writes it.
        for body in [
            mention("**@Ada Example** ", "user"),
            two("**@Ada** and @Ada"),
        ] {
            let (status, _) = post(addr, &cookie, "messages", &body).await;
            assert!(status.starts_with("HTTP/1.1 201"), "{body}: {status}");
        }
        let posts = fake.chatsvc_posts.lock().unwrap();
        assert!(
            posts[0].1.contains("schema.skype.com/Mention"),
            "{}",
            posts[0].1
        );
        assert_eq!(posts[1].1.matches("schema.skype.com/Mention").count(), 2);
    }

    #[test]
    fn a_picture_can_take_the_place_of_a_mention() {
        let ada = [MentionInput::user("u", "Ada")];
        assert!(placed("<p>x:wave:@Ada</p>", &ada));
        assert!(!placed("<p>x<img alt=\":wave:\">@Ada</p>", &ada));
        assert!(placed("<p>x <img alt=\":wave:\">@Ada</p>", &ada));
    }

    #[tokio::test]
    async fn the_at_list_is_invented_in_the_demo_and_the_chat_members_live() {
        let (addr, cookie) = start_demo().await;
        let all = get_json(addr, "/api/chats/demo-1/mentions?q=", &cookie).await;
        assert_eq!(all.as_array().unwrap().len(), 4);
        assert_eq!(all[0]["kind"], "everyone");
        assert_eq!(all[0]["id"], "demo-1");
        let ann = get_json(addr, "/api/chats/demo-1/mentions?q=ann", &cookie).await;
        assert_eq!(
            ann,
            json!([{"kind": "user", "id": "demo-ann", "name": "Ann Other", "detail": "Product Manager"}])
        );
        let ben = get_json(addr, "/api/chats/demo-1/mentions?q=%40BEN", &cookie).await;
        assert_eq!(ben[0]["detail"], "ben@example.com");
        let long = format!("/api/chats/demo-1/mentions?q={}", "a".repeat(201));
        assert!(
            get(addr, &long, &cookie)
                .await
                .0
                .starts_with("http/1.1 400")
        );

        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let found = get_json(addr, &format!("{LIVE}/mentions?q=ada"), &cookie).await;
        assert_eq!(found[0]["name"], "Ada Example", "{found}");
        assert_eq!(found[0]["kind"], "user");
    }

    #[tokio::test]
    async fn rewrite_answers_plain_text_and_says_when_copilot_is_off() {
        let (addr, cookie) = start_demo().await;
        let path = "/api/chats/demo-1/rewrite";
        let (status, body) = write(
            addr,
            "POST",
            path,
            &cookie,
            r#"{"text":"see you soon!","action":"casual"}"#,
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(body, r#"{"text":"See you soon."}"#);
        for (ask, code) in [
            (r#"{"text":"hi","action":"shout"}"#, "action"),
            (r#"{"text":"hi","action":"custom"}"#, "action"),
            (r#"{"text":" ","action":"rewrite"}"#, "text"),
        ] {
            let (status, body) = write(addr, "POST", path, &cookie, ask).await;
            assert!(status.starts_with("HTTP/1.1 400"), "{ask}: {status}");
            assert_eq!(body, format!(r#"{{"error":"{code}"}}"#));
        }
        // The fake Teams has no Copilot, as an account without the licence.
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let ask = r#"{"text":"hi","action":"custom","prompt":"in French"}"#;
        let (status, body) = post(addr, &cookie, "rewrite", ask).await;
        assert!(status.starts_with("HTTP/1.1 403"), "{status}");
        assert_eq!(body, r#"{"error":"copilot off"}"#);
    }

    #[test]
    fn a_copilot_answer_becomes_plain_text() {
        assert_eq!(
            plain_text("<p>Hello <b>there</b></p><p>Second line</p>"),
            "Hello there\nSecond line"
        );
    }

    /// The toolbar of the page writes markdown. Only the forms that come out as Teams HTML here
    /// are offered there.
    #[test]
    fn the_toolbar_markdown_becomes_teams_html() {
        for (markdown, expected) in [
            ("**b**", "<b>b</b>"),
            ("_i_", "<i>i</i>"),
            ("~~s~~", "<s>s</s>"),
            ("`c`", "<code>c</code>"),
            ("```\nfn main() {}\n```", "<pre"),
            ("- a\n- b", "<ul><li>a</li><li>b</li></ul>"),
            ("1. a\n2. b", "<ol><li>a</li><li>b</li></ol>"),
            ("> q", "<blockquote>"),
            ("[t](https://x.y)", "<a href=\"https://x.y\""),
            ("| a | b |\n| --- | --- |\n| 1 | 2 |", "<table"),
        ] {
            let html = Draft::from_markdown(markdown).to_html();
            assert!(html.contains(expected), "{markdown:?} gave {html}");
        }
    }
}
