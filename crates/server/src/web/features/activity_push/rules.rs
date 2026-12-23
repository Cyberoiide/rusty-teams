//! Which new message is worth a notification, and what it says: a port of
//! `app-state/src/notify/{incoming.rs, rules.rs, text.rs}` without what belongs to a desktop.

use chrono::{DateTime, Duration, Utc};
use store::{
    ChannelNotificationLevel, ChatRecord, MessageImportance, MessageRecord, SidebarTeam, Store,
};
use teams_core::{
    ActivityAlert, CallPhase, CallType, DesktopNotifications, GroupMentionKind,
    MeetingChatNotifications, NotificationAccountSettings, NotificationPreset,
};

use super::href;

/// Older ones came with a restart or a new connection, not just now.
pub const FRESH: Duration = Duration::minutes(2);
const TITLE_CHARACTERS: usize = 100;
/// Where an own message that came later is looked for.
const RECENT: usize = 20;
const NO_PREVIEW: &str = "New message";

/// One notification, before a device's own settings.
#[derive(Debug, PartialEq, Eq)]
pub struct News {
    pub title: String,
    pub preview: String,
    pub href: String,
    /// A one-on-one message, a mention or a reply: what "Only mentions and replies" lets through.
    pub to_me: bool,
    /// Gets through "Do not disturb", as in Teams.
    pub urgent: bool,
    /// Which sound the open pages play.
    pub kind: Kind,
}

/// What a notification is about: each kind has a sound of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Message,
    Urgent,
    Mention,
    Reaction,
    Call,
    Alert,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Message,
        Kind::Urgent,
        Kind::Mention,
        Kind::Reaction,
        Kind::Call,
        Kind::Alert,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Kind::Message => "message",
            Kind::Urgent => "urgent",
            Kind::Mention => "mention",
            Kind::Reaction => "reaction",
            Kind::Call => "call",
            Kind::Alert => "alert",
        }
    }

    /// Urgent wins over a mention, a mention over a plain message.
    fn of_message(urgent: bool, mentioned: bool) -> Kind {
        match (urgent, mentioned) {
            (true, _) => Kind::Urgent,
            (false, true) => Kind::Mention,
            (false, false) => Kind::Message,
        }
    }
}

impl News {
    pub fn body(&self, preview: bool) -> &str {
        if preview { &self.preview } else { NO_PREVIEW }
    }
}

/// `None` for what must not notify: an old, own, deleted or seen message, a muted chat, a notice of
/// Teams, or what the notification settings of the account and of the chat (`own`) leave out. A
/// call that starts in a chat rings, muted or not.
pub fn news(
    store: &Store,
    record: &MessageRecord,
    account: &NotificationAccountSettings,
    own: DesktopNotifications,
    now: DateTime<Utc>,
) -> store::Result<Option<News>> {
    // Without knowing who I am, my own messages would notify me.
    let Some(me) = store.meta("me_user_id")? else {
        return Ok(None);
    };
    if record.deleted || now - record.created_at >= FRESH {
        return Ok(None);
    }
    if let Some(call) = &record.call_event_json {
        return incoming_call(store, record, call, &me);
    }
    let Some(sender) = record.sender_id.as_deref() else {
        return Ok(None);
    };
    if same_user(sender, &me) {
        return Ok(None);
    }
    let sidebar = store.sidebar()?;
    let chat = &record.conversation_id;
    if let Some(chat) = sidebar.chats.iter().find(|entry| entry.id == *chat) {
        return in_chat(store, chat, record, account, own, &me);
    }
    let Some((team, channel)) = sidebar.teams.iter().find_map(|team| {
        let channel = team.channels.iter().find(|channel| channel.id == *chat)?;
        Some((team, channel.name.as_str()))
    }) else {
        return Ok(None);
    };
    in_channel(store, team, channel, record, account, &me)
}

