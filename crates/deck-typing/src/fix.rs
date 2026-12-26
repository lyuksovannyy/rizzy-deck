//! One fix: what the app asks for, what it can do with it, and how it went.

use crate::Shared;
use deck_core::shortcut::Shortcut;
use deck_input::{InputError, InputSimulator, LayoutBackend, window::WindowKey};
use deck_layout::{Context, LayoutId};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// What the command knows when it asks for a fix.
#[derive(Debug, Clone)]
pub struct Request {
    /// The window to fix the text in.
    pub window: WindowKey,
    /// The shortcut that ran the command, if it was one.
    pub trigger: Option<Shortcut>,
    /// Where the command was run.
    pub from: Origin,
    /// The user's settings for the layouts, and the last target. [`Context::active`] is ignored: the
    /// reader asks the system itself.
    pub context: Context,
    /// The shortcuts that the deck has registered. A fix that would press one is refused.
    pub shortcuts: Vec<Shortcut>,
}

impl Request {
    /// A request without a shortcut and without settings.
    pub fn new(window: WindowKey, from: Origin) -> Self {
        Self {
            window,
            trigger: None,
            from,
            context: Context::default(),
            shortcuts: Vec::new(),
        }
    }
}

/// Where the command was run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// In the app with the text, by a shortcut, a macro or `rizzy-deck invoke`.
    OtherApp,
    /// In a window of the deck, such as the palette, that was opened over the app with the text.
    OwnWindow,
}

/// Why there is nothing to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoFix {
    /// A fix is running or waiting. Drop the request without a message.
    Busy,
    /// The option is off. Fix the selection.
    Off,
    /// The reader is not set up. Fix the selection.
    NeedsSetup,
    /// Nothing was typed that can be fixed. Fix the selection.
    Nothing,
}

/// Something to fix. It can only be run or dropped, which forgets it.
pub struct Fix {
    shared: Arc<Shared>,
}

/// Says nothing about the content.
impl fmt::Debug for Fix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fix")
    }
}

impl Fix {
    /// Switches the layout, deletes the text with Backspace and presses the same keys again. Takes up
    /// to a few seconds, as it waits until the user has let go of all keys. Not for the main thread.
    ///
    /// `same_window` tells whether the window of the [`Request`] still has the keyboard, may be read
    /// and is not full screen; it is asked before each key. `layouts` has to be the backend that
    /// the reader was made with.
    ///
    /// Do not hold a [`DeckTypes`](crate::DeckTypes) meanwhile: it would count as something typed.
    pub fn run(
        self,
        _input: &mut dyn InputSimulator,
        _layouts: &dyn LayoutBackend,
        _same_window: &mut dyn FnMut() -> bool,
    ) -> Outcome {
        // No fix is ever made yet, see `Typing::begin`.
        Outcome::Unchanged(Unchanged::Meanwhile)
    }
}

impl Drop for Fix {
    fn drop(&mut self) {
        self.shared.fixing.store(false, Ordering::SeqCst);
    }
}

/// How a fix went. Errors in it name the reason of the system, never a key.
#[derive(Debug)]
pub enum Outcome {
    /// The text was typed again, and this layout is active now: the next
    /// [`Context::last_target`].
    Fixed {
        /// The layout.
        layout: LayoutId,
    },
    /// Nothing was deleted or typed.
    Unchanged(Unchanged),
    /// Something was deleted and not all of it typed again. The next [`begin`](crate::Typing::begin)
    /// in this window within a minute types the rest.
    Partly(Partly),
}

/// Why nothing was changed.
#[derive(Debug)]
pub enum Unchanged {
    /// The text is the same in all layouts.
    SameInAllLayouts,
    /// There is no other layout to type it in.
    OnlyOneLayout,
    /// The user did not let go of all keys in time.
    KeysHeld,
    /// Something was typed or clicked, or another window got the keyboard.
    Meanwhile,
    /// The layouts could not be read or switched. [`InputError::Unsupported`] where no app can do it,
    /// as on GNOME.
    NotSwitched(InputError),
    /// Typing it again would run a shortcut of the deck.
    RunsShortcut,
    /// Keys cannot be pressed.
    KeysRefused(InputError),
}

/// Why a fix stopped half way.
#[derive(Debug)]
pub enum Partly {
    /// Another window took the keyboard.
    OtherWindow,
    /// The user held a key.
    KeyHeld,
    /// The keys could not be pressed any more.
    KeysRefused(InputError),
}
