use std::sync::Arc;

use agent_source::message_html::send_html;
use agent_source::reactions::{api_reaction, own_reaction_glyph, reaction_glyph};
use chrono::{DateTime, Utc};
use mcp::{AgentHub, MessageAction, Outcome, Proposal, ReactionOutcome, ReactionProposal, UiEvent};
use store::{MessageRecord, Store};
use teams_core::{Draft, Error, MentionInput, MessageExtras, Remote, SyncEngine};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::{loggable, never_left};

const NO_IMAGES: &str = "images are not supported by teams-server";

/// A write already answered to the agent, waiting for its turn to go out.
enum Queued {
    Message(Proposal, Delivery),
    Reaction(ReactionProposal),
}

/// Sends what the agent wrote without review, one at a time so a chat keeps its order. Each write
/// is answered at once, also during a slow send: one left pending would be replaced by the next
/// one in its chat. `ready_at` is when Teams was signed in: anything written earlier waited unseen
/// and is not sent.
pub async fn run<R: Remote>(
    engine: Arc<SyncEngine<R>>,
    store: Arc<Store>,
    hub: Arc<AgentHub>,
    mut events: UnboundedReceiver<UiEvent>,
    ready_at: DateTime<Utc>,
) {
    let (queue, mut queued) = unbounded_channel();
    let (hub, store) = (&hub, &store);
    let settling = async move {
        while let Some(event) = events.recv().await {
            let answered = match event {
                UiEvent::ProposalChanged(proposal) if proposal.direct => {
                    settle(hub, store, &proposal, ready_at)
                        .map(|delivery| Queued::Message(proposal, delivery))
                }
                UiEvent::ReactionProposalChanged(reaction) if reaction.direct => {
                    settle_reaction(hub, &reaction, ready_at).then_some(Queued::Reaction(reaction))
                }
                _ => None,
            };
            if let Some(answered) = answered {
                let _ = queue.send(answered);
            }
        }
    };
    let sending = async {
        while let Some(next) = queued.recv().await {
            match next {
                Queued::Message(proposal, delivery) => {
                    send(&engine, hub, &proposal, delivery).await
                }
                Queued::Reaction(reaction) => react(&engine, store, hub, &reaction).await,
            }
        }
    };
    // Joined, not spawned: aborting this task at shutdown also stops the sends.
    tokio::join!(settling, sending);
}

pub fn created_before_ready(created_at: DateTime<Utc>, ready_at: DateTime<Utc>) -> bool {
    created_at < ready_at
}

/// Answers the agent before any network call, as the app's `agent_direct` does: `sent` means
/// queued for delivery. `None` when nothing is to be sent: replaced, written before sign-in,
/// refused, or already answered.
pub fn settle(
    hub: &AgentHub,
    store: &Store,
    proposal: &Proposal,
    ready_at: DateTime<Utc>,
) -> Option<Delivery> {
    let (id, conversation_id) = (&proposal.id, &proposal.conversation_id);
    if !still_pending(hub, proposal) {
        log::info!("proposal {id} in {conversation_id} was replaced before sending, skipped");
        return None;
    }
    if created_before_ready(proposal.created_at, ready_at) {
        log::info!("proposal {id} in {conversation_id} was written before sign-in, not sent");
        hub.resolve(id, Outcome::Stale);
        return None;
    }
    // Same lookup as the app's `Destination::of`: a stored channel is a channel.
    let in_channel = store.channel(conversation_id).ok().flatten().is_some();
    let reply_target = proposal
        .reply_to_message_id
        .as_deref()
        .and_then(|message_id| {
            store
                .messages_by_id(conversation_id, &[message_id.to_owned()])
                .ok()
                .and_then(|mut found| found.remove(message_id))
        })
        .filter(|record| !record.deleted);
    let delivery = delivery_for(proposal, in_channel, reply_target.as_ref());
    if let Delivery::Refuse(reason) = delivery {
        log::warn!("proposal {id} in {conversation_id} not sent: {reason}");
        // The agent hears why: discarded alone reads as if the user threw it away.
        hub.resolve_saying(id, Outcome::Discarded, Some(format!("not sent: {reason}")));
        return None;
    }
    // False when a newer write replaced it since the check above: then this one is not sent.
    if !hub.resolve(id, Outcome::Sent) {
        log::info!("proposal {id} in {conversation_id} was replaced before sending, skipped");
        return None;
    }
    Some(delivery)
}