/// A call someone else starts in a chat of the list. Teams rings from a muted chat too, and the
/// chat's own setting does not count; any other call event says nothing.
fn incoming_call(
    store: &Store,
    record: &MessageRecord,
    call: &str,
    me: &str,
) -> store::Result<Option<News>> {
    let Some(event) = teams_core::CallEvent::from_json(call) else {
        return Ok(None);
    };
    let caller = event
        .initiator_id
        .as_deref()
        .or(record.sender_id.as_deref());
    if event.phase != CallPhase::Started
        || event.call_type != CallType::Call
        || caller.is_none_or(|caller| same_user(caller, me))
    {
        return Ok(None);
    }
    let sidebar = store.sidebar()?;
    let Some(chat) = sidebar
        .chats
        .iter()
        .find(|chat| chat.id == record.conversation_id)
    else {
        return Ok(None);
    };
    let name = event
        .initiator_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| sender_name(record));
    Ok(Some(News {
        title: cut(name),
        preview: "Incoming call".to_owned(),
        href: href(&chat.id, None, false),
        to_me: true,
        urgent: false,
        kind: Kind::Call,
    }))
}

fn in_chat(
    store: &Store,
    chat: &ChatRecord,
    record: &MessageRecord,
    account: &NotificationAccountSettings,
    own: DesktopNotifications,
    me: &str,
) -> store::Result<Option<News>> {
    if chat.muted || seen_elsewhere(store, chat, record, me)? {
        return Ok(None);
    }
    let direct = chat.kind.eq_ignore_ascii_case("oneOnOne");
    let mentioned = mentions(record, me) || teams_core::mentions_whole_chat(record);
    let urgent = record.importance == MessageImportance::Urgent;
    let allowed = if urgent {
        true
    } else if own == DesktopNotifications::Off {
        false
    } else if mentioned {
        account.personal_mentions.shows_banner()
    } else {
        (own == DesktopNotifications::On || account.chat_messages.shows_banner())
            && !quiet_meeting(store, chat, account, me)?
    };
    if !allowed {
        return Ok(None);
    }
    let sender = sender_name(record);
    let title = if direct {
        sender.to_owned()
    } else {
        chat.display_title()
    };
    let preview = if direct {
        preview_of(record)
    } else {
        format!("{}: {}", first_name(sender), preview_of(record))
    };
    Ok(Some(News {
        title: titled(record, &title),
        preview,
        href: href(&chat.id, Some(&record.message_id), false),
        to_me: direct || mentioned || quotes_me(store, record, me)?,
        urgent,
        kind: Kind::of_message(urgent, mentioned),
    }))
}

fn in_channel(
    store: &Store,
    team: &SidebarTeam,
    channel: &str,
    record: &MessageRecord,
    account: &NotificationAccountSettings,
    me: &str,
) -> store::Result<Option<News>> {
    let id = &record.conversation_id;
    let mentioned = mentions(record, me);
    let groups: Vec<GroupMentionKind> = teams_core::mentions(record)
        .iter()
        .filter(|mention| mention.group)
        .map(|mention| mention.group_kind.unwrap_or(GroupMentionKind::Channel))
        .collect();
    let group = |kind: GroupMentionKind, alert: ActivityAlert| {
        groups.contains(&kind) && alert.shows_banner()
    };
    let group_banner = group(GroupMentionKind::Channel, account.channel_mentions)
        || group(GroupMentionKind::Team, account.team_mentions);
    let my_thread = match record.reply_to_id.as_deref() {
        Some(root) => store.thread_has_sender(id, root, me)?,
        None => false,
    };
    let to_me = mentioned
        || group_banner
        || my_thread
        || groups.contains(&GroupMentionKind::Tag)
        || groups.contains(&GroupMentionKind::Chat);
    let urgent = record.importance == MessageImportance::Urgent;
    let hidden = team.hidden || team.hidden_channel_ids.contains(id);
    let notifications = team.channel_notifications(id);
    let followed = notifications.level == ChannelNotificationLevel::BannerAndFeed
        && (record.reply_to_id.is_none() || notifications.include_replies)
        && (urgent || account.preset != NotificationPreset::MentionsAndReplies);
    let allowed = if mentioned {
        urgent || group_banner || account.personal_mentions.shows_banner()
    } else {
        !hidden && (to_me || followed)
    };
    if !allowed {
        return Ok(None);
    }
    let sender = sender_name(record);
    let title = format!("{sender} in {} > {channel}", team.team.name);
    let root = record.reply_to_id.as_deref().unwrap_or(&record.message_id);
    Ok(Some(News {
        title: titled(record, &title),
        preview: preview_of(record),
        href: href(id, Some(root), true),
        to_me,
        urgent,
        kind: Kind::of_message(urgent, mentioned || group_banner),
    }))
}

