//! A clipboard for tests, of this crate and of the ones that use it. It is a clipboard like any
//! other, except that nobody else has access to it.

use super::is_reoffer;
use super::{Backend, Current, MAX_SELECTED, Offer, PutId, Received, Selection, Sink, Unread};
use crate::content::{Content, KDE_SECRET};
use crate::error::{ClipboardError, Result, Skipped};
use crate::ignore::SourceApp;
use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Something that a [`Fake`] clipboard was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Put {
    /// The formats.
    pub content: Content,
    /// Whether it was marked as passing.
    pub passing: bool,
}

/// A clipboard in memory. Clones are the same clipboard.
#[derive(Clone, Default)]
pub struct Fake {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    read: Condvar,
}

#[derive(Default)]
struct State {
    sink: Option<Arc<dyn Sink>>,
    current: Current,
    /// What is selected, with whether it is a secret.
    primary: Option<(Content, bool)>,
    /// How often an application copied something.
    changes: u64,
    /// The last of the puts, while it is there.
    ours: Option<PutId>,
    puts: Vec<Put>,
    /// What applications asked for, over all offers.
    asked: Vec<String>,
    read_at: Option<Instant>,
    refuses: bool,
    /// What happens between the news of a copy and the reading of it.
    slow: Option<Box<dyn FnOnce() + Send>>,
}

impl Fake {
    /// An empty clipboard.
    pub fn new() -> Self {
        Self::default()
    }

    /// An application copies something.
    pub fn copy(&self, content: Content) {
        self.copy_as(content, false, None, Selection::Clipboard);
    }

    /// An application copies something that it marks as a secret, or that comes from a known
    /// application, or to the other clipboard.
    pub fn copy_as(
        &self,
        content: Content,
        sensitive: bool,
        app: Option<SourceApp>,
        selection: Selection,
    ) {
        let types = content.formats().iter().map(|format| format.mime.clone());
        let types: Vec<String> = types.collect();
        let sink = {
            let mut state = self.shared.state.lock();
            if selection == Selection::Clipboard {
                state.ours = None;
                if !is_reoffer(&types) {
                    state.changes += 1;
                }
                state.current = Current {
                    content: content.clone(),
                    sensitive: sensitive || content.get(KDE_SECRET).is_some(),
                    unread: Vec::new(),
                };
            } else {
                let is_secret = sensitive || content.get(KDE_SECRET).is_some();
                state.primary = Some((content.clone(), is_secret));
            }
            state.sink.clone()
        };
        let Some(sink) = sink else {
            return;
        };
        let offer = Offer {
            selection,
            types,
            sensitive,
            source: app.map_or_else(|| sink.focus(), Into::into),
            at: Instant::now(),
        };
        self.shared
            .state
            .lock()
            .slow
            .take()
            .into_iter()
            .for_each(|wait| wait());
        let wants = sink.offered(&offer);
        if wants.is_empty() {
            return;
        }
        let received = wants
            .into_iter()
            .map(|want| {
                self.shared.state.lock().asked.push(want.offered.clone());
                let data = match content.get(&want.offered) {
                    None => Err(Unread::Failed),
                    Some(data) if data.len() > want.limit => Err(Unread::TooLarge),
                    Some(data) => Ok(data.clone()),
                };
                Received { want, data }
            })
            .collect();
        sink.received(&offer, received);
    }

    /// The user selects a text in an application, without copying it, or nothing.
    pub fn select(&self, text: Option<&str>) {
        match text {
            Some(text) => self.copy_as(Content::text(text), false, None, Selection::Primary),
            None => self.shared.state.lock().primary = None,
        }
    }

    /// An application pastes. Returns what it gets.
    pub fn paste(&self) -> Content {
        let mut state = self.shared.state.lock();
        state.read_at = Some(Instant::now());
        self.shared.read.notify_all();
        state.current.content.clone()
    }

    /// Everything that was put on the clipboard by its owner, the oldest first.
    pub fn puts(&self) -> Vec<Put> {
        self.shared.state.lock().puts.clone()
    }

    /// The types that were read from applications.
    pub fn asked(&self) -> Vec<String> {
        self.shared.state.lock().asked.clone()
    }

    /// Lets the next attempts to put something there fail, as when a compositor drops them, or work
    /// again.
    pub fn refuse(&self, refuses: bool) {
        self.shared.state.lock().refuses = refuses;
    }

    /// The next copy is read late, and `meanwhile` happens before.
    pub fn read_late(&self, meanwhile: impl FnOnce() + Send + 'static) {
        self.shared.state.lock().slow = Some(Box::new(meanwhile));
    }

    /// The application has these formats, too, and does not hand them over.
    pub fn hold_back(&self, formats: &[&str]) {
        let formats = formats.iter().map(|name| (*name).to_owned());
        self.shared.state.lock().current.unread = formats.collect();
    }

    /// The clipboard goes away, as when the compositor quits.
    pub fn lose(&self) {
        let sink = self.shared.state.lock().sink.take();
        if let Some(sink) = sink {
            sink.lost(ClipboardError::Service("the test took it away".to_owned()));
        }
    }
}

impl Backend for Fake {
    fn name(&self) -> &'static str {
        "test"
    }

    fn watch(&self, sink: Arc<dyn Sink>) -> Result<()> {
        self.shared.state.lock().sink = Some(sink);
        Ok(())
    }

    fn has_primary(&self) -> bool {
        true
    }

    fn set(&self, content: &Content, passing: bool) -> Result<PutId> {
        let mut state = self.shared.state.lock();
        if state.refuses {
            return Err(ClipboardError::NotTaken);
        }
        let passing = passing || content.get(KDE_SECRET).is_some();
        let content = content.clone().without_notes();
        state.puts.push(Put {
            content: content.clone(),
            passing,
        });
        let put = PutId(state.puts.len() as u64);
        state.ours = Some(put);
        state.current = Current {
            content,
            sensitive: passing,
            unread: Vec::new(),
        };
        Ok(put)
    }

    fn current(&self) -> Result<Current> {
        let mut current = self.shared.state.lock().current.clone();
        current.content = current.content.without_notes();
        Ok(current)
    }

    fn changes(&self) -> u64 {
        self.shared.state.lock().changes
    }

    fn primary_text(&self) -> Result<Option<String>> {
        let state = self.shared.state.lock();
        let Some((content, is_secret)) = &state.primary else {
            return Ok(None);
        };
        if *is_secret {
            return Err(ClipboardError::NotKept(Skipped::Sensitive));
        }
        match content.plain_text() {
            Some(text) if text.len() > MAX_SELECTED => {
                Err(ClipboardError::NotKept(Skipped::TooLarge))
            }
            text => Ok(text.filter(|text| !text.is_empty())),
        }
    }

    fn has(&self, put: PutId) -> bool {
        self.shared.state.lock().ours == Some(put)
    }

    fn wait_until_read(&self, since: Instant, timeout: Duration) -> bool {
        let mut state = self.shared.state.lock();
        let was_read = |state: &mut State| state.read_at.is_some_and(|at| at >= since);
        let until = Instant::now() + timeout;
        let mut not_read = |state: &mut State| !was_read(state);
        let read = &self.shared.read;
        !read
            .wait_while_until(&mut state, &mut not_read, until)
            .timed_out()
    }

    fn stop(&self) {
        self.shared.state.lock().sink = None;
    }
}
