//! The search engine behind the palette.

use super::model::*;
use super::{about, icons};
use crate::commands::TOGGLE_PALETTE;
use crate::services::{Finder, Prompt, ROW_PREFIX, Request, Services, spawn};
use deck_core::command::CommandId;
use deck_core::flume;
use deck_palette::item::Section as Group;
use deck_palette::{Accessory as Extra, Item, Performed, Results as Found, View};
use gpui_kit::{App, ClipboardItem, Global, SharedString, Window};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const COMMAND: &str = "command:";
const SETTING: &str = "setting:";
/// The row with the result of a calculation.
const CALCULATION: &str = "calculator:result";
/// The action that the palette adds to commands and settings.
const DETAILS: &str = "details";

/// Takes a question from the palette, to answer it somewhere: in a [`SubView`], or on a page.
pub type AskHandler = Rc<dyn Fn(Prompt, &mut Window, &mut App) -> Outcome>;

struct Ask(AskHandler);

impl Global for Ask {}

/// Sets what happens when the user asks a model something in the palette. The AI page does this in
/// [`Page::install`](crate::pages::Page::install); until then a question opens the page and waits
/// in [`Ai::take_pending`](crate::services::Ai::take_pending).
pub fn set_ask_handler(
    handler: impl Fn(Prompt, &mut Window, &mut App) -> Outcome + 'static,
    cx: &mut App,
) {
    cx.set_global(Ask(Rc::new(handler)));
}

/// The search that is shown now.
#[derive(Default)]
struct Current {
    generation: u64,
    updates: Option<Updates>,
    /// The rows of this generation, also those that a later answer left out: they may still be on
    /// the screen.
    items: HashMap<String, Item>,
    /// What the user typed.
    query: String,
}

/// The palette's model over [`deck_palette`].
pub struct EngineModel {
    finder: Finder,
    current: Arc<Mutex<Current>>,
}

impl EngineModel {
    /// The model over the engine of `services`. There can be one at a time, because the answers of
    /// the engine that take a while go to one receiver.
    pub fn new(services: &Services) -> Self {
        let finder = services.finder.clone();
        let current = Arc::<Mutex<Current>>::default();
        let updates = finder.engine().updates();
        let shared = Arc::downgrade(&current);
        let follow = move || {
            while let Ok(found) = updates.recv() {
                let Some(current) = shared.upgrade() else {
                    return;
                };
                let mut current = lock(&current);
                // Answers to an older text, or to nobody.
                if found.generation != current.generation {
                    continue;
                }
                let results = current.take_in(&found);
                if let Some(updates) = &current.updates {
                    updates.send(results);
                }
            }
        };
        if let Err(error) = spawn("palette updates", follow) {
            log::error!("the palette cannot show late results: {error}");
        }
        Self { finder, current }
    }
}

fn lock(current: &Mutex<Current>) -> MutexGuard<'_, Current> {
    current.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Current {
    fn take_in(&mut self, found: &Found) -> Results {
        if found.generation != self.generation {
            self.generation = found.generation;
            self.items.clear();
        }
        for item in &found.items {
            self.items.insert(item.id.clone(), item.clone());
        }
        results(found)
    }
}

impl PaletteModel for EngineModel {
    fn search(&mut self, query: &str, updates: Updates, _: &mut App) -> Results {
        // Locked all the while, so that an answer cannot overtake the results it belongs to.
        let mut current = lock(&self.current);
        let same = current.generation != 0 && current.query == query;
        // The same text again only wants to see what an action changed, without losing what came
        // late.
        let again = same.then(|| self.finder.engine().refresh()).flatten();
        let found = again.unwrap_or_else(|| self.finder.engine().query(query));
        current.query = query.to_owned();
        current.updates = Some(updates);
        current.take_in(&found)
    }

    fn activate(&mut self, row: &str, action: &str, _: &mut Window, cx: &mut App) -> Outcome {
        let services = Services::global(cx).clone();
        if row.starts_with(ROW_PREFIX) {
            // A panel comes in place of the results, by a request.
            return match services.extensions.activate_row(row) {
                Ok(true) => Outcome::Stay,
                Ok(false) => Outcome::Hide,
                Err(error) => Outcome::Failed(error.into()),
            };
        }
        if action == DETAILS {
            return details(row, &services, cx);
        }
        let (item, query) = {
            let current = lock(&self.current);
            (current.items.get(row).cloned(), current.query.clone())
        };
        let chosen = item.and_then(|item| {
            let index: usize = action.parse().ok()?;
            let entry = std::iter::once(&item.primary).chain(&item.secondary);
            let action = entry.into_iter().nth(index)?.action.clone();
            Some((item, action))
        });
        let Some((item, action)) = chosen else {
            return Outcome::Failed("This result is gone.".into());
        };
        if item.id == CALCULATION {
            let text = calculation_of(&self.finder, &query);
            self.finder.calculator().commit(&text);
        }
        // Starting a program or a command may take up to a second.
        let (done, finished) = flume::bounded(1);
        let engine = self.finder.engine().clone();
        let work = spawn("palette action", move || {
            let performed = engine.choose(&item, &action);
            let finish: Finish = Box::new(move |window, cx| match performed {
                Ok(performed) => conclude(performed, window, cx),
                Err(error) => Outcome::Failed(error.to_string().into()),
            });
            // Fails when the palette was closed meanwhile.
            let _ = done.send(finish);
        });
        match work {
            Ok(()) => Outcome::Later(finished),
            Err(error) => Outcome::Failed(error.to_string().into()),
        }
    }

