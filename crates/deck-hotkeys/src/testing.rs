//! A desktop for tests: shortcuts, the keyboards of the user and of the deck, and the app in front.
//!
//! [`FakeDesktop`] does with keys what the real desktops do, as far as that is known from their
//! source: which presses run a shortcut, what is reported with which time, and what the app in front
//! gets. It touches nothing outside of the test.

use crate::hub::{Backend, Hub};
use crate::router::{BackendState, Binding, Effective};
use crate::types::BackendStatus;
use crate::{BackendKind, HotkeyConfig, HotkeyError, HotkeyManager};
use deck_core::injected::{Gate, InForce, KeyEffect, Keys, Lift, Lifted, Out, OwnInput, Source};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::PlatformError;
use deck_core::shortcut::Shortcut;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Which desktop to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Lifts a shortcut for the moment of a press. A second keyboard that presses a held key counts,
    /// after the shortcut was reported as let go. No times.
    Kde,
    /// The same with a service that does not answer.
    KdeWithoutLift,
    /// Lifts nothing and reports times. A key that is held by one keyboard is not pressed again by
    /// another.
    Gnome,
    /// Lifts nothing, reports whole seconds, and runs every shortcut that a key has. Which keys they
    /// have is not known unless [`FakeDesktop::assign`] says it.
    Hyprland,
    /// Lifts a shortcut for as long as the deck holds the key, but not while the user does.
    X11,
}

impl Profile {
    const fn kind(self) -> BackendKind {
        match self {
            Self::X11 => BackendKind::X11,
            _ => BackendKind::Portal,
        }
    }

    const fn source(self) -> Source {
        match self {
            Self::X11 => Source::X11,
            _ => Source::Portal,
        }
    }

    /// Whether all keyboards are one: only the first press and the last release of a key count.
    const fn merges(self) -> bool {
        matches!(self, Self::Gnome | Self::X11)
    }
}

/// Whose keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    User,
    Deck,
}

struct Shown {
    token: u64,
    keys: Vec<Shortcut>,
    is_away: bool,
}

struct State {
    shortcuts: Vec<Shown>,
    /// What each keyboard holds.
    down: Vec<(Who, Key)>,
    /// The shortcuts that are held, by their keys.
    running: BTreeMap<Key, Vec<u64>>,
    /// What the app in front has got, and what it takes for held.
    received: Vec<(Key, bool)>,
    app_down: Vec<Key>,
    has_foreign_words: bool,
    lag: Duration,
    /// The keys that the user gave to a shortcut in the settings of the desktop, by those that were
    /// asked for.
    assigned: BTreeMap<Shortcut, Vec<Shortcut>>,
    /// What the desktop does not allow.
    refused: Vec<Shortcut>,
    has_no_exact_way: bool,
}

/// Something for the thread that talks to the hub, as a backend must not do it itself.
enum Report {
    State(u64, BackendState),
    Input {
        token: u64,
        down: bool,
        time: u32,
        due: Instant,
    },
}

struct Desk {
    profile: Profile,
    state: Mutex<State>,
    reports: flume::Sender<Report>,
    inbox: flume::Receiver<Report>,
    own: OwnInput,
}

/// The desktop. Clones share it.
#[derive(Clone)]
pub struct FakeDesktop(Arc<Desk>);

impl FakeDesktop {
    /// A desktop on which `own` tells the deck's keys.
    pub fn new(profile: Profile, own: &OwnInput) -> Self {
        let (reports, inbox) = flume::unbounded();
        Self(Arc::new(Desk {
            profile,
            state: Mutex::new(State {
                shortcuts: Vec::new(),
                down: Vec::new(),
                running: BTreeMap::new(),
                received: Vec::new(),
                app_down: Vec::new(),
                has_foreign_words: false,
                lag: Duration::ZERO,
                assigned: BTreeMap::new(),
                refused: Vec::new(),
                has_no_exact_way: false,
            }),
            reports,
            inbox,
            own: own.clone(),
        }))
    }

    /// Words the keys of the shortcuts in a way that nobody can read.
    pub fn speak_foreign(&self) {
        self.0.state.lock().has_foreign_words = true;
    }

