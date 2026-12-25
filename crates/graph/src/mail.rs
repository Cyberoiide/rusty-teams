//! Read-only Outlook mail (`/me/mailFolders`, `/me/messages`) with `Mail.Read`.
//!
//! Every call here is a GET: nothing sends, moves, flags or marks mail read. A test holds this
//! file to that.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::Value;
use session::{GRAPH, Request, Scope};

use crate::client::Graph;
use crate::error::{Error, Result};
use crate::models::Photo;
use crate::people::decode_binary;
use crate::urls::segment;

const MAIL_SCOPE: &str = "Mail.Read";
/// Graph's well-known folder names, in Outlook's order, with the English name to show: the
/// mailbox gives the display names in its own language.
pub const WELL_KNOWN_FOLDERS: [(&str, &str); 6] = [
    ("inbox", "Inbox"),
    ("drafts", "Drafts"),
    ("sentitems", "Sent Items"),
    ("deleteditems", "Deleted Items"),
    ("junkemail", "Junk Email"),
    ("archive", "Archive"),
];
pub const MAX_MAIL_PAGE: usize = 50;
/// Bytes come base64 through the Teams tab: a larger file is opened in Outlook instead.
pub const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;
const SUMMARY_FIELDS: &str = "id,subject,from,receivedDateTime,bodyPreview,isRead,hasAttachments";
const MESSAGE_FIELDS: &str = "id,subject,from,toRecipients,ccRecipients,receivedDateTime,bodyPreview,isRead,hasAttachments,body";
const FOLDER_FIELDS: &str = "id,displayName,unreadItemCount,totalItemCount,childFolderCount";
/// How many lookups a folder read sends to the mailbox at once. Outlook allows four concurrent
/// requests per app and mailbox and answers 429 with a Retry-After of seconds past that
/// (learn.microsoft.com/graph/throttling-limits#outlook-service-limits). The mail view reads one
/// list page and maybe one message beside the folders; other readers of the mailbox can still
/// take the rest.
const MAILBOX_AT_ONCE: usize = 2;
const ATTACHMENT_FIELDS: &str = "id,name,size,contentType,isInline";
const FILE_ATTACHMENT: &str = "#microsoft.graph.fileAttachment";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailFolder {
    pub id: String,
    pub name: String,
    /// `inbox`, `sentitems`…, for the folders Graph knows by name.
    pub well_known: Option<&'static str>,
    pub unread: u32,
    pub total: u32,
    /// The top-level folder a subfolder is in; `None` for a top-level one.
    pub parent: Option<String>,
    pub has_children: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct MailAddress {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailSummary {
    pub id: String,
    pub subject: String,
    pub from: Option<MailAddress>,
    pub received: Option<DateTime<Utc>>,
    pub preview: String,
    pub is_read: bool,
    pub has_attachments: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailMessage {
    pub summary: MailSummary,
    pub to: Vec<MailAddress>,
    pub cc: Vec<MailAddress>,
    /// `true` when `body` is HTML, else plain text.
    pub html: bool,
    pub body: String,
    pub attachments: Vec<MailAttachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailAttachment {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub inline: bool,
    /// Only a file attachment has bytes to download; an attached mail or link has none.
    pub file: bool,
}

impl Graph {
    /// The top-level folders, the well-known ones first in Outlook's order, each followed by its
    /// subfolders.
    // shortcut: one level of subfolders and 100 per level, ask childFolders again when deeper ones matter
    pub async fn mail_folders(&self) -> Result<Vec<MailFolder>> {
        let scope = Scope::graph(MAIL_SCOPE);
        let url = format!("{GRAPH}/v1.0/me/mailFolders?$top=100&$select={FOLDER_FIELDS}");
        let body = self.get(&url, &scope).await?;
        let requests: Vec<Request> = WELL_KNOWN_FOLDERS
            .iter()
            .map(|(alias, _)| {
                Request::get(format!("{GRAPH}/v1.0/me/mailFolders/{alias}?$select=id"))
            })
            .collect();
        // A mailbox without an archive answers 404 for it: that folder is just not well known.
        let mut known: Vec<Option<String>> = Vec::with_capacity(requests.len());
        for round in rounds(&requests) {
            known.extend(
                self.session()
                    .batch(round, &scope)
                    .await?
                    .into_iter()
                    .map(|answer| {
                        (answer.is_success())
                            .then(|| answer.body.get("id")?.as_str().map(str::to_owned))
                            .flatten()
                    }),
            );
        }
        let folders = parse_folders(&body, &known);
        let parents: Vec<&str> = folders
            .iter()
            .filter(|folder| folder.has_children)
            .map(|folder| folder.id.as_str())
            .collect();
        let mut children = Vec::new();
        for chunk in rounds(&parents) {
            let requests: Vec<Request> = chunk
                .iter()
                .map(|id| {
                    Request::get(format!(
                        "{GRAPH}/v1.0/me/mailFolders/{}/childFolders?$top=100&$select={FOLDER_FIELDS}",
                        segment(id)
                    ))
                })
                .collect();
            // A failed batch costs only the subfolders, never the folder list.
            let answers = match self.session().batch(&requests, &scope).await {
                Ok(answers) => answers,
                Err(problem) => {
                    match problem {
                        session::Error::Api { status, .. } => {
                            log::warn!("mail subfolders: Graph answered {status}")
                        }
                        _ => log::warn!("mail subfolders: Graph session failed"),
                    }
                    continue;
                }
            };
            for (id, answer) in chunk.iter().zip(answers) {
                if answer.is_success() {
                    children.push(((*id).to_owned(), answer.body));
                } else {
                    log::warn!("mail subfolders: Graph answered {}", answer.status);
                }
            }
        }
        Ok(with_children(folders, &children))
    }

    /// Newest first. `folder` is a well-known name or a folder id; `before` pages back.
    pub async fn mail_messages(
        &self,
        folder: &str,
        before: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<MailSummary>> {
        let body = self
            .get(
                &messages_url(folder, before, limit),
                &Scope::graph(MAIL_SCOPE),
            )
            .await?;
        parse_summaries(&body)
    }

    /// One mail with its body and the list of its attachments. Reading it does not mark it read.
    pub async fn mail_message(&self, id: &str) -> Result<MailMessage> {
        let url = format!(
            "{GRAPH}/v1.0/me/messages/{}?$select={MESSAGE_FIELDS}&$expand=attachments($select={ATTACHMENT_FIELDS})",
            segment(id)
        );
        let body = self.get(&url, &Scope::graph(MAIL_SCOPE)).await?;
        parse_message(&body)
    }

    /// The bytes of a file attachment, at most [`MAX_ATTACHMENT_BYTES`].
    pub async fn mail_attachment(
        &self,
        message_id: &str,
        attachment_id: &str,
    ) -> Result<(MailAttachment, Photo)> {
        let scope = Scope::graph(MAIL_SCOPE);
        let base = format!(
            "{GRAPH}/v1.0/me/messages/{}/attachments/{}",
            segment(message_id),
            segment(attachment_id)
        );
        let meta = self
            .get(&format!("{base}?$select={ATTACHMENT_FIELDS}"), &scope)
            .await?;
        let attachment: MailAttachment = serde_json::from_value::<RawAttachment>(meta)?.into();
        if !attachment.file {
            return Err(Error::Download("not a file attachment".into()));
        }
        if attachment.size > MAX_ATTACHMENT_BYTES {
            return Err(Error::Download("attachment too large".into()));
        }
        let url = format!("{base}/$value");
        let answer = self
            .session()
            .batch(&[Request::binary_get(url.clone())], &scope)
            .await?
            .remove(0);
        Ok((attachment, decode_binary(&url, answer)?))
    }
}

pub fn messages_url(folder: &str, before: Option<DateTime<Utc>>, limit: usize) -> String {
    let limit = limit.clamp(1, MAX_MAIL_PAGE);
    let filter = before
        .map(|before| {
            let at = before.to_rfc3339_opts(SecondsFormat::Secs, true);
            format!("&$filter={}", segment(&format!("receivedDateTime lt {at}")))
        })
        .unwrap_or_default();
    format!(
        "{GRAPH}/v1.0/me/mailFolders/{}/messages?$top={limit}&$select={SUMMARY_FIELDS}\
         &$orderby=receivedDateTime%20desc{filter}",
        segment(folder)
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFolder {
    id: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    unread_item_count: u32,
    #[serde(default)]
    total_item_count: u32,
    #[serde(default)]
    child_folder_count: u32,
}

/// The lookups of a folder read, in rounds sent one after the other.
fn rounds<T>(lookups: &[T]) -> std::slice::Chunks<'_, T> {
    lookups.chunks(MAILBOX_AT_ONCE)
}

/// `known[i]` is the id of `WELL_KNOWN_FOLDERS[i]`, when the mailbox has it.
pub fn parse_folders(body: &Value, known: &[Option<String>]) -> Vec<MailFolder> {
    let raw: Vec<RawFolder> = body
        .get("value")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let rank = |id: &str| {
        known
            .iter()
            .position(|known| known.as_deref() == Some(id))
            .unwrap_or(usize::MAX)
    };
    let mut folders: Vec<MailFolder> = raw
        .into_iter()
        .map(|folder| {
            let well_known = WELL_KNOWN_FOLDERS
                .get(rank(&folder.id))
                .map(|(alias, name)| (*alias, *name));
            MailFolder {
                name: well_known
                    .map(|(_, name)| name.to_owned())
                    .unwrap_or(folder.display_name),
                well_known: well_known.map(|(alias, _)| alias),
                id: folder.id,
                unread: folder.unread_item_count,
                total: folder.total_item_count,
                parent: None,
                has_children: folder.child_folder_count > 0,
            }
        })
        .collect();
    folders.sort_by_key(|folder| rank(&folder.id));
    folders
}

/// Each top-level folder followed by its subfolders, from the `childFolders` answers by parent id.
pub fn with_children(top: Vec<MailFolder>, children: &[(String, Value)]) -> Vec<MailFolder> {
    let mut folders = Vec::with_capacity(top.len());
    for folder in top {
        let id = folder.id.clone();
        folders.push(folder);
        for (_, body) in children.iter().filter(|(parent, _)| *parent == id) {
            folders.extend(
                parse_folders(body, &[])
                    .into_iter()
                    .map(|child| MailFolder {
                        parent: Some(id.clone()),
                        ..child
                    }),
            );
        }
    }
    folders
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Recipient {
    #[serde(rename = "emailAddress")]
    email_address: Option<MailAddress>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawBody {
    content_type: String,
    content: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawAttachment {
    #[serde(rename = "@odata.type")]
    kind: String,
    id: String,
    name: String,
    size: u64,
    content_type: Option<String>,
    is_inline: bool,
}

impl From<RawAttachment> for MailAttachment {
    fn from(raw: RawAttachment) -> Self {
        MailAttachment {
            file: raw.kind == FILE_ATTACHMENT,
            id: raw.id,
            name: raw.name,
            size: raw.size,
            content_type: raw.content_type,
            inline: raw.is_inline,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawMessage {
    id: String,
    subject: Option<String>,
    from: Option<Recipient>,
    to_recipients: Vec<Recipient>,
    cc_recipients: Vec<Recipient>,
    received_date_time: Option<DateTime<Utc>>,
    body_preview: String,
    is_read: bool,
    has_attachments: bool,
    body: Option<RawBody>,
    attachments: Vec<RawAttachment>,
}

fn addresses(recipients: Vec<Recipient>) -> Vec<MailAddress> {
    recipients
        .into_iter()
        .filter_map(|recipient| recipient.email_address)
        .collect()
}

fn summary(raw: &mut RawMessage) -> MailSummary {
    MailSummary {
        id: std::mem::take(&mut raw.id),
        subject: raw.subject.take().unwrap_or_default(),
        from: raw.from.take().and_then(|from| from.email_address),
        received: raw.received_date_time,
        preview: std::mem::take(&mut raw.body_preview),
        is_read: raw.is_read,
        has_attachments: raw.has_attachments,
    }
}

pub fn parse_summaries(body: &Value) -> Result<Vec<MailSummary>> {
    let raw: Vec<RawMessage> =
        serde_json::from_value(body.get("value").cloned().unwrap_or_default())?;
    Ok(raw.into_iter().map(|mut raw| summary(&mut raw)).collect())
}

pub fn parse_message(body: &Value) -> Result<MailMessage> {
    let mut raw: RawMessage = serde_json::from_value(body.clone())?;
    let summary = summary(&mut raw);
    let body = raw.body.unwrap_or_default();
    Ok(MailMessage {
        summary,
        to: addresses(raw.to_recipients),
        cc: addresses(raw.cc_recipients),
        html: body.content_type.eq_ignore_ascii_case("html"),
        body: body.content,
        attachments: raw.attachments.into_iter().map(Into::into).collect(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Every batch of a folder read goes out in rounds that leave the mail view its two reads
    /// under Outlook's four.
    #[test]
    fn a_folder_read_stays_under_outlooks_concurrency_limit() {
        const OUTLOOK_CONCURRENT: usize = 4;
        const MAIL_VIEW_READS_BESIDE: usize = 2;
        let parents = ["p"; 7];
        let sizes = rounds(&WELL_KNOWN_FOLDERS).map(<[_]>::len);
        for size in sizes.chain(rounds(&parents).map(<[_]>::len)) {
            assert!(
                size + MAIL_VIEW_READS_BESIDE <= OUTLOOK_CONCURRENT,
                "{size} lookups at once"
            );
        }
        let source = include_str!("mail.rs");
        let read = source
            .split("pub async fn mail_folders")
            .nth(1)
            .and_then(|rest| rest.split("\n    }\n").next())
            .unwrap();
        assert_eq!(read.matches(".batch(").count(), 2, "both lookups batch");
        assert_eq!(
            read.matches("in rounds(").count(),
            2,
            "each batch is a round"
        );
    }

    /// Mail.Read only: this file may hold no request that writes, and never sends mail.
    #[test]
    fn this_file_only_reads() {
        let source = include_str!("mail.rs");
        let code = source.split("#[cfg(test)]").next().unwrap();
        for word in ["Post", "Patch", "Put", "Delete"] {
            for form in [
                format!("Method::{word}"),
                format!("Request::{}", word.to_lowercase()),
            ] {
                assert!(!code.contains(&form), "{form}");
            }
        }
        assert!(!code.contains(&["send", "Mail"].concat()));
        assert!(!code.contains(&["Mail.", "ReadWrite"].concat()));
        assert!(!code.contains(&["Mail.", "Send"].concat()));
        assert!(!code.contains(".request("), "only GET helpers");
    }

    #[test]
    fn folders_put_the_well_known_ones_first_with_english_names() {
        let body = json!({"value": [
            {"id": "f-custom", "displayName": "Projects", "unreadItemCount": 0, "totalItemCount": 4},
            {"id": "f-sent", "displayName": "Éléments envoyés", "unreadItemCount": 0, "totalItemCount": 9},
            {"id": "f-inbox", "displayName": "Boîte de réception", "unreadItemCount": 3, "totalItemCount": 40},
        ]});
        let known = [
            Some("f-inbox".to_owned()),
            None,
            Some("f-sent".to_owned()),
            None,
            None,
            None,
        ];
        let folders = parse_folders(&body, &known);
        let names: Vec<&str> = folders.iter().map(|folder| folder.name.as_str()).collect();
        assert_eq!(names, ["Inbox", "Sent Items", "Projects"]);
        assert_eq!(folders[0].well_known, Some("inbox"));
        assert_eq!((folders[0].unread, folders[0].total), (3, 40));
        assert_eq!(folders[2].well_known, None);
        assert!(parse_folders(&json!({}), &known).is_empty());
    }

    #[test]
    fn subfolders_follow_their_parent() {
        let body = json!({"value": [
            {"id": "f-inbox", "displayName": "Inbox", "childFolderCount": 1},
            {"id": "f-custom", "displayName": "Projects"},
        ]});
        let known = [Some("f-inbox".to_owned()), None, None, None, None, None];
        let top = parse_folders(&body, &known);
        assert!(top[0].has_children && !top[1].has_children);
        let children = [(
            "f-inbox".to_owned(),
            json!({"value": [{"id": "f-sub", "displayName": "Receipts", "unreadItemCount": 2}]}),
        )];
        let folders = with_children(top, &children);
        let ids: Vec<&str> = folders.iter().map(|folder| folder.id.as_str()).collect();
        assert_eq!(ids, ["f-inbox", "f-sub", "f-custom"]);
        assert_eq!(folders[1].parent.as_deref(), Some("f-inbox"));
        assert_eq!(
            (folders[1].name.as_str(), folders[1].unread),
            ("Receipts", 2)
        );
        assert_eq!(folders[1].well_known, None);
    }

    #[test]
    fn messages_url_pages_back_by_time_and_caps_the_size() {
        let url = messages_url("inbox", None, 500);
        assert!(url.starts_with(&format!(
            "{GRAPH}/v1.0/me/mailFolders/inbox/messages?$top=50&"
        )));
        assert!(url.contains("$orderby=receivedDateTime%20desc") && !url.contains("$filter"));
        let before = DateTime::parse_from_rfc3339("2026-10-06T09:00:00Z")
            .unwrap()
            .to_utc();
        let url = messages_url("a/b=", Some(before), 0);
        assert!(
            url.contains("/mailFolders/a%2Fb%3D/messages?$top=1&"),
            "{url}"
        );
        assert!(
            url.ends_with("&$filter=receivedDateTime%20lt%202026-10-06T09%3A00%3A00Z"),
            "{url}"
        );
    }

    #[test]
    fn summaries_and_a_message_parse() {
        let list = json!({"value": [{
            "id": "m1", "subject": "Hello", "bodyPreview": "Hi there",
            "receivedDateTime": "2026-10-06T08:00:00Z", "isRead": false, "hasAttachments": true,
            "from": {"emailAddress": {"name": "Ada Example", "address": "ada@example.com"}}
        }, {"id": "m2", "subject": null}]});
        let summaries = parse_summaries(&list).unwrap();
        assert_eq!(summaries[0].subject, "Hello");
        assert_eq!(
            summaries[0].from.as_ref().unwrap().address,
            "ada@example.com"
        );
        assert!(summaries[0].has_attachments && !summaries[0].is_read);
        assert_eq!(summaries[1].subject, "");
        assert_eq!(summaries[1].from, None);

        let message = parse_message(&json!({
            "id": "m1", "subject": "Hello",
            "toRecipients": [{"emailAddress": {"name": "Me", "address": "me@example.com"}}],
            "ccRecipients": [],
            "body": {"contentType": "html", "content": "<p>Hi</p>"},
            "attachments": [
                {"@odata.type": "#microsoft.graph.fileAttachment", "id": "a1", "name": "plan.pdf",
                 "size": 1200, "contentType": "application/pdf", "isInline": false},
                {"@odata.type": "#microsoft.graph.itemAttachment", "id": "a2", "name": "Fwd", "size": 10}
            ]
        }))
        .unwrap();
        assert!(message.html);
        assert_eq!(message.body, "<p>Hi</p>");
        assert_eq!(message.to[0].name, "Me");
        assert!(message.attachments[0].file && !message.attachments[1].file);
        assert_eq!(message.attachments[0].size, 1200);
        let text = parse_message(
            &json!({"id": "m3", "body": {"contentType": "text", "content": "plain"}}),
        )
        .unwrap();
        assert!(!text.html && text.body == "plain");
    }
}
