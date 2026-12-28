//! Decides which backend serves each binding, and turns what the backends report into events.
//!
//! Every binding has its backends in order of preference. The first one is offered the binding;
//! the next one only if that fails, or while the desktop still waits for the user's answer. Only
//! the first backend that has the binding working counts, so one press is never reported twice.
//!
//! Nothing in here talks to the system, which is what makes it testable.

use crate::types::{BackendAttempt, BindingState, BindingStatus, HotkeyEvent, HotkeyState};
use crate::{BackendKind, HotkeyError, HotkeySpec};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

/// A binding as a backend gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Binding {
    /// Never used twice, so that a late report about replaced keys is recognized.
    pub token: u64,
    pub id: String,
    pub shortcut: Shortcut,
    /// Further keys that do the same. They share the token and what is held.
    pub also: Vec<Shortcut>,
    /// Whether the focused program should get the keys, too. Only set if one of the backends can
    /// do that, so that switching it does not make the desktop bind everything again for nothing.
    pub pass_through: bool,
    /// Whether the event tap keeps the keys from the focused program, as it stands in for Carbon.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub takes_keys: bool,
    /// The user holds it, and another backend saw the press. For the one that starts now, which
    /// reports the release.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub is_handed_over: bool,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub description: String,
}

impl Binding {
    /// Its own keys, and then the further ones.
    pub fn all_keys(&self) -> impl Iterator<Item = Shortcut> {
        std::iter::once(self.shortcut).chain(self.also.iter().copied())
    }
}

/// The keys that a binding really has, where they may not be those that were asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Effective {
    /// The desktop's wording of them, if it has one.
    pub text: Option<String>,
    /// Empty if they are not known.
    pub keys: Vec<Shortcut>,
    /// Which of the further keys it did not get, and why.
    pub missing: Vec<(Shortcut, String)>,
}

/// What a backend that registers each combination by itself reports: its own keys work, and `missing`
/// of the others do not.
pub(crate) fn active_without(binding: &Binding, missing: Vec<(Shortcut, String)>) -> BackendState {
    if missing.is_empty() {
        return BackendState::Active(None);
    }
    let has = |keys: &Shortcut| !missing.iter().any(|(gone, _)| gone == keys);
    BackendState::Active(Some(Effective {
        text: None,
        keys: binding.all_keys().filter(has).collect(),
        missing,
    }))
}

/// What a backend reports about a binding.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum BackendState {
    Starting,
    /// The user is being asked; the next backend serves it until then.
    Waiting(String),
    Active(Option<Effective>),
    /// The user does not want it to work, so no other backend may serve it.
    Disabled(String),
    Failed(String),
}

impl BackendState {
    /// Whether the next backend in line gets the binding too.
    fn passes_on(&self) -> bool {
        matches!(self, Self::Waiting(_) | Self::Failed(_))
    }
}

#[derive(Debug)]
struct Entry {
    binding: Binding,
    candidates: Vec<BackendKind>,
    /// The one that goes first after all.
    preferred: Option<BackendKind>,
    /// Of the backends it is offered to.
    states: BTreeMap<BackendKind, BackendState>,
    pressed: Option<BackendKind>,
}

impl Entry {
    /// The backend whose presses count.
    fn serving(&self) -> Option<BackendKind> {
        let working =
            |kind: &&BackendKind| matches!(self.states.get(kind), Some(BackendState::Active(_)));
        self.in_order().iter().find(working).copied()
    }

    /// The keys that it has now. `None` while it does not work.
    fn effective(&self) -> Option<Effective> {
        match self.states.get(&self.serving()?)? {
            BackendState::Active(Some(effective)) => Some(effective.clone()),
            BackendState::Active(None) => Some(Effective {
                keys: self.binding.all_keys().collect(),
                ..Effective::default()
            }),
            _ => None,
        }
    }

    /// The candidates, the preferred one first.
    fn in_order(&self) -> Vec<BackendKind> {
        let mut candidates = self.candidates.clone();
        candidates.sort_by_key(|kind| Some(*kind) != self.preferred);
        candidates
    }

