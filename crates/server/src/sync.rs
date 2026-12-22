use std::sync::Arc;
use std::time::Duration;

use chatsvc::{EventKind, MessageEvent, Realtime, RealtimeEvent, StatusKind};
use session::Session;

use crate::{Engine, loggable};

const SIDEBAR_EVERY: Duration = Duration::from_secs(120);
const RESTART_DELAY_MIN: Duration = Duration::from_secs(2);
const RESTART_DELAY_MAX: Duration = Duration::from_secs(30);
/// A new message is often not fetchable yet when its notification arrives; the app waits the same way.
const ARRIVAL_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(8),
];

/// Keeps the store current: chat list on a timer, new messages as they arrive, and the MSAL key.
pub async fn run(engine: Arc<Engine>, session: Session) {
    tokio::spawn(msal_key_loop(session));
    tokio::spawn(sidebar_loop(engine.clone()));
    live_loop(engine).await;
}

async fn sidebar_loop(engine: Arc<Engine>) {
    let mut interval = tokio::time::interval(SIDEBAR_EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        match engine.refresh_sidebar().await {
            Ok(summary) => log::info!(
                "chat list refreshed: {} chats, {} teams, {} channels",
                summary.chats,
                summary.teams,
                summary.channels
            ),
            Err(error) => log::warn!("chat list refresh failed: {}", loggable(&error)),
        }
    }
}

/// `teams-probe watch`: restarts the live connection when it ends, with a growing delay.
async fn live_loop(engine: Arc<Engine>) {
    let mut backoff = RESTART_DELAY_MIN;
    loop {
        match Realtime::start(engine.remote().session()).await {
            Ok(mut realtime) => {
                log::info!("live updates connected");
                backoff = RESTART_DELAY_MIN;
                while let Some(event) = realtime.recv().await {
                    handle_event(&engine, event);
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

fn handle_event(engine: &Arc<Engine>, event: RealtimeEvent) {
    match event {
        RealtimeEvent::Message(event) => {
            let Some((conversation_id, message_id)) = arrival(&event) else {
                return;
            };
            // Each arrival waits for its message on its own, so a slow one holds up no other.
            let engine = Arc::clone(engine);
            tokio::spawn(async move {
                let fetched = match engine.fetch_newer(&conversation_id).await {
                    Ok(_) => {
                        engine
                            .fetch_until_cached(
                                &conversation_id,
                                &message_id,
                                &ARRIVAL_RETRY_DELAYS,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = fetched {
                    log::warn!(
                        "new message {message_id} in {conversation_id} not fetched: {}",
                        loggable(&error)
                    );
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

/// Only new messages in chats and channels: edits, reactions and read receipts name existing
/// messages, and `48:` streams (notifications, call logs) are not chats.
fn arrival(event: &MessageEvent) -> Option<(String, String)> {
    if event.kind != EventKind::NewMessage {
        return None;
    }
    let conversation_id = event.conversation_id.clone()?;
    let message_id = event.message_id.clone()?;
    if conversation_id.starts_with("48:") {
        return None;
    }
    Some((conversation_id, message_id))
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
