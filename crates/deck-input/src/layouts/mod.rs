//! The keyboard layouts that are set up: what their keys give, which one is active, and switching.
//!
//! No system has a backend yet: [`open`] returns an `Unsupported` error everywhere, and
//! [`held_modifiers`] never knows. [`FakeLayouts`] is for tests.

mod fake;

pub use fake::FakeLayouts;

use crate::error::{InputError, Result};
use crate::window::StopGuard;
use deck_core::keys::Modifiers;
use deck_layout::Layout;
use flume::Receiver;

/// Reads and switches the keyboard layouts of the system. A layout is known by its place in
/// [`list`](Self::list).
///
/// Some desktops keep a layout for each window, so ask and switch only while the window it is about
/// has the focus.
pub trait LayoutBackend: Send + Sync {
    /// The name of the backend, for logs and the settings page.
    fn name(&self) -> &'static str;

    /// The layouts in the order of the system, with their tables. May take some milliseconds.
    fn list(&self) -> Result<Vec<Layout>>;

    /// Which one is active. `None` if the desktop does not tell.
    fn active(&self) -> Result<Option<usize>>;

    /// Switches, and returns only after the system has confirmed it. An error says why it did not
    /// and what the user can do.
    fn activate(&self, index: usize) -> Result<()>;

    /// Starts to report changes. It has no first item: watch first, then ask for
    /// [`active`](Self::active).
    fn watch(&self) -> Result<LayoutEvents>;
}

/// What changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutEvent {
    /// This layout is active now.
    Active(usize),
    /// Layouts were added, removed or moved: read everything again.
    ListChanged,
}

/// The changes of the layouts. Dropping it stops the watching. The stream ends when the desktop goes
/// away.
pub struct LayoutEvents {
    receiver: Receiver<LayoutEvent>,
    _stop: StopGuard,
}

impl LayoutEvents {
    /// The events that a backend sends to the other end. `stop` runs when the stream is dropped.
    pub fn new(
        receiver: Receiver<LayoutEvent>,
        stop: impl FnOnce() + Send + Sync + 'static,
    ) -> Self {
        Self {
            receiver,
            _stop: StopGuard::new(stop),
        }
    }

    /// The channel. It ends when `self` is dropped.
    pub fn receiver(&self) -> &Receiver<LayoutEvent> {
        &self.receiver
    }
}

/// Opens the backend for this session.
///
/// # Errors
///
/// [`InputError::Unsupported`] where there is none, for now everywhere.
pub fn open() -> Result<Box<dyn LayoutBackend>> {
    Err(InputError::unsupported(
        "Reading the keyboard layouts",
        "this version cannot do it on any system yet",
    ))
}

/// The modifiers that are held on the keyboard now. `None` if the system does not tell, for now
/// always.
pub fn held_modifiers() -> Result<Option<Modifiers>> {
    Ok(None)
}
