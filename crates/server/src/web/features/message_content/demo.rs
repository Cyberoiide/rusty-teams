//! The demo chat of this feature: files, a subject, a card, a forward, a link preview and a clip.
//! All invented: no host but example.com and the hosts the core requires.

use chrono::{Duration, Utc};
use serde_json::json;
use store::{ImageRecord, Store};
use teams_core::LinkPreview;

use crate::demo::{Chat, JONAS, LEA, MARA, NO_REACTIONS, PRIYA, add_chat, save_messages};

pub const CHAT_ID: &str = "19:demo-files@thread.v2";
const BOT: (&str, &str) = ("28:demo-launch-bot", "Launch Bot");
pub const CARD_IMAGE: &str = "https://example.com/images/launch-banner.png";
pub const PREVIEW_IMAGE: &str = "https://eu-prod.asyncgw.teams.microsoft.com/urlp/v1/url/content?url=https%3A%2F%2Fexample.com%2Flaunch.png";
const PLACEHOLDER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="480" height="270" viewBox="0 0 480 270"><rect width="480" height="270" fill="#4f6bed"/><circle cx="380" cy="80" r="40" fill="#ffffff" fill-opacity="0.5"/></svg>"##;

const CHAT: Chat = Chat {
    id: CHAT_ID,
    kind: "group",
    title: "Project files",
    others: &[MARA, JONAS, PRIYA],
    newest_ago: 3100,
    unread: false,
    lines: &[
        (
            &MARA,
            "Here are the deck and the budget for Monday.<attachment id=\"demo-file-roadmap\"></attachment><attachment id=\"demo-file-budget\"></attachment>",
            NO_REACTIONS,
        ),
        (
            &JONAS,
            "Everything we still need before the launch is in the tracker.",
            NO_REACTIONS,
        ),
        (
            &BOT,
            "<attachment id=\"demo-card-launch\"></attachment>",
            NO_REACTIONS,
        ),
        (
            &PRIYA,
            "<attachment id=\"demo-forward-venue\"></attachment><p>Good news from Lea.</p>",
            NO_REACTIONS,
        ),
        (
            &MARA,
            "The launch page is up: <a href=\"https://example.com/launch\">https://example.com/launch</a>",
            NO_REACTIONS,
        ),
        (
            &JONAS,
            "A short clip of the new onboarding.<video src=\"https://eu-api.asm.skype.com/v1/objects/0-demo-onboarding-clip/views/video\"></video>",
            NO_REACTIONS,
        ),
    ],
};

fn card() -> serde_json::Value {
    json!({
        "type": "AdaptiveCard",
        "version": "1.5",
        "body": [
            {"type": "TextBlock", "text": "Launch status", "size": "large", "weight": "bolder", "wrap": true},
            {"type": "Image", "url": CARD_IMAGE, "altText": "Launch banner", "size": "stretch"},
            {"type": "FactSet", "facts": [
                {"title": "Owner", "value": "Mara Lindqvist"},
                {"title": "Date", "value": "Monday"}
            ]},
            {"type": "ColumnSet", "columns": [
                {"type": "Column", "width": "auto", "items": [{"type": "TextBlock", "text": "Ready", "weight": "bolder"}]},
                {"type": "Column", "width": "stretch", "items": [{"type": "TextBlock", "text": "8 of 10 tasks done", "isSubtle": true}]}
            ]},
            {"type": "Badge", "text": "On track", "style": "good", "appearance": "tint"},
            {"type": "ProgressBar", "value": 80, "color": "good"},
            {"type": "CodeBlock", "codeSnippet": "release --tag v2.0", "language": "Bash"},
            {"type": "Container", "id": "launch-details", "isVisible": false, "items": [
                {"type": "TextBlock", "text": "The press note goes out at nine.", "wrap": true}
            ]}
        ],
        "actions": [
            {"type": "Action.ToggleVisibility", "title": "Details", "targetElements": ["launch-details"]},
            {"type": "Action.OpenUrl", "title": "Open tracker", "url": "https://example.com/launch/tracker"},
            {"type": "Action.Submit", "title": "Approve", "data": {"approve": true}}
        ]
    })
}

pub fn add(store: &Store) -> store::Result<()> {
    let mut messages = add_chat(store, &CHAT)?;
    if let [files, subject, card_message, forward, link, ..] = messages.as_mut_slice() {
        files.attachments_json = json!([
            {"content_type": "reference", "id": "demo-file-roadmap", "name": "Roadmap.pptx",
             "url": "https://example.sharepoint.com/sites/launch/Shared%20Documents/Roadmap.pptx",
             "size": 2_400_000, "text": null},
            {"content_type": "reference", "id": "demo-file-budget", "name": "Budget.xlsx",
             "url": "https://example.sharepoint.com/sites/launch/Shared%20Documents/Budget.xlsx",
             "size": 86_000, "text": null}
        ])
        .to_string();
        subject.subject = Some("Launch checklist".to_owned());
        card_message.attachments_json = json!([{
            "content_type": "application/vnd.microsoft.card.adaptive", "id": "demo-card-launch",
            "name": null, "url": null, "text": null, "content": card().to_string()
        }])
        .to_string();
        let sent = Utc::now() - Duration::days(3);
        forward.attachments_json = json!([{
            "content_type": "forwardedMessageReference", "id": "demo-forward-venue",
            "name": null, "url": null, "text": null,
            "content": json!({
                "originalMessageId": "demo-venue-1",
                "originalMessageContent": "<p>The venue is booked for the <b>14th</b>.</p>",
                "originalConversationId": "19:demo-lea@unq.gbl.spaces",
                "originalSentDateTime": sent.to_rfc3339(),
                "originalMessageSender": {"user": {"id": LEA.0, "displayName": LEA.1}}
            }).to_string()
        }])
        .to_string();
        link.links_json = LinkPreview {
            url: "https://example.com/launch".to_owned(),
            title: Some("Launch".to_owned()),
            description: Some("Everything about the new release in one page.".to_owned()),
            image_url: Some(PREVIEW_IMAGE.to_owned()),
            image_width: Some(480),
            image_height: Some(270),
        }
        .links_json();
    }
    save_messages(store, &messages)?;
    // `save_messages` covers the pictures of the bodies only.
    for key in [CARD_IMAGE, PREVIEW_IMAGE] {
        store.put_image(
            &ImageRecord {
                key: key.to_owned(),
                bytes: PLACEHOLDER.as_bytes().to_vec(),
                content_type: "image/svg+xml".to_owned(),
                fetched_at: Utc::now(),
            },
            1 << 20,
        )?;
    }
    Ok(())
}