    /// Gives the shortcut that is asked for as `asked` these keys instead, as the user can in the
    /// settings of the desktop. For the shortcuts that are registered from then on.
    pub fn assign(&self, asked: Shortcut, keys: &[Shortcut]) {
        (self.0.state.lock().assigned).insert(asked, keys.to_vec());
    }

    /// Does not take this shortcut.
    pub fn refuse(&self, asked: Shortcut) {
        self.0.state.lock().refused.push(asked);
    }

    /// Leaves the deck no way to know when a key was handled.
    pub fn lose_exact_way(&self) {
        self.0.state.lock().has_no_exact_way = true;
    }

    /// Makes every report this late.
    pub fn lag(&self, lag: Duration) {
        self.0.state.lock().lag = lag;
    }

    /// Shortcuts of this desktop.
    pub fn manager(&self) -> HotkeyManager {
        let config =
            HotkeyConfig::new("dev.rizzydeck.Test", "Test").with_own_input(self.0.own.clone());
        HotkeyManager::with_backends(config, |hub, _| {
            let gate: Arc<dyn Gate> = Arc::new(self.clone());
            self.0.own.set_gate(Arc::downgrade(&gate));
            vec![Box::new(FakeBackend::start(self, hub, gate))]
        })
    }

    /// The user presses a key or lets it go.
    pub fn user(&self, key: Key, down: bool) {
        self.key(Who::User, key, down);
    }

    /// The user taps a key.
    pub fn tap(&self, key: Key) {
        self.user(key, true);
        self.user(key, false);
    }

    /// The deck presses a key or lets it go, through the [`OwnInput`].
    pub fn deck(&self, key: Key, down: bool) {
        let mut out = Written(self, key);
        let result = if down {
            self.0.own.press(key, &mut out)
        } else {
            self.0.own.release(key, &mut out)
        };
        result.unwrap_or_else(|never| match never {});
    }

    /// The keys that the app in front has got, and whether they went down.
    pub fn received(&self) -> Vec<(Key, bool)> {
        self.0.state.lock().received.clone()
    }

    /// The keys that somebody holds.
    pub fn down(&self) -> Vec<Key> {
        let state = self.0.state.lock();
        state.down.iter().map(|(_, key)| *key).collect()
    }

    /// How many shortcuts are away at the moment.
    pub fn away(&self) -> usize {
        let state = self.0.state.lock();
        state.shortcuts.iter().filter(|it| it.is_away).count()
    }

    fn key(&self, who: Who, key: Key, down: bool) {
        let mut state = self.0.state.lock();
        let time = self.0.own.now();
        let before = state.down.iter().filter(|(_, held)| *held == key).count();
        if down {
            state.down.push((who, key));
            if before > 0 && self.0.profile.merges() {
                return;
            }
            // Not a repeat but another keyboard: the shortcut ends first.
            for token in state.running.remove(&key).unwrap_or_default() {
                self.report(&state, token, false, time);
            }
            let held: Modifiers = state.down.iter().map(|(_, key)| *key).collect();
            let pressed = Shortcut::new(held, key);
            let runs = (state.shortcuts.iter())
                .filter(|it| !it.is_away && it.keys.contains(&pressed))
                .map(|it| it.token);
            let runs: Vec<u64> = match self.0.profile {
                Profile::Hyprland => runs.collect(),
                _ => runs.take(1).collect(),
            };
            if !runs.is_empty() {
                for token in &runs {
                    self.report(&state, *token, true, time);
                }
                state.running.insert(key, runs);
            } else {
                state.received.push((key, true));
                state.app_down.push(key);
            }
        } else {
            let Some(index) = state.down.iter().position(|it| *it == (who, key)) else {
                return;
            };
            state.down.remove(index);
            if before > 1 && self.0.profile.merges() {
                return;
            }
            for token in state.running.remove(&key).unwrap_or_default() {
                self.report(&state, token, false, time);
            }
            if state.app_down.contains(&key) {
                state.app_down.retain(|held| *held != key);
                state.received.push((key, false));
            }
        }
    }

    fn report(&self, state: &State, token: u64, down: bool, time: u32) {
        let time = match self.0.profile {
            Profile::Kde | Profile::KdeWithoutLift => 0,
            Profile::Hyprland => time / 1000,
            Profile::Gnome | Profile::X11 => time,
        };
        let due = Instant::now() + state.lag;
        let _ = self.0.reports.send(Report::Input {
            token,
            down,
            time,
            due,
        });
    }

