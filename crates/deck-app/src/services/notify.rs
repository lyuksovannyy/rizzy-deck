//! Telling the user something from any thread.

use super::Request;
use deck_core::flume::Sender;

/// What kind of news a [`Notice`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Something happened.
    Info,
    /// Something the user wanted is done.
    Success,
    /// Something may not be as expected.
    Warning,
    /// Something did not work.
    Error,
}

/// A short message for the user.
///
/// It appears as a toast in the main window while that has the focus, and as a notification of the
/// system otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The kind.
    pub level: Level,
    /// What happened, in a few words.
    pub title: String,
    /// More about it; may be empty.
    pub body: String,
    /// A newer notice with the same tag takes the place of this one.
    pub tag: String,
}

impl Notice {
    /// A notice whose tag is its title.
    pub fn new(level: Level, title: impl Into<String>, body: impl Into<String>) -> Self {
        let title = title.into();
        Self {
            level,
            tag: title.clone(),
            title,
            body: body.into(),
        }
    }

    /// Sets the tag.
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = tag.into();
        self
    }
}

/// Shows [`Notice`]s. Clones do the same; any thread may use it.
#[derive(Clone)]
pub struct Notifier {
    requests: Sender<Request>,
}

impl Notifier {
    pub(super) fn new(requests: Sender<Request>) -> Self {
        Self { requests }
    }

    /// Shows it.
    pub fn show(&self, notice: Notice) {
        match notice.level {
            Level::Error => log::error!("{}: {}", notice.title, notice.body),
            Level::Warning => log::warn!("{}: {}", notice.title, notice.body),
            _ => log::info!("{}: {}", notice.title, notice.body),
        }
        // Fails while quitting, when nobody is left to read it.
        let _ = self.requests.send(Request::Notify(notice));
    }

    /// Something happened.
    pub fn info(&self, title: impl Into<String>, body: impl Into<String>) {
        self.show(Notice::new(Level::Info, title, body));
    }

    /// Something is done.
    pub fn success(&self, title: impl Into<String>, body: impl Into<String>) {
        self.show(Notice::new(Level::Success, title, body));
    }

    /// Something may not be as expected.
    pub fn warning(&self, title: impl Into<String>, body: impl Into<String>) {
        self.show(Notice::new(Level::Warning, title, body));
    }

    /// Something did not work.
    pub fn error(&self, title: impl Into<String>, error: impl std::fmt::Display) {
        self.show(Notice::new(Level::Error, title, error.to_string()));
    }
}
