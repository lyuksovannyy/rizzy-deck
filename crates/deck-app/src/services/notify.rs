//! Telling the user something from any thread.

use super::Request;
use deck_core::flume::Sender;
use std::fmt;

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
#[derive(Clone, PartialEq, Eq)]
pub struct Notice {
    /// The kind.
    pub level: Level,
    /// What happened, in a few words.
    pub title: String,
    /// More about it; may be empty.
    pub body: String,
    /// A newer notice with the same tag takes the place of this one.
    pub tag: String,
    /// Whether the log and `Debug` have nothing but the tag, as the text is about what the user listens to
    /// or the like. The tag must not say it either.
    pub is_private: bool,
}

impl fmt::Debug for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut notice = f.debug_struct("Notice");
        notice.field("level", &self.level).field("tag", &self.tag);
        if self.is_private {
            return notice.finish_non_exhaustive();
        }
        notice.field("title", &self.title).field("body", &self.body);
        notice.finish()
    }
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
            is_private: false,
        }
    }

    /// A notice whose text stays out of the log. The tag is in it.
    pub fn private(
        level: Level,
        tag: &'static str,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            is_private: true,
            ..Self::new(level, title, body).with_tag(tag)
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
        let level = match notice.level {
            Level::Error => log::Level::Error,
            Level::Warning => log::Level::Warn,
            _ => log::Level::Info,
        };
        match notice.is_private {
            true => log::log!(level, "a notice about {:?}", notice.tag),
            false => log::log!(level, "{}: {}", notice.title, notice.body),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_notice_does_not_say_what_it_is_about() {
        let text = format!(
            "{:?}",
            Notice::private(Level::Info, "song", "Canary", "Flies")
        );
        assert!(text.contains("song") && !text.contains("Canary") && !text.contains("Flies"));
        let text = format!("{:?}", Notice::new(Level::Info, "Canary", ""));
        assert!(text.contains("Canary"));
    }
}
