//! The clipboard of the operating system.
//!
//! A [`Backend`] watches it from the background and tells a [`Sink`]; [`open`] finds the one that
//! works here. What to do with the news is the business of the [engine](crate::Engine), so that the
//! rules about secrets and limits are the same everywhere and are tested without a clipboard.

use crate::content::{Content, Want};
use crate::error::{ClipboardError, Result, Skipped};
use crate::ignore::Focus;
use crate::role::Role;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub mod fake;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod pipes;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

/// More than this is not kept from a clipboard that is to be put back; the formats that fit are.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const MAX_SAVED: usize = 64 * 1024 * 1024;

/// The longest text that [`Backend::primary_text`] reads, in bytes.
pub const MAX_SELECTED: usize = 1024 * 1024;

/// Which of the two clipboards that Linux has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Selection {
    /// What Copy fills and Paste empties.
    Clipboard,
    /// What selecting a text fills and the middle mouse button pastes. Linux only.
    Primary,
}

impl Selection {
    #[cfg(target_os = "linux")]
    const BOTH: [Self; 2] = [Self::Clipboard, Self::Primary];

    #[cfg(target_os = "linux")]
    fn index(self) -> usize {
        match self {
            Self::Clipboard => 0,
            Self::Primary => 1,
        }
    }
}

/// Something was copied. Nothing of it has been read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// Where it was put.
    pub selection: Selection,
    /// The formats that the application has, as MIME types or in its own spelling.
    pub types: Vec<String>,
    /// The application marked it as a secret, or as not meant for a history. What is only there for
    /// a moment and no secret is not offered at all, where the system tells the two apart.
    pub sensitive: bool,
    /// The application that did it, as far as the system says so, or else [`Sink::focus`] at the
    /// moment when it happened: reading may take a while, and the user goes on meanwhile.
    pub source: Focus,
    /// When it was put there, as far as the backend knows. Reading waits for slow applications, so
    /// this may be a while ago.
    pub at: Instant,
}

impl Offer {
    /// Whether nobody copied this: a program offers again what was there before.
    pub fn is_reoffer(&self) -> bool {
        is_reoffer(&self.types)
    }
}

fn is_reoffer(types: &[String]) -> bool {
    types.iter().any(|name| Role::of(name) == Role::Reoffer)
}

/// What became of one [`Want`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    /// What was asked for.
    pub want: Want,
    /// The data, or why there is none.
    pub data: Result<Arc<[u8]>, Unread>,
}

/// Why a format could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// It is longer than the limit.
    TooLarge,
    /// The application did not hand it over, or took too long.
    Failed,
}

/// Is told what happens on the clipboard, on a thread of the backend.
pub trait Sink: Send + Sync {
    /// Where the user is now. Cheap; it is called while the news of a copy arrives.
    fn focus(&self) -> Focus;

    /// Something was copied. Returns what to read of it; nothing leaves it alone.
    ///
    /// What this process put there itself is not reported.
    fn offered(&self, offer: &Offer) -> Vec<Want>;

    /// What was asked for is here.
    fn received(&self, offer: &Offer, received: Vec<Received>);

    /// The backend cannot go on.
    fn lost(&self, error: ClipboardError);
}

/// What is on the clipboard now, with all its formats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Current {
    /// The formats, in the application's own spelling, without the ones that are not
    /// [content](crate::role::Role).
    pub content: Content,
    /// The application marked it as a secret.
    pub sensitive: bool,
    /// The formats that are there and could not be read, by their names: they are too long, the
    /// application did not hand them over in time, or nobody can copy them.
    pub unread: Vec<String>,
}

impl Current {
    /// Whether [`Backend::set`] would bring back all of it. A format that could not be read does not
    /// matter if the same thing is there in another one.
    pub fn is_whole(&self) -> bool {
        (self.unread.iter()).all(|name| crate::content::is_spare(name, &self.content))
    }
}

/// Names what one [`Backend::set`] put on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PutId(pub(crate) u64);

/// The clipboard of an operating system.
pub trait Backend: Send + Sync {
    /// How it works, for the diagnostics: "ext-data-control-v1".
    fn name(&self) -> &'static str;

    /// Tells `sink` about every change from now on. Called once.
    fn watch(&self, sink: Arc<dyn Sink>) -> Result<()>;

    /// Whether [`Offer::source`] is the application that owns the clipboard, whatever has the focus.
    fn names_owner(&self) -> bool {
        false
    }

    /// Whether there is a [`Selection::Primary`].
    fn has_primary(&self) -> bool {
        false
    }

    /// Puts content on the clipboard. It stays until something else is copied or the backend is
    /// stopped. Content that is `passing`, because it is about to be replaced again, is marked so
    /// that clipboard managers do not keep it. Content that has [`KDE_SECRET`] is marked, too.
    /// Other notes in it are not offered; see [`Role`](crate::role::Role).
    ///
    /// Returns when the content is there. If the system drops it, that is
    /// [`ClipboardError::NotTaken`], and the clipboard may have anything then, also nothing.
    ///
    /// [`KDE_SECRET`]: crate::content::KDE_SECRET
    fn set(&self, content: &Content, passing: bool) -> Result<PutId>;

