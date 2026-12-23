//! Invented chats for `--demo`: nothing here comes from a real account.

use chrono::{Duration, Utc};
use store::{ChatRecord, FolderRecord, ImageRecord, MemberRecord, MessageRecord, Store};

pub const ME_ID: &str = "demo-me";
const ME_NAME: &str = "Dana Demo";
pub const MARA: (&str, &str) = ("demo-mara", "Mara Lindqvist");
pub const JONAS: (&str, &str) = ("demo-jonas", "Jonas Ortega");
pub const PRIYA: (&str, &str) = ("demo-priya", "Priya Nair");
pub const LEA: (&str, &str) = ("demo-lea", "Lea Schneider");
pub const ME: (&str, &str) = (ME_ID, ME_NAME);
const GAP_MINUTES: i64 = 7;
pub const NO_REACTIONS: &str = "[]";
/// Drawn for every picture of a demo message: the demo URLs lead nowhere.
const PLACEHOLDER_IMAGE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="480" height="270" viewBox="0 0 480 270"><rect width="480" height="270" fill="#5b5fc7"/><path d="M40 230 L160 120 L240 180 L320 90 L440 230 Z" fill="#ffffff" fill-opacity="0.5"/></svg>"##;
const IMAGE_CACHE_BYTES: u64 = 1 << 20;

/// One message: sender, HTML body, reactions as stored JSON.
pub type Line = (
    &'static (&'static str, &'static str),
    &'static str,
    &'static str,
);

pub struct Chat {
    pub id: &'static str,
    /// `group`, `oneOnOne` or `meeting`.
    pub kind: &'static str,
    pub title: &'static str,
    pub others: &'static [(&'static str, &'static str)],
    /// Minutes between now and the newest message.
    pub newest_ago: i64,
    pub unread: bool,
    pub lines: &'static [Line],
}

