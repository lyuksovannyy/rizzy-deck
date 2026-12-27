//! The search engine behind the palette.

use super::model::*;
use super::view::Back;
use super::{about, fix_layout, icons};
use crate::builtin_keys;
use crate::commands::TOGGLE_PALETTE;
use crate::pages::settings::{EntryForm, EntryFormEvent};
use crate::services::{
    Chosen, Delivery, FIX_TEXT, Finder, Prompt, ROW_PREFIX, Request, Services, TextToFix,
    deliver_fixed, shortcut_setting, spawn,
};
use deck_core::command::CommandId;
use deck_core::flume;
use deck_math::Evaluation;
use deck_palette::item as engine;
use deck_palette::item::Section as Group;
use deck_palette::{Accessory as Extra, Item, Performed, Results as Found, View};
use gpui_kit::{App, AppContext as _, ClipboardItem, Entity, Global, SharedString, Window};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const COMMAND: &str = "command:";
const SETTING: &str = "setting:";
/// The row that opens an address that was typed.
const ADDRESS: &str = "web:address";
/// The row with the result of a calculation.
const CALCULATION: &str = "calculator:result";
/// The action that the palette adds to commands and settings.
const DETAILS: &str = "details";
/// The action that the palette adds to what was used recently.
const FORGET: &str = "forget";
/// The action that keeps an address as a quick link.
const LINK: &str = "link";
/// The action that gives a row a short name.
const ALIAS: &str = "alias";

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
    /// The calculation on the screen.
    calculation: Option<Shown>,
}

/// A result of the calculator, as the user sees it.
struct Shown {
    text: String,
    /// `None` once the user has taken it: calculated again with itself as the last answer, it may
    /// come to something else.
    result: Option<Evaluation>,
}

/// The palette's model over [`deck_palette`].
pub struct EngineModel(Arc<Shared>);

/// What the model shares with the thread that waits for late results, which does not keep it alive.
struct Shared {
    finder: Finder,
    current: Mutex<Current>,
}

impl EngineModel {
    /// The model over the engine of `services`. There can be one at a time, because the answers of
    /// the engine that take a while go to one receiver.
    pub fn new(services: &Services) -> Self {
        let updates = services.finder.engine().updates();
        let shared = Arc::new(Shared {
            finder: services.finder.clone(),
            current: Mutex::default(),
        });
        let weak = Arc::downgrade(&shared);
        let follow = move || {
            while let Ok(found) = updates.recv() {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                let mut current = lock(&shared.current);
                // Answers to an older text, or to nobody.
                if found.generation != current.generation {
                    continue;
                }
                let results = current.take_in(&found, &shared.finder);
                if let Some(updates) = &current.updates {
                    updates.send(results);
                }
            }
        };
        if let Err(error) = spawn("palette updates", follow) {
            log::error!("the palette cannot show late results: {error}");
        }
        Self(shared)
    }
}

fn lock(current: &Mutex<Current>) -> MutexGuard<'_, Current> {
    current.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Current {
    fn take_in(&mut self, found: &Found, finder: &Finder) -> Results {
        if found.generation != self.generation {
            self.generation = found.generation;
            self.items.clear();
            self.calculation = None;
        }
        for item in &found.items {
            if item.id == CALCULATION {
                self.show_calculation(&item.title, finder);
            }
            self.items.insert(item.id.clone(), item.clone());
        }
        results(found)
    }

    /// Keeps the result that `text` shows, to remember exactly that when the user takes it.
    fn show_calculation(&mut self, text: &str, finder: &Finder) {
        if (self.calculation.as_ref()).is_some_and(|shown| shown.text == text) {
            return;
        }
        let result = finder
            .calculator()
            .preview(&calculation_of(finder, &self.query))
            .filter(|result| result.formatted == text);
        self.calculation = Some(Shown {
            text: text.to_owned(),
            result,
        });
    }
}

impl PaletteModel for EngineModel {
    fn search(&mut self, query: &str, updates: Updates, _: &mut App) -> Results {
        // Locked all the while, so that an answer cannot overtake the results it belongs to.
        let mut current = lock(&self.0.current);
        let same = current.generation != 0 && current.query == query;
        // The same text again only wants to see what an action changed, without losing what came
        // late.
        let again = same.then(|| self.0.finder.engine().refresh()).flatten();
        let found = again.unwrap_or_else(|| self.0.finder.engine().query(query));
        current.query = query.to_owned();
        current.updates = Some(updates);
        current.take_in(&found, &self.0.finder)
    }

