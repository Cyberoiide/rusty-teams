//! What the web app asks of Teams through the sync engine, and what its failures mean for a page.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use store::MessageRecord;
use teams_core::{BoxFuture, Delta, Error, Result};
use tokio::sync::watch;

use super::features::{
    activity_push, calendar, calls, channels, chat_list, chat_side, composer, custom_emoji, mail,
    message_actions, message_content, settings_more, signin_embed,
};
use super::{Change, WebState};
use crate::{loggable, never_left};

/// The newest messages whose senders get a photo when a chat opens: a few pages of the page.
const SENDERS_OF: usize = 300;
/// Send ids remembered. A browser repeats a request within seconds, so a few are plenty.
const RECENT_SENDS: usize = 64;
/// A longer send id is not one the page made.
pub const MAX_SEND_ID_BYTES: usize = 64;

/// Implements a trait for the engine and for the tests' engine over a fake Teams. The web app
/// reaches the engine through traits only because its futures are known to be `Send` for one
/// remote, not for any.
macro_rules! for_engines {
    (impl $calls:ident { $($body:tt)* }) => {
        impl $calls for crate::Engine {
            $($body)*
        }
        #[cfg(test)]
        impl $calls for teams_core::SyncEngine<crate::web::fake::Handle> {
            $($body)*
        }
    };
}
pub(crate) use for_engines;

/// The engine calls the web app needs whatever its features are.
pub trait Core: Send + Sync {
    fn fetch_newer<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Delta>>;
    fn load_older<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<MessageRecord>>>;
    fn mark_read<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>>;
    fn fetch_avatars<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>>;
}

for_engines!(impl Core {
    fn fetch_newer<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Delta>> {
        Box::pin(self.fetch_newer(chat))
    }
    fn load_older<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<MessageRecord>>> {
        Box::pin(self.load_older(chat))
    }
    fn mark_read<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.mark_read(chat))
    }
    fn fetch_avatars<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.fetch_avatars(ids))
    }
});

/// The engine as `WebState` holds it: the core calls and those each feature declares. Never call
/// it directly, or two features with a call of one name clash: `WebState::core` and the `teams`
/// function of each feature give the part that is theirs.
pub trait Teams:
    Core
    + message_content::Calls
    + message_actions::Calls
    + composer::Calls
    + chat_list::Calls
    + channels::Calls
    + custom_emoji::Calls
    + activity_push::Calls
    + calendar::Calls
    + signin_embed::Calls
    + mail::Calls
    + chat_side::Calls
    + settings_more::Calls
    + calls::Calls
{
}

impl<T> Teams for T where
    T: Core
        + message_content::Calls
        + message_actions::Calls
        + composer::Calls
        + chat_list::Calls
        + channels::Calls
        + custom_emoji::Calls
        + activity_push::Calls
        + calendar::Calls
        + signin_embed::Calls
        + mail::Calls
        + chat_side::Calls
        + settings_more::Calls
        + calls::Calls
{
}

/// Why a call to Teams failed, as far as a page can act on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    NotSignedIn,
    UnknownChat,
    Teams,
    /// A mention of the message finds no place in its text.
    Mentions,
    /// A write without the `id` that tells a repeat from a new write.
    NoId,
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
/// goes away does not cut it off for the others. A read of newer messages that was under way may
/// have read Teams before the caller asked, which then waits for one more: the answer always
/// covers what Teams had when the request came.
pub async fn read(
    state: &Arc<WebState>,
    teams: &Arc<dyn Core>,
    read: Read,
) -> std::result::Result<(), Failure> {
    let (answer, joined) = join_or_start(state, teams, &read);
    let answered = wait(answer).await;
    if joined && answered.is_ok() && matches!(read, Read::Newer(_)) {
        // The one joined is over and out of the list: the next one starts after the request.
        let (answer, _) = join_or_start(state, teams, &read);
        return wait(answer).await;
    }
    answered
}

/// The answer of `read`, and whether it was under way already.
fn join_or_start(
    state: &Arc<WebState>,
    teams: &Arc<dyn Core>,
    read: &Read,
) -> (watch::Receiver<Answer>, bool) {
    let mut running = lock(&state.reads.0);
    match running.get(read) {
        // Closed without an answer: its task died, so start again.
        Some(answer) if answer.has_changed().is_ok() => (answer.clone(), true),
        _ => {
            let (tell, answer) = watch::channel(None);
            running.insert(read.clone(), answer.clone());
            tokio::spawn(run(state.clone(), teams.clone(), read.clone(), tell));
            (answer, false)
        }
    }
}

