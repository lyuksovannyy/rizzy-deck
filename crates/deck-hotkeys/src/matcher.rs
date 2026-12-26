//! Turns the raw keys and buttons that some backends see into shortcuts.

use crate::types::is_observed_only;
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::{Shortcut, Trigger};
use std::collections::{BTreeSet, HashMap};

/// A binding went down (`true`) or up.
pub(crate) type Hit = (u64, bool);

/// Tracks what is held and which bindings that presses.
#[derive(Debug, Default)]
pub(crate) struct Matcher {
    bindings: Vec<(Shortcut, u64)>,
    held: BTreeSet<Trigger>,
    /// The bindings each held trigger pressed, to release exactly those.
    active: HashMap<Trigger, Vec<u64>>,
}

impl Matcher {
    /// Replaces the bindings. What is held stays held and is still released.
    pub fn set_bindings(&mut self, bindings: impl IntoIterator<Item = (Shortcut, u64)>) {
        self.bindings = bindings.into_iter().collect();
    }

    /// The modifiers held, not counting `except` itself.
    pub fn modifiers(&self, except: Option<Trigger>) -> Modifiers {
        self.held
            .iter()
            .filter(|&&held| Some(held) != except)
            .filter_map(|held| match held {
                Trigger::Key(key) => key.as_modifier(),
                Trigger::Mouse(_) => None,
            })
            .fold(Modifiers::NONE, Modifiers::union)
    }

    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
    pub fn is_held(&self, trigger: Trigger) -> bool {
        self.held.contains(&trigger)
    }

    /// Notes that something was already down before anyone looked. It presses nothing.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn assume_held(&mut self, trigger: Trigger) {
        self.held.insert(trigger);
    }

    /// Notes that a trigger was already down and pressed this binding, so that its release releases it.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub fn take_over(&mut self, trigger: Trigger, token: u64) {
        self.held.insert(trigger);
        let active = self.active.entry(trigger).or_default();
        if !active.contains(&token) {
            active.push(token);
        }
    }

    /// Notes a key or button that changed. `None` if it did not: a repeat, or a second device
    /// that reports the same press. `modifiers` are what the system says is held, if it does.
    pub fn input(
        &mut self,
        trigger: Trigger,
        down: bool,
        modifiers: Option<Modifiers>,
    ) -> Option<Vec<Hit>> {
        if !down {
            if !self.held.remove(&trigger) {
                return None;
            }
            let pressed = self.active.remove(&trigger).unwrap_or_default();
            return Some(pressed.into_iter().map(|token| (token, false)).collect());
        }
        if !self.held.insert(trigger) {
            return None;
        }
        let modifiers = modifiers.unwrap_or_else(|| self.modifiers(Some(trigger)));
        let pressed = self.matching(trigger, modifiers);
        if !pressed.is_empty() {
            self.active.insert(trigger, pressed.clone());
        }
        Some(pressed.into_iter().map(|token| (token, true)).collect())
    }

    /// Lets go of everything, for when events may have been missed.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn reset(&mut self) -> Vec<Hit> {
        self.forget(|_| true)
    }

    /// Lets go of what `lost` holds for, when its events are no longer seen.
    pub fn forget(&mut self, lost: impl Fn(Trigger) -> bool) -> Vec<Hit> {
        self.held.retain(|trigger| !lost(*trigger));
        let pressed = self.active.extract_if(|trigger, _| lost(*trigger));
        let tokens = pressed.flat_map(|(_, tokens)| tokens);
        tokens.map(|token| (token, false)).collect()
    }

    /// Keys need exactly their modifiers, as every system does it. For mouse buttons and lone
    /// modifiers more may be held, so that Mouse4 still works while Shift is held to run in a
    /// game, unless another binding fits better.
    fn matching(&self, trigger: Trigger, held: Modifiers) -> Vec<u64> {
        let fits = |shortcut: Shortcut| {
            shortcut.trigger == trigger
                && if is_observed_only(shortcut) {
                    held.contains(shortcut.modifiers)
                } else {
                    held == shortcut.modifiers
                }
        };
        let count = |shortcut: Shortcut| shortcut.modifiers.iter().count();
        let fitting = || self.bindings.iter().filter(|(shortcut, _)| fits(*shortcut));
        let best = fitting().map(|(shortcut, _)| count(*shortcut)).max();
        fitting()
            .filter(|(shortcut, _)| Some(count(*shortcut)) == best)
            .map(|&(_, token)| token)
            .collect()
    }
}

