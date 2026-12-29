//! An application of the user: a window, with a text in it that can be copied and pasted over.

use super::lock;
use crate::services::{Factory, ServiceError};
use deck_clipboard::backend::fake::Fake as FakeClipboard;
use deck_clipboard::content::Content;
use deck_core::bus::Bus;
use deck_core::flume;
use deck_core::keys::Key;
use deck_core::platform::PlatformError;
use deck_input::{
    ActiveScreen, FocusedWindow, InputError, Recorder, SimulatedEvent, WindowEvents, WindowWatcher,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// The focused window, which a test changes. Clones share it. Use it with
/// `Backends { windows: Some(app.desktop.opener()), ..app.backends() }`.
#[derive(Clone, Default)]
pub struct FakeDesktop {
    focused: Arc<Mutex<Option<FocusedWindow>>>,
    changes: Bus<Option<FocusedWindow>>,
    guesses: Arc<AtomicBool>,
    screen: Arc<Mutex<Option<ActiveScreen>>>,
}

impl FakeDesktop {
    /// The back end for [`Backends::windows`](crate::services::Backends::windows).
    pub fn opener(&self) -> Factory<Box<dyn WindowWatcher>> {
        let desktop = self.clone();
        Arc::new(move || Ok::<_, ServiceError>(Box::new(desktop.clone()) as _))
    }

    /// Gives the keyboard to a window, or to none. The news of it takes a moment.
    pub fn focus(&self, window: Option<FocusedWindow>) {
        lock(&self.focused).clone_from(&window);
        self.changes.publish(window);
    }

    /// Moves the user to a screen, or to nobody knows where.
    pub fn be_at(&self, screen: Option<ActiveScreen>) {
        *lock(&self.screen) = screen;
    }

    /// Whether [`FocusedWindow::fullscreen`] is only a guess on this desktop.
    pub fn guess_fullscreen(&self, guesses: bool) {
        self.guesses.store(guesses, Ordering::Relaxed);
    }

    /// Gives it to the window of this application.
    pub fn focus_app(&self, app_id: &str) {
        self.focus(Some(FocusedWindow {
            app_id: app_id.to_owned(),
            title: "A window".to_owned(),
            process: app_id.rsplit('.').next().map(str::to_owned),
            pid: Some(1),
            ..FocusedWindow::default()
        }));
    }
}

impl WindowWatcher for FakeDesktop {
    fn backend(&self) -> &'static str {
        "a test"
    }

    fn current(&self) -> deck_input::Result<Option<FocusedWindow>> {
        Ok(lock(&self.focused).clone())
    }

    fn watch(&self) -> deck_input::Result<WindowEvents> {
        let changes = self.changes.subscribe();
        let (sender, receiver) = flume::unbounded();
        let now = lock(&self.focused).clone();
        std::thread::spawn(move || {
            let mut next = Some(now);
            while let Some(window) = next {
                if sender.send(window).is_err() {
                    return;
                }
                next = changes.recv().ok();
            }
        });
        Ok(WindowEvents::from_receiver(receiver))
    }

    fn active_screen(&self) -> deck_input::Result<ActiveScreen> {
        lock(&self.screen).clone().ok_or_else(|| {
            InputError::Unsupported(PlatformError::unsupported(
                "finding the active screen",
                "the test has said nothing about it",
            ))
        })
    }

    fn guesses_fullscreen(&self) -> bool {
        self.guesses.load(Ordering::Relaxed)
    }

    fn windows(&self) -> deck_input::Result<Vec<FocusedWindow>> {
        Ok(lock(&self.focused).iter().cloned().collect())
    }
}

#[derive(Default)]
struct State {
    /// What is selected, as it is copied.
    selected: Option<Content>,
    is_secret: bool,
    pasted: Vec<String>,
    copies: usize,
    copies_after: Duration,
    before_paste: Option<Box<dyn FnOnce() + Send>>,
}

/// An application that takes the keys of a test: it copies what is selected with the copy shortcut,
/// and nothing if nothing is, and pastes with the other one. Its selection is gone after a paste.
pub struct FakeEditor {
    state: Arc<Mutex<State>>,
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeEditor {
    /// Starts it. It takes the keys that are pressed from now on.
    pub fn open(typed: &Recorder, clipboard: &FakeClipboard) -> Self {
        let state: Arc<Mutex<State>> = Arc::default();
        let quit = Arc::new(AtomicBool::new(false));
        let (typed, clipboard) = (typed.clone(), clipboard.clone());
        let (shared, ended) = (state.clone(), quit.clone());
        let mut seen = typed.events().len();
        let thread = std::thread::spawn(move || {
            while !ended.load(Ordering::Relaxed) {
                let events = typed.events();
                // They may have been taken away.
                seen = seen.min(events.len());
                for event in &events[seen..] {
                    match event {
                        SimulatedEvent::Key(Key::C, true) => copy(&shared, &clipboard),
                        SimulatedEvent::Key(Key::V, true) => paste(&shared, &clipboard),
                        _ => {}
                    }
                }
                seen = events.len();
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            state,
            quit,
            thread: Some(thread),
        }
    }

    /// Selects a text.
    pub fn select(&self, text: &str) {
        self.select_content(Content::text(text));
    }

    /// Selects anything.
    pub fn select_content(&self, content: Content) {
        lock(&self.state).selected = Some(content);
    }

    /// Selects nothing.
    pub fn deselect(&self) {
        lock(&self.state).selected = None;
    }

    /// Marks what it copies as a secret.
    pub fn keep_secret(&self) {
        lock(&self.state).is_secret = true;
    }

    /// Copies only so long after the copy shortcut, like an application that is busy.
    pub fn copy_after(&self, delay: Duration) {
        lock(&self.state).copies_after = delay;
    }

    /// Does this just before the next paste.
    pub fn before_paste(&self, act: impl FnOnce() + Send + 'static) {
        lock(&self.state).before_paste = Some(Box::new(act));
    }

    /// The texts that were pasted.
    pub fn pasted(&self) -> Vec<String> {
        lock(&self.state).pasted.clone()
    }

    /// How often the copy shortcut was pressed.
    pub fn copies(&self) -> usize {
        lock(&self.state).copies
    }
}

fn copy(state: &Mutex<State>, clipboard: &FakeClipboard) {
    let (selected, is_secret, delay) = {
        let mut state = lock(state);
        state.copies += 1;
        let selected = state.selected.clone();
        (selected, state.is_secret, state.copies_after)
    };
    std::thread::sleep(delay);
    if let Some(content) = selected {
        let selection = deck_clipboard::backend::Selection::Clipboard;
        clipboard.copy_as(content, is_secret, None, selection);
    }
}

fn paste(state: &Mutex<State>, clipboard: &FakeClipboard) {
    let act = lock(state).before_paste.take();
    if let Some(act) = act {
        act();
    }
    let text = clipboard.paste().plain_text().unwrap_or_default();
    let mut state = lock(state);
    state.pasted.push(text);
    state.selected = None;
}

impl Drop for FakeEditor {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // It only fails after a failure of the test.
            let _ = thread.join();
        }
    }
}