async fn wait(mut answer: watch::Receiver<Answer>) -> std::result::Result<(), Failure> {
    let answered = answer.wait_for(Option::is_some).await;
    answered
        .ok()
        .and_then(|answer| *answer)
        .unwrap_or(Err(Failure::Teams))
}

async fn run(state: Arc<WebState>, teams: Arc<dyn Core>, read: Read, tell: watch::Sender<Answer>) {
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
async fn fetch_sender_photos(state: &WebState, teams: &dyn Core, chat: &str) {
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

pub fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What became of a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    /// The id of what it made: a message, a chat, a meeting.
    Yes {
        id: String,
    },
    /// Teams cannot have it.
    No(Failure),
    Maybe,
}

/// The outcome of an engine call that gives the id of what it made.
impl From<Result<String>> for Sent {
    fn from(result: Result<String>) -> Self {
        match result {
            Ok(id) => Sent::Yes { id },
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
}

/// The sends the page named, by chat and id, with their answers.
#[derive(Default)]
pub struct Sends(Mutex<VecDeque<NamedSend>>);

/// `(chat, id)` and the answer of that send.
type NamedSend = ((String, String), watch::Receiver<Option<Sent>>);

/// Runs `work` once, in its own task: a phone that drops the connection does not cancel it.
/// Browsers repeat a POST by themselves when a kept-alive connection breaks before the answer. The
/// page names each send with an `id`, and a repeat in the same `chat` gets the answer of the first;
/// its own `work` is dropped, so nothing may happen outside it. Without an `id` nothing runs.
/// Open pages are told that `chat` changed, unless it is `""`.
pub async fn send_once(
    state: &Arc<WebState>,
    chat: &str,
    id: Option<String>,
    work: impl Future<Output = Sent> + Send + 'static,
) -> Sent {
    let Some(id) = id.filter(|id| !id.is_empty()) else {
        return Sent::No(Failure::NoId);
    };
    let key = (chat.to_owned(), id);
    let mut answer = {
        let mut sends = lock(&state.sends.0);
        let known = sends.iter().find(|(seen, _)| *seen == key);
        match known.map(|(_, answer)| answer.clone()) {
            Some(answer) => answer,
            None => {
                let (tell, answer) = watch::channel(None);
                if sends.len() == RECENT_SENDS {
                    sends.pop_front();
                }
                sends.push_back((key, answer.clone()));
                let (state, chat) = (state.clone(), chat.to_owned());
                tokio::spawn(async move {
                    let sent = work.await;
                    // `""` names no chat: an upload changes nothing the pages show.
                    if matches!(sent, Sent::Yes { .. }) && !chat.is_empty() {
                        let _ = state.changes.send(Change::Chat(chat));
                        let _ = state.changes.send(Change::List);
                    }
                    tell.send(Some(sent))
                });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn session(error: session::Error) -> Error {
        Error::Graph(graph::Error::Session(error))
    }

    /// An upload names no chat: the pages are not told to read their chat list again.
    #[tokio::test]
    async fn a_write_of_no_chat_tells_the_pages_nothing() {
        let state =
            crate::web::testing::state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let mut changes = state.changes.subscribe();
        let made = || async { Sent::Yes { id: "x".to_owned() } };
        assert!(matches!(
            send_once(&state, "", Some("1".to_owned()), made()).await,
            Sent::Yes { .. }
        ));
        assert!(changes.try_recv().is_err());
        send_once(&state, "c", Some("1".to_owned()), made()).await;
        assert!(matches!(changes.try_recv(), Ok(Change::Chat(chat)) if chat == "c"));
    }

    /// A repeat is the same id in the same chat; a write without an id never runs.
    #[tokio::test]
    async fn a_send_runs_once_per_chat_and_id() {
        let state =
            crate::web::testing::state_on(Arc::new(store::Store::open_in_memory().unwrap()));
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let made = || {
            let runs = runs.clone();
            async move {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Sent::Yes { id: "x".to_owned() }
            }
        };
        for chat in ["a", "a", "b"] {
            send_once(&state, chat, Some("1".to_owned()), made()).await;
        }
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 2);
        for id in [None, Some(String::new())] {
            let sent = send_once(&state, "a", id, made()).await;
            assert_eq!(sent, Sent::No(Failure::NoId));
        }
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 2);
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
