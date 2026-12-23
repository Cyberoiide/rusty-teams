use std::sync::Arc;

use chrono::{DateTime, Utc};
use gpui_kit::Image;
use serde::{Deserialize, Serialize};
use teams_core::{
    AnnouncementBanner, Draft, FileKind, FileReference, HostedImage, LinkPreview, MentionInput,
    MessageExtras, OBJECT_MARK, UploadedFile,
};

use store::MessageImportance;

use crate::remote_image::RemoteImage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub name: String,
    pub image: Arc<Image>,
    pub dimensions: Option<(u32, u32)>,
}

/// One object in the text: uploaded bytes or a GIF or sticker the message links to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutgoingImage {
    Inline(InlineImage),
    Remote(RemoteImage),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingFile {
    pub name: String,
    pub size: u64,
    pub kind: FileKind,
    pub reference: FileReference,
    pub uploaded: Option<UploadedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyPreview {
    pub message_id: String,
    pub author: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPreview {
    pub message_id: String,
    pub excerpt: String,
    pub scheduled: Option<DateTime<Utc>>,
    /// The edit shows the subject field of a channel post and saves its value.
    pub post: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub draft: Draft,
    pub subject: Option<String>,
    pub mentions: Vec<MentionInput>,
    pub reply: Option<ReplyPreview>,
    pub edit: Option<EditPreview>,
    pub images: Vec<OutgoingImage>,
    pub files: Vec<OutgoingFile>,
    pub link_preview: Option<LinkPreview>,
    pub importance: MessageImportance,
    pub banner: Option<AnnouncementBanner>,
}

impl Outgoing {
    /// Without list and quote markers, for previews.
    pub fn text(&self) -> String {
        self.draft.plain_text()
    }

    /// The body before mentions become `<at>` tags.
    pub fn html(&self) -> String {
        let mut html = String::new();
        let mut objects = self.images.iter();
        let mut uploaded = 0;
        for character in self.draft.to_html().chars() {
            if character != OBJECT_MARK {
                html.push(character);
                continue;
            }
            match objects.next() {
                Some(OutgoingImage::Inline(_)) => {
                    uploaded += 1;
                    html.push_str(&format!(
                        "<img src=\"../hostedContents/{uploaded}/$value\">"
                    ));
                }
                Some(OutgoingImage::Remote(remote)) => html.push_str(&remote.html()),
                None => {}
            }
        }
        agent_source::message_html::send_html(&html)
    }

    pub fn has_attachments(&self) -> bool {
        !self.images.is_empty() || !self.files.is_empty()
    }

    pub fn extras(&self) -> MessageExtras {
        MessageExtras {
            importance: self.importance.stored(),
            kept: Vec::new(),
            images: self
                .images
                .iter()
                .filter_map(|outgoing| match outgoing {
                    OutgoingImage::Inline(inline) => Some(HostedImage {
                        content_type: inline.image.format.mime_type().to_owned(),
                        bytes: Arc::new(inline.image.bytes.clone()),
                    }),
                    OutgoingImage::Remote(_) => None,
                })
                .collect(),
            files: self
                .files
                .iter()
                .map(|file| file.reference.clone())
                .collect(),
            links_json: self.link_preview.as_ref().map(LinkPreview::links_json),
            ams_references: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// teams-server sends `send_html` of the agent's trimmed markdown: the app must send the same.
    #[test]
    fn html_matches_what_teams_server_sends() {
        let text = " Done \u{1F44D}\n\n```rust\nfn main() {}\n``` ";
        let outgoing = Outgoing {
            draft: Draft::from_markdown(text.trim()),
            subject: None,
            mentions: Vec::new(),
            reply: None,
            edit: None,
            images: Vec::new(),
            files: Vec::new(),
            link_preview: None,
            importance: MessageImportance::default(),
            banner: None,
        };
        let html = outgoing.html();
        assert_eq!(
            html,
            agent_source::message_html::send_html(&Draft::from_markdown(text.trim()).to_html())
        );
        assert!(html.contains("itemid=\"yes\""), "{html}");
        assert!(html.contains("<pre itemid=\"codeBlockEditor-"), "{html}");
    }
}
