//! Who is asked for the song.

use crate::fingerprint::Signature;
use crate::song::Song;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use uuid::Uuid;

/// The version of the question about sending signatures to Shazam. Raise it when [`QUESTION_TITLE`]
/// or [`QUESTION`] says something else than before: the user is asked again then.
pub const QUESTION_VERSION: u32 = 2;
/// The title of the question.
pub const QUESTION_TITLE: &str = "Recognize songs with Shazam?";
/// What the user has to know before the first recognition, in paragraphs. Nothing is recorded or sent
/// before a yes.
pub const QUESTION: [&str; 3] = [
    "Rizzy Deck listens for up to 12 seconds and sends a fingerprint of the sound to Shazam, a \
     service of Apple. Everything you hear is part of it, also a call. The recording itself stays on \
     this computer. Apple sees the fingerprint, the time and your IP address.",
    "If Shazam knows the song, its cover is loaded from the address in the answer. The server there sees \
     your IP address and which cover it is.",
    "Shazam does not offer this to other programs. It can stop working at any time, and Apple's terms \
     may not allow this use.",
];

/// Something that knows songs by their signatures.
pub trait RecognitionService: Send + Sync {
    /// Asks once, and waits for the answer: not on the thread that draws or records.
    ///
    /// It ends early, with any error, once `cancel` is cancelled.
    fn recognize(
        &self,
        ids: &Ids,
        signature: &Signature,
        cancel: &CancelToken,
    ) -> Result<Answer, ServiceError>;
}

/// What a service said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// It knows the song.
    Song(Box<Song>),
    /// It does not.
    NoMatch {
        /// How much later it wants to be asked again, over more sound.
        listen_more: Option<Duration>,
    },
}

/// Why there is no answer. The texts are written to be shown through [`deck_core::text::sentence`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    /// No connection could be made, for the reason given. It is technical, and not in the text.
    #[error("Shazam cannot be reached. Check your connection")]
    Offline(String),
    /// The connection broke before the answer was there.
    #[error("the connection to Shazam broke. Check your connection")]
    Lost,
    /// The answer took too long.
    #[error("Shazam did not answer in time")]
    Timeout,
    /// The service wants no more requests for now.
    #[error("Shazam takes no more requests from your network for now")]
    TooMany {
        /// How long, if it said so.
        retry_after: Option<Duration>,
    },
    /// The service does not take the request.
    #[error("Shazam refused the request ({status}). Its unofficial interface may have changed")]
    Refused {
        /// The HTTP status.
        status: u16,
    },
    /// The service has a problem of its own.
    #[error("Shazam has a problem of its own ({status}). Try again later")]
    Trouble {
        /// The HTTP status.
        status: u16,
    },
    /// There was an answer, but not one that is known here. The reason never quotes it.
    #[error("Shazam's answer could not be read ({0}). Its unofficial interface may have changed")]
    Changed(String),
}

impl ServiceError {
    /// Whether the same request may well work in a moment.
    pub fn is_passing(&self) -> bool {
        matches!(
            self,
            Self::Offline(_) | Self::Lost | Self::Timeout | Self::Trouble { .. }
        )
    }
}

/// The random ids that go with the requests of one recognition. They are never stored, so that
/// recognitions cannot be connected through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ids {
    /// Stands for the installation of the app.
    pub installation: Uuid,
    /// Stands for the recognition.
    pub tag: Uuid,
}

impl Ids {
    /// New ones.
    pub fn random() -> Self {
        Self {
            installation: Uuid::new_v4(),
            tag: Uuid::new_v4(),
        }
    }
}

type Hook = Box<dyn FnOnce() + Send>;

/// Ends something that runs on another thread. Its clones are the same token.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    is_cancelled: bool,
    hook: Option<Hook>,
}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CancelToken")
            .field(&self.is_cancelled())
            .finish()
    }
}

impl CancelToken {
    /// Whether [`Self::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.state().is_cancelled
    }

    /// Cancels, for good.
    pub fn cancel(&self) {
        let hook = {
            let mut state = self.state();
            state.is_cancelled = true;
            state.hook.take()
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Runs `hook` on cancelling, or at once if that has happened. It takes the place of the one
    /// before, as there is one request at a time.
    pub fn on_cancel(&self, hook: impl FnOnce() + Send + 'static) {
        let mut state = self.state();
        if state.is_cancelled {
            drop(state);
            hook();
        } else {
            state.hook = Some(Box::new(hook));
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Nothing is half done in there if a thread panicked.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn cancelling_runs_the_hook_once() {
        let count = Arc::new(AtomicU32::new(0));
        let hook = || {
            let count = count.clone();
            move || {
                count.fetch_add(1, Ordering::Relaxed);
            }
        };
        let token = CancelToken::default();
        token.on_cancel(hook());
        token.clone().cancel();
        token.cancel();
        assert!(token.is_cancelled());
        assert_eq!(count.load(Ordering::Relaxed), 1);
        token.on_cancel(hook());
        assert_eq!(count.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn errors_are_sentences() {
        let text = ServiceError::Offline("SECRET".into()).to_string();
        assert_eq!(
            deck_core::text::sentence(&text),
            "Shazam cannot be reached. Check your connection."
        );
        assert!(ServiceError::Lost.is_passing());
        assert!(!ServiceError::Refused { status: 403 }.is_passing());
    }
}
