//! "Fix Keyboard Layout of a Text": a search of its own in the palette. What is typed there is a text
//! that came out in the wrong keyboard layout, and the rows are what it was meant to be.
//!
//! The text is no query of the [search engine](super::EngineModel), so it gets into neither its
//! history nor a request for suggestions.

use super::engine::{conclude, item_row};
use super::model::*;
use crate::services::{Layouts, Origin, Services, TextToFix, replace_selection, sentence, spawn};
use deck_palette::item::Section as Group;
use deck_palette::providers::layout::{Fixes, Layouts as Known, fixes};
use deck_palette::{Item, Performed};
use gpui_kit::{App, SharedString, Window};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The longest text that is worked on while the main thread waits, in bytes. It takes about 2 ms.
const QUICK: usize = 1000;

/// The view, with a text in its field.
pub(crate) fn search(text: TextToFix) -> Search {
    let TextToFix { text, origin } = text;
    let query = on_one_line(&text);
    let model = FixLayoutModel {
        shared: Arc::default(),
        given: (query != text).then(|| (query.clone(), text)),
        origin,
    };
    Search {
        placeholder: "Text typed in the wrong layout".into(),
        query: query.into(),
        model: Box::new(model),
    }
}

/// The field has one line.
fn on_one_line(text: &str) -> String {
    let is_break = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let one = text.chars().map(|c| if is_break(c) { ' ' } else { c });
    one.collect()
}

struct FixLayoutModel {
    shared: Arc<Mutex<State>>,
    /// What the field shows of the text that the view was opened with, and the text itself, if it does
    /// not fit into the field as it is.
    given: Option<(String, String)>,
    /// Where the text is from. What the user makes of it in the field still goes there.
    origin: Origin,
}

#[derive(Default)]
struct State {
    /// The layouts, or why there are none. Read once, when the view opens.
    known: Option<Result<Arc<Known>, String>>,
    is_reading: bool,
    /// The text that is shown.
    text: String,
    presses_keys: bool,
    updates: Option<Updates>,
    items: HashMap<String, Item>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn show(&mut self, fixes: Fixes) -> Results {
        match fixes {
            Fixes::Rows { heading, items } => {
                let rows = items.iter();
                let rows = rows.map(|item| item_row(&Group::Custom(String::new()), item));
                let rows = rows.collect();
                self.items = (items.into_iter())
                    .map(|item| (item.id.clone(), item))
                    .collect();
                Results {
                    sections: vec![Section {
                        title: heading.into(),
                        rows,
                    }],
                    ..Results::default()
                }
            }
            Fixes::None { title, detail } => self.show_nothing(title, detail),
        }
    }

    fn show_nothing(
        &mut self,
        title: impl Into<SharedString>,
        text: impl Into<SharedString>,
    ) -> Results {
        self.items.clear();
        Results {
            nothing: Some(Nothing {
                icon: "keyboard".into(),
                title: title.into(),
                text: text.into(),
            }),
            ..Results::default()
        }
    }

    /// What is known at once; `None` if it takes a thread.
    fn quick(&mut self) -> Option<Results> {
        let known = match self.known.clone()? {
            Ok(known) => known,
            Err(why) => {
                return Some(self.show_nothing("The keyboard layouts cannot be read", why));
            }
        };
        if self.text.trim().is_empty() {
            return Some(self.show_nothing(
                "What came out wrong?",
                "Type or paste a text that was typed in the wrong keyboard layout.",
            ));
        }
        if self.text.len() > QUICK {
            return None;
        }
        let fixes = fixes(&self.text, &known, self.presses_keys);
        Some(self.show(fixes))
    }
}

/// Reads the layouts if that was not done, finds what there is for the text, and sends it.
fn work(shared: &Mutex<State>, layouts: &Layouts) {
    let is_known = lock(shared).known.is_some();
    if !is_known {
        let known = layouts.read().map(Arc::new);
        let known = known.map_err(|error| sentence(&error.to_string()));
        let mut state = lock(shared);
        state.known = Some(known);
        state.is_reading = false;
    }
    let (text, presses_keys, known) = {
        let mut state = lock(shared);
        if let Some(results) = state.quick() {
            if let Some(updates) = &state.updates {
                updates.send(results);
            }
            return;
        }
        let Some(Ok(known)) = state.known.clone() else {
            return;
        };
        (state.text.clone(), state.presses_keys, known)
    };
    let found = fixes(&text, &known, presses_keys);
    let mut state = lock(shared);
    // Another text has a thread of its own.
    if state.text == text {
        let results = state.show(found);
        if let Some(updates) = &state.updates {
            updates.send(results);
        }
    }
}

impl PaletteModel for FixLayoutModel {
    fn search(&mut self, query: &str, updates: Updates, cx: &mut App) -> Results {
        let services = Services::global(cx);
        let text = match &self.given {
            Some((shown, text)) if shown == query => text,
            _ => query,
        };
        let mut state = lock(&self.shared);
        text.clone_into(&mut state.text);
        // In a terminal the user pastes: what is selected there cannot be replaced.
        state.presses_keys = self.origin != Origin::Terminal && services.input.status().is_ok();
        state.updates = Some(updates);
        if let Some(results) = state.quick() {
            return results;
        }
        // Rows of another text must not be used for this one.
        state.items.clear();
        if state.known.is_none() && std::mem::replace(&mut state.is_reading, true) {
            // That thread takes the text that is there when it is done.
            return loading();
        }
        let (shared, layouts) = (self.shared.clone(), services.layouts.clone());
        match spawn("fix layout", move || work(&shared, &layouts)) {
            Ok(()) => loading(),
            Err(error) => {
                state.is_reading = false;
                state.show_nothing("This does not work now", sentence(&error.to_string()))
            }
        }
    }

    fn activate(&mut self, row: &str, action: &str, window: &mut Window, cx: &mut App) -> Outcome {
        let state = lock(&self.shared);
        let action = state.items.get(row).and_then(|item| {
            let actions = std::iter::once(&item.primary).chain(&item.secondary);
            let index: usize = action.parse().ok()?;
            Some(actions.into_iter().nth(index)?.action.clone())
        });
        drop(state);
        use deck_palette::Action;
        let performed = match action {
            Some(Action::PasteText(fixed)) if let Origin::Selection(selection) = &self.origin => {
                replace_selection(selection.clone(), fixed, cx);
                return Outcome::Hide;
            }
            Some(Action::PasteText(fixed)) => Performed::PasteText(fixed),
            Some(Action::CopyAndSwitch(fixed)) => Performed::CopyAndSwitch(fixed),
            Some(Action::CopyText(text)) => Performed::CopyText(text),
            _ => return Outcome::Failed("This result is gone.".into()),
        };
        conclude(performed, window, cx)
    }

    fn closed(&mut self, _: &mut App) {
        // A thread may still hold it.
        *lock(&self.shared) = State::default();
        self.given = None;
        self.origin = Origin::default();
    }
}

fn loading() -> Results {
    Results {
        loading: true,
        ..Results::default()
    }
}
