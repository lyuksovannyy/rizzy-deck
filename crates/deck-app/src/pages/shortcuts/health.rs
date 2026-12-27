//! How a shortcut is doing, in the words of the page.

use crate::services::{BindingFailure, BindingHealth, Combinations};
use crate::ui::modifiers;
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

/// What to say about a shortcut, if there is something. `system` is the state of all of them, and
/// `combinations` how it does with more modifiers held.
pub(super) fn note(
    health: &BindingHealth,
    shortcut: Shortcut,
    combinations: &Combinations,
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
        BindingHealth::System(status) => Some(system_note(status, combinations, system)),
    }
}

fn system_note(
    status: &BindingStatus,
    combinations: &Combinations,
    system: Option<&HotkeyStatus>,
) -> Note {
    match status.state {
        BindingState::Active => active_note(status, combinations, system),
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
fn active_note(
    status: &BindingStatus,
    combinations: &Combinations,
    system: Option<&HotkeyStatus>,
) -> Note {
    if let Some(keys) = status.keys.first()
        && !status.keys.contains(&status.shortcut)
    {
        let keys = keys.display_for(Platform::current());
        let text = format!("Your desktop's settings give it {keys} instead.");
        return Note::new(Tone::Notable, text);
    }
    let served = status.backend.map_or("Active", server);
    let mut detail = served.to_owned();
    if !status.consumed {
        detail.push_str(". The app in front gets the keys, too.");
    }
    // Keys that are worded in a way we cannot read are most likely the ones we asked for.
    let mut add = |more: &str| {
        if !detail.ends_with('.') {
            detail.push('.');
        }
        detail.push(' ');
        detail.push_str(more);
    };
    if status.keys.is_empty()
        && let Some(words) = (status.effective_text.as_deref()).filter(|words| !words.is_empty())
    {
        add(&format!("The desktop calls them \u{201c}{words}\u{201d}."));
    }
    let problem = combinations.problem();
    let others = combinations.others();
    if combinations.is_on {
        let more = modifiers(Platform::current());
        add(&match (&problem, &others) {
            (Some(text), None) | (None, Some(text)) => text.clone(),
            (Some(problem), Some(others)) => format!("{problem} {others}"),
            (None, None) => format!("Also with {more} held."),
        });
        if combinations.is_one_entry {
            add("KDE's shortcut settings list each combination.");
        }
    }
    if let Some(problem) = problem {
        return Note {
            detail: Some(detail),
            ..Note::new(Tone::Notable, problem)
        };
    }
    if let Some(others) = others {
        return Note {
            detail: Some(detail),
            ..Note::new(Tone::Quiet, others)
        };
    }
    let usual = system.and_then(|system| system.backends.iter().find(|found| found.available));
    let is_usual = usual.is_none_or(|usual| status.backend == Some(usual.backend));
    Note {
        tone: Tone::Quiet,
        text: if is_usual { "Active" } else { served }.to_owned(),
        detail: Some(detail),
    }
}

#[cfg(test)]
pub(super) fn sample(shortcut: Shortcut, state: BindingState) -> BindingStatus {
    BindingStatus {
        id: "command:a.b".into(),
        description: "A".into(),
        shortcut,
        also: Vec::new(),
        effective_text: None,
        keys: vec![shortcut],
        missing: Vec::new(),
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
        say_with(status, shortcut, &Combinations::default())
    }

    fn say_with(status: BindingStatus, shortcut: &str, more: &Combinations) -> Option<Note> {
        note(&BindingHealth::System(status), keys(shortcut), more, None)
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
            let more = Combinations::default();
            note(&health, keys(shortcut), &more, Some(&system))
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
                keys: Vec::new(),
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
            keys: vec![keys("Ctrl+F9")],
            effective_text: Some("Ctrl+F9".into()),
            ..sample(keys("Ctrl+F5"), BindingState::Active)
        };
        let note = say(status, "Ctrl+F5").unwrap();
        assert_eq!(note.tone, Tone::Notable);
        assert!(note.text.contains("F9 instead"), "{note:?}");
    }

    #[test]
    fn combinations_are_quiet_unless_one_does_not_work() {
        let status = || BindingStatus {
            also: keys("F13").with_more_modifiers(),
            ..sample(keys("F13"), BindingState::Active)
        };
        let mut more = Combinations {
            is_on: true,
            is_one_entry: true,
            ..Combinations::default()
        };
        let all = say_with(status(), "F13", &more).unwrap();
        assert_eq!((all.tone, all.text.as_str()), (Tone::Quiet, "Active"));
        assert!(all.full().contains(" held. KDE's shortcut settings list"));
        more.elsewhere = vec![(keys("Ctrl+F13"), "Mute".into())];
        let ours = say_with(status(), "F13", &more).unwrap();
        assert_eq!(ours.tone, Tone::Quiet);
        assert!(ours.text.contains("Mute"), "{ours:?}");
        more.missing = vec![(keys("Shift+F13"), "another program has it".into())];
        let taken = say_with(status(), "F13", &more).unwrap();
        assert_eq!(taken.tone, Tone::Notable);
        assert!(taken.text.starts_with("Works, but not as"));
        assert!(taken.full().contains("Mute"), "{taken:?}");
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
        let more = Combinations::default();
        let note = note(&conflict, keys("Ctrl+F5"), &more, None).unwrap();
        assert_eq!(note.text, "Open Mixer already has these keys.");
    }
}
