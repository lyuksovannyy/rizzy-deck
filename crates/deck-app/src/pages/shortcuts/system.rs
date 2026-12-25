//! How global shortcuts work on this system, in plain words.

use crate::services::ServiceError;
use deck_hotkeys::{BackendKind, BackendStatus, BindingState, HotkeyStatus};

/// Something the user can press about a [`Part`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Remedy {
    /// The page of the desktop's settings with our shortcuts.
    DesktopSettings,
    /// The page of the macOS settings where watching the keyboard is allowed.
    InputMonitoring,
}

impl Remedy {
    pub const fn label(self) -> &'static str {
        match self {
            Self::DesktopSettings => "Open desktop shortcut settings",
            Self::InputMonitoring => "Open Input Monitoring settings",
        }
    }
}

/// The address of the macOS settings for [`Remedy::InputMonitoring`].
pub(super) const INPUT_MONITORING: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent";

/// Whether a [`Part`] works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    On,
    Off,
    /// The desktop has asked the user something.
    Waiting,
}

impl State {
    pub const fn label(self) -> &'static str {
        match self {
            Self::On => "On",
            Self::Off => "Off",
            Self::Waiting => "Waiting for you",
        }
    }
}

/// One way to get shortcuts, and what it is good for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    pub title: &'static str,
    pub state: State,
    /// What it is good for, and if it is off, what is missing and how to get it. May hold commands;
    /// see [`super::guide`].
    pub text: String,
    pub remedy: Option<Remedy>,
}

/// The situation of this system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Situation {
    /// All of it in a sentence or two.
    pub summary: String,
    /// Whether the user has to do something before all shortcuts work.
    pub urgent: bool,
    /// Whether nothing works, so that the parts are what the user needs to read now.
    pub broken: bool,
    pub parts: Vec<Part>,
}

/// Explains what the shortcuts service found. `separate` says that this instance keeps away from
/// the desktop's list of shortcuts, because it runs beside the usual one.
pub(super) fn explain(status: &HotkeyStatus, separate: bool) -> Situation {
    let is_waiting = (status.bindings.iter()).any(|it| it.state == BindingState::WaitingForUser);
    let mut parts: Vec<Part> = (status.backends.iter())
        .map(|backend| part(backend, is_waiting))
        .collect();
    let find = |kind| (status.backends.iter()).find(|backend| backend.backend == kind);
    if separate && find(BackendKind::Evdev).is_some() && find(BackendKind::Portal).is_none() {
        parts.insert(
            0,
            Part {
                title: "Desktop shortcuts",
                state: State::Off,
                text: "Not used by this window: it runs from a folder of its own \
                       (RIZZY_DECK_HOME), and the desktop keeps one list of shortcuts for the \
                       usual rizzy-deck."
                    .into(),
                remedy: None,
            },
        );
    }
    if let Some(problem) = &status.capture_problem
        // The part about the input devices says it already.
        && find(BackendKind::Evdev).is_none_or(|backend| backend.available)
        && find(BackendKind::MacEventTap).is_none_or(|backend| backend.available)
    {
        parts.push(Part {
            title: "Recording",
            state: State::Off,
            text: format!(
                "New shortcuts are recorded only while this window has the keyboard. {problem}"
            ),
            remedy: None,
        });
    }

    let broken =
        !status.backends.is_empty() && !status.backends.iter().any(|backend| backend.available);
    let summary = if is_waiting {
        "Your desktop asks whether to allow the shortcuts. Look for its dialog.".into()
    } else if status.backends.is_empty() {
        "Global shortcuts work in every app.".into()
    } else if broken {
        "Global shortcuts do not work here yet.".into()
    } else {
        summary(status)
    };
    Situation {
        summary,
        urgent: is_waiting || broken,
        broken,
        parts,
    }
}

/// Why there is no situation to explain: the service does not run.
pub(super) fn explain_failure(error: &ServiceError) -> (String, Option<String>) {
    match error {
        ServiceError::Starting(_) => ("Shortcuts are being set up\u{2026}".into(), None),
        ServiceError::Unavailable { problem, fix, .. } => (problem.clone(), fix.clone()),
        ServiceError::Off(_) | ServiceError::Stopped(_) => (
            "Global shortcuts are switched off in this run. What you set here is kept for the \
             next one."
                .into(),
            None,
        ),
    }
}

fn summary(status: &HotkeyStatus) -> String {
    let available =
        |kind| (status.backends.iter()).any(|backend| backend.backend == kind && backend.available);
    use BackendKind::{Evdev, MacEventTap, MacHotkey, Portal, WindowsHook, WindowsHotkey, X11};
    let mouse = "Mouse buttons work too.";
    let more = if available(Portal) && !available(Evdev) {
        "Mouse buttons need access to the input devices."
    } else if available(Portal) || available(X11) || available(WindowsHook) {
        mouse
    } else if available(Evdev) {
        "The app in front gets the keys, too."
    } else if available(MacEventTap) {
        mouse
    } else if available(MacHotkey) {
        "Mouse buttons need the Input Monitoring permission."
    } else if available(WindowsHotkey) {
        "Mouse buttons do not."
    } else {
        ""
    };
    format!("Global shortcuts work in every app. {more}")
        .trim_end()
        .to_owned()
}

