//! How a shortcut is doing, in the words of the page.

use crate::services::{BindingFailure, BindingHealth};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_hotkeys::{BackendKind, BindingState, BindingStatus, HotkeyStatus};

/// How much attention a [`Note`] wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    /// It works.
    Quiet,
    /// How to go on with what the user does right now.
    Hint,
    /// It waits for something, or works differently from what the page shows.
    Notable,
    /// Pressing the keys does nothing.
    Broken,
    /// What the user just tried did not work.
    Error,
}

/// What a row says about its shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    pub tone: Tone,
    pub text: String,
    /// The same with everything there is to know, if that is more.
    pub detail: Option<String>,
}

impl Note {
    pub fn new(tone: Tone, text: impl Into<String>) -> Self {
        Self {
            tone,
            text: text.into(),
            detail: None,
        }
    }

    /// Everything there is to know.
    pub fn full(&self) -> &str {
        self.detail.as_deref().unwrap_or(&self.text)
    }
}

/// Who serves a shortcut.
const fn server(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::Portal => "Active through the desktop",
        BackendKind::X11 => "Active through X11",
        BackendKind::WindowsHotkey => "Active through Windows",
        BackendKind::WindowsHook => "Active through the Windows input hook",
        BackendKind::MacHotkey => "Active through macOS",
        BackendKind::MacEventTap => "Active through input monitoring",
    }
}

/// What to say about a shortcut, if there is something. `system` is the state of all of them.
pub(super) fn note(
    health: &BindingHealth,
    shortcut: Shortcut,
    system: Option<&HotkeyStatus>,
) -> Option<Note> {
    match health {
        BindingHealth::Unknown => None,
        BindingHealth::Conflict { .. } => Some(Note::new(Tone::Broken, health.text())),
        BindingHealth::Refused(reason) => {
            let reason = crate::services::sentence(reason);
            Some(Note::new(Tone::Broken, format!("Not in use: {reason}")))
        }
        // The system has not heard of a change yet.
        BindingHealth::System(status) if status.shortcut != shortcut => None,
        BindingHealth::System(status) => Some(system_note(status, system)),
    }
}

fn system_note(status: &BindingStatus, system: Option<&HotkeyStatus>) -> Note {
    match status.state {
        BindingState::Active => active_note(status, system),
        BindingState::Starting => Note::new(Tone::Quiet, "Being set up\u{2026}"),
        BindingState::WaitingForUser => Note::new(
            Tone::Notable,
            "Your desktop asks whether to allow it. Look for its dialog.",
        ),
        BindingState::Disabled => Note::new(Tone::Notable, status.reason.clone()),
        BindingState::Failed => {
            let reason = system.map_or_else(
                || status.reason.clone(),
                |system| BindingFailure::of(status, system).reason,
            );
            Note::new(Tone::Broken, reason)
        }
    }
}

/// Only what is unusual is said in the row: other keys, or another server than the one that the
/// panel about the system is about.
fn active_note(status: &BindingStatus, system: Option<&HotkeyStatus>) -> Note {
    if let Some(keys) = status.effective
        && keys != status.shortcut
    {
        let keys = keys.display_for(Platform::current());
        let text = format!("Your desktop's settings give it {keys} instead.");
        return Note::new(Tone::Notable, text);
    }
    let Some(backend) = status.backend else {
        return Note::new(Tone::Quiet, "Active");
    };
    let mut detail = server(backend).to_owned();
    if !status.consumed {
        detail.push_str(". The app in front gets the keys, too.");
    }
    // Keys that are worded in a way we cannot read are most likely the ones we asked for.
    if status.effective.is_none()
        && let Some(words) = (status.effective_text.as_deref()).filter(|words| !words.is_empty())
    {
        if status.consumed {
            detail.push('.');
        }
        detail.push_str(&format!(" The desktop calls them \u{201c}{words}\u{201d}."));
    }
    let usual = system.and_then(|system| system.backends.iter().find(|found| found.available));
    let is_usual = usual.is_none_or(|usual| usual.backend == backend);
    Note {
        tone: Tone::Quiet,
        text: if is_usual { "Active" } else { server(backend) }.to_owned(),
        detail: Some(detail),
    }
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
    use deck_hotkeys::BackendStatus;

    fn keys(text: &str) -> Shortcut {
        text.parse().unwrap()
    }

    fn say(status: BindingStatus, shortcut: &str) -> Option<Note> {
        note(&BindingHealth::System(status), keys(shortcut), None)
    }

    #[test]
    fn says_who_serves_it_only_when_that_is_unusual() {
        let system = HotkeyStatus {
            bindings: Vec::new(),
            backends: [BackendKind::WindowsHotkey, BackendKind::WindowsHook]
                .map(|backend| BackendStatus {
                    backend,
                    available: true,
                    message: String::new(),
                })
                .into(),
            capture_problem: None,
        };
        let status = BindingStatus {
            backend: Some(BackendKind::WindowsHotkey),
            ..sample(keys("Ctrl+F5"), BindingState::Active)
        };
        let say = |status: &BindingStatus, shortcut| {
            let health = BindingHealth::System(status.clone());
            note(&health, keys(shortcut), Some(&system))
        };
        let usual = say(&status, "Ctrl+F5").unwrap();
        assert_eq!((usual.tone, usual.text.as_str()), (Tone::Quiet, "Active"));
        assert_eq!(usual.full(), "Active through Windows");
        assert_eq!(say(&status, "Ctrl+F6"), None, "news of the old keys");
        let watched = BindingStatus {
            backend: Some(BackendKind::WindowsHook),
            consumed: false,
            ..status
        };
        let other = say(&watched, "Ctrl+F5").unwrap();
        assert_eq!(other.text, "Active through the Windows input hook");
        assert!(
            (other.full()).ends_with("The app in front gets the keys, too."),
            "{other:?}"
        );
    }

    #[test]
    fn words_of_the_desktop_that_cannot_be_read_are_not_other_keys() {
        for words in ["Press <Control>F5", "Strg+F5"] {
            let status = BindingStatus {
                effective: None,
                effective_text: Some(words.into()),
                ..sample(keys("Ctrl+F5"), BindingState::Active)
            };
            let note = say(status, "Ctrl+F5").unwrap();
            assert_eq!((note.tone, note.text.as_str()), (Tone::Quiet, "Active"));
            assert!(note.full().starts_with("Active through the desktop."));
            assert!(note.full().contains(words), "{note:?}");
        }
    }

    #[test]
    fn the_choice_of_the_desktop_is_named() {
        let status = BindingStatus {
            effective: Some(keys("Ctrl+F9")),
            effective_text: Some("Ctrl+F9".into()),
            ..sample(keys("Ctrl+F5"), BindingState::Active)
        };
        let note = say(status, "Ctrl+F5").unwrap();
        assert_eq!(note.tone, Tone::Notable);
        assert!(note.text.contains("F9 instead"), "{note:?}");
    }

    #[test]
    fn what_does_not_work_says_why() {
        let failed = BindingStatus {
            reason: "Another program already has this shortcut.".into(),
            ..sample(keys("Ctrl+F5"), BindingState::Failed)
        };
        let expected = Note::new(Tone::Broken, "Another program already has this shortcut.");
        assert_eq!(say(failed, "Ctrl+F5"), Some(expected));
        let conflict = BindingHealth::Conflict {
            with: "Open Mixer".into(),
        };
        let note = note(&conflict, keys("Ctrl+F5"), None).unwrap();
        assert_eq!(note.text, "Open Mixer already has these keys.");
    }
}