    fn activate(&mut self, row: &str, action: &str, window: &mut Window, cx: &mut App) -> Outcome {
        let services = Services::global(cx).clone();
        if row.starts_with(ROW_PREFIX) {
            // A panel comes in place of the results, by a request.
            return match services.extensions.activate_row(row) {
                Ok(Chosen::Panel) => Outcome::Stay,
                Ok(Chosen::Done) => Outcome::Hide,
                Ok(Chosen::Command { command, row }) => {
                    let run = move |cx: &mut App| {
                        let services = Services::global(cx);
                        if let Err(error) = services.extensions.run(&row) {
                            services.notify.error("The command did not run", error);
                        }
                    };
                    Outcome::HideThen(After::new(run).needs_focus(types(&command)))
                }
                Err(error) => Outcome::Failed(error.into()),
            };
        }
        if action == FORGET {
            self.0.finder.engine().forget_use(row);
            return Outcome::Stay;
        }
        if action == DETAILS {
            return details(row, &services, cx);
        }
        let item = lock(&self.0.current).items.get(row).cloned();
        match (action, &item) {
            (LINK, Some(item)) => {
                if let engine::Action::OpenUrl { url, .. } = &item.primary.action {
                    let url = url.clone();
                    let form = cx.new(|cx| EntryForm::link_to(url, window, cx));
                    return push_form("Create Quick Link", form, window, cx);
                }
            }
            (ALIAS, Some(item)) => {
                let title = SharedString::from(item.title.clone());
                let form = cx.new(|cx| EntryForm::alias_of(&item.id, title, window, cx));
                return push_form("Set Alias", form, window, cx);
            }
            _ => {}
        }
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
            let mut current = lock(&self.0.current);
            let shown = current.calculation.as_mut();
            if let Some(result) = shown.and_then(|shown| shown.result.take()) {
                self.0.finder.calculator().commit(&result);
            }
        }
        if let engine::Action::Invoke(invocation) = action {
            // The command finds the desktop as it was: a macro types into the window that was in
            // front, and a recording does not show the palette.
            self.0.finder.engine().record_use(&item);
            if invocation.command.as_str() == FIX_TEXT {
                // It is a part of the palette, which is open already.
                return Outcome::Search(fix_layout::search(TextToFix::default()));
            }
            let needs_focus = types(&invocation.command);
            let run = move |cx: &mut App| {
                Services::global(cx).request(Request::Invoke(invocation));
            };
            return Outcome::HideThen(After::new(run).needs_focus(needs_focus));
        }
        // Starting a program may take up to a second.
        let (done, finished) = flume::bounded(1);
        let engine = self.0.finder.engine().clone();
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
        self.0.finder.engine().cancel();
        *lock(&self.0.current) = Current::default();
        Services::global(cx).extensions.palette_closed();
    }
}

/// Whether a command may press keys, which have to reach the window that was in front.
fn types(command: &CommandId) -> bool {
    command.is_under("macros")
}

/// The calculation in what was typed, without the prefix that asks for one.
fn calculation_of(finder: &Finder, query: &str) -> String {
    let config = finder.engine().config();
    let query = deck_palette::Query::parse(query, config);
    query.text().to_owned()
}

/// What follows for the palette from what the engine did.
pub(super) fn conclude(performed: Performed, window: &mut Window, cx: &mut App) -> Outcome {
    let services = Services::global(cx).clone();
    match performed {
        Performed::Done => Outcome::Hide,
        Performed::Changed => Outcome::Stay,
        Performed::CopyText(text) => {
            // The palette has the focus, so the clipboard takes it.
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            Outcome::Done("Copied to clipboard".into())
        }
        // Our own window goes right after it, and gives the keyboard back.
        Performed::PasteText(fixed) => {
            deliver_fixed(fixed.text, fixed.layout, Delivery::Paste, cx);
            Outcome::Hide
        }
        Performed::CopyAndSwitch(fixed) => {
            deliver_fixed(fixed.text, fixed.layout, Delivery::Copy, cx);
            Outcome::Hide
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

/// Shows a form in the palette, which goes back to the results when it is done.
fn push_form(
    title: &'static str,
    form: Entity<EntryForm>,
    window: &mut Window,
    cx: &mut App,
) -> Outcome {
    let done = window.subscribe(&form, cx, |_, _: &EntryFormEvent, window, cx| {
        window.dispatch_action(Box::new(Back), cx);
    });
    done.detach();
    Outcome::Push(SubView {
        title: title.into(),
        focus: form.read(cx).first_focus(cx),
        view: form.into(),
    })
}

fn details(row: &str, services: &Services, cx: &mut App) -> Outcome {
    if let Some(id) = row.strip_prefix(COMMAND) {
        return match services.commands.get(id) {
            Some(command) => Outcome::Push(about::command(&command, cx)),
            None => Outcome::Failed("This command is gone.".into()),
        };
    }
    let id = row.strip_prefix(SETTING).unwrap_or(row);
    let settings = services.settings.all_descriptors().into_iter();
    let mut settings = settings.chain([shortcut_setting()]);
    match settings.find(|setting| setting.id == id) {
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
            .map(|item| item_row(section, item))
            .collect();
        (!rows.is_empty()).then(|| Section {
            title: section.title().to_owned().into(),
            rows,
        })
    });
    Results {
        sections: sections.collect(),
        loading: found.pending,
        nothing: None,
    }
}

/// A row of the engine as the palette shows it. The ids of its actions are their places.
pub(super) fn item_row(section: &Group, item: &Item) -> Row {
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
        *second = second
            .clone()
            .with_shortcut(builtin_keys::SECOND_ACTION.keys);
    }
    if *section == Group::Recent {
        actions.push(Action::new(FORGET, "Remove from Recent"));
    }
    if item.id.starts_with(COMMAND) || item.id.starts_with(SETTING) {
        actions.push(
            Action::new(DETAILS, "Show Details").with_shortcut(builtin_keys::SHOW_DETAILS.keys),
        );
    }
    // The address that was typed, not a search, which would keep what was searched for.
    if item.id == ADDRESS {
        actions.push(Action::new(LINK, "Create Quick Link\u{2026}"));
    }
    // What the next query makes anew cannot have a name.
    if item.tracked && !item.id.starts_with(ROW_PREFIX) {
        actions.push(Action::new(ALIAS, "Set Alias\u{2026}"));
    }
    let kind = if item.id == CALCULATION {
        RowKind::Calculation {
            input: item.subtitle.clone().into(),
            input_label: "Calculation".into(),
            output: item.title.clone().into(),
            // Such as the day of the exchange rates.
            output_label: match accessory(&item.accessories) {
                Accessory::Text(note) => note,
                _ => "Result".into(),
            },
        }
    } else if !item.detail.is_empty() {
        RowKind::Detailed(item.detail.clone().into())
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
        completion: item.completion.clone().map(Into::into),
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