    /// Whether the focused program does not get its keys while `kind` serves it.
    fn consumes(&self, kind: BackendKind) -> bool {
        self.binding.takes_keys || kind.consumes(self.binding.shortcut, self.binding.pass_through)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Router {
    entries: BTreeMap<String, Entry>,
    next_token: u64,
    /// Backends whose list of bindings changed.
    dirty: BTreeSet<BackendKind>,
    /// Ids whose status changed.
    changed: BTreeSet<String>,
    events: Vec<HotkeyEvent>,
}

impl Router {
    /// Checks a binding against the ones there are.
    pub fn check(&self, spec: &HotkeySpec, allow_any: bool) -> Result<(), HotkeyError> {
        use deck_core::shortcut::InvalidGlobalShortcut::{ModifierOnly, Reserved};
        if spec.id.is_empty() {
            return Err(HotkeyError::EmptyId);
        }
        let valid = match spec.shortcut.is_valid_global() {
            Ok(()) if spec.shortcut.switches_terminal(Platform::current()) => {
                Err(Reserved(spec.shortcut))
            }
            valid => valid,
        };
        match valid {
            // Fine here: these are only watched, never taken away from other programs.
            Ok(()) | Err(ModifierOnly(_)) => {}
            Err(_) if allow_any => {}
            Err(problem) => return Err(problem.into()),
        }
        let mut others = (self.entries.values().map(|entry| &entry.binding))
            .filter(|binding| binding.id != spec.id)
            .flat_map(|binding| binding.all_keys().map(move |keys| (keys, &binding.id)));
        let taken = others.find(|(keys, _)| *keys == spec.shortcut || spec.also.contains(keys));
        match taken {
            Some((shortcut, id)) => Err(HotkeyError::AlreadyUsed {
                shortcut,
                id: id.clone(),
            }),
            None => Ok(()),
        }
    }

    /// Adds a binding or replaces the one with its id. One that is there already is left alone.
    pub fn insert(&mut self, spec: HotkeySpec, candidates: Vec<BackendKind>) {
        let leaves_keys = |kind: &BackendKind| !kind.consumes(spec.shortcut, true);
        let pass_through = spec.pass_through && candidates.iter().any(leaves_keys);
        if let Some(entry) = self.entries.get(&spec.id)
            && entry.binding.shortcut == spec.shortcut
            && entry.binding.also == spec.also
            && entry.binding.pass_through == pass_through
            && entry.binding.description == spec.description
            && entry.candidates == candidates
        {
            return;
        }
        self.remove(&spec.id);
        self.next_token += 1;
        self.changed.insert(spec.id.clone());
        let mut entry = Entry {
            binding: Binding {
                token: self.next_token,
                id: spec.id.clone(),
                shortcut: spec.shortcut,
                also: spec.also,
                pass_through,
                takes_keys: false,
                is_handed_over: false,
                description: spec.description,
            },
            candidates,
            preferred: None,
            states: BTreeMap::new(),
            pressed: None,
        };
        offer(&mut entry, &mut self.dirty);
        self.entries.insert(spec.id, entry);
    }

    /// Moves a binding to another of its backends for as long as it exists, which then keeps the keys
    /// from the focused program as the first one did. What the user holds stays held. If that backend
    /// fails, the binding comes back. False if it cannot serve this binding.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub fn prefer(&mut self, token: u64, kind: BackendKind) -> bool {
        let Some(entry) = by_token(&mut self.entries, token) else {
            return false;
        };
        if !entry.candidates.contains(&kind) {
            return false;
        }
        if entry.preferred == Some(kind) {
            return true;
        }
        entry.preferred = Some(kind);
        entry.binding.takes_keys = true;
        if entry.pressed.is_some() {
            entry.pressed = Some(kind);
        }
        self.changed.insert(entry.binding.id.clone());
        // It may serve it already without taking the keys.
        self.dirty.insert(kind);
        offer(entry, &mut self.dirty);
        true
    }

    /// The backend whose presses of this binding count.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub fn serving(&mut self, token: u64) -> Option<BackendKind> {
        by_token(&mut self.entries, token)?.serving()
    }

