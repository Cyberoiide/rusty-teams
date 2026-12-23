//! Read-only mail: the folders, a page of mails, one mail, its body as a sandboxed document of
//! its own, and its file attachments. Everything reads with `Mail.Read` through Graph: nothing
//! marks mail read, flags, moves or sends it. Logs carry Graph status codes only.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION};
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, Duration, SubsecRound, Utc};
use graph::{Graph, MailAddress, MailAttachment, MailFolder, MailMessage, MailSummary};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use super::for_engines;
use crate::web::WebState;
use crate::web::api::{error, json, not_found, query, refused, time};
use crate::web::teams::Failure;

const PAGE: usize = 25;
const MAX_ID_BYTES: usize = 512;
const DEFAULT_FOLDER: &str = "inbox";
const BASE: &str = r#"<base target="_blank">"#;
/// A mail body is someone else's HTML: a document of its own with no scripts, no forms and no
/// network, framed only by this app, its links opening outside it.
const BODY_HEADERS: [(&str, &str); 7] = [
    ("content-type", "text/html; charset=utf-8"),
    (
        "content-security-policy",
        "sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; \
         style-src 'unsafe-inline'; img-src data:; form-action 'none'; frame-ancestors 'self'",
    ),
    ("x-frame-options", "SAMEORIGIN"),
    ("referrer-policy", "no-referrer"),
    ("x-content-type-options", "nosniff"),
    ("cache-control", "no-store"),
    ("cross-origin-resource-policy", "same-origin"),
];
/// An attachment is only ever saved, never shown as a page.
const ATTACHMENT_HEADERS: [(&str, &str); 4] = [
    ("content-type", "application/octet-stream"),
    ("x-content-type-options", "nosniff"),
    ("cache-control", "no-store"),
    ("content-security-policy", "default-src 'none'; sandbox"),
];

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        // Ids go in the query: they hold `/`, which a proxy may refuse or rewrite as `%2F`.
        Router::new()
            .route("/api/mail", get(list))
            .route("/api/mail/folders", get(folders))
            .route("/api/mail/message", get(message))
            .route("/api/mail/body", get(body))
            .route("/api/mail/attachment", get(attachment))
            .layer(map_response(|mut answer: Response| async move {
                answer
                    .headers_mut()
                    .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                answer
            }))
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

fn graph(state: &WebState) -> Result<Graph, Response> {
    let session = state.session.get();
    session
        .map(|session| Graph::new(session.clone()))
        .ok_or_else(|| refused(Failure::NotSignedIn))
}

/// The answer to a failed Graph read. Its text can quote URLs or mail, so only the status is
/// logged.
fn graph_failed(problem: graph::Error) -> Response {
    use ::session::Error as Session;
    match &problem {
        graph::Error::Session(inner) if crate::needs_sign_in(inner) => {
            return refused(Failure::NotSignedIn);
        }
        graph::Error::Session(Session::Api { status: 404, .. }) => return not_found(),
        // Only `mail_attachment` says these: an attached mail or link, or a file past the cap.
        graph::Error::Download(reason) if reason.contains("too large") => {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "too large");
        }
        graph::Error::Download(_) => return not_found(),
        graph::Error::Session(Session::Api { status, .. }) => {
            log::warn!("mail: Graph answered {status}");
        }
        graph::Error::Session(_) => log::warn!("mail: Graph session failed"),
        graph::Error::Parse(_) => log::warn!("mail: unexpected Graph answer"),
        _ => log::warn!("mail: Graph read failed"),
    }
    error(StatusCode::BAD_GATEWAY, "mail")
}

/// The id of `key` in the query: 400 when it is missing or longer than `MAX_ID_BYTES`.
fn id_of(uri: &Uri, key: &str) -> Result<String, Response> {
    query(uri, key)
        .filter(|id| !id.is_empty() && id.len() <= MAX_ID_BYTES)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "id"))
}

/// `GET /api/mail/folders` → `{"folders": [{"id", "name", "wellKnown", "unread", "total"}]}`
async fn folders(State(state): State<Arc<WebState>>) -> Response {
    let folders = if state.demo {
        demo_folders()
    } else {
        let read = match graph(&state) {
            Ok(graph) => graph.mail_folders().await,
            Err(answer) => return answer,
        };
        match read {
            Ok(folders) => folders,
            Err(problem) => return graph_failed(problem),
        }
    };
    let folders: Vec<Value> = folders
        .iter()
        .map(|folder| {
            json!({
                "id": folder.id,
                "name": folder.name,
                "wellKnown": folder.well_known,
                "unread": folder.unread,
                "total": folder.total,
                "parent": folder.parent,
            })
        })
        .collect();
    json(json!({ "folders": folders }))
}