/// What an input means while a shortcut is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureStep {
    /// Nothing new.
    Ignore,
    /// The modifiers held changed.
    Held(Modifiers),
    Cancel,
    Done(Shortcut),
}

/// Recognizes the shortcut in what the user presses.
#[derive(Debug)]
pub(crate) struct CaptureFilter {
    /// Whether a modifier alone counts.
    modifier_keys: bool,
    /// A modifier that went down with nothing else held.
    alone: Option<Key>,
}

impl CaptureFilter {
    pub fn new(modifier_keys: bool) -> Self {
        Self {
            modifier_keys,
            alone: None,
        }
    }

    /// `modifiers` are those held besides `trigger`.
    pub fn input(&mut self, trigger: Trigger, down: bool, modifiers: Modifiers) -> CaptureStep {
        if let Trigger::Key(key) = trigger
            && let Some(own) = key.as_modifier()
        {
            if down {
                self.alone = modifiers.is_empty().then_some(key);
                return CaptureStep::Held(modifiers | own);
            }
            if self.alone.take() == Some(key) && self.modifier_keys {
                return CaptureStep::Done(Shortcut::new(Modifiers::NONE, key));
            }
            return CaptureStep::Held(modifiers);
        }
        if !down {
            return CaptureStep::Ignore;
        }
        self.alone = None;
        match trigger {
            Trigger::Key(Key::Escape) if modifiers.is_empty() => CaptureStep::Cancel,
            // The user needs plain clicks to reach a cancel button.
            Trigger::Mouse(MouseButton::Left | MouseButton::Right) if modifiers.is_empty() => {
                CaptureStep::Ignore
            }
            _ => CaptureStep::Done(Shortcut::new(modifiers, trigger)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher(shortcuts: &[&str]) -> Matcher {
        let mut matcher = Matcher::default();
        let bindings = shortcuts.iter().zip(1..);
        matcher.set_bindings(bindings.map(|(text, token)| (text.parse().unwrap(), token)));
        matcher
    }

    /// Feeds "+Key" and "-Key" and returns the hits as "+token" and "-token".
    fn feed(matcher: &mut Matcher, inputs: &str) -> String {
        let mut hits = Vec::new();
        for input in inputs.split_whitespace() {
            let (down, name) = (input.starts_with('+'), &input[1..]);
            let trigger = name.parse::<Shortcut>().unwrap().trigger;
            for (token, down) in matcher.input(trigger, down, None).unwrap_or_default() {
                hits.push(format!("{}{token}", if down { '+' } else { '-' }));
            }
        }
        hits.join(" ")
    }

    #[test]
    fn presses_once_and_releases_once() {
        let mut m = matcher(&["Ctrl+F9"]);
        assert_eq!(feed(&mut m, "+ControlLeft +F9 +F9 +F9 -F9 -F9"), "+1 -1");
        assert_eq!(feed(&mut m, "+F9 -ControlLeft -F9"), "+1 -1");
        assert_eq!(feed(&mut m, "+F9 -F9"), "");
    }

    #[test]
    fn keys_need_exactly_their_modifiers() {
        let mut m = matcher(&["Ctrl+F9", "Ctrl+Shift+F9"]);
        let keys = "+ControlRight +F9 -F9 +ShiftLeft +F9 -F9 +AltLeft +F9 -F9";
        assert_eq!(feed(&mut m, keys), "+1 -1 +2 -2");
    }

    #[test]
    fn buttons_accept_more_modifiers_unless_another_fits_better() {
        let mut m = matcher(&["Mouse4", "Shift+Mouse4"]);
        assert_eq!(feed(&mut m, "+Mouse4 -Mouse4"), "+1 -1");
        assert_eq!(feed(&mut m, "+ControlLeft +Mouse4 -Mouse4"), "+1 -1");
        assert_eq!(
            feed(&mut m, "+ShiftLeft +Mouse4 -ShiftLeft -Mouse4"),
            "+2 -2"
        );
    }

    #[test]
    fn a_lone_modifier_can_be_a_shortcut() {
        let mut m = matcher(&["ControlRight"]);
        assert_eq!(feed(&mut m, "+ControlLeft -ControlLeft"), "");
        assert_eq!(
            feed(&mut m, "+ShiftLeft +ControlRight -ControlRight"),
            "+1 -1"
        );
    }

    #[test]
    fn what_was_held_before_presses_nothing() {
        let mut m = matcher(&["Ctrl+F9"]);
        m.assume_held(Key::ControlLeft.into());
        m.assume_held(Key::F9.into());
        assert_eq!(feed(&mut m, "+F9 -F9 +F9"), "+1");
        assert_eq!(m.reset(), [(1, false)]);
        assert_eq!(feed(&mut m, "-F9"), "");
    }

    #[test]
    fn what_another_backend_pressed_is_released_here() {
        let mut m = matcher(&["F13"]);
        m.take_over(Key::F13.into(), 1);
        m.take_over(Key::F13.into(), 1);
        assert_eq!(feed(&mut m, "+F13 -F13 +F13"), "-1 +1");
    }

    #[test]
    fn forgets_only_what_is_no_longer_seen() {
        let mut m = matcher(&["F9", "Mouse4"]);
        assert_eq!(
            feed(&mut m, "+ControlLeft -ControlLeft +F9 +Mouse4"),
            "+1 +2"
        );
        let is_key = |trigger| matches!(trigger, Trigger::Key(_));
        assert_eq!(m.forget(is_key), [(1, false)]);
        // Pressed again without the release having been seen, and the button is still held.
        assert_eq!(feed(&mut m, "+F9 +Mouse4 -Mouse4"), "+1 -2");
    }

    #[test]
    fn a_binding_changed_while_held_is_still_released() {
        let mut m = matcher(&["F9"]);
        assert_eq!(feed(&mut m, "+F9"), "+1");
        m.set_bindings([("F10".parse().unwrap(), 7)]);
        assert_eq!(feed(&mut m, "-F9 +F10"), "-1 +7");
    }

    fn capture(modifier_keys: bool, inputs: &str) -> Vec<CaptureStep> {
        let mut filter = CaptureFilter::new(modifier_keys);
        let mut m = Matcher::default();
        let mut steps = Vec::new();
        for input in inputs.split_whitespace() {
            let down = input.starts_with('+');
            let trigger = input[1..].parse::<Shortcut>().unwrap().trigger;
            m.input(trigger, down, None);
            steps.push(filter.input(trigger, down, m.modifiers(Some(trigger))));
        }
        steps
    }

    #[test]
    fn records_keys_and_buttons_with_modifiers() {
        let done = |text: &str| Some(CaptureStep::Done(text.parse().unwrap()));
        let last = |inputs: &str| capture(false, inputs).pop();
        assert_eq!(last("+ControlLeft +ShiftRight +F9"), done("Ctrl+Shift+F9"));
        assert_eq!(last("+Mouse5"), done("Mouse5"));
        assert_eq!(last("+AltLeft +Mouse1"), done("Alt+Mouse1"));
        assert_eq!(last("+ControlLeft +Escape"), done("Ctrl+Escape"));
        assert_eq!(last("+Escape"), Some(CaptureStep::Cancel));
        assert_eq!(last("+Mouse1"), Some(CaptureStep::Ignore));
        assert_eq!(last("-Enter"), Some(CaptureStep::Ignore));
    }

    #[test]
    fn a_tapped_modifier_counts_only_when_asked_for() {
        let ctrl = CaptureStep::Held(Modifiers::CTRL);
        let none = CaptureStep::Held(Modifiers::NONE);
        let tap = "+ControlRight -ControlRight";
        assert_eq!(capture(false, tap), [ctrl, none]);
        let done = CaptureStep::Done(Shortcut::new(Modifiers::NONE, Key::ControlRight));
        assert_eq!(capture(true, tap), [ctrl, done]);
        // Two modifiers together are neither.
        let two = capture(true, "+ControlRight +ShiftLeft -ShiftLeft -ControlRight");
        assert_eq!(two[2..], [ctrl, none]);
    }
}