    /// Removes a binding, releasing it first. False if there is none.
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(mut entry) = self.entries.remove(id) else {
            return false;
        };
        release(&mut entry, &mut self.events);
        self.dirty.extend(entry.states.into_keys());
        self.changed.insert(id.to_owned());
        true
    }

    /// Removes every binding whose id is not in `keep`.
    pub fn retain(&mut self, keep: &BTreeSet<String>) {
        let gone: Vec<String> = (self.entries.keys())
            .filter(|id| !keep.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            self.remove(&id);
        }
    }

    /// Releases what is pressed.
    pub fn release_all(&mut self) {
        for entry in self.entries.values_mut() {
            release(entry, &mut self.events);
        }
    }

    /// Releases what this backend pressed, as it may miss that itself.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn release_backend(&mut self, kind: BackendKind) {
        for entry in self.entries.values_mut() {
            if entry.pressed == Some(kind) {
                release(entry, &mut self.events);
            }
        }
    }

    /// A backend says how a binding is doing.
    pub fn report(&mut self, kind: BackendKind, token: u64, state: BackendState) {
        let Some(entry) = by_token(&mut self.entries, token) else {
            return;
        };
        // Only what it was offered: it may have been taken back a moment ago.
        let Some(known) = entry.states.get_mut(&kind) else {
            return;
        };
        if *known == state {
            return;
        }
        *known = state;
        self.changed.insert(entry.binding.id.clone());
        offer(entry, &mut self.dirty);
        if entry.pressed.is_some() && entry.pressed != entry.serving() {
            release(entry, &mut self.events);
        }
    }

    /// A backend saw a binding go down or up. Presses do not count while `muted`.
    pub fn input(&mut self, kind: BackendKind, token: u64, down: bool, at: Instant, muted: bool) {
        let Some(entry) = by_token(&mut self.entries, token) else {
            return;
        };
        if down {
            if !muted && entry.pressed.is_none() && entry.serving() == Some(kind) {
                entry.pressed = Some(kind);
                self.events.push(HotkeyEvent {
                    id: entry.binding.id.clone(),
                    state: HotkeyState::Pressed,
                    at,
                });
            }
        } else if entry.pressed == Some(kind) {
            entry.pressed = None;
            self.events.push(HotkeyEvent {
                id: entry.binding.id.clone(),
                state: HotkeyState::Released,
                at,
            });
        }
    }

    /// The bindings a backend is offered.
    pub fn bindings_of(&self, kind: BackendKind) -> Vec<Binding> {
        self.entries
            .values()
            .filter(|entry| entry.states.contains_key(&kind))
            .map(|entry| Binding {
                is_handed_over: entry.pressed == Some(kind)
                    && entry.states.get(&kind) == Some(&BackendState::Starting),
                ..entry.binding.clone()
            })
            .collect()
    }

    pub fn take_events(&mut self) -> Vec<HotkeyEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn take_dirty(&mut self) -> BTreeSet<BackendKind> {
        std::mem::take(&mut self.dirty)
    }

    /// The new status of what changed. Removed bindings have none.
    pub fn take_changed(&mut self) -> Vec<BindingStatus> {
        std::mem::take(&mut self.changed)
            .iter()
            .filter_map(|id| self.entries.get(id).map(status_of))
            .collect()
    }

    pub fn status(&self) -> Vec<BindingStatus> {
        self.entries.values().map(status_of).collect()
    }

    /// Every binding by its id, with its token and the keys that run it. No keys while none do, or if
    /// the desktop's wording of them cannot be read.
    pub fn tokens(&self) -> Vec<(String, u64, Vec<Shortcut>)> {
        let of = |(id, entry): (&String, &Entry)| {
            let effective = entry.effective().unwrap_or_default();
            (id.clone(), entry.binding.token, effective.keys)
        };
        self.entries.iter().map(of).collect()
    }

    pub fn is_settled(&self) -> bool {
        let starting = |entry: &Entry| {
            entry.serving().is_none()
                && (entry.states.values()).any(|state| *state == BackendState::Starting)
        };
        !self.entries.values().any(starting)
    }
}