/// `GET /api/mail?folder=<well-known name or id>&before=<RFC 3339>` → `{"messages", "more"}`,
/// newest first.
async fn list(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let folder = query(&uri, "folder")
        .filter(|folder| !folder.is_empty())
        .unwrap_or_else(|| DEFAULT_FOLDER.to_owned());
    if folder.len() > MAX_ID_BYTES {
        return error(StatusCode::BAD_REQUEST, "folder");
    }
    let before = match query(&uri, "before") {
        None => None,
        Some(text) => match DateTime::parse_from_rfc3339(&text) {
            Ok(before) => Some(before.to_utc()),
            Err(_) => return error(StatusCode::BAD_REQUEST, "before"),
        },
    };
    // shortcut: mails with the same received second as the page's last are skipped, upgrade to @odata.nextLink if it matters
    let page = if state.demo {
        match demo_page(&folder, before) {
            Some(page) => page,
            None => return not_found(),
        }
    } else {
        let read = match graph(&state) {
            Ok(graph) => graph.mail_messages(&folder, before, PAGE).await,
            Err(answer) => return answer,
        };
        match read {
            Ok(page) => page,
            Err(problem) => return graph_failed(problem),
        }
    };
    let messages: Vec<Value> = page.iter().map(summary_json).collect();
    json(json!({"messages": messages, "more": page.len() >= PAGE}))
}

fn address_json(address: &MailAddress) -> Value {
    json!({"name": address.name, "address": address.address})
}

fn summary_json(summary: &MailSummary) -> Value {
    json!({
        "id": summary.id,
        "subject": summary.subject,
        "from": summary.from.as_ref().map(address_json),
        "received": summary.received.map(time),
        "preview": summary.preview,
        "isRead": summary.is_read,
        "hasAttachments": summary.has_attachments,
    })
}

async fn read_message(state: &WebState, uri: &Uri) -> Result<MailMessage, Response> {
    let id = id_of(uri, "id")?;
    let id = id.as_str();
    if state.demo {
        return demo_mails()
            .into_iter()
            .find(|mail| mail.summary.id == id)
            .ok_or_else(not_found);
    }
    graph(state)?.mail_message(id).await.map_err(graph_failed)
}

/// `GET /api/mail/message?id=`: the mail without its body, which `body` serves.
async fn message(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let mail = match read_message(&state, &uri).await {
        Ok(mail) => mail,
        Err(answer) => return answer,
    };
    let summary = &mail.summary;
    let attachments: Vec<Value> = mail
        .attachments
        .iter()
        .map(|attachment| {
            json!({
                "id": attachment.id,
                "name": attachment.name,
                "size": attachment.size,
                "contentType": attachment.content_type,
                "inline": attachment.inline,
                "file": attachment.file,
            })
        })
        .collect();
    json(json!({
        "id": summary.id,
        "subject": summary.subject,
        "from": summary.from.as_ref().map(address_json),
        "to": mail.to.iter().map(address_json).collect::<Vec<_>>(),
        "cc": mail.cc.iter().map(address_json).collect::<Vec<_>>(),
        "received": summary.received.map(time),
        "isRead": summary.is_read,
        "hasAttachments": summary.has_attachments,
        "attachments": attachments,
    }))
}

/// `GET /api/mail/body?id=`: the body as its own document, under `BODY_HEADERS`.
async fn body(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    match read_message(&state, &uri).await {
        // Parsing a hostile body can take a while: never on a worker of the runtime.
        Ok(mail) => match tokio::task::spawn_blocking(move || body_document(&mail)).await {
            Ok(document) => (BODY_HEADERS, document).into_response(),
            Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "mail"),
        },
        Err(answer) => answer,
    }
}

fn body_document(mail: &MailMessage) -> String {
    let plain;
    let body = if !mail.html {
        &mail.body
    } else if let Some(html) = inert(&mail.body) {
        return format!("{BASE}{html}");
    } else {
        plain = agent_source::mail_text(&mail.body);
        &plain
    };
    let text: String = body
        .chars()
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\'' => "&#39;".to_owned(),
            c => c.to_string(),
        })
        .collect();
    format!(
        "{BASE}<pre style=\"white-space:pre-wrap;overflow-wrap:anywhere;font-family:inherit;margin:0\">{text}</pre>"
    )
}

