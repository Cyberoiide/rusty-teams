use std::sync::Arc;
use std::time::Duration;

use chatsvc::{EventKind, MessageEvent, Realtime, RealtimeEvent, StatusKind};
use mcp::AgentHub;
use session::Session;
use store::Store;
use teams_core::{CoreEvent, Remote, SyncEngine};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::web::{Change, WebState, features};
use crate::{Engine, loggable};

const SIDEBAR_EVERY: Duration = Duration::from_secs(120);
/// `REFRESH_SETTLE` of the app: messages that arrive together share one read of the chat list.
const SIDEBAR_SETTLE: Duration = Duration::from_secs(2);
/// A failed read is tried once more after this, while what came meanwhile is still news.
const SIDEBAR_RETRY: Duration = Duration::from_secs(10);
/// `LIVE_REFRESH_INTERVAL` of the app.
const FOLDERS_EVERY: Duration = Duration::from_secs(10 * 60);
const PHOTOS_EVERY: Duration = Duration::from_secs(60);
const REFUSED_DELAY_MIN: Duration = Duration::from_secs(120);
const REFUSED_DELAY_MAX: Duration = Duration::from_secs(60 * 60);
const RESTART_DELAY_MIN: Duration = Duration::from_secs(2);
const RESTART_DELAY_MAX: Duration = Duration::from_secs(30);
/// `PREVIEW_CHARACTERS` of the app's message bridge.
const PREVIEW_CHARACTERS: usize = 200;
/// A new message is often not fetchable yet when its notification arrives; the app waits the same way.
const ARRIVAL_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(8),
];

/// Keeps the store current: the chat list on a timer and when something arrives, its folders and
/// photos after it, messages as they arrive or change, and the MSAL key. The web app hears of
/// each applied step and of each event, a waiting agent of each new message on `hub`.
pub async fn run(engine: Arc<Engine>, session: Session, web: Arc<WebState>, hub: Arc<AgentHub>) {
    // One waiting nudge is enough: it stands for everything that arrived before the read.
    let (nudge, nudges) = mpsc::channel(1);
    let listed = web.ext::<SidebarRead>();
    let (folders_after, photos_after) = (listed.subscribe(), listed.subscribe());
    tokio::spawn(msal_key_loop(session));
    tokio::spawn(forward_events(engine.subscribe(), web.clone()));
    tokio::spawn(folder_loop(engine.clone(), folders_after));
    tokio::spawn(photo_loop(engine.clone(), photos_after));
    tokio::spawn(sidebar_loop(
        engine.clone(),
        web.changes.clone(),
        nudges,
        listed,
    ));
    live_loop(engine, web, nudge, hub).await;
}

/// When the newest good read of the chat list started. What waits for a read after something
/// happened waits for one that started after it: a page's or a folder's `Change::List` is none.
pub struct SidebarRead(watch::Sender<Option<Instant>>);

impl Default for SidebarRead {
    fn default() -> Self {
        SidebarRead(watch::channel(None).0)
    }
}

impl SidebarRead {
    pub fn subscribe(&self) -> watch::Receiver<Option<Instant>> {
        self.0.subscribe()
    }

    pub fn read(&self, started: Instant) {
        self.0.send_replace(Some(started));
    }
}