fn by_token(entries: &mut BTreeMap<String, Entry>, token: u64) -> Option<&mut Entry> {
    entries
        .values_mut()
        .find(|entry| entry.binding.token == token)
}

fn release(entry: &mut Entry, events: &mut Vec<HotkeyEvent>) {
    if entry.pressed.take().is_some() {
        events.push(HotkeyEvent {
            id: entry.binding.id.clone(),
            state: HotkeyState::Released,
            at: Instant::now(),
        });
    }
}

/// Offers the binding to the backends whose turn it is and takes it back from the others.
fn offer(entry: &mut Entry, dirty: &mut BTreeSet<BackendKind>) {
    let mut whose_turn = true;
    for kind in &entry.in_order() {
        if !whose_turn {
            if entry.states.remove(kind).is_some() {
                dirty.insert(*kind);
            }
            continue;
        }
        let state = entry.states.entry(*kind).or_insert_with(|| {
            dirty.insert(*kind);
            BackendState::Starting
        });
        whose_turn = state.passes_on();
    }
}

fn status_of(entry: &Entry) -> BindingStatus {
    let consumes = |kind: BackendKind| entry.consumes(kind);
    let candidates = entry.in_order();
    let attempts: Vec<BackendAttempt> = candidates
        .iter()
        .filter_map(|kind| Some((*kind, entry.states.get(kind)?)))
        .map(|(backend, state)| {
            let (state, message) = match state {
                BackendState::Starting => (BindingState::Starting, String::new()),
                BackendState::Waiting(why) => (BindingState::WaitingForUser, why.clone()),
                BackendState::Active(_) => {
                    (BindingState::Active, serves(backend, consumes(backend)))
                }
                BackendState::Disabled(why) => (BindingState::Disabled, why.clone()),
                BackendState::Failed(why) => (BindingState::Failed, why.clone()),
            };
            BackendAttempt {
                backend,
                state,
                message,
            }
        })
        .collect();
    let backend = entry.serving();
    let effective = entry.effective().unwrap_or_default();
    let has = |state| attempts.iter().any(|attempt| attempt.state == state);
    let state = [
        BindingState::Active,
        BindingState::Disabled,
        BindingState::Starting,
        BindingState::WaitingForUser,
    ]
    .into_iter()
    .find(|state| has(*state))
    .unwrap_or(BindingState::Failed);
    // What did not work comes first, as it explains the rest.
    let reasons: Vec<&str> = attempts
        .iter()
        .map(|attempt| attempt.message.as_str())
        .filter(|message| !message.is_empty())
        .collect();
    BindingStatus {
        id: entry.binding.id.clone(),
        description: entry.binding.description.clone(),
        shortcut: entry.binding.shortcut,
        also: entry.binding.also.clone(),
        keys: effective.keys,
        missing: effective.missing,
        effective_text: effective.text,
        state,
        backend,
        consumed: backend.is_some_and(consumes),
        reason: reasons.join(" "),
        attempts,
    }
}

