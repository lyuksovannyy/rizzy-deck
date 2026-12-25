//! How a shortcut is doing, in the words of the page.

use crate::services::BindingHealth;
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_hotkeys::{BackendKind, BindingState, BindingStatus};

/// How much attention a [`Note`] wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    /// It works.
    Quiet,
    /// It waits for something, or works differently from what the page shows.
    Notable,
    /// Pressing the keys does nothing.
    Broken,
}

/// What a row says about its shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    pub tone: Tone,
    pub text: String,
}

impl Note {
    fn new(tone: Tone, text: impl Into<String>) -> Option<Self> {
        Some(Self {
            tone,
            text: text.into(),
        })
    }
}

/// Who serves a shortcut.
pub(super) const fn server(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::Portal => "Active through the desktop",
        BackendKind::Evdev => "Active through the input devices",
        BackendKind::X11 => "Active through X11",
        BackendKind::WindowsHotkey => "Active through Windows",
        BackendKind::WindowsHook => "Active through the Windows input hook",
        BackendKind::MacHotkey => "Active through macOS",
        BackendKind::MacEventTap => "Active through input monitoring",
    }
}

/// What to say about a shortcut, if there is something.
pub(super) fn note(health: &BindingHealth, shortcut: Shortcut) -> Option<Note> {
    match health {
        BindingHealth::Unknown => None,
        BindingHealth::Conflict { .. } => Note::new(Tone::Broken, health.text()),
        BindingHealth::Refused(reason) => {
            let reason = crate::services::sentence(reason);
            Note::new(Tone::Broken, format!("Not in use: {reason}"))
        }
        BindingHealth::System(status) => system_note(status, shortcut),
    }
}

fn system_note(status: &BindingStatus, shortcut: Shortcut) -> Option<Note> {
    if status.shortcut != shortcut {
        // The system has not heard of the change yet.
        return None;
    }
    match status.state {
        BindingState::Active => {
            if status.effective != Some(shortcut)
                && let Some(keys) = effective(status)
            {
                return Note::new(
                    Tone::Notable,
                    format!("Your desktop's settings give it {keys} instead."),
                );
            }
            let server = status.backend.map_or("Active", server);
            let shared = status.backend.is_some() && !status.consumed;
            let more = if shared {
                ". The app in front gets the keys, too."
            } else {
                ""
            };
            Note::new(Tone::Quiet, format!("{server}{more}"))
        }
        BindingState::Starting => Note::new(Tone::Quiet, "Being set up\u{2026}"),
        BindingState::WaitingForUser => Note::new(
            Tone::Notable,
            "Your desktop asks whether to allow it. Look for its dialog.",
        ),
        BindingState::Disabled => Note::new(Tone::Notable, status.reason.clone()),
        BindingState::Failed => Note::new(Tone::Broken, status.reason.clone()),
    }
}

/// The keys the desktop has instead of ours, as the user knows them.
fn effective(status: &BindingStatus) -> Option<String> {
    let known = status.effective;
    known
        .map(|keys| keys.display_for(Platform::current()))
        .or_else(|| status.effective_text.clone())
}

#[cfg(test)]
pub(super) fn sample(shortcut: Shortcut, state: BindingState) -> BindingStatus {
    BindingStatus {
        id: "command:a.b".into(),
        description: "A".into(),
        shortcut,
        effective_text: None,
        effective: Some(shortcut),
        state,
        backend: Some(BackendKind::Portal),
        consumed: true,
        reason: String::new(),
        attempts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Shortcut {
        text.parse().unwrap()
    }

    fn say(status: BindingStatus, shortcut: &str) -> Option<(Tone, String)> {
        let note = note(&BindingHealth::System(status), keys(shortcut))?;
        Some((note.tone, note.text))
    }

    #[test]
    fn says_who_serves_it_and_who_else_hears_it() {
        let status = sample(keys("Ctrl+F5"), BindingState::Active);
        assert_eq!(
            say(status.clone(), "Ctrl+F5"),
            Some((Tone::Quiet, "Active through the desktop".into()))
        );
        let watched = BindingStatus {
            backend: Some(BackendKind::Evdev),
            consumed: false,
            ..status.clone()
        };
        let (_, text) = say(watched, "Ctrl+F5").unwrap();
        assert!(text.ends_with("The app in front gets the keys, too."));
        assert_eq!(say(status, "Ctrl+F6"), None, "news of the old keys");
    }

    #[test]
    fn the_choice_of_the_desktop_is_named() {
        let status = BindingStatus {
            effective: Some(keys("Ctrl+F9")),
            effective_text: Some("Ctrl+F9".into()),
            ..sample(keys("Ctrl+F5"), BindingState::Active)
        };
        let (tone, text) = say(status, "Ctrl+F5").unwrap();
        assert_eq!(tone, Tone::Notable);
        assert!(text.contains("F9"), "{text}");
    }

    #[test]
    fn what_does_not_work_says_why() {
        let failed = BindingStatus {
            reason: "Another program already has this shortcut.".into(),
            ..sample(keys("Ctrl+F5"), BindingState::Failed)
        };
        let expected = "Another program already has this shortcut.".to_owned();
        assert_eq!(say(failed, "Ctrl+F5"), Some((Tone::Broken, expected)));
        let conflict = BindingHealth::Conflict {
            with: "Open Mixer".into(),
        };
        let note = note(&conflict, keys("Ctrl+F5")).unwrap();
        assert_eq!(note.text, "Open Mixer already has these keys.");
    }
}
