//! The Activity rows: a port of `app-state/src/activity/server.rs` and of the texts of
//! `app/src/views/activity_panel.rs`, in English.

use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use store::Sidebar;
use teams_core::{ActivityHorizons, ActivityItem, ActivitySnapshot, NotificationAccountSettings};

use super::rules::{self, FRESH, News};
use super::{channel_of, href};
use crate::demo;
use crate::web::api::time;

const ORG_USER_PREFIX: &str = "8:orgid:";
const CHANNEL_THREAD_TYPES: [&str; 2] = ["topic", "space"];
/// Streams of the chat service (notifications, call logs) are no chats to open.
const STREAM_PREFIX: &str = "48:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mention,
    Reply,
    Reaction,
    MissedCall,
    Call,
    Posted,
    Team,
    App,
    Other,
}

impl Kind {
    fn of(item: &ActivityItem) -> Kind {
        match item.activity_type.as_str() {
            "mention"
            | "mentionInChat"
            | "mentionInCommunity"
            | "mentionInSubCommunity"
            | "communityMention" => Kind::Mention,
            "reply"
            | "replyToReply"
            | "replyInChat"
            | "communityReply"
            | "communityReplyToReply" => Kind::Reply,
            "reaction"
            | "reactionInChat"
            | "like"
            | "likeInChat"
            | "reactionInCommunity"
            | "reactionInSubCommunity" => Kind::Reaction,
            "call" if item.activity_subtype == "missedCall" => Kind::MissedCall,
            "call" | "voicemail" | "callOrMeetup" => Kind::Call,
            "follow" => Kind::Posted,
            "teamMembershipChange" => Kind::Team,
            "msGraph" | "thirdParty" => Kind::App,
            _ => Kind::Other,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Kind::Mention => "mention",
            Kind::Reply => "reply",
            Kind::Reaction => "reaction",
            Kind::MissedCall => "missed_call",
            Kind::Call => "call",
            Kind::Posted => "posted",
            Kind::Team => "team",
            Kind::App => "app",
            Kind::Other => "other",
        }
    }
}

/// The person of an activity, without the prefix of the chat service.
pub fn actor_id(item: &ActivityItem) -> Option<&str> {
    item.source_user_id
        .as_deref()?
        .strip_prefix(ORG_USER_PREFIX)
}

/// What the page draws, newest first.
pub fn rows(snapshot: &ActivitySnapshot, sidebar: &Sidebar) -> Vec<Value> {
    let mut items: Vec<&ActivityItem> = snapshot.items.iter().collect();
    items.sort_by(|a, b| (b.timestamp_ms, &b.message_id).cmp(&(a.timestamp_ms, &a.message_id)));
    items
        .into_iter()
        .map(|item| row(item, snapshot.is_read(item), sidebar))
        .collect()
}

/// The chat, channel or meeting of an activity.
fn conversation_of(item: &ActivityItem) -> &str {
    match &item.meeting_thread_id {
        Some(meeting) if item.source_thread_id.is_empty() => meeting,
        _ => &item.source_thread_id,
    }
}

fn glyph_of(item: &ActivityItem, kind: Kind) -> Option<String> {
    (kind == Kind::Reaction && !item.activity_subtype.is_empty())
        .then(|| reaction_text(&item.activity_subtype))
}

/// The notification of an unread activity that just came, `None` for one that says nothing of its
/// own: mentions, replies and posts notify as messages. A reaction follows the account's setting,
/// and nothing comes from a muted chat.
pub fn news(
    item: &ActivityItem,
    sidebar: &Sidebar,
    account: &NotificationAccountSettings,
    now: DateTime<Utc>,
) -> Option<News> {
    let kind = Kind::of(item);
    let sound = match kind {
        Kind::Reaction if account.likes.shows_banner() => rules::Kind::Reaction,
        Kind::MissedCall | Kind::Call | Kind::App | Kind::Team | Kind::Other => rules::Kind::Alert,
        Kind::Reaction | Kind::Mention | Kind::Reply | Kind::Posted => return None,
    };
    let conversation = conversation_of(item);
    let muted = sidebar
        .chats
        .iter()
        .any(|chat| chat.id == conversation && chat.muted);
    if muted || !at(item.timestamp_ms).is_some_and(|at| now - at < FRESH) {
        return None;
    }
    let headline = headline(item, kind, channel_of(sidebar, conversation));
    let detail = detail(item, kind, glyph_of(item, kind).as_deref());
    Some(News {
        title: rules::cut(&headline),
        preview: if detail.is_empty() { headline } else { detail },
        href: address(item, kind, conversation, sidebar).unwrap_or_else(|| "#/activity".to_owned()),
        to_me: true,
        urgent: false,
        kind: sound,
    })
}