fn serves(kind: BackendKind, consumes: bool) -> String {
    let how = match kind {
        BackendKind::Portal => "Registered with the desktop, which can also change its keys.",
        BackendKind::X11 if consumes => "Grabbed from the X11 server.",
        BackendKind::X11 => {
            "Watched on the X11 server. The focused program sees the press as well."
        }
        BackendKind::WindowsHotkey => "Registered with Windows.",
        BackendKind::WindowsHook => {
            "Watched with an input hook. The focused program sees the press as well."
        }
        BackendKind::MacHotkey => "Registered with macOS.",
        BackendKind::MacEventTap if consumes => {
            "Taken with an event tap, so that a macro can press the same keys."
        }
        BackendKind::MacEventTap => {
            "Watched with an event tap. The focused program sees the press as well."
        }
    };
    how.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use BackendKind::{Portal, X11};

    fn spec(id: &str, keys: &str) -> HotkeySpec {
        HotkeySpec::new(id, keys.parse().unwrap(), "test")
    }

    fn router(candidates: &[BackendKind]) -> (Router, u64) {
        let mut router = Router::default();
        router.insert(spec("a", "Ctrl+F9"), candidates.to_vec());
        let token = router.next_token;
        (router, token)
    }

    fn events(router: &mut Router) -> Vec<(String, bool)> {
        let events = router.take_events().into_iter();
        events
            .map(|event| (event.id, event.state == HotkeyState::Pressed))
            .collect()
    }

    fn press(router: &mut Router, kind: BackendKind, token: u64, down: bool) {
        router.input(kind, token, down, Instant::now(), false);
    }

    fn dirty(router: &mut Router) -> Vec<BackendKind> {
        router.take_dirty().into_iter().collect()
    }

    #[test]
    fn a_failure_moves_on_to_the_next_backend() {
        let (mut r, t) = router(&[Portal, X11]);
        assert_eq!(dirty(&mut r), [Portal]);
        assert!(r.bindings_of(X11).is_empty() && !r.is_settled());
        r.report(Portal, t, BackendState::Failed("No portal.".into()));
        assert_eq!(dirty(&mut r), [X11]);
        r.report(X11, t, BackendState::Active(None));
        let status = &r.status()[0];
        assert_eq!(
            (status.state, status.backend),
            (BindingState::Active, Some(X11))
        );
        assert!(status.consumed && status.reason.starts_with("No portal. Grabbed from"));
        assert!(r.is_settled());
    }

    #[test]
    fn the_next_backend_fills_in_while_the_user_is_asked() {
        let (mut r, t) = router(&[Portal, X11]);
        r.report(Portal, t, BackendState::Waiting("Asking.".into()));
        r.report(X11, t, BackendState::Active(None));
        press(&mut r, X11, t, true);
        press(&mut r, Portal, t, true);
        assert_eq!(events(&mut r), [("a".into(), true)]);
        r.take_dirty();
        // The answer comes while it is held: the other backend is stopped and released.
        r.report(Portal, t, BackendState::Active(None));
        assert_eq!(dirty(&mut r), [X11]);
        assert_eq!(events(&mut r), [("a".into(), false)]);
        press(&mut r, X11, t, true);
        press(&mut r, Portal, t, true);
        press(&mut r, Portal, t, false);
        assert_eq!(events(&mut r), [("a".into(), true), ("a".into(), false)]);
    }

    #[test]
    fn a_held_binding_is_handed_over_to_the_preferred_backend() {
        use BackendKind::{MacEventTap, MacHotkey};
        let (mut r, t) = router(&[MacHotkey, MacEventTap]);
        r.report(MacHotkey, t, BackendState::Active(None));
        press(&mut r, MacHotkey, t, true);
        r.take_dirty();
        assert!(r.prefer(t, MacEventTap) && r.prefer(t, MacEventTap));
        assert_eq!(dirty(&mut r), [MacHotkey, MacEventTap]);
        assert!(r.bindings_of(MacHotkey).is_empty());
        let binding = &r.bindings_of(MacEventTap)[0];
        assert!(binding.takes_keys && binding.is_handed_over);
        // The old backend goes, and what it still says does not count.
        press(&mut r, MacHotkey, t, false);
        r.report(MacEventTap, t, BackendState::Active(None));
        assert_eq!(r.serving(t), Some(MacEventTap));
        assert_eq!(events(&mut r), [("a".into(), true)], "still held");
        assert!(!r.bindings_of(MacEventTap)[0].is_handed_over);
        assert!(r.status()[0].consumed);
        press(&mut r, MacEventTap, t, false);
        assert_eq!(events(&mut r), [("a".into(), false)]);
        // The same binding again does not take it back.
        r.insert(spec("a", "Ctrl+F9"), vec![MacHotkey, MacEventTap]);
        assert_eq!(r.serving(t), Some(MacEventTap));
    }

    #[test]
    fn a_binding_that_the_preferred_backend_cannot_serve_comes_back() {
        use BackendKind::{MacEventTap, MacHotkey};
        let (mut r, t) = router(&[MacHotkey, MacEventTap]);
        r.report(MacHotkey, t, BackendState::Active(None));
        press(&mut r, MacHotkey, t, true);
        r.prefer(t, MacEventTap);
        r.report(MacEventTap, t, BackendState::Failed("Not allowed.".into()));
        assert_eq!(events(&mut r), [("a".into(), true), ("a".into(), false)]);
        assert_eq!(r.bindings_of(MacHotkey).len(), 1);
        r.report(MacHotkey, t, BackendState::Active(None));
        press(&mut r, MacHotkey, t, true);
        assert_eq!(events(&mut r), [("a".into(), true)]);
        let (mut r, t) = router(&[MacHotkey]);
        assert!(!r.prefer(t, MacEventTap));
    }

    #[test]
    fn what_the_user_disabled_is_not_served_by_another_backend() {
        let (mut r, t) = router(&[Portal, X11]);
        r.report(Portal, t, BackendState::Disabled("Off.".into()));
        assert!(r.bindings_of(X11).is_empty());
        assert_eq!(r.status()[0].state, BindingState::Disabled);
    }

    #[test]
    fn never_releases_without_a_press() {
        let (mut r, t) = router(&[X11]);
        press(&mut r, X11, t, true);
        press(&mut r, X11, t, false);
        assert!(events(&mut r).is_empty(), "not active yet");
        r.report(X11, t, BackendState::Active(None));
        press(&mut r, X11, t, false);
        r.input(X11, t, true, Instant::now(), true);
        press(&mut r, X11, t, false);
        assert!(events(&mut r).is_empty(), "muted");
        press(&mut r, X11, t, true);
        press(&mut r, X11, t, true);
        press(&mut r, X11, t, false);
        press(&mut r, X11, t, false);
        assert_eq!(events(&mut r), [("a".into(), true), ("a".into(), false)]);
    }

    #[test]
    fn removing_and_failing_release_what_is_held() {
        let (mut r, t) = router(&[X11]);
        r.report(X11, t, BackendState::Active(None));
        press(&mut r, X11, t, true);
        r.report(X11, t, BackendState::Failed("Gone.".into()));
        assert_eq!(events(&mut r).len(), 2);
        r.report(X11, t, BackendState::Active(None));
        press(&mut r, X11, t, true);
        assert!(r.remove("a") && !r.remove("a"));
        assert_eq!(events(&mut r), [("a".into(), true), ("a".into(), false)]);
        // Late news about it does nothing.
        r.report(X11, t, BackendState::Active(None));
        press(&mut r, X11, t, true);
        assert!(events(&mut r).is_empty());
    }

    #[test]
    fn the_same_binding_again_changes_nothing() {
        let (mut r, t) = router(&[X11]);
        r.report(X11, t, BackendState::Active(None));
        r.take_dirty();
        r.insert(spec("a", "Ctrl+F9"), vec![X11]);
        assert!(r.take_dirty().is_empty());
        r.insert(spec("a", "Ctrl+F10"), vec![X11]);
        assert_eq!(dirty(&mut r), [X11]);
        assert_eq!(r.status()[0].state, BindingState::Starting);
    }

    #[test]
    fn keys_to_pass_on_are_only_watched_where_that_is_possible() {
        let passing = |candidates: &[BackendKind]| {
            let (mut r, _) = router(candidates);
            r.take_dirty();
            r.insert(
                spec("a", "Ctrl+F9").with_pass_through(true),
                candidates.to_vec(),
            );
            r
        };
        let mut r = passing(&[X11]);
        assert_eq!(dirty(&mut r), [X11], "the grab has to go");
        assert!(r.bindings_of(X11)[0].pass_through);
        r.report(X11, r.next_token, BackendState::Active(None));
        let status = &r.status()[0];
        assert!(!status.consumed && status.reason.starts_with("Watched"));
        // The desktop takes them either way, so it is not bothered.
        let mut r = passing(&[Portal]);
        assert!(dirty(&mut r).is_empty());
        r.report(Portal, r.next_token, BackendState::Active(None));
        assert!(r.status()[0].consumed);
    }

    #[test]
    fn refuses_what_would_break_typing_and_duplicates() {
        let (r, _) = router(&[X11]);
        let check = |id: &str, keys: &str, any| r.check(&spec(id, keys), any);
        assert!(matches!(
            check("b", "A", false),
            Err(HotkeyError::Invalid(_))
        ));
        assert_eq!(check("b", "A", true), Ok(()));
        assert_eq!(check("b", "ControlRight", false), Ok(()));
        assert_eq!(check("a", "Ctrl+F9", false), Ok(()));
        assert!(matches!(
            check("b", "Ctrl+F9", false),
            Err(HotkeyError::AlreadyUsed { .. })
        ));
        let switch = check("b", "Ctrl+Alt+F9", false);
        assert_eq!(switch.is_err(), cfg!(target_os = "linux"));
        assert_eq!(check("", "F9", false), Err(HotkeyError::EmptyId));
    }

    fn more(id: &str, keys: &str) -> HotkeySpec {
        let spec = spec(id, keys);
        let also = spec.shortcut.with_more_modifiers();
        spec.with_also(also)
    }

    #[test]
    fn all_combinations_are_one_binding() {
        let mut r = Router::default();
        r.insert(more("a", "F13"), vec![X11]);
        let t = r.next_token;
        r.report(X11, t, BackendState::Active(None));
        assert_eq!(r.status()[0].keys.len(), 16);
        assert_eq!(r.tokens()[0].2.len(), 16);
        r.take_dirty();
        r.insert(more("a", "F13"), vec![X11]);
        assert!(dirty(&mut r).is_empty(), "nothing is new");
        // Held through any of them, and let go of when the option goes.
        press(&mut r, X11, t, true);
        r.insert(spec("a", "F13"), vec![X11]);
        assert!(r.next_token > t);
        assert_eq!(events(&mut r), [("a".into(), true), ("a".into(), false)]);
    }

    #[test]
    fn a_combination_that_is_missing_is_named() {
        let mut r = Router::default();
        r.insert(more("a", "F13"), vec![X11]);
        let keys: Shortcut = "Ctrl+F13".parse().unwrap();
        let state = active_without(&r.bindings_of(X11)[0], vec![(keys, "gone".into())]);
        r.report(X11, r.next_token, state);
        let status = &r.status()[0];
        assert_eq!(status.state, BindingState::Active);
        assert!(status.keys.len() == 15 && !status.keys.contains(&keys));
        assert_eq!(status.missing, [(keys, "gone".to_owned())]);
    }

    #[test]
    fn a_combination_belongs_to_one_binding() {
        let mut r = Router::default();
        r.insert(more("a", "F13"), vec![X11]);
        let ctrl: Shortcut = "Ctrl+F13".parse().unwrap();
        let used = |shortcut| {
            Err(HotkeyError::AlreadyUsed {
                shortcut,
                id: "a".into(),
            })
        };
        assert_eq!(r.check(&spec("b", "Ctrl+F13"), false), used(ctrl));
        let clash = spec("b", "F14").with_also(vec![ctrl]);
        assert_eq!(r.check(&clash, false), used(ctrl));
        assert_eq!(r.check(&more("b", "F14"), false), Ok(()));
        assert_eq!(r.check(&more("a", "F13"), false), Ok(()));
    }

    #[test]
    fn the_desktops_own_keys_show_in_the_status() {
        let (mut r, t) = router(&[Portal]);
        let keys: Shortcut = "Meta+K".parse().unwrap();
        let effective = Effective {
            text: Some("Meta+K".into()),
            keys: vec![keys],
            missing: Vec::new(),
        };
        r.report(Portal, t, BackendState::Active(Some(effective)));
        let status = &r.take_changed()[0];
        assert_eq!(status.keys, [keys]);
        assert_eq!(status.effective_text.as_deref(), Some("Meta+K"));
        assert!(status.consumed);
        assert!(r.take_changed().is_empty());
    }
}