fn part(backend: &BackendStatus, is_waiting: bool) -> Part {
    let (title, text, remedy) = match backend.backend {
        BackendKind::Portal => (
            "Desktop shortcuts",
            "Your desktop asks once before it allows a new shortcut. If you change the keys in the \
             desktop's settings, those keys apply.",
            Some(Remedy::DesktopSettings),
        ),
        BackendKind::Evdev => (
            "Input devices",
            if backend.available {
                "Mouse buttons and single modifier keys work as shortcuts, and macros can be \
                 recorded. The app in front gets these keys, too."
            } else {
                "With access to them, mouse buttons and single modifier keys work as shortcuts, \
                 macros can be recorded, and you can record keys that another app uses."
            },
            None,
        ),
        BackendKind::X11 => (
            "X11",
            "The X11 server reports keys and mouse buttons. This needs no permission.",
            None,
        ),
        BackendKind::WindowsHotkey => (
            "Windows shortcuts",
            "The app in front does not get the keys. This needs no permission. Windows refuses \
             keys that it or another app has already.",
            None,
        ),
        BackendKind::WindowsHook => (
            "Windows input hook",
            "Used for mouse buttons, for single modifier keys and for recording. It does not work \
             while an app that runs as administrator is in front, unless rizzy-deck runs as \
             administrator, too.",
            None,
        ),
        BackendKind::MacHotkey => (
            "macOS shortcuts",
            "The app in front does not get the keys. This needs no permission, but mouse buttons \
             and media keys do not work this way.",
            None,
        ),
        BackendKind::MacEventTap => (
            "Input Monitoring",
            "With this permission, mouse buttons and media keys work as shortcuts, and macros can \
             be recorded. To keep keys from other apps while you record a shortcut, allow \
             rizzy-deck under Accessibility as well.",
            Some(Remedy::InputMonitoring),
        ),
    };
    Part {
        title,
        state: match backend.backend {
            _ if !backend.available => State::Off,
            BackendKind::Portal if is_waiting => State::Waiting,
            _ => State::On,
        },
        text: if backend.available {
            text.into()
        } else {
            // The sentence before has just said what for.
            let missing =
                (backend.message).replacen("Reading keys and mouse buttons needs", "This needs", 1);
            format!("{text} {missing}")
        },
        remedy: match remedy {
            // Nothing is listed there without the portal.
            Some(Remedy::DesktopSettings) if !backend.available => None,
            Some(Remedy::InputMonitoring) if backend.available => None,
            other => other,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::shortcuts::health::sample;

    fn status(backends: &[(BackendKind, bool)]) -> HotkeyStatus {
        HotkeyStatus {
            bindings: Vec::new(),
            backends: backends
                .iter()
                .map(|(backend, available)| BackendStatus {
                    backend: *backend,
                    available: *available,
                    message: "Why.".into(),
                })
                .collect(),
            capture_problem: None,
        }
    }

    #[test]
    fn a_wayland_desktop_without_the_input_group() {
        let mut status = status(&[(BackendKind::Portal, true), (BackendKind::Evdev, false)]);
        status.capture_problem = Some("Why.".into());
        let found = explain(&status, false);
        assert!(!found.urgent);
        assert!(found.summary.contains("need access to the input devices"));
        assert_eq!(found.parts.len(), 2, "the missing group is told once");
        assert_eq!(found.parts[0].remedy, Some(Remedy::DesktopSettings));
        assert_eq!(found.parts[0].state, State::On);
        assert!(found.parts[1].text.ends_with(" Why."));
    }

    #[test]
    fn a_question_of_the_desktop_comes_first() {
        let mut status = status(&[(BackendKind::Portal, true)]);
        let keys = "Ctrl+F5".parse().unwrap();
        status
            .bindings
            .push(sample(keys, BindingState::WaitingForUser));
        let found = explain(&status, false);
        assert!(found.urgent && found.summary.contains("dialog"));
        assert!(!found.broken, "the dialog is all there is to see to");
        assert_eq!(found.parts[0].state, State::Waiting);
    }

    #[test]
    fn says_when_nothing_works() {
        let status = status(&[(BackendKind::Portal, false), (BackendKind::Evdev, false)]);
        let found = explain(&status, false);
        assert!(found.urgent && found.broken);
        assert_eq!(found.parts[0].remedy, None, "there is nothing to open");
    }

    #[test]
    fn a_separate_instance_says_why_it_has_no_desktop_shortcuts() {
        let status = status(&[(BackendKind::Evdev, true)]);
        let found = explain(&status, true);
        assert_eq!(found.parts.len(), 2);
        assert!(found.parts[0].text.contains("RIZZY_DECK_HOME"));
        assert_eq!(explain(&status, false).parts.len(), 1);
    }

    #[test]
    fn every_system_has_words() {
        for kind in [
            BackendKind::Portal,
            BackendKind::Evdev,
            BackendKind::X11,
            BackendKind::WindowsHotkey,
            BackendKind::WindowsHook,
            BackendKind::MacHotkey,
            BackendKind::MacEventTap,
        ] {
            let found = explain(&status(&[(kind, true)]), false);
            assert!(!found.summary.is_empty(), "{kind}");
        }
        let mac = explain(
            &status(&[
                (BackendKind::MacHotkey, true),
                (BackendKind::MacEventTap, false),
            ]),
            false,
        );
        assert_eq!(mac.parts[1].remedy, Some(Remedy::InputMonitoring));
    }
}