fn row(item: &ActivityItem, read: bool, sidebar: &Sidebar) -> Value {
    let kind = Kind::of(item);
    let conversation = conversation_of(item);
    let glyph = glyph_of(item, kind);
    let event = item
        .event_start_ms
        .zip(item.event_end_ms)
        .and_then(|(start, end)| Some(json!({"start": time(at(start)?), "end": time(at(end)?)})));
    json!({
        "id": item.message_id,
        "kind": kind.key(),
        "read": read,
        "at": time(at(item.timestamp_ms).unwrap_or_else(Utc::now)),
        "actor": {"id": actor_id(item), "name": item.source_user_name},
        "headline": headline(item, kind, channel_of(sidebar, conversation)),
        "detail": detail(item, kind, glyph.as_deref()),
        // A name does not fit the small marker: the page draws a heart.
        "glyph": glyph.filter(|glyph| !glyph.contains(|c: char| c.is_ascii_alphabetic())),
        "location": location(kind, conversation, sidebar),
        "event": event,
        "recap": kind == Kind::App && item.activity_subtype.starts_with("recapIsReady"),
        "href": address(item, kind, conversation, sidebar),
        "link": item.tap_url.as_deref().filter(|link| link.starts_with("https://")),
    })
}

fn at(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// `rows::reaction_text` of the app: the glyph, or the name of an organisation's own emoji. The key
/// of a teams-lite emoji is an address, with the name after it.
fn reaction_text(key: &str) -> String {
    if let Some(custom) = key.strip_prefix("tlcustom-") {
        let name = custom.split_once('#').map(|(_, name)| name);
        return name.map_or_else(|| "custom emoji".to_owned(), |name| format!(":{name}:"));
    }
    match chatsvc::custom_emoji(key) {
        Some(emoji) => format!(":{}:", emoji.name),
        None => agent_source::reactions::reaction_glyph(key),
    }
}

/// Where a tap leads. A reply in a channel opens the thread it is in.
fn address(
    item: &ActivityItem,
    kind: Kind,
    conversation: &str,
    sidebar: &Sidebar,
) -> Option<String> {
    if conversation.is_empty() || conversation.starts_with(STREAM_PREFIX) {
        return None;
    }
    let in_channel = channel_of(sidebar, conversation).is_some()
        || item
            .thread_type
            .as_deref()
            .is_some_and(|kind| CHANNEL_THREAD_TYPES.contains(&kind));
    // The others name no message, or one that is not in the conversation.
    let names_message = !matches!(kind, Kind::MissedCall | Kind::Call | Kind::Team | Kind::App);
    let root = item.source_reply_chain_id.as_ref().filter(|_| in_channel);
    let message = root
        .or(item.source_message_id.as_ref())
        .filter(|_| names_message);
    Some(href(conversation, message.map(String::as_str), in_channel))
}

fn headline(item: &ActivityItem, kind: Kind, channel: Option<(&str, &str)>) -> String {
    let actor = match item.source_user_name.trim() {
        "" => "Unknown",
        name => name,
    };
    let names = if item.count > 1 && matches!(kind, Kind::Reaction | Kind::Reply) {
        format!("{actor} +{}", item.count - 1)
    } else {
        actor.to_owned()
    };
    let team = channel
        .map(|(team, _)| team)
        .or(item.source_app_name.as_deref())
        .or(item.thread_topic.as_deref())
        .unwrap_or("a team");
    match (kind, item.activity_subtype.as_str()) {
        (Kind::Mention, "everyone") => format!("{names} mentioned Everyone"),
        (Kind::Mention, "channel") => match channel {
            Some((_, channel)) => format!("{names} mentioned {channel}"),
            None => format!("{names} mentioned the channel"),
        },
        (Kind::Mention, "team") => match channel {
            Some((team, _)) => format!("{names} mentioned {team}"),
            None => format!("{names} mentioned the team"),
        },
        (Kind::Mention, _) => format!("{names} mentioned you"),
        (Kind::Reply, _) => match item.activity_type.as_str() {
            "reply" => format!("{names} replied to your post"),
            "replyInChat" => format!("{names} replied to message"),
            _ => format!("{names} replied"),
        },
        (Kind::Reaction, _) => format!("{names} reacted to your message"),
        (Kind::MissedCall, _) => format!("Missed call from {actor}"),
        (Kind::Call, "voicemail") => format!("Voicemail from {actor}"),
        (Kind::Call, "missedMeetingNudge") => format!("{actor} asked you to join a meeting"),
        (Kind::Posted, "channelReplyMessage") => format!("{names} replied"),
        (Kind::Posted, _) => format!("{names} posted a new message"),
        (Kind::Team, "promotedToTeamAdmin") => format!("{actor} made you an owner of {team}"),
        (Kind::Team, _) => format!("{actor} added you to {team}"),
        (Kind::App, _) => recap_title(item)
            .or_else(|| item.source_app_name.clone())
            .or_else(|| item.thread_topic.clone())
            .unwrap_or_else(|| actor.to_owned()),
        (Kind::Call | Kind::Other, _) => actor.to_owned(),
    }
}

fn recap_title(item: &ActivityItem) -> Option<String> {
    match item.activity_subtype.as_str() {
        "recapIsReady" | "recapIsReadyForFollowedMeetings" => {
            Some("Meeting recap is ready".to_owned())
        }
        "recapIsReadyV2" | "recapIsReadyForFollowedMeetingsV2" => {
            let subject = item.template_parameters.get("subject")?;
            Some(format!("Recap ready: {}", subject.trim()))
        }
        _ => None,
    }
}

fn detail(item: &ActivityItem, kind: Kind, glyph: Option<&str>) -> String {
    let preview = match item.preview_template.as_str() {
        "sentAFile" => "Sent a file".to_owned(),
        "sentAnImage" => "Sent an image".to_owned(),
        "sentACard" => "Sent a card".to_owned(),
        "previewUnavailable" if item.preview.is_empty() => "Preview Unavailable".to_owned(),
        "deleted" => "This message has been deleted.".to_owned(),
        "forwardedMessage" => "Forwarded message".to_owned(),
        "isMeeting" => "Teams Meeting".to_owned(),
        "replyWithQuote" if item.preview.is_empty() => "Replied with quote".to_owned(),
        _ => item
            .preview
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    };
    match (kind, glyph) {
        (Kind::Reaction, Some(glyph)) => format!("{glyph} to: {preview}"),
        (Kind::MissedCall, _) if item.count > 1 => format!("{} missed calls", item.count),
        _ => preview,
    }
}

fn location(kind: Kind, conversation: &str, sidebar: &Sidebar) -> Option<String> {
    if !matches!(
        kind,
        Kind::Mention | Kind::Reply | Kind::Reaction | Kind::Posted
    ) {
        return None;
    }
    if let Some(chat) = sidebar.chats.iter().find(|chat| chat.id == conversation) {
        return match (
            chat.kind.eq_ignore_ascii_case("oneOnOne"),
            chat.title.trim().is_empty(),
        ) {
            (true, _) => None,
            (false, true) => Some(format!("Chat with {}", chat.display_title())),
            (false, false) => Some(chat.display_title()),
        };
    }
    channel_of(sidebar, conversation).map(|(team, channel)| format!("{team} > {channel}"))
}

/// The feed of `--demo`, over the chats of `crate::demo`.
pub fn demo_feed() -> ActivitySnapshot {
    let now = Utc::now();
    let item =
        |id: &str, kind: (&str, &str), chat: &str, message: u32, from: (&str, &str)| ActivityItem {
            message_id: format!("demo-activity-{id}"),
            activity_id: format!("demo-activity-{id}"),
            activity_type: kind.0.to_owned(),
            activity_subtype: kind.1.to_owned(),
            source_thread_id: chat.to_owned(),
            source_message_id: (message > 0).then(|| format!("{chat}-{message}")),
            source_user_id: Some(format!("{ORG_USER_PREFIX}{}", from.0)),
            source_user_name: from.1.to_owned(),
            preview_template: "hasText".to_owned(),
            thread_type: Some("chat".to_owned()),
            count: 1,
            ..ActivityItem::default()
        };
    let (release, atlas) = ("19:demo-release@thread.v2", "19:demo-atlas@thread.v2");
    let shown = [
        (
            36,
            false,
            "Can someone review the migration notes before Friday?",
            item("1", ("mentionInChat", "person"), atlas, 3, demo::MARA),
        ),
        (
            95,
            false,
            "Great, I will tag the release after lunch.",
            ActivityItem {
                count: 2,
                ..item("2", ("reactionInChat", "heart"), release, 4, demo::PRIYA)
            },
        ),
        (
            260,
            true,
            "1. Freeze the branch 2. Tag the release 3. Publish the notes",
            item("3", ("replyInChat", ""), release, 5, demo::LEA),
        ),
        (
            24 * 60 + 30,
            false,
            "",
            item(
                "4",
                ("call", "missedCall"),
                "19:demo-jonas@unq.gbl.spaces",
                0,
                demo::JONAS,
            ),
        ),
        (
            25 * 60,
            true,
            "You're following this meeting",
            ActivityItem {
                source_user_id: None,
                source_app_name: Some("Meeting Recaps".to_owned()),
                thread_type: None,
                template_parameters: [("subject".to_owned(), "Sprint review".to_owned())].into(),
                event_start_ms: Some((now - Duration::hours(27)).timestamp_millis()),
                event_end_ms: Some((now - Duration::hours(26)).timestamp_millis()),
                ..item(
                    "5",
                    ("msGraph", "recapIsReadyV2"),
                    "",
                    0,
                    ("", "Meeting Recaps"),
                )
            },
        ),
        (
            4 * 24 * 60,
            true,
            "Morning all. Release is Thursday, the checklist is in the wiki",
            item("6", ("mentionInChat", "everyone"), release, 1, demo::MARA),
        ),
    ];
    let items = shown
        .into_iter()
        .map(|(minutes_ago, read, preview, item)| {
            let at = (now - Duration::minutes(minutes_ago)).timestamp_millis();
            ActivityItem {
                preview: preview.to_owned(),
                timestamp_ms: at,
                version_ms: at,
                read_flag: read,
                ..item
            }
        })
        .collect();
    ActivitySnapshot {
        items,
        horizons: ActivityHorizons::default(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use store::{ChannelRecord, ChatRecord, SidebarTeam, TeamRecord};

    use super::*;

    fn sidebar() -> Sidebar {
        let chat = |id: &str, kind: &str, title: &str| ChatRecord {
            id: id.to_owned(),
            kind: kind.to_owned(),
            title: title.to_owned(),
            member_summary: "Ada, Ben".to_owned(),
            ..ChatRecord::default()
        };
        Sidebar {
            chats: vec![
                chat("direct", "oneOnOne", ""),
                chat("group", "group", "Planning"),
                chat("unnamed", "group", ""),
            ],
            teams: vec![SidebarTeam {
                team: TeamRecord {
                    id: "team".to_owned(),
                    name: "Atlas".to_owned(),
                },
                channels: vec![ChannelRecord {
                    id: "19:a@thread.tacv2".to_owned(),
                    team_id: "team".to_owned(),
                    name: "General".to_owned(),
                    membership_type: None,
                    last_message_at: None,
                    unread: false,
                }],
                hidden: false,
                rights: Default::default(),
                hidden_channel_ids: Vec::new(),
                notifications: HashMap::new(),
                mentions: HashMap::new(),
            }],
        }
    }

    fn item(activity_type: &str, subtype: &str, conversation: &str) -> ActivityItem {
        ActivityItem {
            message_id: "1791368000001".into(),
            activity_type: activity_type.into(),
            activity_subtype: subtype.into(),
            source_thread_id: conversation.into(),
            source_message_id: Some("17/2".into()),
            source_reply_chain_id: Some("171".into()),
            source_user_id: Some("8:orgid:user-1".into()),
            source_user_name: "Ada Example".into(),
            preview: "Ship\r\n it".into(),
            preview_template: "hasText".into(),
            count: 1,
            timestamp_ms: 1791368000000,
            version_ms: 1791368000000,
            ..ActivityItem::default()
        }
    }

    fn shown(item: ActivityItem) -> Value {
        row(&item, false, &sidebar())
    }

    #[test]
    fn a_mention_opens_its_message_in_the_chat() {
        assert_eq!(
            shown(item("mentionInChat", "person", "group")),
            json!({
                "id": "1791368000001",
                "kind": "mention",
                "read": false,
                "at": "2026-10-07T10:13:20.000Z",
                "actor": {"id": "user-1", "name": "Ada Example"},
                "headline": "Ada Example mentioned you",
                "detail": "Ship it",
                "glyph": null,
                "location": "Planning",
                "event": null,
                "recap": false,
                "href": "#/chat/group/17%2F2",
                "link": null,
            })
        );
    }

    #[test]
    fn a_channel_activity_opens_the_thread() {
        let reply = shown(item("replyToReply", "", "19:a@thread.tacv2"));
        assert_eq!(
            reply["href"],
            "#/activity/channel/19%3Aa%40thread.tacv2/171"
        );
        assert_eq!(reply["location"], "Atlas > General");
        // One this user does not have in the list, known by its type.
        let elsewhere = shown(ActivityItem {
            thread_type: Some("topic".into()),
            ..item("mention", "channel", "19:b@thread.tacv2")
        });
        assert_eq!(
            elsewhere["href"],
            "#/activity/channel/19%3Ab%40thread.tacv2/171"
        );
        let joined = shown(item(
            "teamMembershipChange",
            "addedToTeam",
            "19:a@thread.tacv2",
        ));
        assert_eq!(joined["href"], "#/activity/channel/19%3Aa%40thread.tacv2");
        assert_eq!(joined["headline"], "Ada Example added you to Atlas");
    }

    #[test]
    fn headlines_follow_the_desktop() {
        let channel = "19:a@thread.tacv2";
        for (activity_type, subtype, conversation, headline) in [
            (
                "mentionInChat",
                "everyone",
                "group",
                "Ada Example mentioned Everyone",
            ),
            (
                "mention",
                "channel",
                channel,
                "Ada Example mentioned General",
            ),
            (
                "mention",
                "channel",
                "gone",
                "Ada Example mentioned the channel",
            ),
            ("mention", "team", channel, "Ada Example mentioned Atlas"),
            ("reply", "", channel, "Ada Example replied to your post"),
            ("replyInChat", "", "group", "Ada Example replied to message"),
            (
                "call",
                "missedCall",
                "direct",
                "Missed call from Ada Example",
            ),
            ("call", "voicemail", "direct", "Voicemail from Ada Example"),
            (
                "follow",
                "channelNewMessage",
                channel,
                "Ada Example posted a new message",
            ),
            (
                "teamMembershipChange",
                "promotedToTeamAdmin",
                "gone",
                "Ada Example made you an owner of a team",
            ),
            ("unknownType", "", "group", "Ada Example"),
        ] {
            let row = shown(item(activity_type, subtype, conversation));
            assert_eq!(row["headline"], headline, "{activity_type} {subtype}");
        }
        let nameless = shown(ActivityItem {
            source_user_name: String::new(),
            ..item("reactionInChat", "like", "group")
        });
        assert_eq!(nameless["headline"], "Unknown reacted to your message");
    }

    #[test]
    fn reactions_and_missed_calls_are_counted() {
        let reaction = shown(ActivityItem {
            count: 3,
            ..item("reactionInChat", "heart", "unnamed")
        });
        assert_eq!(
            reaction["headline"],
            "Ada Example +2 reacted to your message"
        );
        assert_eq!(reaction["detail"], "\u{2764} to: Ship it");
        assert_eq!(reaction["glyph"], "\u{2764}");
        assert_eq!(reaction["location"], "Chat with Ada, Ben");
        let own = shown(item("reactionInChat", "party;0-abc", "group"));
        assert_eq!(own["detail"], ":party: to: Ship it");
        assert_eq!(own["glyph"], Value::Null);
        let lite = shown(item(
            "reactionInChat",
            "tlcustom-https://example.com/v1/objects/0-ams#party",
            "group",
        ));
        assert_eq!(lite["detail"], ":party: to: Ship it");
        assert_eq!(lite["glyph"], Value::Null);
        let calls = shown(ActivityItem {
            count: 2,
            ..item("call", "missedCall", "direct")
        });
        assert_eq!(calls["detail"], "2 missed calls");
        // The message of a call is in no chat.
        assert_eq!(calls["href"], "#/chat/direct");
        assert_eq!(calls["location"], Value::Null);
    }

    #[test]
    fn a_recap_has_its_title_its_time_and_an_https_link_only() {
        let recap = ActivityItem {
            source_thread_id: String::new(),
            meeting_thread_id: Some("19:meeting_Zm9v@thread.v2".into()),
            tap_url: Some("https://example.com/recap".into()),
            template_parameters: [("subject".to_owned(), "Sprint %{x} ".to_owned())].into(),
            event_start_ms: Some(1793865600000),
            event_end_ms: Some(1793869200000),
            ..item("msGraph", "recapIsReadyV2", "")
        };
        let row = shown(recap.clone());
        assert_eq!(row["headline"], "Recap ready: Sprint %{x}");
        assert_eq!(row["recap"], true);
        assert_eq!(row["event"]["end"], "2026-11-05T09:00:00.000Z");
        assert_eq!(row["href"], "#/chat/19%3Ameeting_Zm9v%40thread.v2");
        assert_eq!(row["link"], "https://example.com/recap");
        let odd = shown(ActivityItem {
            tap_url: Some("javascript:alert(1)".into()),
            meeting_thread_id: None,
            ..recap
        });
        assert_eq!((&odd["link"], &odd["href"]), (&Value::Null, &Value::Null));
        let stream = shown(item("call", "missedCall", "48:calllogs"));
        assert_eq!(stream["href"], Value::Null);
    }

    #[test]
    fn reactions_calls_and_apps_notify_and_messages_leave_it_to_the_chat() {
        let now = DateTime::from_timestamp_millis(1791368000000).unwrap() + Duration::seconds(30);
        let account = NotificationAccountSettings::default();
        let told = |item: ActivityItem| news(&item, &sidebar(), &account, now);
        let liked = told(item("reactionInChat", "heart", "group")).unwrap();
        assert_eq!(
            liked,
            News {
                title: "Ada Example reacted to your message".to_owned(),
                preview: "\u{2764} to: Ship it".to_owned(),
                href: "#/chat/group/17%2F2".to_owned(),
                to_me: true,
                urgent: false,
                kind: rules::Kind::Reaction,
            }
        );
        let missed = told(ActivityItem {
            preview: String::new(),
            ..item("call", "missedCall", "48:calllogs")
        })
        .unwrap();
        assert_eq!(missed.kind, rules::Kind::Alert);
        assert_eq!(missed.preview, "Missed call from Ada Example");
        assert_eq!(missed.href, "#/activity");
        for kind in [
            ("call", "voicemail"),
            ("call", "missedMeetingNudge"),
            ("msGraph", "recapIsReady"),
            ("teamMembershipChange", "addedToTeam"),
            ("unknownType", ""),
        ] {
            let alert = told(item(kind.0, kind.1, "group")).map(|news| news.kind);
            assert_eq!(alert, Some(rules::Kind::Alert), "{kind:?}");
        }
        for quiet in ["mentionInChat", "replyInChat", "follow"] {
            assert_eq!(told(item(quiet, "", "group")), None, "{quiet}");
        }
        let no_likes = NotificationAccountSettings {
            likes: teams_core::ActivityAlert::Off,
            ..NotificationAccountSettings::default()
        };
        let reaction = item("reactionInChat", "like", "group");
        assert_eq!(news(&reaction, &sidebar(), &no_likes, now), None);
        let old = now + FRESH;
        assert_eq!(news(&reaction, &sidebar(), &account, old), None);
        let mut muted = sidebar();
        muted.chats[1].muted = true;
        assert_eq!(news(&reaction, &muted, &account, now), None);
    }

    #[test]
    fn rows_are_newest_first_and_know_what_is_read() {
        let entry = |id: &str, at: i64, read_flag: bool| ActivityItem {
            message_id: id.into(),
            timestamp_ms: at,
            version_ms: at,
            read_flag,
            ..item("mentionInChat", "person", "group")
        };
        let snapshot = ActivitySnapshot {
            items: vec![
                entry("old", 100, false),
                entry("new", 300, false),
                entry("flagged", 200, true),
            ],
            horizons: ActivityHorizons {
                seen_ms: 0,
                bookmark_ms: 150,
            },
        };
        let rows: Vec<(Value, Value)> = rows(&snapshot, &sidebar())
            .into_iter()
            .map(|row| (row["id"].clone(), row["read"].clone()))
            .collect();
        assert_eq!(
            rows,
            [
                (json!("new"), json!(false)),
                (json!("flagged"), json!(true)),
                (json!("old"), json!(true)),
            ]
        );
    }
}