    /// Reads what is on the clipboard.
    fn current(&self) -> Result<Current>;

    /// Counts what other applications copied to the clipboard, from [`Backend::watch`] on. What is
    /// put there with [`Backend::set`] is not in it, nor what a clipboard manager
    /// [offers again](Role::Reoffer), nor the primary selection.
    ///
    /// Only for telling whether something was copied since the last look, also the same thing once
    /// more: where the system counts the formats, one copy may be several.
    fn changes(&self) -> u64;

    /// The text that is selected now, whether or not it was copied: that of
    /// [`Selection::Primary`]. `None` if nothing is, or something without a text.
    ///
    /// A text that its application marks as a secret is not read, and one of more than
    /// [`MAX_SELECTED`] bytes is not either; both are [`ClipboardError::NotKept`].
    fn primary_text(&self) -> Result<Option<String>> {
        Err(deck_core::platform::PlatformError::unsupported(
            "Reading the selected text",
            "only Linux hands out the selected text without copying it",
        )
        .into())
    }

    /// Whether what this [`Backend::set`] put there is still there.
    fn has(&self, put: PutId) -> bool;

    /// Waits until an application has read what was put there, `since` this moment, but not longer
    /// than `timeout`. Whether one has. Where the system does not tell, this waits for as long as
    /// applications usually take and says yes.
    fn wait_until_read(&self, since: Instant, timeout: Duration) -> bool;

    /// Stops watching, and stops handing out what was [`set`](Backend::set).
    fn stop(&self);
}

/// Waits for a thread of a backend to end.
fn join(thread: std::thread::JoinHandle<()>) {
    // The thread that says that the clipboard is lost may be the one that drops the backend.
    if thread.thread().id() == std::thread::current().id() {
        return;
    }
    if thread.join().is_err() {
        log::error!("a thread of the clipboard panicked");
    }
}

/// How long applications usually take to paste, on the systems that do not tell when they did.
#[cfg_attr(target_os = "linux", allow(dead_code))]
const USUAL_PASTE: Duration = Duration::from_millis(350);

/// Connects to the clipboard of this session. The error says what is missing.
pub fn open() -> Result<Box<dyn Backend>> {
    #[cfg(target_os = "linux")]
    return open_linux();
    #[cfg(target_os = "windows")]
    return Ok(Box::new(windows::Windows::open()?));
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::MacOs::open()?));
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    return Err(deck_core::platform::PlatformError::unsupported(
        "The clipboard history",
        "it is made for Windows, macOS and Linux",
    )
    .into());
}

/// Wayland if the session has it, because an X11 client there sees only what XWayland passes on.
#[cfg(target_os = "linux")]
fn open_linux() -> Result<Box<dyn Backend>> {
    use deck_core::platform::PlatformError;
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if is_set("WAYLAND_DISPLAY") || is_set("WAYLAND_SOCKET") {
        return Ok(Box::new(wayland::Wayland::open()?));
    }
    if is_set("DISPLAY") {
        return Ok(Box::new(x11::X11::open()?));
    }
    Err(PlatformError::unsupported(
        "The clipboard history",
        "neither WAYLAND_DISPLAY nor DISPLAY is set, so there is no desktop session",
    )
    .into())
}

/// The formats to offer on Linux, with the mark of a secret if it is one or is `passing`.
#[cfg(target_os = "linux")]
fn offer_of(content: &Content, passing: bool) -> Content {
    use crate::content::KDE_SECRET;
    let mut offered = content.offered();
    if passing || content.get(KDE_SECRET).is_some() {
        offered.set(KDE_SECRET, *b"secret");
    }
    offered
}

/// The format to read a selected text in, and the most of it. `None` if it has no plain text.
#[cfg(target_os = "linux")]
fn text_wanted(types: &[String]) -> Option<Want> {
    let keep = crate::content::Keep {
        max_text: MAX_SELECTED,
        ..Default::default()
    };
    let mut wants = crate::content::choose(types, &keep).into_iter();
    wants.find(|want| want.mime == crate::content::TEXT)
}

/// The text of what was read for [`text_wanted`].
#[cfg(target_os = "linux")]
fn selected_text(data: Result<Vec<u8>, Unread>) -> Result<Option<String>> {
    match data {
        Ok(data) => {
            let text = crate::content::decode_text(&data);
            Ok(Some(text).filter(|text| !text.is_empty()))
        }
        Err(Unread::TooLarge) => Err(ClipboardError::NotKept(Skipped::TooLarge)),
        Err(Unread::Failed) => Err(ClipboardError::Service(
            "the application did not hand over the selected text".to_owned(),
        )),
    }
}

/// What was read of the clipboard is all of it but the notes.
#[cfg(target_os = "linux")]
fn is_content(name: &str) -> bool {
    Role::of(name) == Role::Content
}

impl From<Unread> for Skipped {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::TooLarge => Self::TooLarge,
            Unread::Failed => Self::Kind,
        }
    }
}