async fn sidebar_loop(
    engine: Arc<Engine>,
    changes: broadcast::Sender<Change>,
    mut nudges: mpsc::Receiver<()>,
    listed: Arc<SidebarRead>,
) {
    let mut interval = tokio::time::interval(SIDEBAR_EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut retry = false;
    loop {
        let level = if retry {
            tokio::time::sleep(SIDEBAR_RETRY).await;
            log::Level::Info
        } else {
            tokio::select! {
            _ = interval.tick() => log::Level::Info,
            Some(()) = nudges.recv() => {
                tokio::time::sleep(SIDEBAR_SETTLE).await;
                let _ = nudges.try_recv();
                log::Level::Debug
            }
            }
        };
        let started = Instant::now();
        match engine.refresh_sidebar().await {
            Ok(summary) => {
                log::log!(
                    level,
                    "chat list refreshed: {} chats, {} teams, {} channels",
                    summary.chats,
                    summary.teams,
                    summary.channels
                );
                // No receiver is the normal case when no page is open.
                let _ = changes.send(Change::List);
                listed.read(started);
                retry = false;
            }
            Err(error) => {
                log::warn!("chat list refresh failed: {}", loggable(&error));
                // Once: a retry that fails waits for the timer or the next nudge.
                retry = !retry;
            }
        }
    }
}

/// Passes on what the engine changes by itself: folders, and photos once they are stored.
async fn forward_events(mut events: broadcast::Receiver<CoreEvent>, web: Arc<WebState>) {
    loop {
        let event = events.recv().await;
        if let Ok(event) = &event {
            features::core_event(&web, event);
        }
        let change = match event {
            Ok(CoreEvent::FoldersChanged) => Change::List,
            // Missed some: photos are the only change that nothing else would tell of again.
            Ok(CoreEvent::AvatarsChanged { .. }) | Err(RecvError::Lagged(_)) => Change::Photos,
            Ok(_) => continue,
            Err(RecvError::Closed) => return,
        };
        let _ = web.changes.send(change);
    }
}

/// When to read something the web app can do without, and what to log about it: this session's
/// tokens may not cover folders or photos. One line when it stops working, and longer and longer
/// waits until it works again.
struct Extra {
    what: &'static str,
    every: Duration,
    refused_wait: Option<Duration>,
    next: Option<Instant>,
}

impl Extra {
    fn new(what: &'static str, every: Duration) -> Self {
        Extra {
            what,
            every,
            refused_wait: None,
            next: None,
        }
    }

    fn due(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now >= next)
    }

    /// The line to log, if there is something new to say.
    fn record(&mut self, now: Instant, outcome: teams_core::Result<()>) -> Option<String> {
        let (wait, line) = match (outcome, self.refused_wait) {
            (Ok(()), refused) => {
                self.refused_wait = None;
                let line = refused.map(|_| format!("{} work again", self.what));
                (self.every, line)
            }
            (Err(error), None) => {
                self.refused_wait = Some(REFUSED_DELAY_MIN);
                let line = format!("{} not available: {}", self.what, loggable(&error));
                (REFUSED_DELAY_MIN, Some(line))
            }
            (Err(_), Some(before)) => {
                let wait = (before * 2).min(REFUSED_DELAY_MAX);
                self.refused_wait = Some(wait);
                (wait, None)
            }
        };
        self.next = Some(now + wait);
        line
    }
}

/// Favorites, the user's own sections and the section settings. Apart from the chat list, as a
/// folder read can wait a minute for a token.
async fn folder_loop(engine: Arc<Engine>, mut listed: watch::Receiver<Option<Instant>>) {
    let mut folders = Extra::new("chat folders", FOLDERS_EVERY);
    while listed.changed().await.is_ok() {
        if !folders.due(Instant::now()) {
            continue;
        }
        let outcome = engine.refresh_folders().await;
        if let Some(line) = folders.record(Instant::now(), outcome) {
            log::warn!("{line}");
        }
    }
}

/// Photos of the listed people and groups. The engine skips those it has or is fetching.
async fn photo_loop(engine: Arc<Engine>, mut listed: watch::Receiver<Option<Instant>>) {
    let mut photos = Extra::new("photos", PHOTOS_EVERY);
    while listed.changed().await.is_ok() {
        if !photos.due(Instant::now()) {
            continue;
        }
        let outcome = fetch_listed_photos(&engine).await;
        if let Some(line) = photos.record(Instant::now(), outcome) {
            log::warn!("{line}");
        }
    }
}

async fn fetch_listed_photos<R: Remote>(engine: &SyncEngine<R>) -> teams_core::Result<()> {
    let ids = crate::web::face_ids(engine.store())?;
    engine.fetch_avatars(&ids).await
}