/// `GET /api/mail/attachment?id=&aid=`: the bytes of a file attachment, to save.
async fn attachment(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let (id, aid) = match (id_of(&uri, "id"), id_of(&uri, "aid")) {
        (Ok(id), Ok(aid)) => (id, aid),
        (Err(answer), _) | (_, Err(answer)) => return answer,
    };
    let (attachment, bytes) = if state.demo {
        let Some(found) = demo_mails()
            .into_iter()
            .find(|mail| mail.summary.id == id)
            .and_then(|mail| mail.attachments.into_iter().find(|file| file.id == aid))
            .filter(|attachment| attachment.file)
        else {
            return not_found();
        };
        (found, DEMO_AGENDA.to_vec())
    } else {
        let read = match graph(&state) {
            Ok(graph) => graph.mail_attachment(&id, &aid).await,
            Err(answer) => return answer,
        };
        match read {
            Ok((attachment, file)) => (attachment, file.bytes),
            Err(problem) => return graph_failed(problem),
        }
    };
    let disposition = HeaderValue::from_str(&disposition(&attachment.name))
        .unwrap_or(HeaderValue::from_static("attachment"));
    (
        ATTACHMENT_HEADERS,
        [(CONTENT_DISPOSITION, disposition)],
        bytes,
    )
        .into_response()
}

/// Elements that fetch, navigate, submit or set the base of links even in the sandbox, as some
/// browser may: they go, whatever the CSP would do.
/// `math`, `svg`, `noscript` and the other raw-text or foreign parts go too: the browser's own
/// parse of them can turn text back into markup (mutation XSS).
const STRIPPED: [&str; 17] = [
    "meta", "link", "base", "iframe", "frame", "frameset", "object", "embed", "form", "script",
    "portal", "math", "svg", "noscript", "noembed", "noframes", "template",
];
/// `inert` again on its own output finds nothing more by then, or the mail is shown as text.
const INERT_ROUNDS: usize = 3;
const STRIPPED_ATTRIBUTES: [&str; 3] = ["srcset", "imagesrcset", "ping"];

/// [`inert_once`] until its output stops changing; `None` when it still changes after
/// [`INERT_ROUNDS`], as a serialisation that parses into something else would.
fn inert(html: &str) -> Option<String> {
    let deadline = std::time::Instant::now() + PARSE_BUDGET;
    let mut out = inert_once(html, deadline)?;
    for _ in 0..INERT_ROUNDS {
        let next = inert_once(&out, deadline)?;
        if next == out {
            return Some(out);
        }
        out = next;
    }
    None
}

/// The mail's HTML without [`STRIPPED`] elements and attributes, parsed as a browser would.
fn inert_once(html: &str, deadline: std::time::Instant) -> Option<String> {
    let mut document = parse_bounded(html, deadline)?;
    let ids: Vec<_> = document.tree.nodes().map(|node| node.id()).collect();
    for id in ids {
        let Some(mut node) = document.tree.get_mut(id) else {
            continue;
        };
        let scraper::Node::Element(element) = node.value() else {
            continue;
        };
        if STRIPPED.contains(&element.name()) {
            node.detach();
            continue;
        }
        element.attrs = std::mem::take(&mut element.attrs)
            .into_iter()
            // The serialiser leaves `<` and `>` in values as they are: markup there never draws.
            .filter(|(name, value)| {
                !STRIPPED_ATTRIBUTES.contains(&&*name.local) && !value.contains(['<', '>'])
            })
            .collect();
    }
    let out = document.html();
    (out.len() <= MAX_GROWTH * html.len() + 4096).then_some(out)
}

/// html5ever is quadratic on some shapes (deep nesting, many unclosed `<b>` reopened for each
/// line): past these the mail is shown as text instead.
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_NODES: usize = 100_000;
const MAX_FORMATTING_TAGS: usize = 2_000;
const MAX_GROWTH: usize = 4;
/// For every pass of [`inert`] together.
const PARSE_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);
/// Small enough that one chunk cannot grow the tree far past `MAX_NODES`.
const PARSE_CHUNK: usize = 1024;
/// The elements html5ever opens again for each new text: they bound what one chunk can add.
const FORMATTING: [&str; 14] = [
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u",
];

/// Start tags of [`FORMATTING`] elements, counted on the text: anything that looks like one.
fn formatting_tags(html: &str) -> usize {
    let bytes = html.as_bytes();
    html.match_indices('<')
        .filter(|(at, _)| {
            let rest = &bytes[at + 1..];
            FORMATTING.iter().any(|tag| {
                rest.len() > tag.len()
                    && rest[..tag.len()].eq_ignore_ascii_case(tag.as_bytes())
                    && matches!(
                        rest[tag.len()],
                        b' ' | b'>' | b'/' | b'\t' | b'\n' | b'\r' | 0x0c
                    )
            })
        })
        .count()
}

