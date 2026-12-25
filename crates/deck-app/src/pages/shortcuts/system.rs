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

/// One way to get shortcuts, and what it is good for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    pub title: &'static str,
    pub available: bool,
    pub text: String,
    /// What is missing and how to get it; see [`super::guide`].
    pub advice: Option<String>,
    pub remedy: Option<Remedy>,
}

/// The situation of this system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Situation {
    /// All of it in a sentence or two.
    pub summary: String,
    /// Whether the user has to do something before shortcuts work.
    pub urgent: bool,
    pub parts: Vec<Part>,
}

/// Explains what the shortcuts service found. `separate` says that this instance keeps away from
/// the desktop's list of shortcuts, because it runs beside the usual one.
pub(super) fn explain(status: &HotkeyStatus, separate: bool) -> Situation {
    let mut parts: Vec<Part> = status.backends.iter().map(part).collect();
    let find = |kind| (status.backends.iter()).find(|backend| backend.backend == kind);
    if separate && find(BackendKind::Evdev).is_some() && find(BackendKind::Portal).is_none() {
        parts.insert(
            0,
            Part {
                title: "Desktop shortcuts",
                available: false,
                text: "Not used by this window: it runs from a folder of its own \
                       (RIZZY_DECK_HOME), and the desktop keeps one list of shortcuts for the \
                       usual rizzy-deck."
                    .into(),
                advice: None,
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
            available: false,
            text: "New shortcuts are recorded only while this window has the keyboard.".into(),
            advice: Some(problem.clone()),
            remedy: None,
        });
    }

    let waiting = (status.bindings.iter())
        .filter(|binding| binding.state == BindingState::WaitingForUser)
        .count();
    let works = status.backends.iter().any(|backend| backend.available);
    let summary = if waiting > 0 {
        "Your desktop asks whether to allow the shortcuts. Look for its dialog.".into()
    } else if status.backends.is_empty() {
        "Shortcuts are registered with the system.".into()
    } else if !works {
        "Shortcuts do not work here yet.".into()
    } else {
        summary(status)
    };
    Situation {
        summary,
        urgent: waiting > 0 || !works && !status.backends.is_empty(),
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
    let text = if available(Portal) && available(Evdev) {
        "Your desktop passes the keys on. Mouse buttons work as well."
    } else if available(Portal) {
        "Your desktop passes the keys on. Mouse buttons need access to the input devices."
    } else if available(X11) {
        "The X11 server passes keys and mouse buttons on."
    } else if available(Evdev) {
        "Keys are read from the input devices, and the app in front gets them, too."
    } else if available(WindowsHotkey) || available(WindowsHook) {
        "Windows passes the keys on."
    } else if available(MacEventTap) {
        "macOS passes the keys on. Mouse buttons work as well."
    } else if available(MacHotkey) {
        "macOS passes the keys on. Mouse buttons need the Input Monitoring permission."
    } else {
        ""
    };
    text.to_owned()
}

fn part(backend: &BackendStatus) -> Part {
    let (title, text, remedy) = match backend.backend {
        BackendKind::Portal => (
            "Desktop shortcuts",
            "Your desktop asks once for each new shortcut; allow it there, and it works from \
             then on. The app in front does not get the keys. You can also change the keys in the \
             desktop's settings, and those are the ones that count.",
            Some(Remedy::DesktopSettings),
        ),
        BackendKind::Evdev => (
            "Input devices",
            "Reading the keyboard and mouse directly makes mouse buttons and single modifier keys \
             work as shortcuts, records macros, and records a shortcut even when another app uses \
             it. The app in front gets these keys, too.",
            None,
        ),
        BackendKind::X11 => (
            "X11",
            "Keys and mouse buttons come from the X11 server. This needs no permission.",
            None,
        ),
        BackendKind::WindowsHotkey => (
            "Windows shortcuts",
            "Windows passes the keys on, and the app in front does not get them. This needs no \
             permission. Keys that Windows or another app has already are refused.",
            None,
        ),
        BackendKind::WindowsHook => (
            "Windows input hook",
            "Used for mouse buttons, for single modifier keys and for recording. It hears nothing \
             while an app that runs as administrator is in front, unless rizzy-deck does, too.",
            None,
        ),
        BackendKind::MacHotkey => (
            "macOS shortcuts",
            "macOS passes the keys on, and the app in front does not get them. This needs no \
             permission, but has no mouse buttons and no media keys.",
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
        available: backend.available,
        text: text.into(),
        advice: (!backend.available).then(|| backend.message.clone()),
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
        assert_eq!(found.parts[0].advice, None);
        assert_eq!(found.parts[1].advice.as_deref(), Some("Why."));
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
    }

    #[test]
    fn says_when_nothing_works() {
        let status = status(&[(BackendKind::Portal, false), (BackendKind::Evdev, false)]);
        let found = explain(&status, false);
        assert!(found.urgent);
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
