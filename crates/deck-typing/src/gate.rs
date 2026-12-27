//! Whether to read, given everything that is known.

use crate::{AppName, Pause};
use deck_input::{FocusedWindow, window::WindowKey};

/// What the app knows about the desktop. The default knows nothing, so it pauses the reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Situation {
    /// The window that has the keyboard. `None` if there is none, or it is not known which.
    pub window: Option<Window>,
    /// The setting "Off in full-screen apps".
    pub skip_fullscreen: bool,
    /// A shortcut or a macro is being recorded.
    pub recording: bool,
    /// The desktop has no way to tell which window has the keyboard, so that the window will never be
    /// known. This is shown as a missing step of the setup, [`Setup::AppUnknown`](crate::Setup).
    pub unwatched: bool,
}

impl Default for Situation {
    fn default() -> Self {
        Self {
            window: None,
            skip_fullscreen: true,
            recording: true,
            unwatched: false,
        }
    }
}

/// The window that has the keyboard, as far as the reader is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// Which one. What was typed is forgotten when this changes.
    pub key: WindowKey,
    /// The name of its app, for [`Pause`].
    pub app: AppName,
    /// It belongs to the deck.
    pub own: bool,
    /// Its app is on a list of apps to leave alone. True from [`Self::new`], until it was looked up.
    pub listed: bool,
    /// Whether it is full screen. `None`, not known, counts as no, since the list still works there.
    pub fullscreen: Option<bool>,
}

impl Window {
    /// A window that is not read yet, because `listed` is to be looked up. `None` if nothing tells
    /// what app it belongs to.
    pub fn new(window: &FocusedWindow, app: impl Into<AppName>) -> Option<Self> {
        Some(Self {
            key: window.key()?,
            app: app.into(),
            own: window.pid == Some(std::process::id()),
            listed: true,
            fullscreen: window.fullscreen,
        })
    }
}

/// What the reader itself finds out. The default knows nothing, so it is closed.
#[derive(Clone, Copy, Default)]
pub(crate) struct Known {
    /// A window of the deck has the keyboard.
    pub(crate) own_window: bool,
    /// Whether the screen is locked, or the session is not the one in front.
    pub(crate) locked: Option<bool>,
    /// Whether a password field has the keyboard, or something protects it.
    pub(crate) protected: Option<bool>,
    pub(crate) layout: ActiveLayout,
    /// Whether an input method composes the text, so that keys are not characters.
    pub(crate) composes: Option<bool>,
    /// The system has stopped the source too often.
    pub(crate) stopped: bool,
}

/// What is known about the active layout.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ActiveLayout {
    #[default]
    Unknown,
    /// A program composes the text.
    InputMethod,
    /// There is no other one to type the text in.
    Alone,
    Table,
}

/// Why nothing may be read. `None` only if everything is known to be fine. Full screen is the one thing
/// that may be unknown.
pub(crate) fn pause(situation: &Situation, known: &Known) -> Option<Pause> {
    // Before all others, as the desktop may go on telling the window that is behind the lock screen.
    if known.locked != Some(false) {
        return Some(Pause::Locked);
    }
    if known.own_window {
        return Some(Pause::OwnWindow);
    }
    if situation.recording {
        return Some(Pause::Recording);
    }
    let Some(window) = &situation.window else {
        return Some(Pause::UnknownApp);
    };
    if window.own {
        return Some(Pause::OwnWindow);
    }
    if window.listed {
        return Some(Pause::Listed(window.app.clone()));
    }
    if situation.skip_fullscreen && window.fullscreen == Some(true) {
        return Some(Pause::Fullscreen(window.app.clone()));
    }
    if known.stopped {
        return Some(Pause::Stopped);
    }
    if known.protected != Some(false) {
        return Some(Pause::Protected);
    }
    if known.composes != Some(false) {
        return Some(Pause::InputMethod);
    }
    match known.layout {
        ActiveLayout::Unknown => Some(Pause::LayoutUnknown),
        ActiveLayout::InputMethod => Some(Pause::InputMethod),
        ActiveLayout::Alone => Some(Pause::OneLayout),
        ActiveLayout::Table => None,
    }
}