/// The counterpart of `settle` for a change to a message: true when it is to be carried out.
pub fn settle_reaction(
    hub: &AgentHub,
    reaction: &ReactionProposal,
    ready_at: DateTime<Utc>,
) -> bool {
    let (id, conversation_id) = (&reaction.id, &reaction.conversation_id);
    let kind = reaction.action.name();
    if !reaction_still_pending(hub, reaction) {
        log::info!("{kind} {id} in {conversation_id} was replaced before sending, skipped");
        return false;
    }
    if created_before_ready(reaction.created_at, ready_at) {
        log::info!("{kind} {id} in {conversation_id} was asked before sign-in, not sent");
        hub.resolve_reaction(id, ReactionOutcome::Stale);
        return false;
    }
    if !hub.resolve_reaction(id, ReactionOutcome::Accepted) {
        log::info!("{kind} {id} in {conversation_id} was replaced before sending, skipped");
        return false;
    }
    true
}

/// The hub keeps one pending proposal per conversation: a newer one supersedes the queued one.
pub fn still_pending(hub: &AgentHub, proposal: &Proposal) -> bool {
    hub.pending_proposal(&proposal.conversation_id)
        .is_some_and(|pending| pending.id == proposal.id)
}

/// One pending reaction per message: a newer one supersedes the queued one.
pub fn reaction_still_pending(hub: &AgentHub, reaction: &ReactionProposal) -> bool {
    hub.pending_reactions(&reaction.conversation_id)
        .iter()
        .any(|pending| pending.id == reaction.id)
}

/// The agent was already told `sent`: a failure is told as a second outcome and never retried, so
/// the chat never gets the message twice.
async fn send<R: Remote>(
    engine: &SyncEngine<R>,
    hub: &AgentHub,
    proposal: &Proposal,
    delivery: Delivery,
) {
    let conversation_id = proposal.conversation_id.as_str();
    // The app's `Outgoing::html`: emoji become Teams emoticon tags and code blocks get markers.
    let html = send_html(&Draft::from_markdown(proposal.text.trim()).to_html());
    let mentions: Vec<MentionInput> = proposal
        .mentions
        .iter()
        .map(|mention| MentionInput::user(&mention.user_id, &mention.name))
        .collect();
    let extras = MessageExtras::default();
    let sent = match delivery {
        Delivery::Refuse(_) => return, // answered in `settle`
        Delivery::Flat => {
            engine
                .send_message_with_extras(conversation_id, &html, None, &mentions, &extras)
                .await
        }
        Delivery::Post => {
            engine
                .post_to_channel_with_extras(
                    conversation_id,
                    &html,
                    proposal.subject.as_deref(),
                    &mentions,
                    &extras,
                )
                .await
        }
        // A reply to the thread's root is a plain thread reply, as in the app: no quote of the post.
        Delivery::Reply {
            message_id,
            thread_root_id: Some(root),
        } if root == message_id => {
            engine
                .send_message_with_extras(conversation_id, &html, Some(&root), &mentions, &extras)
                .await
        }
        Delivery::Reply {
            message_id,
            thread_root_id,
        } => {
            engine
                .reply_in_thread_with_extras(
                    conversation_id,
                    &message_id,
                    thread_root_id.as_deref(),
                    &html,
                    &mentions,
                    &extras,
                )
                .await
        }
    };
    match sent {
        Ok(_) => log::info!("sent proposal {} in {conversation_id}", proposal.id),
        Err(error) => {
            let (never_left, reason) = failure(&error);
            log::warn!(
                "proposal {} in {conversation_id} failed after it was answered sent: {reason}",
                proposal.id
            );
            let outcome = if never_left {
                Outcome::Failed
            } else {
                Outcome::MaybeSent
            };
            hub.send_failed(proposal, outcome, reason);
        }
    }
}

