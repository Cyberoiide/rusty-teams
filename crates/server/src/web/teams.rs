//! What the web app asks of Teams through the sync engine, and what its failures mean for a page.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use agent_source::message_html::send_html;
use store::MessageRecord;
use teams_core::{BoxFuture, Delta, Draft, Error, MessageExtras, Result};
use tokio::sync::watch;

use super::{Change, WebState};
use crate::loggable;

/// The newest messages whose senders get a photo when a chat opens: a few pages of the page.
const SENDERS_OF: usize = 300;
/// Send ids remembered. A browser repeats a request within seconds, so a few are plenty.
const RECENT_SENDS: usize = 64;

/// The engine calls of the web app. A trait only because the engine's futures are known to be
/// `Send` for one remote, not for any: the tests run the same engine over a fake remote.
pub trait Teams: Send + Sync {
    fn fetch_newer<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Delta>>;
    fn load_older<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<MessageRecord>>>;
    fn send<'a>(&'a self, chat: &'a str, html: &'a str) -> BoxFuture<'a, Result<MessageRecord>>;
    fn mark_read<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>>;
    fn react<'a>(
        &'a self,
        chat: &'a str,
        message: &'a str,
        value: &'a str,
        on: bool,
    ) -> BoxFuture<'a, Result<()>>;
    fn fetch_avatars<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>>;
}

macro_rules! impl_teams {
    ($engine:ty) => {
        impl Teams for $engine {
            fn fetch_newer<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Delta>> {
                Box::pin(<$engine>::fetch_newer(self, chat))
            }
            fn load_older<'a>(
                &'a self,
                chat: &'a str,
            ) -> BoxFuture<'a, Result<Vec<MessageRecord>>> {
                Box::pin(<$engine>::load_older(self, chat))
            }
            fn send<'a>(
                &'a self,
                chat: &'a str,
                html: &'a str,
            ) -> BoxFuture<'a, Result<MessageRecord>> {
                Box::pin(async move {
                    self.send_message_with_extras(chat, html, None, &[], &MessageExtras::default())
                        .await
                })
            }
            fn mark_read<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>> {
                Box::pin(<$engine>::mark_read(self, chat))
            }
            fn react<'a>(
                &'a self,
                chat: &'a str,
                message: &'a str,
                value: &'a str,
                on: bool,
            ) -> BoxFuture<'a, Result<()>> {
                Box::pin(async move {
                    if on {
                        self.set_reaction(chat, message, value).await
                    } else {
                        self.unset_reaction(chat, message, value).await
                    }
                })
            }
            fn fetch_avatars<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>> {
                Box::pin(<$engine>::fetch_avatars(self, ids))
            }
        }
    };
}

impl_teams!(crate::Engine);
#[cfg(test)]
impl_teams!(teams_core::SyncEngine<super::fake::Handle>);

/// Why a call to Teams failed, as far as a page can act on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    NotSignedIn,
    UnknownChat,
    Teams,
}

impl From<&Error> for Failure {
    fn from(error: &Error) -> Self {
        match error {
            Error::Graph(graph::Error::Session(inner)) if crate::needs_sign_in(inner) => {
                Failure::NotSignedIn
            }
            Error::UnknownConversation(_) => Failure::UnknownChat,
            _ => Failure::Teams,
        }
    }
}

/// A read that several requests can wait for: the messages of a chat newer than the stored ones,
/// or its next older page.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Read {
    Newer(String),
    Older(String),
}

type Answer = Option<std::result::Result<(), Failure>>;

/// The reads under way. Requests for the same one share its answer.
#[derive(Default)]
pub struct Reads(Mutex<HashMap<Read, watch::Receiver<Answer>>>);

/// Runs `read`, or waits for the same one already under way. It has its own task, so a page that
/// goes away does not cut it off for the others.
pub async fn read(
    state: &Arc<WebState>,
    teams: &Arc<dyn Teams>,
    read: Read,
) -> std::result::Result<(), Failure> {
    let mut answer = {
        let mut running = lock(&state.reads.0);
        match running.get(&read) {
            // Closed without an answer: its task died, so start again.
            Some(answer) if answer.has_changed().is_ok() => answer.clone(),
            _ => {
                let (tell, answer) = watch::channel(None);
                running.insert(read.clone(), answer.clone());
                tokio::spawn(run(state.clone(), teams.clone(), read, tell));
                answer
            }
        }
    };
    let answered = answer.wait_for(Option::is_some).await;
    answered
        .ok()
        .and_then(|answer| *answer)
        .unwrap_or(Err(Failure::Teams))
}

async fn run(state: Arc<WebState>, teams: Arc<dyn Teams>, read: Read, tell: watch::Sender<Answer>) {
    let (chat, outcome) = match &read {
        Read::Newer(chat) => (
            chat,
            teams.fetch_newer(chat).await.map(|new| !new.is_empty()),
        ),
        Read::Older(chat) => (chat, teams.load_older(chat).await.map(|_| false)),
    };
    let answer = match &outcome {
        Ok(_) => Ok(()),
        Err(problem) => {
            log::warn!("web chat sync failed: {}", loggable(problem));
            Err(Failure::from(problem))
        }
    };
    lock(&state.reads.0).remove(&read);
    let _ = tell.send(Some(answer));
    // Other open pages have not asked, so they are told.
    if matches!(outcome, Ok(true)) {
        let _ = state.changes.send(Change::Chat(chat.clone()));
    }
    if answer.is_ok() {
        fetch_sender_photos(&state, &*teams, chat).await;
    }
}