const CHATS: [Chat; 7] = [
    Chat {
        id: "19:demo-release@thread.v2",
        kind: "group",
        title: "Release planning",
        others: &[MARA, JONAS, PRIYA, LEA],
        newest_ago: 4,
        unread: false,
        lines: &[
            (
                &MARA,
                "Morning all. Release is <b>Thursday</b>, the checklist is in the wiki: <a href=\"https://example.com/wiki/release-checklist\">Release checklist</a>",
                r#"[{"reaction_type":"like","user_id":"demo-jonas","user_name":"Jonas Ortega"},{"reaction_type":"like","user_id":"demo-lea","user_name":"Lea Schneider"}]"#,
            ),
            (
                &JONAS,
                "Staging is green. The smoke test prints this now:<pre><code class=\"language-rust\">fn main() {\n    println!(\"atlas ready\");\n}</code></pre>",
                NO_REACTIONS,
            ),
            (
                &PRIYA,
                "Here is the dashboard from the last run:<br><img src=\"https://demo.invalid/images/staging-dashboard.png\" alt=\"staging dashboard\">",
                r#"[{"reaction_type":"heart","user_id":"demo-me","user_name":"Dana Demo"}]"#,
            ),
            (
                &ME,
                "Great, I will tag the release after lunch.",
                NO_REACTIONS,
            ),
            (
                &LEA,
                "1. Freeze the branch<br>2. Tag the release<br>3. Publish the notes",
                NO_REACTIONS,
            ),
        ],
    },
    Chat {
        id: "19:demo-atlas@thread.v2",
        kind: "group",
        title: "Atlas core team",
        others: &[MARA, JONAS, PRIYA],
        newest_ago: 35,
        unread: true,
        lines: &[
            (
                &JONAS,
                "The <b>cache layer</b> rewrite is merged.",
                NO_REACTIONS,
            ),
            (
                &PRIYA,
                "Nice. Benchmarks are in <a href=\"https://example.com/atlas/benchmarks\">the benchmark page</a>.",
                r#"[{"reaction_type":"like","user_id":"demo-jonas","user_name":"Jonas Ortega"}]"#,
            ),
            (
                &MARA,
                "Can someone review the migration notes before Friday?",
                NO_REACTIONS,
            ),
        ],
    },
    Chat {
        id: "19:demo-lunch@thread.v2",
        kind: "group",
        title: "Lunch crew",
        others: &[LEA, PRIYA],
        newest_ago: 70,
        unread: false,
        lines: &[
            (&LEA, "Noodles or tacos today?", NO_REACTIONS),
            (&ME, "Tacos. Twelve thirty?", NO_REACTIONS),
            (
                &PRIYA,
                "Twelve thirty works for me.",
                r#"[{"reaction_type":"like","user_id":"demo-me","user_name":"Dana Demo"}]"#,
            ),
        ],
    },
    Chat {
        id: "19:demo-mara@unq.gbl.spaces",
        kind: "oneOnOne",
        title: "Mara Lindqvist",
        others: &[MARA],
        newest_ago: 120,
        unread: false,
        lines: &[
            (
                &MARA,
                "Do you have five minutes for the roadmap draft?",
                NO_REACTIONS,
            ),
            (&ME, "Yes, send it over.", NO_REACTIONS),
            (
                &MARA,
                "Sent. The <b>open questions</b> are at the bottom.",
                NO_REACTIONS,
            ),
        ],
    },
    Chat {
        id: "19:demo-priya@unq.gbl.spaces",
        kind: "oneOnOne",
        title: "Priya Nair",
        others: &[PRIYA],
        newest_ago: 200,
        unread: true,
        lines: &[
            (
                &PRIYA,
                "Could you look at the failing job when you are back?",
                NO_REACTIONS,
            ),
            (
                &PRIYA,
                "It is the <code>nightly</code> one, <a href=\"https://example.com/ci/nightly\">log here</a>.",
                NO_REACTIONS,
            ),
        ],
    },
    Chat {
        id: "19:demo-jonas@unq.gbl.spaces",
        kind: "oneOnOne",
        title: "Jonas Ortega",
        others: &[JONAS],
        newest_ago: 1500,
        unread: false,
        lines: &[
            (&ME, "Thanks for covering the on-call shift.", NO_REACTIONS),
            (
                &JONAS,
                "Anytime.",
                r#"[{"reaction_type":"heart","user_id":"demo-me","user_name":"Dana Demo"}]"#,
            ),
        ],
    },
    Chat {
        id: "19:demo-lea@unq.gbl.spaces",
        kind: "oneOnOne",
        title: "Lea Schneider",
        others: &[LEA],
        newest_ago: 3000,
        unread: false,
        lines: &[
            (&LEA, "Access is enabled now.", NO_REACTIONS),
            (&ME, "Works, thank you!", NO_REACTIONS),
        ],
    },
];