/// `teams-probe watch`: restarts the live connection when it ends, with a growing delay.
async fn live_loop(
    engine: Arc<Engine>,
    web: Arc<WebState>,
    nudge: mpsc::Sender<()>,
    hub: Arc<AgentHub>,
) {
    let mut backoff = RESTART_DELAY_MIN;
    loop {
        match Realtime::start(engine.remote().session()).await {
            Ok(mut realtime) => {
                log::info!("live updates connected");
                backoff = RESTART_DELAY_MIN;
                while let Some(event) = realtime.recv().await {
                    if changes_list(&event) {
                        // Full: a nudge is already waiting.
                        let _ = nudge.try_send(());
                    }
                    features::realtime(&web, &event);
                    handle_event(&engine, &web, &hub, event);
                }
                log::warn!("live updates ended, restarting");
            }
            Err(error) => log::warn!(
                "live updates not connected: {}",
                loggable(&teams_core::Error::from(error))
            ),
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(RESTART_DELAY_MAX);
    }
}

/// What asks for a read of the chat list, which alone knows what is unread: a new message, a
/// changed chat, or a new connection, before which something may have been missed.
fn changes_list(event: &RealtimeEvent) -> bool {
    match event {
        RealtimeEvent::Message(event) => {
            matches!(event.kind, EventKind::NewMessage | EventKind::ThreadUpdate)
        }
        RealtimeEvent::Status(status) => {
            matches!(status.kind, StatusKind::Connected | StatusKind::MessageLoss)
        }
        _ => false,
    }
}

fn handle_event(
    engine: &Arc<Engine>,
    web: &Arc<WebState>,
    hub: &Arc<AgentHub>,
    event: RealtimeEvent,
) {
    match event {
        RealtimeEvent::Message(event) => {
            let Some(news) = news(&event) else {
                return;
            };
            // Each one waits for its message on its own, so a slow one holds up no other.
            let engine = Arc::clone(engine);
            let web = Arc::clone(web);
            let hub = Arc::clone(hub);
            tokio::spawn(async move {
                apply(&engine, &web.changes, &news).await;
                let (conversation_id, message_id) = (&news.conversation_id, &news.message_id);
                features::arrived(&web, conversation_id, message_id, news.arrived);
                if news.arrived {
                    tell_agent(engine.store(), &hub, conversation_id, message_id);
                }
            });
        }
        // No log for MessageLoss: it also comes with every fresh connection. The status detail
        // can carry a service answer, so only its kind is logged.
        RealtimeEvent::Status(status)
            if matches!(status.kind, StatusKind::Disconnected | StatusKind::Error) =>
        {
            log::warn!("live updates: {:?}", status.kind);
        }
        _ => {}
    }
}

/// A message that arrived in a chat or channel, or that changed there.
#[derive(Debug, PartialEq, Eq)]
struct News {
    conversation_id: String,
    message_id: String,
    arrived: bool,
}

/// New messages, and edits, deletions and reactions, which come as updates of a message. Read
/// receipts and typing change no message, and `48:` streams (notifications, call logs) are not
/// chats.
fn news(event: &MessageEvent) -> Option<News> {
    let arrived = match event.kind {
        EventKind::NewMessage => true,
        EventKind::MessageUpdate => false,
        _ => return None,
    };
    let conversation_id = event.conversation_id.clone()?;
    let message_id = event.message_id.clone()?;
    if conversation_id.starts_with("48:") {
        return None;
    }
    Some(News {
        conversation_id,
        message_id,
        arrived,
    })
}

async fn apply<R: Remote>(
    engine: &SyncEngine<R>,
    changes: &broadcast::Sender<Change>,
    news: &News,
) {
    let News {
        conversation_id,
        message_id,
        arrived,
    } = news;
    // A change of a message never fetched is read as an arrival: stored alone, it would hide that
    // ones before it are missing.
    let stored = engine
        .store()
        .messages_by_id(conversation_id, std::slice::from_ref(message_id))
        .is_ok_and(|found| !found.is_empty());
    let fetched = if *arrived || !stored {
        match engine.fetch_newer(conversation_id).await {
            Ok(_) => engine
                .fetch_until_cached(conversation_id, message_id, &ARRIVAL_RETRY_DELAYS)
                .await
                .map(|_| ()),
            Err(error) => Err(error),
        }
    } else {
        engine
            .refresh_message(conversation_id, message_id)
            .await
            .map(|_| ())
    };
    if let Err(error) = fetched {
        log::warn!(
            "{} message {message_id} in {conversation_id} not fetched: {}",
            if *arrived { "new" } else { "changed" },
            loggable(&error)
        );
    }
    // Also after a failed wait: the first fetch may have stored it already.
    let _ = changes.send(Change::Chat(conversation_id.clone()));
}

/// What the app's message bridge does with a message once it is stored: `new_message` for a
/// waiting agent, and the user's own message makes an older pending draft stale.
fn tell_agent(store: &Store, hub: &AgentHub, conversation_id: &str, message_id: &str) {
    let found = store
        .messages_by_id(conversation_id, &[message_id.to_owned()])
        .ok()
        .and_then(|mut found| found.remove(message_id))
        .filter(|message| !message.deleted);
    let Some(message) = found else {
        return;
    };
    let my_id = store.meta("me_user_id").ok().flatten();
    let preview: String = store::plain_text(&message.body_html)
        .chars()
        .take(PREVIEW_CHARACTERS)
        .collect();
    hub.message_arrived(
        conversation_id,
        message_id,
        my_id.is_some() && message.sender_id == my_id,
        message.created_at,
        message.sender_name,
        &preview,
    );
}

/// `msal_key_loop` of the app (app-state backend.rs): gives the MSAL cache key an expiry once the
/// page is signed in, so the next start can read the token cache. One success is enough.
async fn msal_key_loop(session: Session) {
    if !session.can_persist_msal_key() {
        return;
    }
    let mut wait = Duration::from_secs(5);
    loop {
        tokio::time::sleep(wait).await;
        let outcome =
            tokio::time::timeout(Duration::from_secs(10), session.persist_msal_key()).await;
        match outcome {
            Ok(Ok(true)) => {
                log::info!("msal: key cookie persisted");
                return;
            }
            Ok(Ok(false)) => {}
            Ok(Err(error)) => log::info!(
                "msal: key cookie not persisted: {}",
                crate::loggable_session(&error)
            ),
            Err(_) => log::info!("msal: key cookie persistence timed out"),
        }
        wait = (wait * 2).min(Duration::from_secs(300));
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use teams_core::{Error, SyncConfig};

    use super::*;
    use crate::web::fake::{CHAT, Fake, chat_engine, message, numbered};

    fn event(kind: EventKind, conversation_id: Option<&str>) -> MessageEvent {
        MessageEvent {
            resource_type: "NewMessage".to_owned(),
            kind,
            conversation_id: conversation_id.map(str::to_owned),
            message_id: Some("m0001".to_owned()),
            received_at: Utc::now(),
        }
    }

    #[test]
    fn new_and_changed_messages_are_news() {
        let arrived = news(&event(EventKind::NewMessage, Some(CHAT))).unwrap();
        assert!(arrived.arrived && arrived.conversation_id == CHAT);
        let changed = news(&event(EventKind::MessageUpdate, Some(CHAT))).unwrap();
        assert!(!changed.arrived && changed.message_id == "m0001");
        // Typing, notification streams and events without a conversation tell the page nothing.
        assert!(news(&event(EventKind::Typing, Some(CHAT))).is_none());
        assert!(news(&event(EventKind::NewMessage, Some("48:notifications"))).is_none());
        assert!(news(&event(EventKind::NewMessage, None)).is_none());
    }

    #[test]
    fn an_arrival_asks_for_the_chat_list_and_an_edit_does_not() {
        let asks = |kind| changes_list(&RealtimeEvent::Message(event(kind, Some(CHAT))));
        assert!(asks(EventKind::NewMessage) && asks(EventKind::ThreadUpdate));
        assert!(!asks(EventKind::MessageUpdate) && !asks(EventKind::ReadReceipt));
    }

    #[tokio::test]
    async fn an_edit_reaches_the_store_and_the_page() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(vec![message(1, 1, "<p>before</p>")]);
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let (changes, mut heard) = broadcast::channel(4);
        let step = |arrived| News {
            conversation_id: CHAT.to_owned(),
            message_id: "m0001".to_owned(),
            arrived,
        };
        let body = || {
            engine.store().messages(CHAT, None, 5).unwrap()[0]
                .body_html
                .clone()
        };
        apply(&engine, &changes, &step(true)).await;
        assert!(body().contains("before"));
        assert_eq!(heard.try_recv().unwrap(), Change::Chat(CHAT.to_owned()));
        fake.set_chat_messages(vec![message(1, 1, "<p>after</p>")]);
        apply(&engine, &changes, &step(false)).await;
        assert!(body().contains("after"));
        assert_eq!(heard.try_recv().unwrap(), Change::Chat(CHAT.to_owned()));
    }

    #[tokio::test]
    async fn an_update_of_a_missed_message_brings_the_ones_before_it() {
        let fake = Arc::new(Fake::default());
        fake.set_chat_messages(numbered(1));
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        engine.fetch_newer(CHAT).await.unwrap();
        // Two arrivals were missed, then the second one got a reaction or an edit.
        fake.set_chat_messages(numbered(3));
        let (changes, _heard) = broadcast::channel(4);
        let update = News {
            conversation_id: CHAT.to_owned(),
            message_id: "m0003".to_owned(),
            arrived: false,
        };
        apply(&engine, &changes, &update).await;
        let stored: Vec<String> = engine
            .store()
            .messages(CHAT, None, 5)
            .unwrap()
            .into_iter()
            .map(|record| record.message_id)
            .collect();
        assert_eq!(stored, ["m0001", "m0002", "m0003"]);
    }

    #[tokio::test]
    async fn a_stored_arrival_reaches_a_waiting_agent_unless_it_is_the_users_own() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        store.set_meta("me_user_id", "user-me").unwrap();
        let stored = |message_id: &str, sender_id: &str| store::MessageRecord {
            conversation_id: CHAT.to_owned(),
            message_id: message_id.to_owned(),
            sender_id: Some(sender_id.to_owned()),
            sender_name: Some("Ada Example".to_owned()),
            created_at: Utc::now(),
            body_html: format!("<p>{}</p>", "n".repeat(300)),
            ..store::MessageRecord::default()
        };
        store
            .upsert_messages(&[stored("theirs", "user-ada"), stored("mine", "user-me")])
            .unwrap();
        let (ui, _events) = mpsc::unbounded_channel();
        let hub = AgentHub::new(store.clone(), crate::server_policy(false), ui);
        for message_id in ["mine", "never-fetched", "theirs"] {
            tell_agent(&store, &hub, CHAT, message_id);
        }
        let (events, _) = hub.wait_events(Some(0), Duration::ZERO).await;
        let kinds: Vec<_> = events.into_iter().map(|event| event.kind).collect();
        let arrived = mcp::EventKind::NewMessage {
            conversation_id: CHAT.to_owned(),
            message_id: "theirs".to_owned(),
            sender: Some("Ada Example".to_owned()),
            preview: "n".repeat(PREVIEW_CHARACTERS),
        };
        assert_eq!(kinds, [arrived]);
    }

    #[tokio::test]
    async fn listed_photos_are_fetched_and_announced() {
        let fake = Arc::new(Fake::default());
        fake.photos
            .lock()
            .unwrap()
            .insert("user-ada".to_owned(), b"photo".to_vec());
        let engine = chat_engine(&fake, SyncConfig::default()).await;
        let web = crate::web::testing::state_on(engine.store().clone());
        let mut heard = web.changes.subscribe();
        tokio::spawn(forward_events(engine.subscribe(), web));
        fetch_listed_photos(&engine).await.unwrap();
        assert!(engine.avatar("user-ada").is_some());
        assert_eq!(heard.recv().await.unwrap(), Change::Photos);
        // Nothing is asked for twice.
        let asked = fake.photo_requests.lock().unwrap().len();
        fetch_listed_photos(&engine).await.unwrap();
        assert_eq!(fake.photo_requests.lock().unwrap().len(), asked);
    }

    #[test]
    fn a_refused_extra_is_logged_once_and_asked_for_less_and_less() {
        let refused = || Err(Error::Folders("names a chat".to_owned()));
        let mut now = Instant::now();
        let mut extra = Extra::new("chat folders", FOLDERS_EVERY);
        assert!(extra.due(now));
        let line = extra.record(now, refused()).unwrap();
        assert_eq!(line, "chat folders not available: chat service error");
        let mut waited = Vec::new();
        for _ in 0..7 {
            let wait = extra.next.unwrap() - now;
            assert!(!extra.due(now) && extra.due(now + wait));
            waited.push(wait.as_secs() / 60);
            now += wait;
            assert_eq!(extra.record(now, refused()), None);
        }
        assert_eq!(waited, [2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(
            extra.record(now, Ok(())).as_deref(),
            Some("chat folders work again")
        );
        assert_eq!(extra.next.unwrap() - now, FOLDERS_EVERY);
    }
}
