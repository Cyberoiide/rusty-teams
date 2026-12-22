use std::sync::Arc;

use mcp::{AgentHub, Outcome, Proposal, ReactionOutcome, ReactionProposal, UiEvent};
use store::{MessageRecord, Store};
use teams_core::{Draft, MentionInput, MessageExtras};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{Engine, loggable};

const NO_IMAGES: &str = "images are not supported by teams-server";

/// Sends what the agent wrote without review, one proposal at a time so a chat keeps its order.
pub async fn run(
    engine: Arc<Engine>,
    store: Arc<Store>,
    hub: Arc<AgentHub>,
    mut events: UnboundedReceiver<UiEvent>,
) {
    while let Some(event) = events.recv().await {
        match event {
            UiEvent::ProposalChanged(proposal) if proposal.direct => {
                let outcome = match send(&engine, &store, &proposal).await {
                    Ok(()) => {
                        log::info!(
                            "sent proposal {} in {}",
                            proposal.id,
                            proposal.conversation_id
                        );
                        Outcome::Sent
                    }
                    Err(reason) => {
                        log::warn!(
                            "proposal {} in {} not sent: {reason}",
                            proposal.id,
                            proposal.conversation_id
                        );
                        Outcome::Discarded
                    }
                };
                hub.resolve(&proposal.id, outcome);
            }
            UiEvent::ReactionProposalChanged(reaction) if reaction.direct => {
                let outcome = react(&engine, &reaction).await;
                hub.resolve_reaction(&reaction.id, outcome);
            }
            _ => {}
        }
    }
}

async fn send(engine: &Engine, store: &Store, proposal: &Proposal) -> Result<(), String> {
    let conversation_id = proposal.conversation_id.as_str();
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
    let html = Draft::from_markdown(proposal.text.trim()).to_html();
    let mentions: Vec<MentionInput> = proposal
        .mentions
        .iter()
        .map(|mention| MentionInput::user(&mention.user_id, &mention.name))
        .collect();
    let extras = MessageExtras::default();
    let sent = match delivery_for(proposal, in_channel, reply_target.as_ref()) {
        Delivery::Refuse(reason) => return Err(reason.to_owned()),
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
    sent.map(drop).map_err(|error| loggable(&error))
}

async fn react(engine: &Engine, reaction: &ReactionProposal) -> ReactionOutcome {
    match engine
        .set_reaction(
            &reaction.conversation_id,
            &reaction.message_id,
            &reaction.emoji,
        )
        .await
    {
        Ok(()) => {
            log::info!(
                "reacted to {} in {}",
                reaction.message_id,
                reaction.conversation_id
            );
            ReactionOutcome::Accepted
        }
        Err(error) => {
            log::warn!(
                "reaction {} to {} in {} not set: {}",
                reaction.id,
                reaction.message_id,
                reaction.conversation_id,
                loggable(&error)
            );
            ReactionOutcome::Discarded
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

    use mcp::{Proposal, ProposalImage};
    use store::MessageRecord;

    use super::{Delivery, delivery_for};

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