/// Read, answered or reacted to on another device, or in an open page, meanwhile.
fn seen_elsewhere(
    store: &Store,
    chat: &ChatRecord,
    record: &MessageRecord,
    me: &str,
) -> store::Result<bool> {
    let read = chat
        .last_read_at
        .is_some_and(|read_at| read_at >= record.created_at);
    let reacted = teams_core::reactions(record).iter().any(|reaction| {
        reaction
            .user_id
            .as_deref()
            .is_some_and(|user| same_user(user, me))
    });
    Ok(read
        || reacted
        || store.messages(&chat.id, None, RECENT)?.iter().any(|other| {
            other.created_at >= record.created_at
                && other
                    .sender_id
                    .as_deref()
                    .is_some_and(|sender| same_user(sender, me))
        }))
}

/// Meeting chats follow their own setting, by default muted until the user joins or writes.
fn quiet_meeting(
    store: &Store,
    chat: &ChatRecord,
    account: &NotificationAccountSettings,
    me: &str,
) -> store::Result<bool> {
    if !chat.kind.eq_ignore_ascii_case("meeting") {
        return Ok(false);
    }
    Ok(match account.meeting_chats {
        MeetingChatNotifications::Mute => true,
        MeetingChatNotifications::Unmute => false,
        MeetingChatNotifications::MuteUntilJoin => {
            !store.has_message_from(&chat.id, me)?
                && !store
                    .call_events_naming(&chat.id, me)?
                    .iter()
                    .filter_map(|json| teams_core::CallEvent::from_json(json))
                    .any(|event| event.joined_by(me))
        }
    })
}

fn mentions(record: &MessageRecord, me: &str) -> bool {
    teams_core::mentions(record).iter().any(|mention| {
        mention
            .user_id
            .as_deref()
            .is_some_and(|user| same_user(user, me))
    })
}

/// A reply in a chat quotes the message it answers.
fn quotes_me(store: &Store, record: &MessageRecord, me: &str) -> store::Result<bool> {
    let Some(quote) = teams_core::message_quote(record) else {
        return Ok(false);
    };
    let found = store.messages_by_id(&record.conversation_id, &[quote.message_id])?;
    Ok(found.values().any(|quoted| {
        quoted
            .sender_id
            .as_deref()
            .is_some_and(|sender| same_user(sender, me))
    }))
}

/// Teams names a person `8:orgid:<id>` in some places and `<id>` in others.
fn same_user(a: &str, b: &str) -> bool {
    let bare = |id: &str| id.rsplit(':').next().unwrap_or(id).to_ascii_lowercase();
    bare(a) == bare(b)
}

fn sender_name(record: &MessageRecord) -> &str {
    record
        .sender_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Unknown")
}

fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

/// At most `TITLE_CHARACTERS`, and an ellipsis.
pub fn cut(title: &str) -> String {
    match title.char_indices().nth(TITLE_CHARACTERS) {
        Some((end, _)) => format!("{}…", &title[..end]),
        None => title.to_owned(),
    }
}

fn titled(record: &MessageRecord, title: &str) -> String {
    let title = cut(title);
    match record.importance {
        MessageImportance::Urgent => format!("Urgent: {title}"),
        _ => title,
    }
}