/// The chat list only asks for the faces it draws; a group chat shows more people than those.
async fn fetch_sender_photos(state: &WebState, teams: &dyn Teams, chat: &str) {
    let Ok(messages) = state.store.messages(chat, None, SENDERS_OF) else {
        return;
    };
    let senders: HashSet<String> = messages
        .into_iter()
        .filter_map(|message| message.sender_id)
        .collect();
    let senders: Vec<String> = senders.into_iter().collect();
    // The photo loop of `sync` says once when photos cannot be read.
    if let Err(problem) = teams.fetch_avatars(&senders).await {
        log::debug!("sender photos not fetched: {}", loggable(&problem));
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What became of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    Yes { message_id: String },
    No(Failure),
    Maybe,
}

/// The sends the page named, with their answers.
#[derive(Default)]
pub struct Sends(Mutex<VecDeque<(String, watch::Receiver<Option<Sent>>)>>);

/// Sends `text` once, in its own task: a phone that drops the connection does not cancel it.
/// Browsers repeat a POST by themselves when a kept-alive connection breaks before the answer. The
/// page names each send with an `id`, and a repeated one gets the answer of the first.
pub async fn send(
    state: &Arc<WebState>,
    teams: &Arc<dyn Teams>,
    chat: &str,
    text: &str,
    id: Option<String>,
) -> Sent {
    let mut answer = {
        let mut sends = lock(&state.sends.0);
        let known = sends.iter().find(|(seen, _)| Some(seen) == id.as_ref());
        match known.map(|(_, answer)| answer.clone()) {
            Some(answer) => answer,
            None => {
                let (tell, answer) = watch::channel(None);
                if let Some(id) = id {
                    if sends.len() == RECENT_SENDS {
                        sends.pop_front();
                    }
                    sends.push_back((id, answer.clone()));
                }
                let html = send_html(&Draft::from_markdown(text).to_html());
                let post = post(state.clone(), teams.clone(), chat.to_owned(), html);
                tokio::spawn(async move { tell.send(Some(post.await)) });
                answer
            }
        }
    };
    let answered = answer.wait_for(Option::is_some).await;
    answered
        .ok()
        .and_then(|sent| sent.clone())
        .unwrap_or(Sent::Maybe)
}

async fn post(state: Arc<WebState>, teams: Arc<dyn Teams>, chat: String, html: String) -> Sent {
    match teams.send(&chat, &html).await {
        Ok(sent) => {
            let _ = state.changes.send(Change::Chat(chat));
            let _ = state.changes.send(Change::List);
            Sent::Yes {
                message_id: sent.message_id,
            }
        }
        Err(problem) => {
            log::warn!("web send failed: {}", loggable(&problem));
            if never_left(&problem) {
                Sent::No(Failure::from(&problem))
            } else {
                Sent::Maybe
            }
        }
    }
}

/// True only when Teams cannot have the message: refused with a 4xx, or stopped before the post
/// for lack of a token or a chat. Anything else, a broken connection or an error after the post
/// included, may have gone out.
fn never_left(error: &Error) -> bool {
    match error {
        Error::UnknownConversation(_) | Error::Graph(graph::Error::NotAMember) => true,
        Error::Graph(graph::Error::Session(inner)) => match inner {
            session::Error::Api { status, .. } => (400..500).contains(status) && *status != 408,
            session::Error::Cdp(_) | session::Error::WriteInterrupted(_) => false,
            session::Error::NoBrowser { .. }
            | session::Error::NoAppTab
            | session::Error::LoginRequired(_)
            | session::Error::NoFreshToken { .. } => true,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(error: session::Error) -> Error {
        Error::Graph(graph::Error::Session(error))
    }

    #[test]
    fn only_a_refusal_counts_as_not_sent() {
        let api = |status| session(session::Error::api(status, "u", serde_json::Value::Null));
        for status in [400, 401, 403, 404, 413, 429] {
            assert!(never_left(&api(status)), "{status}");
        }
        for status in [0, 408, 500, 502, 503, 504] {
            assert!(!never_left(&api(status)), "{status}");
        }
        assert!(never_left(&session(session::Error::NoAppTab)));
        for uncertain in [
            session(session::Error::WriteInterrupted("closed".to_owned())),
            session(session::Error::Cdp("timed out".to_owned())),
            // The post worked and its answer could not be read.
            Error::Folders("message post has no OriginalArrivalTime".to_owned()),
            Error::Unsupported("a send answer without a creation time"),
        ] {
            assert!(!never_left(&uncertain), "{uncertain}");
        }
    }

    #[test]
    fn failures_name_what_a_page_can_do() {
        let signed_out = session(session::Error::LoginRequired("x".to_owned()));
        assert_eq!(Failure::from(&signed_out), Failure::NotSignedIn);
        assert_eq!(
            Failure::from(&Error::UnknownConversation("c".to_owned())),
            Failure::UnknownChat
        );
        assert_eq!(
            Failure::from(&session(session::Error::Cdp("x".to_owned()))),
            Failure::Teams
        );
    }
}