    fn give_back(&self, tokens: &[u64]) {
        let mut state = self.0.state.lock();
        for shown in &mut state.shortcuts {
            shown.is_away &= !tokens.contains(&shown.token);
        }
    }
}

/// A key of the deck.
struct Written<'a>(&'a FakeDesktop, Key);

impl Out<Infallible> for Written<'_> {
    fn write(&mut self, down: bool) -> Result<(), Infallible> {
        self.0.key(Who::Deck, self.1, down);
        Ok(())
    }

    fn has_exact(&mut self) -> bool {
        !self.0.0.state.lock().has_no_exact_way
    }
}

impl Gate for FakeDesktop {
    fn lift(&self, key: Key, tokens: &[u64]) -> Lift {
        let mut state = self.0.state.lock();
        let has_it = state.down.contains(&(Who::User, key));
        let can_lift = match self.0.profile {
            Profile::Kde => true,
            // The user's own key is in the way.
            Profile::X11 => !has_it,
            Profile::KdeWithoutLift | Profile::Gnome | Profile::Hyprland => false,
        };
        if !can_lift {
            return Lift::Kept;
        }
        for shown in &mut state.shortcuts {
            shown.is_away |= tokens.contains(&shown.token);
        }
        Lift::Lifted(Box::new(Away(self.clone(), tokens.to_vec())))
    }

    fn effect(&self, _: Option<u64>) -> KeyEffect {
        KeyEffect {
            reaches_app: matches!(self.0.profile, Profile::Kde | Profile::X11),
            ends_hold: !self.0.profile.merges(),
        }
    }
}

struct Away(FakeDesktop, Vec<u64>);

impl Lifted for Away {
    fn pressed(&mut self) {
        // The X11 server would take the key that is still down.
        if self.0.0.profile == Profile::Kde {
            self.0.give_back(&std::mem::take(&mut self.1));
        }
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        self.0.give_back(&self.1);
    }
}