/// Whether the source may be open while a window of the deck opens or closes, for noticing that something
/// was typed or clicked and nothing else. The window may be the deck's, or none for the moment in which
/// the focus moves. Everything that is known to protect the keyboard closes it all the same.
pub(crate) fn may_watch(situation: &Situation, known: &Known) -> bool {
    let is_left_alone = |window: &Window| {
        !window.own
            && (window.listed || situation.skip_fullscreen && window.fullscreen == Some(true))
    };
    known.locked == Some(false)
        && known.protected != Some(true)
        && !known.stopped
        && !situation.recording
        && !situation.unwatched
        && !situation.window.as_ref().is_some_and(is_left_alone)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FINE: Known = Known {
        own_window: false,
        locked: Some(false),
        protected: Some(false),
        layout: ActiveLayout::Table,
        composes: Some(false),
        stopped: false,
    };

    fn focused() -> FocusedWindow {
        FocusedWindow {
            app_id: "org.kde.kate".into(),
            pid: Some(std::process::id() + 1),
            ..FocusedWindow::default()
        }
    }

    fn situation(change: impl FnOnce(&mut Window)) -> Situation {
        let mut window = Window::new(&focused(), "Kate").unwrap();
        window.listed = false;
        change(&mut window);
        Situation {
            window: Some(window),
            skip_fullscreen: true,
            recording: false,
            unwatched: false,
        }
    }

    fn reason(change: impl FnOnce(&mut Window)) -> Option<Pause> {
        pause(&situation(change), &FINE)
    }

    #[test]
    fn the_app_has_to_be_known_and_wanted() {
        assert_eq!(reason(|_| {}), None);
        assert!(pause(&Situation::default(), &FINE).is_some());
        assert_eq!(Window::new(&FocusedWindow::default(), ""), None);
        let fresh = Window::new(&focused(), "Kate").unwrap();
        assert!(fresh.listed, "nobody has looked yet");
        assert_eq!(reason(|it| it.own = true), Some(Pause::OwnWindow));
        let listed = reason(|it| it.listed = true);
        assert_eq!(listed, Some(Pause::Listed("Kate".into())));
        let mut unknown = situation(|_| {});
        unknown.window = None;
        assert_eq!(pause(&unknown, &FINE), Some(Pause::UnknownApp));
        let mut recording = situation(|_| {});
        recording.recording = true;
        assert_eq!(pause(&recording, &FINE), Some(Pause::Recording));
    }

    #[test]
    fn what_the_reader_does_not_know_keeps_it_closed() {
        let with = |change: fn(&mut Known)| {
            let mut known = FINE;
            change(&mut known);
            pause(&situation(|_| {}), &known)
        };
        assert!(pause(&situation(|_| {}), &Known::default()).is_some());
        assert_eq!(with(|it| it.locked = None), Some(Pause::Locked));
        assert_eq!(with(|it| it.locked = Some(true)), Some(Pause::Locked));
        assert_eq!(with(|it| it.protected = None), Some(Pause::Protected));
        assert_eq!(with(|it| it.protected = Some(true)), Some(Pause::Protected));
        assert_eq!(with(|it| it.own_window = true), Some(Pause::OwnWindow));
        assert_eq!(
            with(|it| it.composes = Some(true)),
            Some(Pause::InputMethod)
        );
        assert_eq!(with(|it| it.composes = None), Some(Pause::InputMethod));
        assert_eq!(with(|it| it.stopped = true), Some(Pause::Stopped));
        for (layout, expected) in [
            (ActiveLayout::Unknown, Pause::LayoutUnknown),
            (ActiveLayout::InputMethod, Pause::InputMethod),
            (ActiveLayout::Alone, Pause::OneLayout),
        ] {
            let known = Known { layout, ..FINE };
            assert_eq!(pause(&situation(|_| {}), &known), Some(expected));
        }
    }

    #[test]
    fn watching_needs_nearly_the_same() {
        let own = Known {
            own_window: true,
            protected: None,
            ..FINE
        };
        let own = |change: fn(&mut Known)| {
            let mut known = own;
            change(&mut known);
            may_watch(&situation(|_| {}), &known)
        };
        assert!(own(|_| {}));
        assert!(!own(|it| it.locked = None) && !own(|it| it.locked = Some(true)));
        assert!(!own(|it| it.protected = Some(true)) && !own(|it| it.stopped = true));
        let of = |change: fn(&mut Window)| may_watch(&situation(change), &FINE);
        assert!(of(|it| it.own = true));
        assert!(!of(|it| it.listed = true) && !of(|it| it.fullscreen = Some(true)));
        let mut nobody = situation(|_| {});
        nobody.window = None;
        assert!(may_watch(&nobody, &FINE), "the focus is on its way");
        nobody.recording = true;
        assert!(!may_watch(&nobody, &FINE));
        assert!(!may_watch(&Situation::default(), &Known::default()));
    }

    #[test]
    fn full_screen_counts_when_it_is_known_and_wanted() {
        let mut game = situation(|it| it.fullscreen = Some(true));
        assert_eq!(pause(&game, &FINE), Some(Pause::Fullscreen("Kate".into())));
        game.skip_fullscreen = false;
        assert_eq!(pause(&game, &FINE), None);
        assert_eq!(reason(|it| it.fullscreen = None), None);
    }
}