/// At most 200 characters, as `preview_text` cuts it, or a file name.
fn preview_of(record: &MessageRecord) -> String {
    if let Some(text) = teams_core::preview_text(&record.body_html) {
        return text;
    }
    if !teams_core::images(record).is_empty() {
        return "Image".to_owned();
    }
    teams_core::attachments(record)
        .into_iter()
        .find_map(|attachment| attachment.name)
        .unwrap_or_else(|| "File".to_owned())
}

#[cfg(test)]
pub mod tests {
    use store::{
        ChannelLayoutRecord, ChannelNotifications, ChannelRecord, TeamLayoutRecord, TeamRecord,
    };

    use super::*;

    pub const ME: &str = "user-me";
    const CHANNEL: &str = "19:general@thread.tacv2";

    pub fn chat(id: &str, kind: &str) -> ChatRecord {
        ChatRecord {
            id: id.to_owned(),
            kind: kind.to_owned(),
            title: if kind == "oneOnOne" { "" } else { "Planning" }.to_owned(),
            member_summary: "Ada Example".to_owned(),
            ..ChatRecord::default()
        }
    }

    pub fn message(chat: &str, id: &str, now: DateTime<Utc>) -> MessageRecord {
        MessageRecord {
            conversation_id: chat.to_owned(),
            message_id: id.to_owned(),
            sender_id: Some("user-ada".to_owned()),
            sender_name: Some("Ada Example".to_owned()),
            created_at: now,
            body_html: "<p>Lunch at <b>noon</b>?</p>".to_owned(),
            attachments_json: "[]".to_owned(),
            reactions_json: "[]".to_owned(),
            mentions_json: "[]".to_owned(),
            links_json: "[]".to_owned(),
            ..MessageRecord::default()
        }
    }