struct FakeBackend {
    desktop: FakeDesktop,
    /// [`OwnInput`] has it only as long as this does.
    _gate: Arc<dyn Gate>,
    /// Ends the thread.
    quit: Option<flume::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeBackend {
    fn start(desktop: &FakeDesktop, hub: &Arc<Hub>, gate: Arc<dyn Gate>) -> Self {
        let (quit, ended) = flume::bounded::<()>(0);
        let (hub, desk) = (Arc::clone(hub), Arc::clone(&desktop.0));
        let kind = desk.profile.kind();
        let thread = std::thread::spawn(move || {
            loop {
                let next = flume::Selector::new()
                    .recv(&ended, |_| None)
                    .recv(&desk.inbox, Result::ok)
                    .wait();
                match next {
                    None => return,
                    Some(Report::State(token, state)) => hub.report(kind, token, state),
                    Some(Report::Input {
                        token,
                        down,
                        time,
                        due,
                    }) => {
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                        hub.reported(kind, token, down, Instant::now(), Some(time));
                    }
                }
            }
        });
        Self {
            desktop: desktop.clone(),
            _gate: gate,
            quit: Some(quit),
            thread: Some(thread),
        }
    }
}

impl Backend for FakeBackend {
    fn kind(&self) -> BackendKind {
        self.desktop.0.profile.kind()
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        shortcut.key().is_some()
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) -> Result<(), String> {
        let desk = &self.desktop.0;
        let mut state = desk.state.lock();
        let (mut in_force, mut shown) = (Vec::new(), Vec::new());
        for binding in bindings {
            let Binding {
                token, shortcut, ..
            } = binding;
            if state.refused.contains(&shortcut) {
                let why = BackendState::Failed("The test does not allow it.".to_owned());
                let _ = desk.reports.send(Report::State(token, why));
                continue;
            }
            let assigned = state.assigned.get(&shortcut).cloned();
            let is_told = desk.profile != Profile::Hyprland || assigned.is_some();
            let keys = assigned.clone().unwrap_or_else(|| vec![shortcut]);
            in_force.push(InForce {
                token,
                keys: match is_told && !state.has_foreign_words {
                    true => Keys::Known(keys.clone()),
                    false => Keys::Unknown,
                },
            });
            // Several keys are no shortcut that could be shown.
            let text = |keys: Vec<Shortcut>| Effective {
                text: keys
                    .iter()
                    .map(Shortcut::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                shortcut: keys.first().copied().filter(|_| keys.len() == 1),
            };
            let active = BackendState::Active(assigned.map(text));
            let _ = desk.reports.send(Report::State(token, active));
            shown.push(Shown {
                token,
                keys,
                is_away: false,
            });
        }
        desk.own.set_in_force(desk.profile.source(), in_force);
        state.shortcuts = shown;
        Ok(())
    }

    fn status(&self) -> BackendStatus {
        BackendStatus {
            backend: self.kind(),
            available: true,
            message: String::new(),
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        Err(PlatformError::unsupported("Watching the keyboard", "the test has none").into())
    }
}

impl Drop for FakeBackend {
    fn drop(&mut self) {
        drop(self.quit.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HotkeyState;

    /// What a binding on F13 hears, as signs.
    fn heard(events: &flume::Receiver<crate::HotkeyEvent>) -> String {
        let mut all = String::new();
        while let Ok(event) = events.recv_timeout(Duration::from_millis(150)) {
            let is_down = event.state == HotkeyState::Pressed;
            all.push(if is_down { '+' } else { '-' });
        }
        all
    }

    fn start(
        profile: Profile,
    ) -> (
        FakeDesktop,
        HotkeyManager,
        flume::Receiver<crate::HotkeyEvent>,
    ) {
        let start = Instant::now();
        let own = OwnInput::with_clock(move || start.elapsed().as_millis() as u32 + 5_000_000);
        let desktop = FakeDesktop::new(profile, &own);
        let manager = desktop.manager();
        let events = manager.events();
        manager.register("a", "F13".parse().unwrap(), "").unwrap();
        assert!(manager.wait_settled(Duration::from_secs(5)));
        (desktop, manager, events)
    }

    #[test]
    fn the_decks_key_reaches_the_app_where_the_shortcut_can_be_lifted() {
        for (profile, gets_through) in [
            (Profile::Kde, true),
            (Profile::X11, true),
            (Profile::KdeWithoutLift, false),
            (Profile::Gnome, false),
            (Profile::Hyprland, false),
        ] {
            let (desktop, _manager, events) = start(profile);
            desktop.deck(Key::F13, true);
            desktop.deck(Key::F13, false);
            assert_eq!(heard(&events), "", "{profile:?}");
            let expected: &[_] = match gets_through {
                true => &[(Key::F13, true), (Key::F13, false)],
                false => &[],
            };
            assert_eq!(desktop.received(), expected, "{profile:?}");
            // Everything is as before for the user.
            desktop.tap(Key::F13);
            assert_eq!(heard(&events), "+-", "{profile:?}");
            assert_eq!(desktop.received().len(), expected.len());
        }
    }

    #[test]
    fn a_key_that_the_user_holds_is_let_go_of_once() {
        for (profile, meanwhile, after) in [
            // KDE knows one press of a key: the second one ends the first.
            (Profile::Kde, "-", ""),
            (Profile::KdeWithoutLift, "-", ""),
            (Profile::Gnome, "", "-"),
            (Profile::X11, "", "-"),
        ] {
            let (desktop, _manager, events) = start(profile);
            desktop.user(Key::F13, true);
            assert_eq!(heard(&events), "+", "{profile:?}");
            desktop.deck(Key::F13, true);
            desktop.deck(Key::F13, false);
            assert_eq!(heard(&events), meanwhile, "{profile:?}");
            desktop.user(Key::F13, false);
            assert_eq!(heard(&events), after, "{profile:?}");
            assert!(desktop.down().is_empty());
        }
    }

    #[test]
    fn the_user_can_press_a_key_that_the_deck_holds() {
        let (desktop, _manager, events) = start(Profile::Kde);
        desktop.deck(Key::F13, true);
        assert_eq!((heard(&events).as_str(), desktop.away()), ("", 0));
        desktop.tap(Key::F13);
        assert_eq!(heard(&events), "+-");
        desktop.deck(Key::F13, false);
        assert_eq!(heard(&events), "");
    }
}