/// The parsed document, or `None` past one of the limits above.
fn parse_bounded(html: &str, deadline: std::time::Instant) -> Option<scraper::Html> {
    use html5ever::tendril::{StrTendril, TendrilSink};
    if html.len() > MAX_BODY_BYTES || formatting_tags(html) > MAX_FORMATTING_TAGS {
        return None;
    }
    let sink = scraper::HtmlTreeSink::new(scraper::Html::new_document());
    let mut parser = html5ever::driver::parse_document(sink, Default::default());
    let mut rest = html;
    while !rest.is_empty() {
        let mut end = rest.len().min(PARSE_CHUNK);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (chunk, tail) = rest.split_at(end);
        parser.process(StrTendril::from_slice(chunk));
        rest = tail;
        // `nodes()` knows its length: every node made so far, at no cost.
        let nodes = parser.tokenizer.sink.sink.0.borrow().tree.nodes().len();
        if nodes > MAX_NODES || std::time::Instant::now() > deadline {
            return None;
        }
    }
    Some(parser.finish())
}

/// `attachment` with an ASCII `filename` for old clients and the real name in `filename*`.
fn disposition(name: &str) -> String {
    let name = if name.is_empty() { "attachment" } else { name };
    let ascii: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | ';' => '_',
            ' '..='~' => c,
            _ => '_',
        })
        .collect();
    let encoded = utf8_percent_encode(name, NON_ALPHANUMERIC);
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

const DEMO_AGENDA: &[u8] = b"Planning day\n09:30 Coffee\n10:00 Roadmap review\n12:00 Lunch\n";
/// A 1x1 PNG.
const DEMO_PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
const DEMO_HOSTILE: &str = r#"<html><head>
<meta http-equiv="refresh" content="0;url=/api/mail-hostile/refresh">
<link rel="stylesheet" href="/api/mail-hostile/css">
<link rel="dns-prefetch" href="//tracker.example">
<link rel="preconnect" href="https://tracker.example">
<link rel="prefetch" href="/api/mail-hostile/prefetch">
<base href="https://tracker.example/">
<script>fetch("/api/mail-hostile/script"); parent.document.title = "pwned";</script>
</head><body>
<p>Your account will be closed today. Verify your password below.</p>
<img src="/api/mail-hostile/onerror-target" onerror="fetch('/api/mail-hostile/onerror')">
<img src="https://tracker.example/pixel.gif" width="1" height="1">
<img src="/api/mail-hostile/pixel">
<form id="verify" action="/api/mail-hostile/form" method="post">
<input type="password" name="password"><button type="submit">Verify</button>
</form>
<script>document.getElementById("verify").submit();</script>
<img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" srcset="/api/mail-hostile/srcset 2x">
<iframe src="/api/mail-hostile/iframe"></iframe>
<object data="/api/mail-hostile/object"></object>
<embed src="/api/mail-hostile/embed">
<p><a href="https://example.com/" ping="/api/mail-hostile/ping">Read our help page</a></p>
<math><mtext><table><mglyph><style><!--</style><img title="--&gt;&lt;/mglyph&gt;&lt;link rel=prefetch href=/api/mail-hostile/mxss&gt;">
<noscript><p title="</noscript><link rel=stylesheet href=/api/mail-hostile/noscript>"></noscript>
</body></html>"#;

fn demo_folders() -> Vec<MailFolder> {
    let folder = |id: &str, name: &str, well_known, unread, total| MailFolder {
        id: id.to_owned(),
        name: name.to_owned(),
        well_known,
        unread,
        total,
        parent: None,
        has_children: false,
    };
    vec![
        folder("demo-folder-inbox", "Inbox", Some("inbox"), 2, 4),
        folder("demo-folder-drafts", "Drafts", Some("drafts"), 0, 0),
        folder("demo-folder-sent", "Sent Items", Some("sentitems"), 0, 0),
        folder(
            "demo-folder-deleted",
            "Deleted Items",
            Some("deleteditems"),
            0,
            0,
        ),
        folder("demo-folder-archive", "Archive", Some("archive"), 0, 0),
        folder("demo-folder-projects", "Projects", None, 0, 0),
    ]
}

/// The demo mails all sit in the inbox; `None` for a folder the demo has not.
fn demo_page(folder: &str, before: Option<DateTime<Utc>>) -> Option<Vec<MailSummary>> {
    let found = demo_folders()
        .into_iter()
        .find(|known| known.id == folder || known.well_known == Some(folder))?;
    if found.well_known != Some("inbox") {
        return Some(Vec::new());
    }
    let page = demo_mails()
        .into_iter()
        .map(|mail| mail.summary)
        .filter(|mail| before.is_none_or(|before| mail.received.is_some_and(|at| at < before)))
        .take(PAGE)
        .collect();
    Some(page)
}