    pub fn store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store.set_meta("me_user_id", ME).unwrap();
        store
            .upsert_chats(&[
                chat("direct", "oneOnOne"),
                chat("group", "group"),
                chat("meeting", "meeting"),
                chat("muted", "group"),
            ])
            .unwrap();
        store.set_chat_muted("muted", true).unwrap();
        store
            .upsert_teams(&[TeamRecord {
                id: "team".to_owned(),
                name: "Atlas".to_owned(),
            }])
            .unwrap();
        store
            .upsert_channels(&[ChannelRecord {
                id: CHANNEL.to_owned(),
                team_id: "team".to_owned(),
                name: "General".to_owned(),
                membership_type: None,
                last_message_at: None,
                unread: false,
            }])
            .unwrap();
        store
    }

    fn told_with(
        store: &Store,
        record: &MessageRecord,
        account: &NotificationAccountSettings,
        now: DateTime<Utc>,
    ) -> Option<News> {
        store.upsert_messages(std::slice::from_ref(record)).unwrap();
        news(store, record, account, DesktopNotifications::default(), now).unwrap()
    }

    fn told(store: &Store, record: &MessageRecord) -> Option<News> {
        told_with(
            store,
            record,
            &NotificationAccountSettings::default(),
            Utc::now(),
        )
    }

    fn mention(user: &str) -> String {
        serde_json::json!([{"id": 0, "name": "Dana", "user_id": user}]).to_string()
    }

    #[test]
    fn a_message_says_who_and_what() {
        let store = store();
        assert_eq!(
            told(&store, &message("direct", "1", Utc::now())),
            Some(News {
                title: "Ada Example".to_owned(),
                preview: "Lunch at noon?".to_owned(),
                href: "#/chat/direct/1".to_owned(),
                to_me: true,
                urgent: false,
                kind: Kind::Message,
            })
        );
        let group = told(&store, &message("group", "1", Utc::now())).unwrap();
        assert_eq!(group.title, "Planning");
        assert_eq!(group.body(true), "Ada: Lunch at noon?");
        assert_eq!(group.body(false), "New message");
        assert!(!group.to_me);
    }

    /// One record of a push holds about 4000 bytes.
    #[test]
    fn long_texts_are_cut() {
        let store = store();
        let title = "\u{1F600}".repeat(500);
        store
            .upsert_chats(&[ChatRecord {
                title: title.clone(),
                ..chat("group", "group")
            }])
            .unwrap();
        let long = MessageRecord {
            body_html: title,
            ..message("group", "1", Utc::now())
        };
        let news = told(&store, &long).unwrap();
        assert_eq!(news.title.chars().count(), TITLE_CHARACTERS + 1);
        assert!(news.preview.chars().count() < 220);
    }

    #[test]
    fn own_old_deleted_and_muted_messages_say_nothing() {
        let now = Utc::now();
        let store = store();
        let base = || message("group", "1", now);
        let own = |id: &str| MessageRecord {
            sender_id: Some(id.to_owned()),
            ..base()
        };
        assert_eq!(told(&store, &own(ME)), None);
        assert_eq!(told(&store, &own("8:orgid:USER-ME")), None);
        let nobody = MessageRecord {
            sender_id: None,
            ..base()
        };
        assert_eq!(told(&store, &nobody), None);
        let deleted = MessageRecord {
            deleted: true,
            ..base()
        };
        assert_eq!(told(&store, &deleted), None);
        let old = message("group", "1", now - FRESH);
        assert_eq!(told(&store, &old), None);
        assert_eq!(told(&store, &message("elsewhere", "1", now)), None);
        // Not even a mention or an urgent message gets out of a muted chat.
        let loud = MessageRecord {
            mentions_json: mention(ME),
            importance: MessageImportance::Urgent,
            ..message("muted", "1", now)
        };
        assert_eq!(told(&store, &loud), None);
        // Before the first sync nobody knows whose messages are whose.
        let unknown = Store::open_in_memory().unwrap();
        unknown.upsert_chats(&[chat("group", "group")]).unwrap();
        assert_eq!(told(&unknown, &base()), None);
    }

    #[test]
    fn what_was_read_or_answered_meanwhile_says_nothing() {
        let now = Utc::now();
        let store = store();
        let record = message("group", "1", now - Duration::seconds(20));
        assert!(told(&store, &record).is_some());
        let answer = MessageRecord {
            sender_id: Some(ME.to_owned()),
            ..message("group", "2", now - Duration::seconds(10))
        };
        store.upsert_messages(&[answer]).unwrap();
        assert_eq!(told(&store, &record), None);
        let direct = message("direct", "1", now - Duration::seconds(20));
        assert!(told(&store, &direct).is_some());
        store
            .upsert_chats(&[ChatRecord {
                last_read_at: Some(now),
                ..chat("direct", "oneOnOne")
            }])
            .unwrap();
        assert_eq!(told(&store, &direct), None);
        let liked = MessageRecord {
            reactions_json: serde_json::json!([
                {"reaction_type": "like", "user_id": ME, "user_name": "Dana"}
            ])
            .to_string(),
            ..message("meeting", "1", now)
        };
        let unmuted = NotificationAccountSettings {
            meeting_chats: MeetingChatNotifications::Unmute,
            ..NotificationAccountSettings::default()
        };
        assert_eq!(told_with(&store, &liked, &unmuted, now), None);
    }

    #[test]
    fn mentions_and_quotes_of_me_are_to_me() {
        let now = Utc::now();
        let store = store();
        let to_me = |record: &MessageRecord| told(&store, record).map(|news| news.to_me);
        let named = |user: &str| MessageRecord {
            mentions_json: mention(user),
            ..message("group", "2", now)
        };
        assert_eq!(to_me(&named(ME)), Some(true));
        assert_eq!(to_me(&named("user-ben")), Some(false));
        let mine = MessageRecord {
            sender_id: Some(ME.to_owned()),
            ..message("group", "1700000000001", now - Duration::minutes(9))
        };
        store.upsert_messages(&[mine]).unwrap();
        let quoting = |id: &str| MessageRecord {
            body_html: format!(
                "<blockquote itemtype=\"http://schema.skype.com/Reply\" itemid=\"{id}\"><strong>Dana</strong><p>hi</p></blockquote><p>Sure</p>"
            ),
            ..message("group", "3", now)
        };
        assert_eq!(to_me(&quoting("1700000000001")), Some(true));
        assert_eq!(to_me(&quoting("1700000000002")), Some(false));
    }

    #[test]
    fn the_account_settings_count() {
        let now = Utc::now();
        let store = store();
        let feed_only = NotificationAccountSettings {
            chat_messages: ActivityAlert::Off,
            personal_mentions: ActivityAlert::BannerAndFeed,
            ..NotificationAccountSettings::default()
        };
        let plain = message("group", "1", now);
        assert_eq!(told_with(&store, &plain, &feed_only, now), None);
        let named = MessageRecord {
            mentions_json: mention(ME),
            ..plain.clone()
        };
        assert!(told_with(&store, &named, &feed_only, now).is_some());
        let urgent = MessageRecord {
            importance: MessageImportance::Urgent,
            ..plain
        };
        let news = told_with(&store, &urgent, &feed_only, now).unwrap();
        assert_eq!(news.title, "Urgent: Planning");
    }

    #[test]
    fn a_chat_has_a_setting_of_its_own() {
        let now = Utc::now();
        let store = store();
        let with = |record: &MessageRecord, own: DesktopNotifications, all: ActivityAlert| {
            let account = NotificationAccountSettings {
                chat_messages: all,
                ..NotificationAccountSettings::default()
            };
            news(&store, record, &account, own, now).unwrap().is_some()
        };
        let plain = message("group", "1", now);
        let named = MessageRecord {
            mentions_json: mention(ME),
            ..plain.clone()
        };
        let urgent = MessageRecord {
            importance: MessageImportance::Urgent,
            ..plain.clone()
        };
        let (on, off) = (DesktopNotifications::On, DesktopNotifications::Off);
        assert!(with(&plain, on, ActivityAlert::Off));
        assert!(!with(&plain, off, ActivityAlert::OnlyBanner));
        assert!(!with(&named, off, ActivityAlert::OnlyBanner));
        assert!(with(&urgent, off, ActivityAlert::OnlyBanner));
    }

    #[test]
    fn a_meeting_chat_waits_until_i_take_part() {
        let now = Utc::now();
        let store = store();
        let record = message("meeting", "5", now);
        assert_eq!(told(&store, &record), None);
        let mine = MessageRecord {
            sender_id: Some(ME.to_owned()),
            ..message("meeting", "4", now - Duration::minutes(3))
        };
        store.upsert_messages(&[mine]).unwrap();
        assert!(told(&store, &record).is_some());
    }

    #[test]
    fn urgent_wins_over_a_mention_and_a_mention_over_a_message() {
        let now = Utc::now();
        let store = store();
        let kind = |record: MessageRecord| told(&store, &record).map(|news| news.kind);
        assert_eq!(kind(message("group", "1", now)), Some(Kind::Message));
        let named = MessageRecord {
            mentions_json: mention(ME),
            ..message("group", "2", now)
        };
        assert_eq!(kind(named.clone()), Some(Kind::Mention));
        let everyone = MessageRecord {
            mentions_json: serde_json::json!([
                {"id": 0, "name": "Everyone", "user_id": null, "target_id": "group", "group": true}
            ])
            .to_string(),
            ..message("group", "3", now)
        };
        assert_eq!(kind(everyone), Some(Kind::Mention));
        let urgent = MessageRecord {
            importance: MessageImportance::Urgent,
            ..named
        };
        assert_eq!(kind(urgent), Some(Kind::Urgent));
        let channel = MessageRecord {
            mentions_json: serde_json::json!([
                {"id": 0, "name": "General", "user_id": null, "group": true, "group_kind": "channel"}
            ])
            .to_string(),
            ..message(CHANNEL, "4", now)
        };
        assert_eq!(kind(channel), Some(Kind::Mention));
    }

    fn call(phase: CallPhase, call_type: CallType, initiator: &str) -> String {
        teams_core::CallEvent {
            phase,
            call_type,
            call_id: "call-1".to_owned(),
            duration_seconds: None,
            initiator_id: Some(initiator.to_owned()),
            initiator_name: Some("Ben Caller".to_owned()),
            participant_ids: Vec::new(),
            participant_names: Vec::new(),
            recording: None,
        }
        .to_json()
    }

    #[test]
    fn a_call_someone_starts_in_a_chat_rings_even_when_muted() {
        let now = Utc::now();
        let store = store();
        let event = |chat: &str, json: String, at: DateTime<Utc>| MessageRecord {
            call_event_json: Some(json),
            body_html: String::new(),
            ..message(chat, "call", at)
        };
        let started = || call(CallPhase::Started, CallType::Call, "8:orgid:user-ben");
        assert_eq!(
            told(&store, &event("group", started(), now)),
            Some(News {
                title: "Ben Caller".to_owned(),
                preview: "Incoming call".to_owned(),
                href: "#/chat/group".to_owned(),
                to_me: true,
                urgent: false,
                kind: Kind::Call,
            })
        );
        assert!(told(&store, &event("muted", started(), now)).is_some());
        let off = news(
            &store,
            &event("direct", started(), now),
            &NotificationAccountSettings::default(),
            DesktopNotifications::Off,
            now,
        )
        .unwrap();
        assert_eq!(off.map(|news| news.kind), Some(Kind::Call));
        for quiet in [
            event("group", call(CallPhase::Started, CallType::Call, ME), now),
            event(
                "group",
                call(CallPhase::Ended, CallType::Call, "user-ben"),
                now,
            ),
            event(
                "group",
                call(CallPhase::Started, CallType::Meeting, "user-ben"),
                now,
            ),
            event(CHANNEL, started(), now),
            event("group", started(), now - FRESH),
            event("group", "not a call".to_owned(), now),
        ] {
            assert_eq!(told(&store, &quiet), None, "{:?}", quiet.call_event_json);
        }
        // Without its own name, the caller is the sender.
        let nameless = teams_core::CallEvent {
            initiator_name: None,
            ..teams_core::CallEvent::from_json(&started()).unwrap()
        };
        let news = told(&store, &event("group", nameless.to_json(), now)).unwrap();
        assert_eq!(news.title, "Ada Example");
    }

    #[test]
    fn a_channel_notifies_for_mentions_my_threads_and_when_followed() {
        let now = Utc::now();
        let store = store();
        let post = message(CHANNEL, "10", now);
        assert_eq!(told(&store, &post), None);
        let named = MessageRecord {
            mentions_json: mention(ME),
            reply_to_id: Some("9".to_owned()),
            ..message(CHANNEL, "11", now)
        };
        assert_eq!(
            told(&store, &named),
            Some(News {
                title: "Ada Example in Atlas > General".to_owned(),
                preview: "Lunch at noon?".to_owned(),
                href: "#/activity/channel/19%3Ageneral%40thread.tacv2/9".to_owned(),
                to_me: true,
                urgent: false,
                kind: Kind::Mention,
            })
        );
        let mine = MessageRecord {
            sender_id: Some(ME.to_owned()),
            ..message(CHANNEL, "7", now - Duration::minutes(5))
        };
        store.upsert_messages(&[mine]).unwrap();
        let reply = MessageRecord {
            reply_to_id: Some("7".to_owned()),
            ..message(CHANNEL, "12", now)
        };
        assert!(told(&store, &reply).unwrap().to_me);
        let followed = ChannelLayoutRecord {
            channel_id: CHANNEL.to_owned(),
            general: true,
            hidden: false,
            tabs: Vec::new(),
            notifications: ChannelNotifications {
                level: ChannelNotificationLevel::BannerAndFeed,
                include_replies: false,
            },
            substrate_group_id: None,
        };
        store
            .replace_team_layout(&[TeamLayoutRecord {
                team_id: "team".to_owned(),
                hidden: false,
                rights: Default::default(),
                channels: vec![followed],
            }])
            .unwrap();
        assert!(!told(&store, &post).unwrap().to_me);
        let other_thread = MessageRecord {
            reply_to_id: Some("10".to_owned()),
            ..message(CHANNEL, "13", now)
        };
        assert_eq!(told(&store, &other_thread), None);
    }
}