    fn closed(&mut self, cx: &mut App) {
        self.finder.engine().cancel();
        *lock(&self.current) = Current::default();
        Services::global(cx).extensions.palette_closed();
    }
}

/// The calculation in what was typed, without the prefix that asks for one.
fn calculation_of(finder: &Finder, query: &str) -> String {
    let config = finder.engine().config();
    let query = deck_palette::Query::parse(query, config);
    query.text().to_owned()
}

/// What follows for the palette from what the engine did.
fn conclude(performed: Performed, window: &mut Window, cx: &mut App) -> Outcome {
    let services = Services::global(cx).clone();
    match performed {
        Performed::Done => Outcome::Hide,
        Performed::Changed => Outcome::Stay,
        Performed::CopyText(text) => {
            // The palette has the focus, so the clipboard takes it.
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            Outcome::Done("Copied to clipboard".into())
        }
        Performed::SetQuery(query) => Outcome::SetQuery(query.into()),
        Performed::PushView(View::Settings { focus }) => {
            services.request(Request::OpenSetting(focus));
            Outcome::Hide
        }
        Performed::PushView(View::Page(page)) => {
            services.request(Request::OpenPage(page));
            Outcome::Hide
        }
        Performed::PushView(View::AiChat { prompt, submit }) => {
            let prompt = Prompt {
                text: prompt,
                submit,
            };
            match cx.try_global::<Ask>().map(|ask| ask.0.clone()) {
                Some(ask) => ask(prompt, window, cx),
                None => {
                    services.ai.ask(prompt);
                    Outcome::Hide
                }
            }
        }
    }
}

fn details(row: &str, services: &Services, cx: &mut App) -> Outcome {
    if let Some(id) = row.strip_prefix(COMMAND) {
        return match services.commands.get(id) {
            Some(command) => Outcome::Push(about::command(&command, cx)),
            None => Outcome::Failed("This command is gone.".into()),
        };
    }
    let id = row.strip_prefix(SETTING).unwrap_or(row);
    let settings = services.settings.all_descriptors();
    match settings.into_iter().find(|setting| setting.id == id) {
        Some(setting) => Outcome::Push(about::setting(&setting, cx)),
        None => Outcome::Failed("This setting is gone.".into()),
    }
}

/// The engine's results as the palette shows them.
fn results(found: &Found) -> Results {
    let toggle = format!("{COMMAND}{}", CommandId::from(TOGGLE_PALETTE));
    let sections = found.sections().filter_map(|(section, items)| {
        let rows: Vec<Row> = items
            .iter()
            // It would close the window it is run from.
            .filter(|item| item.id != toggle)
            .map(|item| self::row(section, item))
            .collect();
        (!rows.is_empty()).then(|| Section {
            title: section.title().to_owned().into(),
            rows,
        })
    });
    Results {
        sections: sections.collect(),
        loading: found.pending,
    }
}

fn row(section: &Group, item: &Item) -> Row {
    let fallback = match section {
        Group::Applications => "app-window",
        Group::Settings => "sliders-horizontal",
        Group::Commands => "command",
        Group::Url | Group::Web => "globe",
        Group::QuickLinks => "link",
        _ => "search",
    };
    let mut actions: Vec<Action> = std::iter::once(&item.primary)
        .chain(&item.secondary)
        .enumerate()
        .map(|(index, entry)| Action {
            shortcut: entry.shortcut,
            ..Action::new(index.to_string(), entry.title.clone())
        })
        .collect();
    if let Some(second) = actions.get_mut(1)
        && second.shortcut.is_none()
    {
        *second = second.clone().with_shortcut("Mod+Enter");
    }
    if item.id.starts_with(COMMAND) || item.id.starts_with(SETTING) {
        actions.push(Action::new(DETAILS, "Show Details").with_shortcut("Mod+D"));
    }
    let kind = if item.id == CALCULATION {
        RowKind::Calculation {
            input: item.subtitle.clone().into(),
            input_label: "Calculation".into(),
            output: item.title.clone().into(),
            output_label: "Result".into(),
        }
    } else {
        RowKind::Item
    };
    Row {
        id: item.id.clone().into(),
        icon: icons::row_icon(item.icon.as_ref(), fallback),
        title: item.title.clone().into(),
        matches: item.title_matches.clone(),
        subtitle: item.subtitle.clone().into(),
        accessory: accessory(&item.accessories),
        actions,
        kind,
    }
}

/// A row has room for one: the keys, or else the words.
fn accessory(extras: &[Extra]) -> Accessory {
    let shortcut = extras.iter().find_map(|extra| match extra {
        Extra::Shortcut(shortcut) => Some(*shortcut),
        _ => None,
    });
    if let Some(shortcut) = shortcut {
        return Accessory::Shortcut(shortcut);
    }
    let words: Vec<&str> = extras
        .iter()
        .filter_map(|extra| match extra {
            Extra::Text(text) | Extra::Tag(text) => Some(text.as_str()),
            Extra::Shortcut(_) => None,
        })
        .collect();
    if words.is_empty() {
        return Accessory::None;
    }
    Accessory::Text(SharedString::from(words.join(" \u{b7} ")))
}
