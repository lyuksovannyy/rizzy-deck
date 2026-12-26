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
}

impl Default for Situation {
    fn default() -> Self {
        Self {
            window: None,
            skip_fullscreen: true,
            recording: true,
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

/// Why nothing may be read, as far as the app can know it. `None` is not enough to read: the lock
/// screen, password fields and the input method come on top.
pub(crate) fn pause(situation: &Situation, own_window: bool) -> Option<Pause> {
    if own_window {
        return Some(Pause::OwnWindow);
    }
    if situation.recording {
        return Some(Pause::Recording);
    }
    let Some(window) = &situation.window else {
        return Some(Pause::UnknownApp);
    };
    if window.own {
        Some(Pause::OwnWindow)
    } else if window.listed {
        Some(Pause::Listed(window.app.clone()))
    } else if situation.skip_fullscreen && window.fullscreen == Some(true) {
        Some(Pause::Fullscreen(window.app.clone()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        }
    }

    #[test]
    fn everything_has_to_be_known() {
        assert_eq!(pause(&situation(|_| {}), false), None);
        assert_eq!(pause(&situation(|_| {}), true), Some(Pause::OwnWindow));
        assert!(pause(&Situation::default(), false).is_some());
        assert_eq!(Window::new(&FocusedWindow::default(), ""), None);
        let fresh = Window::new(&focused(), "Kate").unwrap();
        assert!(fresh.listed, "nobody has looked yet");
        let own = situation(|it| it.own = true);
        assert_eq!(pause(&own, false), Some(Pause::OwnWindow));
        let listed = situation(|it| it.listed = true);
        assert_eq!(pause(&listed, false), Some(Pause::Listed("Kate".into())));
        let mut recording = situation(|_| {});
        recording.recording = true;
        assert_eq!(pause(&recording, false), Some(Pause::Recording));
    }

    #[test]
    fn full_screen_counts_when_it_is_known_and_wanted() {
        let mut game = situation(|it| it.fullscreen = Some(true));
        assert_eq!(pause(&game, false), Some(Pause::Fullscreen("Kate".into())));
        game.skip_fullscreen = false;
        assert_eq!(pause(&game, false), None);
        let unknown = situation(|it| it.fullscreen = None);
        assert_eq!(pause(&unknown, false), None);
    }
}