/// Whether Teams cannot have the write, and what to tell the agent: like `loggable`, never a
/// service's message, at most its error code.
fn failure(error: &Error) -> (bool, String) {
    let never_left = never_left(error);
    let reason = loggable(error);
    let reason = if never_left {
        reason
    } else {
        format!("it may have been sent, check the conversation first: {reason}")
    };
    (never_left, reason)
}

/// The value the app sends for an agent's reaction (`agent_direct::add_reaction`).
pub fn reaction_value(emoji: &str) -> String {
    api_reaction(&reaction_glyph(emoji))
}

/// The own reaction to take back, `None` when there is none: then nothing is sent.
fn own_reaction(store: &Store, reaction: &ReactionProposal, emoji: &str) -> Option<String> {
    let me = store.meta("me_user_id").ok().flatten()?;
    let record = store
        .messages_by_id(
            &reaction.conversation_id,
            std::slice::from_ref(&reaction.message_id),
        )
        .ok()?
        .remove(&reaction.message_id)?;
    own_reaction_glyph(&teams_core::reactions(&record), emoji, Some(&me))
}

/// Carries out a change to one existing message, as the app's `agent_direct::apply_change`.
async fn react<R: Remote>(
    engine: &SyncEngine<R>,
    store: &Store,
    hub: &AgentHub,
    reaction: &ReactionProposal,
) {
    let (conversation_id, message_id) = (&reaction.conversation_id, &reaction.message_id);
    let result = match &reaction.action {
        MessageAction::React { emoji } => {
            engine
                .post_reaction(conversation_id, message_id, &reaction_value(emoji))
                .await
        }
        MessageAction::Unreact { emoji } => {
            let Some(glyph) = own_reaction(store, reaction, emoji) else {
                log::info!("unreact on {message_id} in {conversation_id}: nothing to remove");
                return;
            };
            engine
                .delete_reaction(conversation_id, message_id, &api_reaction(&glyph))
                .await
        }
        MessageAction::Delete => {
            engine
                .soft_delete_confirmed(conversation_id, message_id)
                .await
        }
        MessageAction::Edit { text, mentions } => {
            let html = send_html(&Draft::from_markdown(text.trim()).to_html());
            let mentions: Vec<MentionInput> = mentions
                .iter()
                .map(|mention| MentionInput::user(&mention.user_id, &mention.name))
                .collect();
            engine
                .edit_post_confirmed(conversation_id, message_id, &html, &mentions, None)
                .await
        }
    };
    match result {
        Ok(()) => {
            log::info!(
                "{} done on {message_id} in {conversation_id}",
                reaction.action.name()
            );
            // An edit or delete reads the message back itself.
            if matches!(
                reaction.action,
                MessageAction::Edit { .. } | MessageAction::Delete
            ) {
                return;
            }
            // The reaction is done: only the cache misses it until the next sync of the message.
            if let Err(error) = engine.refresh_message(conversation_id, message_id).await {
                log::warn!("message not read after a reaction: {}", loggable(&error));
            }
        }
        Err(error) => {
            let (never_left, reason) = failure(&error);
            log::warn!(
                "{} {} to {} in {} failed after it was accepted: {reason}",
                reaction.action.name(),
                reaction.id,
                reaction.message_id,
                reaction.conversation_id
            );
            let outcome = if never_left {
                ReactionOutcome::Failed
            } else {
                ReactionOutcome::MaybeSent
            };
            hub.reaction_failed(reaction, outcome, reason);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Flat,
    Post,
    Reply {
        message_id: String,
        thread_root_id: Option<String>,
    },
    Refuse(&'static str),
}

/// The app's `route()` (agent_direct.rs): a channel reply goes to the thread of the replied-to
/// message, a chat reply quotes it. Images need an upload this server does not do.
pub fn delivery_for(
    proposal: &Proposal,
    in_channel: bool,
    reply_target: Option<&MessageRecord>,
) -> Delivery {
    if !proposal.images.is_empty() {
        return Delivery::Refuse(NO_IMAGES);
    }
    match (in_channel, reply_target) {
        (true, Some(record)) => Delivery::Reply {
            message_id: record.message_id.clone(),
            thread_root_id: Some(
                record
                    .reply_to_id
                    .clone()
                    .unwrap_or_else(|| record.message_id.clone()),
            ),
        },
        (true, None) => Delivery::Post,
        (false, Some(record)) => Delivery::Reply {
            message_id: record.message_id.clone(),
            thread_root_id: None,
        },
        (false, None) => Delivery::Flat,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use mcp::{Proposal, ProposalImage};
    use store::MessageRecord;
    use teams_core::{Error, SyncConfig};
    use tokio::sync::Notify;
    use tokio::task::JoinHandle;

    use super::{
        Delivery, created_before_ready, delivery_for, failure, reaction_value, run, settle,
        settle_reaction,
    };
    use crate::web::fake::{CHAT, Fake, chat_engine};

    fn proposal() -> Proposal {
        Proposal {
            id: "p1".to_owned(),
            conversation_id: "19:c@thread.v2".to_owned(),
            reply_to_message_id: None,
            subject: None,
            text: "Hello".to_owned(),
            mentions: Vec::new(),
            images: Vec::new(),
            free_writing_ask: None,
            agent: None,
            writer: None,
            session_id: None,
            created_at: chrono::Utc::now(),
            direct: true,
        }
    }

    fn record(message_id: &str, reply_to_id: Option<&str>) -> MessageRecord {
        MessageRecord {
            message_id: message_id.to_owned(),
            reply_to_id: reply_to_id.map(str::to_owned),
            ..MessageRecord::default()
        }
    }

    #[test]
    fn delivery_for_routes_like_the_app() {
        assert_eq!(delivery_for(&proposal(), false, None), Delivery::Flat);
        assert_eq!(delivery_for(&proposal(), true, None), Delivery::Post);
        assert_eq!(
            delivery_for(&proposal(), true, Some(&record("r1", Some("root")))),
            Delivery::Reply {
                message_id: "r1".to_owned(),
                thread_root_id: Some("root".to_owned())
            }
        );
        assert_eq!(
            delivery_for(&proposal(), true, Some(&record("root", None))),
            Delivery::Reply {
                message_id: "root".to_owned(),
                thread_root_id: Some("root".to_owned())
            }
        );
        assert_eq!(
            delivery_for(&proposal(), false, Some(&record("m1", None))),
            Delivery::Reply {
                message_id: "m1".to_owned(),
                thread_root_id: None
            }
        );
    }

    #[test]
    fn superseded_proposals_are_not_delivered() {
        let store = Arc::new(store::Store::open_in_memory().unwrap());
        let (sender, _events) = tokio::sync::mpsc::unbounded_channel();
        let hub = mcp::AgentHub::new(store, crate::server_policy(false), sender);
        let new = |text: &str| mcp::NewProposal {
            conversation_id: "19:c@thread.v2".to_owned(),
            text: text.to_owned(),
            direct: true,
            ..mcp::NewProposal::default()
        };
        let first = hub.add_proposal(new("one")).unwrap();
        assert!(super::still_pending(&hub, &first));
        let second = hub.add_proposal(new("two")).unwrap();
        assert!(!super::still_pending(&hub, &first));
        assert!(super::still_pending(&hub, &second));

        let reaction = |emoji: &str| mcp::NewReactionProposal {
            conversation_id: "19:c@thread.v2".to_owned(),
            message_id: "m1".to_owned(),
            action: mcp::MessageAction::React {
                emoji: emoji.to_owned(),
            },
            direct: true,
            ..mcp::NewReactionProposal::default()
        };
        let first = hub.add_reaction_proposal(reaction("\u{1F44D}")).unwrap();
        assert!(super::reaction_still_pending(&hub, &first));
        let second = hub.add_reaction_proposal(reaction("\u{2764}")).unwrap();
        assert!(!super::reaction_still_pending(&hub, &first));
        assert!(super::reaction_still_pending(&hub, &second));
    }

    fn hub() -> Arc<mcp::AgentHub> {
        let store = Arc::new(store::Store::open_in_memory().unwrap());
        let (sender, _events) = tokio::sync::mpsc::unbounded_channel();
        mcp::AgentHub::new(store, crate::server_policy(false), sender)
    }

    fn new_proposal(text: &str) -> mcp::NewProposal {
        mcp::NewProposal {
            conversation_id: "19:c@thread.v2".to_owned(),
            text: text.to_owned(),
            direct: true,
            ..mcp::NewProposal::default()
        }
    }

    fn new_reaction(emoji: &str) -> mcp::NewReactionProposal {
        mcp::NewReactionProposal {
            conversation_id: "19:c@thread.v2".to_owned(),
            message_id: "m1".to_owned(),
            action: mcp::MessageAction::React {
                emoji: emoji.to_owned(),
            },
            direct: true,
            ..mcp::NewReactionProposal::default()
        }
    }

    async fn proposal_outcome(hub: &mcp::AgentHub, id: &str) -> Option<mcp::Outcome> {
        let (events, _) = hub.wait_events(Some(0), Duration::ZERO).await;
        events.into_iter().find_map(|event| match event.kind {
            mcp::EventKind::ProposalResolved {
                proposal_id,
                outcome,
                ..
            } if proposal_id == id => Some(outcome),
            _ => None,
        })
    }

    async fn reaction_outcome(hub: &mcp::AgentHub, id: &str) -> Option<mcp::ReactionOutcome> {
        let (events, _) = hub.wait_events(Some(0), Duration::ZERO).await;
        events.into_iter().find_map(|event| match event.kind {
            mcp::EventKind::ReactionResolved {
                proposal_id,
                outcome,
                ..
            } if proposal_id == id => Some(outcome),
            _ => None,
        })
    }

    #[test]
    fn only_writes_from_before_sign_in_are_stale() {
        let ready = chrono::Utc::now();
        assert!(created_before_ready(
            ready - chrono::Duration::milliseconds(1),
            ready
        ));
        assert!(!created_before_ready(ready, ready));
        assert!(!created_before_ready(
            ready + chrono::Duration::milliseconds(1),
            ready
        ));
    }

    #[tokio::test]
    async fn a_write_is_answered_sent_before_the_send_and_only_once() {
        let hub = hub();
        let store = store::Store::open_in_memory().unwrap();
        let ready = chrono::Utc::now() - chrono::Duration::seconds(1);
        let proposal = hub.add_proposal(new_proposal("one")).unwrap();
        assert_eq!(settle(&hub, &store, &proposal, ready), Some(Delivery::Flat));
        assert_eq!(
            proposal_outcome(&hub, &proposal.id).await,
            Some(mcp::Outcome::Sent)
        );
        // A newer write during the send no longer supersedes this one: it is already answered.
        let next = hub.add_proposal(new_proposal("two")).unwrap();
        assert_eq!(
            proposal_outcome(&hub, &proposal.id).await,
            Some(mcp::Outcome::Sent)
        );
        assert_eq!(settle(&hub, &store, &proposal, ready), None, "never twice");
        assert_eq!(settle(&hub, &store, &next, ready), Some(Delivery::Flat));
    }

    /// `run` over a fake Teams, signed in a second ago.
    async fn delivering(fake: &Arc<Fake>) -> (Arc<mcp::AgentHub>, JoinHandle<()>) {
        let engine = Arc::new(chat_engine(fake, SyncConfig::default()).await);
        let store = Arc::new(store::Store::open_in_memory().unwrap());
        let (sender, events) = tokio::sync::mpsc::unbounded_channel();
        let hub = mcp::AgentHub::new(store.clone(), crate::server_policy(false), sender);
        let ready = chrono::Utc::now() - chrono::Duration::seconds(1);
        let running = tokio::spawn(run(engine, store, hub.clone(), events, ready));
        (hub, running)
    }

    async fn until(done: impl Fn() -> bool) {
        let wait = async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .expect("it happens within seconds");
    }

    /// Writes each text once the one before is answered, as an agent that waits for `sent` does.
    async fn write_all(hub: &mcp::AgentHub, texts: &[&str]) {
        for text in texts {
            let proposal = hub
                .add_proposal(mcp::NewProposal {
                    conversation_id: CHAT.to_owned(),
                    ..new_proposal(text)
                })
                .unwrap();
            until(|| hub.pending_proposal(CHAT).is_none()).await;
            assert_eq!(
                proposal_outcome(hub, &proposal.id).await,
                Some(mcp::Outcome::Sent)
            );
        }
    }

    #[tokio::test]
    async fn writes_made_during_a_slow_send_all_go_out_in_order() {
        let fake = Arc::new(Fake::default());
        let gate = Arc::new(Notify::new());
        *fake.post_gate.lock().unwrap() = Some(gate.clone());
        let (hub, running) = delivering(&fake).await;
        write_all(&hub, &["one", "two", "three"]).await;
        assert!(fake.chatsvc_posts.lock().unwrap().is_empty());
        gate.notify_one();
        until(|| fake.chatsvc_posts.lock().unwrap().len() == 3).await;
        let posts = fake.chatsvc_posts.lock().unwrap().clone();
        for (post, text) in posts.iter().zip(["one", "two", "three"]) {
            assert!(post.1.contains(text), "{}", post.1);
        }
        running.abort();
    }

    #[tokio::test]
    async fn nothing_goes_out_after_a_shutdown_began() {
        let fake = Arc::new(Fake::default());
        let gate = Arc::new(Notify::new());
        *fake.post_gate.lock().unwrap() = Some(gate.clone());
        let (hub, running) = delivering(&fake).await;
        write_all(&hub, &["one", "two"]).await;
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        gate.notify_one();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(fake.chatsvc_posts.lock().unwrap().is_empty());
    }

    /// The outcome and feedback that follow the first answer, or `None` after a short wait.
    async fn second_outcome(hub: &mcp::AgentHub) -> Option<(String, String)> {
        for _ in 0..50 {
            let (events, _) = hub.wait_events(Some(0), Duration::ZERO).await;
            let events = serde_json::to_value(events).unwrap();
            if !events[1].is_null() {
                let text = |field: &str| events[1][field].as_str().unwrap().to_owned();
                assert_eq!(events[1]["proposal_id"], events[0]["proposal_id"]);
                return Some((text("outcome"), text("feedback")));
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        None
    }

    #[tokio::test]
    async fn a_failed_send_is_told_once_and_not_retried() {
        for (status, outcome, reason) in [
            (403, "failed", "HTTP 403"),
            (
                503,
                "maybe_sent",
                "it may have been sent, check the conversation first: HTTP 503",
            ),
        ] {
            let fake = Arc::new(Fake::default());
            *fake.failing_post.lock().unwrap() = Some(status);
            let (hub, running) = delivering(&fake).await;
            write_all(&hub, &["one"]).await;
            assert_eq!(
                second_outcome(&hub).await,
                Some((outcome.to_owned(), reason.to_owned()))
            );
            let post = format!("chatsvc post {CHAT}");
            assert_eq!(fake.calls().iter().filter(|call| **call == post).count(), 1);
            running.abort();
        }
    }

    #[tokio::test]
    async fn a_reaction_fails_only_when_the_reaction_itself_does() {
        let fake = Arc::new(Fake::default());
        let (hub, running) = delivering(&fake).await;
        // Set, though the fake has no such message to read back.
        let in_chat = |conversation_id: &str| mcp::NewReactionProposal {
            conversation_id: conversation_id.to_owned(),
            ..new_reaction("\u{1F44D}")
        };
        hub.add_reaction_proposal(in_chat(CHAT)).unwrap();
        until(|| fake.calls().contains(&"chat_message m1".to_owned())).await;
        assert_eq!(second_outcome(&hub).await, None);
        running.abort();

        let (hub, running) = delivering(&fake).await;
        hub.add_reaction_proposal(in_chat("19:unknown@thread.v2"))
            .unwrap();
        let (outcome, _) = second_outcome(&hub).await.unwrap();
        assert_eq!(outcome, "failed");
        running.abort();
    }

    #[test]
    fn a_missing_sign_in_is_a_failure_that_says_where_to_sign_in() {
        let session = |error| failure(&Error::Graph(graph::Error::Session(error)));
        let (never_left, reason) = session(session::Error::LoginRequired("x".to_owned()));
        assert!(
            never_left && reason.contains("sign in at /signin"),
            "{reason}"
        );
        for uncertain in [
            session::Error::WriteInterrupted("secret".to_owned()),
            session::Error::Cdp("secret".to_owned()),
            session::Error::api(408, "u", serde_json::Value::Null),
        ] {
            let (never_left, reason) = session(uncertain);
            assert!(!never_left && reason.starts_with("it may have been sent"));
            assert!(!reason.contains("secret"));
        }
        // The post worked and its answer could not be read.
        assert!(!failure(&Error::Unsupported("a send answer without a creation time")).0);
    }

    #[tokio::test]
    async fn writes_queued_before_sign_in_are_stale_and_not_sent() {
        let hub = hub();
        let store = store::Store::open_in_memory().unwrap();
        let proposal = hub.add_proposal(new_proposal("late")).unwrap();
        let reaction = hub
            .add_reaction_proposal(new_reaction("\u{1F44D}"))
            .unwrap();
        let ready = chrono::Utc::now() + chrono::Duration::seconds(1);
        assert_eq!(settle(&hub, &store, &proposal, ready), None);
        assert_eq!(
            proposal_outcome(&hub, &proposal.id).await,
            Some(mcp::Outcome::Stale)
        );
        assert!(!settle_reaction(&hub, &reaction, ready));
        assert_eq!(
            reaction_outcome(&hub, &reaction.id).await,
            Some(mcp::ReactionOutcome::Stale)
        );
    }

    #[tokio::test]
    async fn images_are_discarded_and_superseded_writes_skipped() {
        let hub = hub();
        let store = store::Store::open_in_memory().unwrap();
        let ready = chrono::Utc::now() - chrono::Duration::seconds(1);
        let mut with_image = new_proposal("pic");
        with_image.images.push(ProposalImage {
            name: "a.png".to_owned(),
            mime_type: "image/png".to_owned(),
            bytes: Arc::new(vec![1, 2, 3]),
        });
        let proposal = hub.add_proposal(with_image).unwrap();
        assert_eq!(settle(&hub, &store, &proposal, ready), None);
        assert_eq!(
            proposal_outcome(&hub, &proposal.id).await,
            Some(mcp::Outcome::Discarded)
        );
        // The agent hears why it was not sent.
        let (events, _) = hub.wait_events(Some(0), Duration::ZERO).await;
        let told = serde_json::to_value(&events).unwrap();
        let resolved = told
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["proposal_id"] == proposal.id.as_str())
            .unwrap();
        assert_eq!(
            resolved["feedback"],
            format!("not sent: {}", super::NO_IMAGES)
        );
        let first = hub.add_proposal(new_proposal("one")).unwrap();
        hub.add_proposal(new_proposal("two")).unwrap();
        assert_eq!(settle(&hub, &store, &first, ready), None);
    }

    #[tokio::test]
    async fn a_reaction_is_accepted_before_the_send_and_only_once() {
        let hub = hub();
        let ready = chrono::Utc::now() - chrono::Duration::seconds(1);
        let reaction = hub.add_reaction_proposal(new_reaction("\u{2764}")).unwrap();
        assert!(settle_reaction(&hub, &reaction, ready));
        assert_eq!(
            reaction_outcome(&hub, &reaction.id).await,
            Some(mcp::ReactionOutcome::Accepted)
        );
        assert!(!settle_reaction(&hub, &reaction, ready), "never twice");
    }

    #[test]
    fn reactions_go_out_as_the_app_sends_them() {
        for emoji in ["\u{2764}", "\u{2764}\u{FE0F}", "like", "\u{1F44D}\u{1F3FC}"] {
            assert_eq!(
                reaction_value(emoji),
                agent_source::reactions::api_reaction(&agent_source::reactions::reaction_glyph(
                    emoji
                ))
            );
        }
        assert_eq!(reaction_value("\u{2764}"), "\u{2764}\u{FE0F}");
        assert_eq!(reaction_value("like"), "\u{1F44D}");
    }

    #[test]
    fn delivery_for_refuses_images() {
        let mut with_image = proposal();
        with_image.images.push(ProposalImage {
            name: "a.png".to_owned(),
            mime_type: "image/png".to_owned(),
            bytes: Arc::new(vec![1, 2, 3]),
        });
        assert!(matches!(
            delivery_for(&with_image, false, None),
            Delivery::Refuse(_)
        ));
    }
}