/// Newest first, at times relative to now so the list shows today and yesterday.
fn demo_mails() -> Vec<MailMessage> {
    let now = Utc::now().trunc_subsecs(0);
    let me = MailAddress {
        name: "You".to_owned(),
        address: "you@example.com".to_owned(),
    };
    let mail =
        |n: u32, minutes: i64, from: (&str, &str), subject: &str, preview: &str| MailMessage {
            summary: MailSummary {
                id: format!("demo-mail-{n}"),
                subject: subject.to_owned(),
                from: Some(MailAddress {
                    name: from.0.to_owned(),
                    address: from.1.to_owned(),
                }),
                received: Some(now - Duration::minutes(minutes)),
                preview: preview.to_owned(),
                is_read: true,
                has_attachments: false,
            },
            to: vec![me.clone()],
            html: true,
            ..MailMessage::default()
        };
    let mut newsletter = mail(
        1,
        12,
        ("Ada Example", "ada@example.com"),
        "Team newsletter: December",
        "This month: the new office plants, the winter party and who joined us.",
    );
    newsletter.summary.is_read = false;
    newsletter.body = format!(
        "<h2 style=\"color:#5b5fc7\">Team newsletter</h2>\
         <p>This month: the new office plants, the winter party and who joined us.</p>\
         <table style=\"border-collapse:collapse\">\
         <tr><th style=\"text-align:left;padding:4px\">When</th><th style=\"text-align:left;padding:4px\">What</th></tr>\
         <tr><td style=\"padding:4px\">Monday</td><td style=\"padding:4px\">Plant care workshop</td></tr>\
         <tr><td style=\"padding:4px\">Friday</td><td style=\"padding:4px\">Winter party</td></tr>\
         </table>\
         <p><img src=\"data:image/png;base64,{DEMO_PIXEL}\" width=\"16\" height=\"16\" alt=\"\"> See you there!</p>"
    );
    let mut agenda = mail(
        2,
        95,
        ("Ben Sample", "ben@example.com"),
        "Agenda for the planning day",
        "Hi, the agenda is attached.",
    );
    agenda.html = false;
    agenda.summary.has_attachments = true;
    agenda.cc = vec![MailAddress {
        name: "Cleo Example".to_owned(),
        address: "cleo@example.com".to_owned(),
    }];
    agenda.body =
        "Hi,\n\nthe agenda is attached. Topics <draft> & ideas welcome, \"any\" time.\n\nBen"
            .to_owned();
    agenda.attachments = vec![
        MailAttachment {
            id: "demo-attachment-agenda".to_owned(),
            name: "agenda.txt".to_owned(),
            size: DEMO_AGENDA.len() as u64,
            content_type: Some("text/plain".to_owned()),
            inline: false,
            file: true,
        },
        MailAttachment {
            id: "demo-attachment-forwarded".to_owned(),
            name: "Forwarded message".to_owned(),
            size: 2048,
            content_type: Some("message/rfc822".to_owned()),
            inline: false,
            file: false,
        },
    ];
    let mut hostile = mail(
        3,
        4 * 60,
        ("IT Helpdesk", "helpdesk@example.com"),
        "Action required: verify your account",
        "Your account will be closed today. Verify your password below.",
    );
    hostile.summary.is_read = false;
    hostile.body = DEMO_HOSTILE.to_owned();
    let mut reply = mail(
        4,
        27 * 60,
        ("Cleo Example", "cleo@example.com"),
        "Re: Lunch on Thursday?",
        "Sounds good, see you at noon.",
    );
    reply.body = "<p>Sounds good, see you at noon.</p>\
         <blockquote style=\"border-left:2px solid #ccc;margin:0;padding-left:8px\">\
         <p>Lunch on Thursday? The new place on the corner.</p></blockquote>"
        .to_owned();
    vec![newsletter, agenda, hostile, reply]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::testing::{get, get_json, start_demo};

    fn ids(page: &Value) -> Vec<&str> {
        page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|mail| mail["id"].as_str().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn folders_come_in_outlook_order() {
        let (addr, cookie) = start_demo().await;
        let page = get_json(addr, "/api/mail/folders", &cookie).await;
        let folders = page["folders"].as_array().unwrap();
        let names: Vec<&str> = folders
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "Inbox",
                "Drafts",
                "Sent Items",
                "Deleted Items",
                "Archive",
                "Projects"
            ]
        );
        assert_eq!(folders[0]["wellKnown"], "inbox");
        assert_eq!(
            (folders[0]["unread"].as_u64(), folders[0]["total"].as_u64()),
            (Some(2), Some(4))
        );
        assert!(folders[5]["wellKnown"].is_null());
    }

    #[tokio::test]
    async fn the_list_pages_back_by_received_time() {
        let (addr, cookie) = start_demo().await;
        let page = get_json(addr, "/api/mail", &cookie).await;
        let all = ["demo-mail-1", "demo-mail-2", "demo-mail-3", "demo-mail-4"];
        assert_eq!(ids(&page), all);
        assert_eq!(page["more"], false);
        assert_eq!(page["messages"][0]["from"]["address"], "ada@example.com");
        assert_eq!(page["messages"][0]["isRead"], false);
        assert_eq!(page["messages"][1]["hasAttachments"], true);
        let inbox = get_json(addr, "/api/mail?folder=demo-folder-inbox", &cookie).await;
        assert_eq!(ids(&inbox), all);
        let drafts = get_json(addr, "/api/mail?folder=drafts", &cookie).await;
        assert!(ids(&drafts).is_empty());

        let last = page["messages"][1]["received"].as_str().unwrap();
        let older = get_json(addr, &format!("/api/mail?before={last}"), &cookie).await;
        assert_eq!(ids(&older), ["demo-mail-3", "demo-mail-4"]);

        let (status, _, _) = get(addr, "/api/mail?folder=nope", &cookie).await;
        assert!(status.starts_with("http/1.1 404"), "{status}");
    }

    #[tokio::test]
    async fn bad_input_is_400_and_unknown_mail_404() {
        let (addr, cookie) = start_demo().await;
        let long = "a".repeat(MAX_ID_BYTES + 1);
        for path in [
            "/api/mail?before=yesterday".to_owned(),
            format!("/api/mail?folder={long}"),
            format!("/api/mail/message?id={long}"),
            format!("/api/mail/body?id={long}"),
            format!("/api/mail/attachment?id=demo-mail-2&aid={long}"),
            "/api/mail/message".to_owned(),
            "/api/mail/attachment?id=demo-mail-2".to_owned(),
        ] {
            let (status, _, _) = get(addr, &path, &cookie).await;
            assert!(status.starts_with("http/1.1 400"), "{path}: {status}");
        }
        for path in [
            "/api/mail/message?id=nope",
            "/api/mail/body?id=nope",
            "/api/mail/attachment?id=nope&aid=demo-attachment-agenda",
            "/api/mail/attachment?id=demo-mail-2&aid=nope",
        ] {
            let (status, _, _) = get(addr, path, &cookie).await;
            assert!(status.starts_with("http/1.1 404"), "{path}: {status}");
        }
    }

    #[tokio::test]
    async fn a_mail_lists_its_people_and_attachments_without_the_body() {
        let (addr, cookie) = start_demo().await;
        let mail = get_json(addr, "/api/mail/message?id=demo-mail-2", &cookie).await;
        assert_eq!(mail["subject"], "Agenda for the planning day");
        assert_eq!(mail["to"][0]["address"], "you@example.com");
        assert_eq!(mail["cc"][0]["name"], "Cleo Example");
        assert!(mail.get("body").is_none() && mail.get("preview").is_none());
        let attachments = mail["attachments"].as_array().unwrap();
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0]["name"], "agenda.txt");
        assert_eq!(attachments[0]["contentType"], "text/plain");
        assert_eq!(attachments[0]["size"], DEMO_AGENDA.len());
        assert_eq!(
            (
                attachments[0]["file"].as_bool(),
                attachments[1]["file"].as_bool()
            ),
            (Some(true), Some(false))
        );
    }

    fn has_body_headers(head: &str) {
        for (name, value) in BODY_HEADERS {
            let line = format!("{name}: {value}").to_ascii_lowercase();
            assert!(head.contains(&line), "{line}");
        }
    }

    #[tokio::test]
    async fn the_body_is_its_own_sandboxed_document() {
        let (addr, cookie) = start_demo().await;
        let (status, head, body) = get(addr, "/api/mail/body?id=demo-mail-1", &cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        has_body_headers(&head);
        let body = String::from_utf8(body).unwrap();
        assert!(body.starts_with(BASE) && body.contains("<table"));

        let (_, head, body) = get(addr, "/api/mail/body?id=demo-mail-2", &cookie).await;
        has_body_headers(&head);
        let body = String::from_utf8(body).unwrap();
        let text = body.strip_prefix(BASE).unwrap();
        assert!(text.starts_with("<pre "), "{text}");
        let inner = &text[text.find('>').unwrap() + 1..text.rfind("</pre>").unwrap()];
        assert!(!inner.contains(['<', '>', '"']), "{inner}");
        assert!(inner.contains("&lt;draft&gt; &amp; ideas welcome, &quot;any&quot;"));

        let (status, _, _) = get(addr, "/api/mail/body?id=demo-mail-1", "").await;
        assert!(status.starts_with("http/1.1 401"), "{status}");
    }

    #[tokio::test]
    async fn the_hostile_mail_runs_nothing() {
        let csp = BODY_HEADERS[1].1;
        assert!(csp.starts_with("sandbox ") && csp.contains("default-src 'none'"));
        let (addr, cookie) = start_demo().await;
        let (status, head, body) = get(addr, "/api/mail/body?id=demo-mail-3", &cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        has_body_headers(&head);
        assert_eq!(head.matches("content-security-policy:").count(), 1);
        for word in [
            "allow-scripts",
            "allow-same-origin",
            "allow-forms",
            "allow-top-navigation",
        ] {
            assert!(!head.contains(word), "{word}");
        }
        let body = String::from_utf8(body).unwrap();
        let mail = body.strip_prefix(BASE).unwrap().to_ascii_lowercase();
        for gone in [
            "<meta",
            "<link",
            "<base",
            "<iframe",
            "<object",
            "<embed",
            "<form",
            "<script",
            "srcset",
            "ping=",
            "mail-hostile/refresh",
            "dns-prefetch",
            "tracker.example/\"",
            "mail-hostile/mxss",
            "mail-hostile/noscript",
            "<math",
            "<noscript",
        ] {
            assert!(!mail.contains(gone), "{gone}: {mail}");
        }
        // What only draws stays, and the sandbox keeps it inert.
        assert!(
            mail.contains("verify your password")
                && mail.contains("<a href=\"https://example.com/\">")
        );
        assert!(
            mail.contains("onerror="),
            "the sandbox, not the filter, stops handlers"
        );
    }

    /// Served as the body is: nothing that fetches or sets the base survives a second parse.
    fn served(html: &str) -> String {
        let mail = MailMessage {
            html: true,
            body: html.to_owned(),
            ..MailMessage::default()
        };
        body_document(&mail).to_ascii_lowercase()
    }

    #[test]
    fn markup_hidden_in_text_does_not_come_back() {
        let payloads = [
            r#"<math><mtext><table><mglyph><style><!--</style><img title="--&gt;&lt;/mglyph&gt;&lt;link rel=dns-prefetch href=//opened.tracker.example&gt;">"#,
            r#"<svg><style><img title="</style><link rel=prefetch href=/x><meta http-equiv=refresh content=0>"></style></svg>"#,
            r#"<svg></p><style><a id="</style><iframe src=/x></iframe><base href=//tracker.example/>">"#,
            r#"<noscript><p title="</noscript><link rel=stylesheet href=/x><iframe src=/y>"></noscript>"#,
            r#"<form><math><mtext></form><form><mglyph><style></math><img src onerror=alert(1)><link href=/z>"#,
        ];
        for payload in payloads {
            let body = served(payload);
            let body = body.strip_prefix(BASE).unwrap();
            for gone in [
                "<link",
                "<meta",
                "<iframe",
                "<base",
                "<svg",
                "<math",
                "<noscript",
            ] {
                assert!(!body.contains(gone), "{gone} in {body}");
            }
        }
    }

    #[test]
    fn plain_mail_is_escaped_and_stable_html_converges() {
        let mail = MailMessage {
            html: false,
            body: "<b>x</b>".to_owned(),
            ..MailMessage::default()
        };
        assert!(body_document(&mail).contains("&lt;b&gt;x&lt;/b&gt;"));
        assert!(inert("<p>stable</p>").is_some());
    }

    #[test]
    fn inert_keeps_a_plain_mail_whole() {
        let html = inert(r#"<a href="https://example.com/" title="a <b> c">x</a>"#).unwrap();
        assert!(
            html.contains(r#"<a href="https://example.com/">x</a>"#),
            "{html}"
        );
        let html = inert("<p>Hi <b>there</b></p><table><tr><td>1</td></tr></table>").unwrap();
        assert!(
            html.contains("<p>Hi <b>there</b></p>") && html.contains("<td>1</td>"),
            "{html}"
        );
        let html =
            inert(r#"<p><img src="data:x" srcset="a 2x" alt="pic"></p><form><input></form>"#)
                .unwrap();
        assert!(
            html.contains(r#"src="data:x""#)
                && html.contains(r#"alt="pic""#)
                && !html.contains("srcset")
                && !html.contains("input"),
            "{html}"
        );
    }

    fn text_mail(body: &str) -> MailMessage {
        MailMessage {
            html: true,
            body: body.to_owned(),
            ..MailMessage::default()
        }
    }

    #[test]
    fn a_mail_that_would_take_the_parser_down_comes_back_fast_as_text() {
        let open = (0..1_500)
            .map(|i| format!("<b id=b{i}>"))
            .collect::<String>();
        let shapes = [
            "<div>".repeat(200_000),
            format!("<p>{open}{}", "<div>x</div>".repeat(80_000)),
            format!(
                "<p>{}{}",
                (0..3_000)
                    .map(|i| format!("<b id=b{i}>"))
                    .collect::<String>(),
                "<div>x</div>".repeat(10)
            ),
            format!("<p>{}</p>", "x".repeat(MAX_BODY_BYTES)),
        ];
        for shape in shapes {
            // A watchdog for a parse that the limits no longer stop (minutes), not a speed test.
            let started = std::time::Instant::now();
            let served = body_document(&text_mail(&shape));
            assert!(started.elapsed() < std::time::Duration::from_secs(60));
            assert!(served.len() < shape.len() + 1024, "{}", served.len());
            assert!(
                served.starts_with(&format!("{BASE}<pre ")),
                "served as text"
            );
        }
    }

    #[test]
    fn the_node_limit_stops_a_flat_mail_by_itself() {
        // Flat, no formatting tags, and a deadline that cannot pass: only `MAX_NODES` decides.
        let far = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        let rows = |count| "<p>x</p>".repeat(count);
        assert_eq!(formatting_tags(&rows(1)), 0);
        assert!(parse_bounded(&rows(MAX_NODES / 2 - 100), far).is_some());
        assert!(parse_bounded(&rows(MAX_NODES / 2 + 100), far).is_none());
    }

    #[test]
    fn a_large_ordinary_mail_is_still_html() {
        let rows: String = (0..300)
            .map(|i| {
                format!(
                    "<tr><td><b>Item {i}</b></td><td>{i}.00</td>\
                     <td><a href=\"https://example.com/{i}\">Details</a></td></tr>"
                )
            })
            .collect();
        let served = body_document(&text_mail(&format!("<table>{rows}</table>")));
        assert!(served.contains("<b>Item 299</b>"), "served as text");
        assert!(served.contains("<a href=\"https://example.com/0\">Details</a>"));
    }

    #[test]
    fn the_text_fallback_reads_well_and_is_escaped() {
        let mail = text_mail(
            "<head><style>p{}</style></head><pre>one\n\n\n\ntwo &lt;b&gt;</pre><script>x()</script>",
        );
        let text = agent_source::mail_text(&mail.body);
        assert_eq!(text, "one\n\ntwo <b>");
        let plain = text_mail("<plaintext><b>raw</b> & more");
        assert_eq!(agent_source::mail_text(&plain.body), "raw & more");
        // The same text as `body_document` serves when parsing gives up, escaped.
        let fallback = body_document(&MailMessage {
            html: false,
            body: text,
            ..MailMessage::default()
        });
        assert!(
            fallback.contains("one\n\ntwo &lt;b&gt;</pre>"),
            "{fallback}"
        );
    }

    #[tokio::test]
    async fn every_mail_answer_is_not_stored() {
        let (addr, cookie) = start_demo().await;
        for path in [
            "/api/mail/folders",
            "/api/mail",
            "/api/mail/message?id=demo-mail-1",
            "/api/mail/message?id=nope",
        ] {
            let (_, head, _) = get(addr, path, &cookie).await;
            assert!(head.contains("cache-control: no-store"), "{path}: {head}");
            assert_eq!(head.matches("cache-control:").count(), 1, "{path}");
        }
    }

    #[tokio::test]
    async fn an_attachment_is_saved_never_shown() {
        let (addr, cookie) = start_demo().await;
        let path = "/api/mail/attachment?id=demo-mail-2&aid=demo-attachment-agenda";
        let (status, head, body) = get(addr, path, &cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        for (name, value) in ATTACHMENT_HEADERS {
            let line = format!("{name}: {value}").to_ascii_lowercase();
            assert!(head.contains(&line), "{line}");
        }
        assert!(head.contains(
            "content-disposition: attachment; filename=\"agenda.txt\"; filename*=utf-8''agenda%2etxt"
        ));
        assert_eq!(body, DEMO_AGENDA);
        let path = "/api/mail/attachment?id=demo-mail-2&aid=demo-attachment-forwarded";
        let (status, _, body) = get(addr, path, &cookie).await;
        assert!(status.starts_with("http/1.1 404"), "{status}");
        assert!(!body.starts_with(DEMO_AGENDA));
    }

    #[test]
    fn the_file_name_cannot_break_out_of_its_header() {
        assert_eq!(
            disposition("naïve \"q\";\\x.txt\r\n"),
            "attachment; filename=\"na_ve _q___x.txt__\"; \
             filename*=UTF-8''na%C3%AFve%20%22q%22%3B%5Cx%2Etxt%0D%0A"
        );
        assert!(disposition("").contains("filename=\"attachment\""));
    }
}