/// Tags and entities out: the one-line preview of a chat.
fn plain(html: &str) -> String {
    let mut text = String::new();
    let mut inside = false;
    for character in html.chars() {
        match character {
            '<' => {
                inside = true;
                text.push(' ');
            }
            '>' => inside = false,
            _ if !inside => text.push(character),
            _ => {}
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Writes the demo chats, folders, members, messages, placeholder pictures and the signed-in user.
pub fn fill(store: &Store) -> store::Result<()> {
    store.set_meta("me_user_id", ME_ID)?;
    store.set_meta("me_display_name", ME_NAME)?;
    store.replace_folders(
        &[
            FolderRecord {
                id: "demo-folder-favorites".to_owned(),
                name: String::new(),
                kind: "Favorites".to_owned(),
                expanded: true,
                conversation_ids: vec!["19:demo-mara@unq.gbl.spaces".to_owned()],
            },
            FolderRecord {
                id: "demo-folder-atlas".to_owned(),
                name: "Atlas".to_owned(),
                kind: "UserCreated".to_owned(),
                expanded: true,
                conversation_ids: vec![
                    "19:demo-atlas@thread.v2".to_owned(),
                    "19:demo-release@thread.v2".to_owned(),
                ],
            },
        ],
        &[],
    )?;
    for chat in &CHATS {
        add_chat(store, chat)?;
    }
    Ok(())
}

/// Stores one chat with its messages, and gives the messages: a feature changes what `Line` has no
/// room for (attachments, a subject) and stores them again with `save_messages`. The chat of a
/// feature is older than 3000 minutes, so it stays below the ones above.
pub fn add_chat(store: &Store, chat: &Chat) -> store::Result<Vec<MessageRecord>> {
    let now = Utc::now();
    let count = i64::try_from(chat.lines.len()).unwrap_or(0);
    let time_of = |index: usize| {
        let from_end = count - i64::try_from(index).unwrap_or(0) - 1;
        now - Duration::minutes(chat.newest_ago + from_end * GAP_MINUTES)
    };
    let mut members: Vec<MemberRecord> = chat
        .others
        .iter()
        .chain([&ME])
        .map(|(id, name)| MemberRecord {
            user_id: Some((*id).to_owned()),
            display_name: (*name).to_owned(),
        })
        .collect();
    members.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    let last = chat.lines.last();
    store.upsert_chats(&[ChatRecord {
        id: chat.id.to_owned(),
        kind: chat.kind.to_owned(),
        title: if chat.kind == "group" {
            chat.title.to_owned()
        } else {
            String::new()
        },
        member_summary: chat.title.to_owned(),
        last_message_at: Some(time_of(chat.lines.len().saturating_sub(1))),
        preview_at: Some(time_of(chat.lines.len().saturating_sub(1))),
        unread: chat.unread,
        members,
        last_message_preview: last.map(|(_, html, _)| plain(html)),
        last_message_sender_id: last.map(|(sender, _, _)| sender.0.to_owned()),
        last_message_sender_name: last.map(|(sender, _, _)| sender.1.to_owned()),
        ..ChatRecord::default()
    }])?;
    let messages: Vec<MessageRecord> = chat
        .lines
        .iter()
        .enumerate()
        .map(|(index, (sender, html, reactions))| MessageRecord {
            conversation_id: chat.id.to_owned(),
            message_id: format!("{}-{}", chat.id, index + 1),
            sender_id: Some(sender.0.to_owned()),
            sender_name: Some(sender.1.to_owned()),
            created_at: time_of(index),
            body_html: (*html).to_owned(),
            attachments_json: "[]".to_owned(),
            reactions_json: (*reactions).to_owned(),
            mentions_json: "[]".to_owned(),
            links_json: "[]".to_owned(),
            ..MessageRecord::default()
        })
        .collect();
    save_messages(store, &messages)?;
    Ok(messages)
}

/// Stores messages, with a placeholder for each of their pictures.
pub fn save_messages(store: &Store, messages: &[MessageRecord]) -> store::Result<()> {
    store.upsert_messages(messages)?;
    for image in messages.iter().flat_map(teams_core::images) {
        store.put_image(
            &ImageRecord {
                key: image.key().to_owned(),
                bytes: PLACEHOLDER_IMAGE.as_bytes().to_vec(),
                content_type: "image/svg+xml".to_owned(),
                fetched_at: Utc::now(),
            },
            IMAGE_CACHE_BYTES,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use teams_core::{Span, message_spans};

    use super::*;

    fn has_link(spans: &[Span]) -> bool {
        spans.iter().any(|span| match span {
            Span::Link { .. } => true,
            Span::Bold(children) | Span::Italic(children) => has_link(children),
            _ => false,
        })
    }

    #[test]
    fn demo_fills_a_store() {
        let store = Store::open_in_memory().unwrap();
        fill(&store).unwrap();
        let sidebar = store.sidebar().unwrap();
        assert!(sidebar.chats.len() >= 6, "{} chats", sidebar.chats.len());
        assert_eq!(store.meta("me_user_id").unwrap().as_deref(), Some(ME_ID));
        let release = &sidebar
            .chats
            .iter()
            .find(|chat| chat.title == "Release planning")
            .unwrap()
            .id;
        let messages = store.messages(release, None, 50).unwrap();
        assert!(
            messages
                .iter()
                .any(|message| has_link(&message_spans(message)))
        );
        assert!(messages.iter().any(|message| {
            message_spans(message)
                .iter()
                .any(|span| matches!(span, Span::CodeBlock { .. }))
        }));
    }
}
