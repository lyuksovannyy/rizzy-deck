//! The list with its preview, its actions and its small editors; see [`HistoryView`].

use super::list::{Line, List};
use super::look::{ago, bytes, content_line, icon_of, now, plural, title_of};
use super::menu::{Act, Item, Level, Situation};
use super::preview::{Preview, Shown};
use crate::services::{
    ClipboardSettings, Delivery, Form, Request, ServiceId, Services, deliver_entries,
    describe_pause, sentence,
};
use crate::shell::page_width;
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::{
    EmptyState, ICON_GAP, Keycaps, ListRow, Named as _, ROW_INSET, Removed, SectionHeader,
    Segmented, Unavailable, UndoBar, icon,
};
use crate::{bridge, keys, mod_key};
use deck_clipboard::{
    ClipboardError, Engine, Entry, EntryId, Event, HISTORY, Kind, Snapshot, Status, Tab, TabId,
    highlight,
};
use deck_core::shortcut::Shortcut;
use gpui_kit::base::{
    ElementExt as _, TestSupportExt as _, VirtualListScrollHandle, v_virtual_list,
};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

actions!(
    clipboard_history,
    [
        /// Moves the selection down.
        SelectNext,
        /// Moves the selection up.
        SelectPrevious,
        /// Selects the entry below, too.
        ExtendNext,
        /// Selects the entry above, too.
        ExtendPrevious,
        /// Moves the selection a page down.
        PageDown,
        /// Moves the selection a page up.
        PageUp,
        /// Selects the first entry.
        SelectFirst,
        /// Selects the last entry.
        SelectLast,
        /// Carries out the first action, or the selected one.
        Confirm,
        /// Shows the next tab.
        NextTab,
        /// Shows the previous tab.
        PreviousTab,
        /// Opens or closes the list of actions.
        ToggleActions,
        /// Closes the innermost thing that is open.
        Back,
        /// Keeps what was typed into an editor.
        Save,
        /// Puts the cursor in the search field.
        FocusSearch,
        /// Shows the next kind of entry.
        NextKind,
    ]
);

/// Around the search field and the list.
const LIST_CONTEXT: &str = "ClipboardList";
/// There as well, in the popup only.
const POPUP_CONTEXT: &str = "ClipboardPopup";
/// Around the actions.
const MENU_CONTEXT: &str = "ClipboardMenu";
/// Around the editor.
const EDITOR_CONTEXT: &str = "ClipboardEditor";
/// Around everything.
const CONTEXT: &str = "ClipboardHistory";

const SEARCH_HEIGHT: f32 = 52.0;
const FOOTER_HEIGHT: f32 = 40.0;
const LIST_WIDTH: f32 = 380.0;
const ROW_HEIGHT: f32 = 50.0;
const ACTION_HEIGHT: f32 = 32.0;
const ACTIONS_WIDTH: f32 = 320.0;
/// The space around the list and between its sections.
const LIST_PADDING: f32 = 8.0;
/// Below this width, in design pixels, there is no preview beside the list.
const WIDE: f32 = 660.0;
/// Below this width the kinds go below the search field.
const KINDS_BESIDE: f32 = 700.0;
/// How many entries the page keys pass.
const PAGE: isize = 8;
/// How long an entry waits for the modifiers of the keys that picked it. See [`Picked`].
const LET_GO: Duration = Duration::from_secs(1);
/// How many entries have a key of their own in the popup.
const QUICK: usize = 9;

pub(super) fn bind_keys(cx: &mut App) {
    let within = |context: &str| [format!("{context} > Input"), context.to_owned()];
    let mut bindings = Vec::new();
    for context in [within(LIST_CONTEXT), within(MENU_CONTEXT)]
        .iter()
        .flatten()
    {
        let context = Some(context.as_str());
        bindings.extend([
            KeyBinding::new("down", SelectNext, context),
            KeyBinding::new("ctrl-n", SelectNext, context),
            KeyBinding::new("up", SelectPrevious, context),
            KeyBinding::new("shift-down", ExtendNext, context),
            KeyBinding::new("shift-up", ExtendPrevious, context),
            KeyBinding::new("pagedown", PageDown, context),
            KeyBinding::new("pageup", PageUp, context),
            KeyBinding::new("enter", Confirm, context),
            KeyBinding::new(mod_key!("k"), ToggleActions, context),
            KeyBinding::new("escape", Back, context),
        ]);
    }
    for context in &within(POPUP_CONTEXT) {
        let context = Some(context.as_str());
        bindings.extend([
            KeyBinding::new("tab", NextTab, context),
            KeyBinding::new("shift-tab", PreviousTab, context),
            KeyBinding::new(mod_key!("f"), NextKind, context),
        ]);
    }
    for context in &within(EDITOR_CONTEXT) {
        let context = Some(context.as_str());
        bindings.extend([
            KeyBinding::new(mod_key!("enter"), Save, context),
            KeyBinding::new("escape", Back, context),
        ]);
    }
    bindings.extend([
        // The search field has uses of its own for these.
        KeyBinding::new("home", SelectFirst, Some(LIST_CONTEXT)),
        KeyBinding::new("end", SelectLast, Some(LIST_CONTEXT)),
        KeyBinding::new("escape", Back, Some(CONTEXT)),
        KeyBinding::new(mod_key!("f"), FocusSearch, Some(CONTEXT)),
    ]);
    cx.bind_keys(bindings);
}

/// Where the list is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// In a window of its own above the others, which closes when something was picked.
    Popup,
    /// In the main window. There is no application to paste into, so an entry is copied.
    Page,
}

/// What the window around the list needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryEvent {
    /// The user is done; close the popup.
    Dismiss,
}

/// What is typed in the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Subject {
    /// The text of an entry.
    Text(EntryId),
    /// The note of an entry.
    Note(EntryId),
    /// The name of a new tab, and the entries to put into it.
    NewTab { entries: Vec<EntryId>, copy: bool },
    /// Another name for a tab.
    TabName(TabId),
}

impl Subject {
    fn title(&self) -> &'static str {
        match self {
            Self::Text(_) => "Edit text",
            Self::Note(_) => "Note",
            Self::NewTab { .. } => "New tab",
            Self::TabName(_) => "Rename tab",
        }
    }

    fn is_long(&self) -> bool {
        matches!(self, Self::Text(_))
    }
}

struct Editor {
    subject: Subject,
    field: Entity<TextareaState>,
    error: Option<SharedString>,
    _events: Subscription,
}

/// The list of actions while it is open.
struct Menu {
    level: Level,
    selected: usize,
}

/// Entries on their way to the application the user was in. They wait until the modifiers are up, as
/// Shift from Shift+Enter would otherwise be part of the shortcut that pastes there.
struct Picked {
    entries: Vec<Arc<Entry>>,
    form: Form,
    delivery: Delivery,
    /// Gives up waiting.
    _patience: Option<Task<()>>,
}

/// A line in the footer about the last action.
enum Notice {
    Done(SharedString),
    Failed(SharedString),
}

/// The history with its search field, its preview and everything that can be done with it.
///
/// The popup makes one each time it opens, so the search always starts empty and what was typed is
/// gone with the window.
pub struct HistoryView {
    mode: Mode,
    pub(super) engine: Option<Arc<Engine>>,
    snapshot: Snapshot,
    status: Status,
    list: List,
    input: Entity<InputState>,
    /// Of everything.
    focus: FocusHandle,
    /// Of the list, which the page gives the keyboard to.
    list_focus: FocusHandle,
    /// The heights of the lines at the interface scale they were made for.
    sizes: Rc<Vec<Size<Pixels>>>,
    sized_for: Pixels,
    scroll: VirtualListScrollHandle,
    menu: Option<Menu>,
    menu_focus: FocusHandle,
    menu_scroll: ScrollHandle,
    /// Where the button that opens the actions was drawn last.
    actions_button: Rc<Cell<Bounds<Pixels>>>,
    editor: Option<Editor>,
    pub(super) preview: Option<Preview>,
    /// The pictures of the entries that were on the screen; `None` for one that cannot be read.
    pictures: HashMap<EntryId, Option<Arc<Image>>>,
    /// The ones that are being read.
    reading: Vec<EntryId>,
    removed: Option<Removed<deck_clipboard::Removed>>,
    notice: Option<Notice>,
    picked: Option<Picked>,
    /// Of the engine.
    changes: Option<Task<()>>,
    _keystrokes: Subscription,
}

impl EventEmitter<HistoryEvent> for HistoryView {}

impl HistoryView {
    /// The history as it is now.
    pub fn new(mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search the clipboard history\u{2026}")
        });
        cx.subscribe_in(&input, window, |this, input, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                let query = input.read(cx).value();
                this.search(&query, cx);
            }
        })
        .detach();
        let services = Services::global(cx).clone();
        bridge::deliver(services.changes(), cx, |this, changed, cx| {
            if changed.contains(&ServiceId::Clipboard) {
                this.connect(cx);
            }
        })
        .detach();
        bridge::deliver(services.diagnostics.subscribe(), cx, |_, _, cx| cx.notify()).detach();
        cx.on_release(|this, cx| {
            // The decoded pictures would stay for as long as the application runs.
            for picture in this.pictures.drain().filter_map(|(_, picture)| picture) {
                picture.remove_asset(cx);
            }
        })
        .detach();

        let handle = window.window_handle();
        let view = cx.weak_entity();
        let keystrokes = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == handle {
                // Fails only while the window is being closed.
                let _ = view.update(cx, |this, cx| {
                    this.on_keystroke(&event.keystroke, window, cx);
                });
            }
        });
        let mut this = Self {
            mode,
            engine: None,
            snapshot: Snapshot::default(),
            status: Status::default(),
            list: List::default(),
            input,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            sizes: Rc::default(),
            sized_for: px(0.0),
            scroll: VirtualListScrollHandle::new(),
            menu: None,
            menu_focus: cx.focus_handle(),
            menu_scroll: ScrollHandle::new(),
            actions_button: Rc::default(),
            editor: None,
            preview: None,
            pictures: HashMap::new(),
            reading: Vec::new(),
            removed: None,
            notice: None,
            picked: None,
            changes: None,
            _keystrokes: keystrokes,
        };
        this.connect(cx);
        this
    }

    /// Gives the keyboard to the search field of the popup, and to the list of the page.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.mode {
            // Without a history there is no field, and Escape has to work even so.
            _ if self.engine.is_none() => self.focus.focus(window, cx),
            Mode::Popup => self.input.update(cx, |input, cx| input.focus(window, cx)),
            Mode::Page => self.list_focus.focus(window, cx),
        }
    }

    /// What [`Self::focus`] gives the keyboard to in the page.
    pub fn list_focus(&self) -> &FocusHandle {
        &self.list_focus
    }

    /// What is shown and selected.
    pub fn list(&self) -> &List {
        &self.list
    }

    /// Types `query` into the search field.
    pub fn set_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(query.to_owned(), window, cx);
        });
        // The field reports only what the user types.
        self.search(query, cx);
    }

    /// Follows the engine of the service, which may have just started.
    fn connect(&mut self, cx: &mut Context<Self>) {
        self.engine = Services::global(cx).clipboard.engine().ok();
        self.changes = self.engine.as_ref().map(|engine| {
            bridge::deliver(engine.subscribe(), cx, |this, events: Vec<Event>, cx| {
                if events.contains(&Event::Changed) {
                    this.refresh(cx);
                } else {
                    this.status = this
                        .engine
                        .as_ref()
                        .map(|it| it.status())
                        .unwrap_or_default();
                    cx.notify();
                }
            })
        });
        self.refresh(cx);
    }

    fn tab(&self) -> Option<&Tab> {
        self.snapshot.tab(self.list.tab())
    }

    /// Takes over the history.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = &self.engine else {
            cx.notify();
            return;
        };
        self.snapshot = engine.snapshot();
        self.status = engine.status();
        let tab = self.snapshot.tab(self.list.tab());
        if let Some(tab) = tab.or(self.snapshot.tabs.first()) {
            self.list.show(tab);
        }
        self.shown(cx);
    }

    fn search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.notice = None;
        if let Some(tab) = self.snapshot.tab(self.list.tab()) {
            self.list.search(query, tab);
        }
        self.shown(cx);
        self.reveal();
    }

    /// Shows entries of one kind, or of all.
    pub fn filter(&mut self, kind: Option<Kind>, cx: &mut Context<Self>) {
        if let Some(tab) = self.snapshot.tab(self.list.tab()) {
            self.list.filter(kind, tab);
        }
        self.shown(cx);
        self.reveal();
    }

    /// Shows another tab.
    pub fn show_tab(&mut self, tab: TabId, cx: &mut Context<Self>) {
        if let Some(tab) = self.snapshot.tab(tab) {
            self.list.show(tab);
        }
        self.notice = None;
        self.shown(cx);
        self.reveal();
    }

    /// The list has other lines, or another current entry.
    fn shown(&mut self, cx: &mut Context<Self>) {
        self.sized_for = px(0.0);
        self.look_at_current(cx);
        cx.notify();
    }

    /// Brings the current entry into view.
    fn reveal(&self) {
        let row = self.list.current();
        // The title of the first section comes along.
        let line = if row == 0 { 0 } else { self.list.line_of(row) };
        self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
    }

    /// Reads what the preview shows of the current entry, unless it does already.
    fn look_at_current(&mut self, cx: &mut Context<Self>) {
        let (Some(entry), Some(engine)) = (self.list.entry(), &self.engine) else {
            self.preview = None;
            return;
        };
        if (self.preview.as_ref()).is_some_and(|shown| Arc::ptr_eq(&shown.entry, entry)) {
            return;
        }
        let entry = entry.clone();
        let is_image = entry.kind == Kind::Image;
        self.preview = Some(Preview {
            entry: entry.clone(),
            text: entry.is_whole().then(|| Ok(Shown::new(&entry.text))),
            scroll: ScrollHandle::new(),
        });
        if is_image || entry.is_whole() {
            return;
        }
        let (engine, id) = (engine.clone(), entry.id);
        let read = cx.background_spawn(async move {
            let text = engine.text_of(&entry);
            text.map(|text| Shown::new(&text))
                .map_err(|error| words(&error))
        });
        cx.spawn(async move |this, cx| {
            let text = read.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                if let Some(preview) = &mut this.preview
                    && preview.entry.id == id
                {
                    preview.text = Some(text);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The picture of an entry: `None` while it is being read, and `Some(None)` if that failed.
    pub(super) fn picture(&self, id: EntryId) -> Option<Option<Arc<Image>>> {
        self.pictures.get(&id).cloned()
    }

    fn read_picture(&mut self, entry: &Arc<Entry>, cx: &mut Context<Self>) {
        let id = entry.id;
        if self.pictures.contains_key(&id) || self.reading.contains(&id) {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        self.reading.push(id);
        let entry = entry.clone();
        let read = cx.background_spawn(async move {
            match engine.thumbnail(&entry) {
                Ok(png) => png.map(|png| Image::from_bytes(ImageFormat::Png, png.to_vec())),
                Err(error) => {
                    log::warn!("a picture of the clipboard history was not read: {error}");
                    None
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let picture = read.await.map(Arc::new);
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.reading.retain(|reading| *reading != id);
                this.pictures.insert(id, picture);
                cx.notify();
            });
        })
        .detach();
    }

    /// What Enter does with an entry.
    fn delivery(&self, cx: &App) -> Delivery {
        match self.mode {
            Mode::Popup => {
                (Services::global(cx).settings)
                    .get::<ClipboardSettings>()
                    .delivery
            }
            Mode::Page => Delivery::Copy,
        }
    }

    fn with_situation<R>(&self, cx: &App, then: impl FnOnce(&Situation) -> R) -> R {
        let targets = self.list.targets();
        let tabs: Vec<_> = (self.snapshot.tabs.iter())
            .map(|tab| (tab.id, SharedString::from(tab.name.clone())))
            .collect();
        then(&Situation {
            mode: self.mode,
            targets: &targets,
            are_pinned: self.list.targets_are_pinned(),
            delivery: self.delivery(cx),
            tab: self.list.tab(),
            tabs: &tabs,
            is_paused: self.status.paused.is_some(),
            is_empty: self.tab().is_none_or(Tab::is_empty),
        })
    }

    fn items(&self, level: Level, cx: &App) -> Vec<Item> {
        self.with_situation(cx, |situation| situation.items(level))
    }

    // What the user does

    fn move_by(&mut self, by: isize, extend: bool, cx: &mut Context<Self>) {
        if let Some(Menu { level, selected }) = self.menu {
            let count = self.items(level, cx).len();
            if count > 0 {
                let selected = match by {
                    1 => (selected + 1) % count,
                    -1 => (selected + count - 1) % count,
                    _ => selected.saturating_add_signed(by).min(count - 1),
                };
                self.menu = Some(Menu { level, selected });
                self.menu_scroll.scroll_to_item(selected);
            }
        } else {
            self.notice = None;
            self.list.move_by(by, extend);
            self.look_at_current(cx);
            self.reveal();
        }
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (level, selected) = match &self.menu {
            Some(menu) => (menu.level, menu.selected),
            None if self.list.rows().is_empty() => return,
            None => (Level::Main, 0),
        };
        let item = self.items(level, cx).into_iter().nth(selected);
        // Without a form in which the entries are one thing, the first action is not a delivery.
        let is_meant = |item: &Item| self.menu.is_some() || matches!(item.act, Act::Deliver(..));
        if let Some(item) = item.filter(is_meant) {
            self.perform(item.act, window, cx);
        }
    }

    /// Carries out an action whose keys were pressed. Comes before the key bindings, because the
    /// search field has some of its own.
    fn on_keystroke(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() || self.editor.is_some() || !self.focus.contains_focused(window, cx)
        {
            return;
        }
        let Some(shortcut) = keys::shortcut_of(keystroke) else {
            return;
        };
        let is = |keys: &str| keys::parse(keys) == Some(shortcut);
        if self.input.focus_handle(cx).is_focused(window) {
            let field = self.input.read(cx);
            let has_selection = !field.selected_value().is_empty();
            let is_typed = !field.value().is_empty();
            let at_end = field.cursor() == field.value().len();
            let is_for_field = (is("Delete") && (has_selection || !at_end))
                || (is("Mod+C") && has_selection)
                || ((is("Mod+A") || is("Mod+Z")) && is_typed);
            if is_for_field {
                return;
            }
        } else if !self.list_focus.is_focused(window) && !self.focus.is_focused(window) {
            // A button or a choice has the keyboard.
            return;
        }
        if is("Mod+A") {
            self.list.mark_all();
        } else if is("Mod+Z") {
            if self.removed.is_none() {
                return;
            }
            self.undo(cx);
        } else if is("Mod+C") {
            if self.list.targets().is_empty() {
                return;
            }
            self.perform(Act::Deliver(Form::Everything, Delivery::Copy), window, cx);
        } else if let Some(row) = self.quick(shortcut) {
            self.list.select(row);
            let act = Act::Deliver(Form::Everything, self.delivery(cx));
            self.perform(act, window, cx);
        } else {
            let act = self.with_situation(cx, |situation| situation.with_keys(shortcut));
            match act {
                // Enter is a key binding, which knows what is focused.
                None => return,
                Some(_) if is("Enter") => return,
                Some(act) => self.perform(act, window, cx),
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The entry that one of the keys Ctrl+1 to Ctrl+9 picks.
    fn quick(&self, shortcut: Shortcut) -> Option<usize> {
        if self.mode != Mode::Popup {
            return None;
        }
        let row = (0..QUICK).find(|row| quick_keys(*row) == Some(shortcut))?;
        (row < self.list.rows().len()).then_some(row)
    }

    /// Carries out an action for what is selected.
    pub fn perform(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let targets = self.list.targets();
        let ids: Vec<_> = targets.iter().map(|entry| entry.id).collect();
        if let Act::Go(level) = act {
            self.open_menu(level, window, cx);
            return;
        }
        if self.menu.is_some() {
            self.close_menu(window, cx);
        }
        self.notice = None;
        let done = |text: &str| Some(Notice::Done(text.to_owned().into()));
        match act {
            Act::Deliver(form, delivery) => {
                let waits = self.mode == Mode::Popup
                    && delivery != Delivery::Copy
                    && window.modifiers().modified();
                let patience = waits.then(|| {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(LET_GO).await;
                        // Fails when the window was closed meanwhile.
                        let _ = this.update(cx, |this, cx| this.hand_over(cx));
                    })
                });
                self.picked = Some(Picked {
                    entries: targets,
                    form,
                    delivery,
                    _patience: patience,
                });
                if !waits {
                    self.hand_over(cx);
                }
            }
            Act::Pin(pinned) => engine.set_pinned(&ids, pinned),
            Act::MovePin(by) => {
                for id in ids {
                    engine.move_pin(id, by);
                }
            }
            Act::OpenLink => {
                let link = targets.first().map(|entry| entry.text.trim().to_owned());
                let link = link.unwrap_or_default();
                let link = match link.starts_with("www.") {
                    true => format!("https://{link}"),
                    false => link,
                };
                match Services::global(cx).finder.opener().open_url(&link) {
                    Ok(()) if self.mode == Mode::Popup => cx.emit(HistoryEvent::Dismiss),
                    Ok(()) => {}
                    Err(error) => self.fail(&error),
                }
            }
            Act::EditText(id) => {
                let entry = targets.iter().find(|entry| entry.id == id);
                match entry.map(|entry| engine.text_of(entry)) {
                    Some(Ok(text)) => self.edit(Subject::Text(id), text, window, cx),
                    Some(Err(error)) => self.fail(&error),
                    None => {}
                }
            }
            Act::EditNote(id) => {
                let entry = targets.iter().find(|entry| entry.id == id);
                let note = entry.map(|entry| entry.note.clone()).unwrap_or_default();
                self.edit(Subject::Note(id), note, window, cx);
            }
            Act::Merge => match engine.merge(&ids, "\n") {
                Ok(_) => {
                    self.list.unmark();
                    self.notice = done("Merged into a new entry");
                }
                Err(error) => self.fail(&error),
            },
            Act::PutIn { tab, copy } => match engine.put_in(&ids, tab, copy) {
                Ok(()) => {
                    let name = self.snapshot.tab(tab).map(|tab| tab.name.as_str());
                    let what = if copy { "Copied to" } else { "Moved to" };
                    let text = format!("{what} \u{201c}{}\u{201d}", name.unwrap_or_default());
                    self.notice = done(&text);
                }
                Err(error) => self.fail(&error),
            },
            Act::PutInNew { copy } => {
                let subject = Subject::NewTab { entries: ids, copy };
                self.edit(subject, String::new(), window, cx);
            }
            Act::Remove => {
                let removed = engine.remove(&ids);
                self.list.unmark();
                self.removed = (!removed.is_empty()).then(|| {
                    Removed::new(removed, cx, |this: &mut Self, cx| {
                        this.removed = None;
                        cx.notify();
                    })
                });
            }
            Act::Pause(time) => match engine.pause(time) {
                Ok(()) => {}
                Err(error) => self.fail(&error),
            },
            Act::Resume => match engine.resume() {
                Ok(()) => {}
                Err(error) => self.fail(&error),
            },
            Act::Clear { pinned } => {
                self.removed = None;
                engine.clear(Some(self.list.tab()), pinned);
                self.notice = done("Cleared");
            }
            Act::OpenPage => {
                Services::global(cx).request(Request::OpenPage("clipboard".into()));
                cx.emit(HistoryEvent::Dismiss);
            }
            Act::Go(_) => {}
        }
        cx.notify();
    }

    /// Delivers what was picked, and is done with it.
    fn hand_over(&mut self, cx: &mut Context<Self>) {
        let Some(picked) = self.picked.take() else {
            return;
        };
        // Behind the closing of the window, which is deferred, too.
        cx.defer(move |cx| {
            deliver_entries(&picked.entries, picked.form, picked.delivery, cx);
        });
        match self.mode {
            Mode::Popup => cx.emit(HistoryEvent::Dismiss),
            Mode::Page => self.notice = Some(Notice::Done("Copied".into())),
        }
        cx.notify();
    }

    fn fail(&mut self, error: &dyn std::fmt::Display) {
        self.notice = Some(Notice::Failed(sentence(&error.to_string()).into()));
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let (Some(removed), Some(engine)) = (self.removed.take(), &self.engine) {
            engine.restore(removed.what);
        }
        cx.notify();
    }

    fn open_menu(&mut self, level: Level, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Some(Menu { level, selected: 0 });
        self.menu_scroll.scroll_to_item(0);
        self.menu_focus.focus(window, cx);
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn toggle_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close_menu(window, cx);
        } else if self.engine.is_some() {
            self.open_menu(Level::Main, window, cx);
        }
    }

    /// Closes the innermost thing: a list of actions, the editor, the marks, the search, and in the
    /// end the popup.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.menu {
            Some(menu) if menu.level != Level::Main => self.open_menu(Level::Main, window, cx),
            Some(_) => self.close_menu(window, cx),
            None if self.editor.is_some() => self.close_editor(window, cx),
            None if self.mode == Mode::Popup => cx.emit(HistoryEvent::Dismiss),
            None => {
                if !self.list.unmark() && !self.input.read(cx).value().is_empty() {
                    self.set_query("", window, cx);
                }
                self.focus(window, cx);
                cx.notify();
            }
        }
    }

    fn step_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let tabs = &self.snapshot.tabs;
        let Some(place) = tabs.iter().position(|tab| tab.id == self.list.tab()) else {
            return;
        };
        let count = tabs.len().cast_signed();
        let next = (place.cast_signed() + by).rem_euclid(count);
        self.show_tab(tabs[next.cast_unsigned()].id, cx);
    }

    fn next_kind(&mut self, cx: &mut Context<Self>) {
        let place = self
            .list
            .kind()
            .and_then(|kind| kind_index(kind).checked_add(1));
        self.filter(Kind::ALL.get(place.unwrap_or(0)).copied(), cx);
    }

    // The editor

    /// Asks for the name of a new tab.
    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let subject = Subject::NewTab {
            entries: Vec::new(),
            copy: false,
        };
        self.edit(subject, String::new(), window, cx);
    }

    /// Asks for another name of the tab that is shown.
    pub fn rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab() {
            let (id, name) = (tab.id, tab.name.clone());
            self.edit(Subject::TabName(id), name, window, cx);
        }
    }

    fn edit(
        &mut self,
        subject: Subject,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_long = subject.is_long();
        let placeholder = match subject {
            Subject::Text(_) => "",
            Subject::Note(_) => "What this is about",
            Subject::NewTab { .. } | Subject::TabName(_) => "Name",
        };
        let field = cx.new(|cx| {
            let field = TextareaState::new(window, cx).placeholder(placeholder);
            let mut field = match is_long {
                true => field,
                false => field.auto_grow(1, 4).submit_on_enter(true),
            };
            field.set_value(text, window, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. })
                && (this.editor.as_ref()).is_some_and(|editor| !editor.subject.is_long())
            {
                this.save(window, cx);
            }
        });
        let input = field.clone();
        self.editor = Some(Editor {
            subject,
            field,
            error: None,
            _events: events,
        });
        // The field can take the keyboard once it was drawn.
        window.defer(cx, move |window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(engine)) = (&self.editor, self.engine.clone()) else {
            return;
        };
        let text = editor.field.read(cx).value();
        let mut show = None;
        let saved = match &editor.subject {
            Subject::Text(id) => engine.edit(*id, &text),
            Subject::Note(id) => engine.set_note(*id, &text),
            Subject::TabName(id) => engine.rename_tab(*id, &text),
            Subject::NewTab { entries, copy } => engine.add_tab(&text).and_then(|tab| {
                if entries.is_empty() {
                    show = Some(tab);
                    return Ok(());
                }
                engine.put_in(entries, tab, *copy)
            }),
        };
        match saved {
            Ok(()) => {
                self.close_editor(window, cx);
                self.refresh(cx);
                if let Some(tab) = show {
                    self.show_tab(tab, cx);
                }
            }
            Err(error) => {
                if let Some(editor) = &mut self.editor {
                    editor.error = Some(words(&error));
                }
            }
        }
        cx.notify();
    }

    fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn click_row(
        &mut self,
        row: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        let modifiers = event.modifiers();
        if modifiers.shift {
            self.list.extend_to(row);
        } else if modifiers.secondary(cx) {
            self.list.toggle(row);
        } else {
            self.list.select(row);
        }
        self.look_at_current(cx);
        self.focus(window, cx);
        if event.click_count() == 2 {
            let act = Act::Deliver(Form::Everything, self.delivery(cx));
            self.perform(act, window, cx);
        }
        cx.notify();
    }

    // How it looks

    /// The width there is, in design pixels.
    fn width(&self, window: &Window) -> f32 {
        match self.mode {
            Mode::Popup => theme::design_width(window),
            Mode::Page => page_width(window),
        }
    }

    fn measure_lines(&mut self, window: &Window) {
        let rem = window.rem_size();
        if self.sized_for == rem {
            return;
        }
        self.sized_for = rem;
        let heights = self.list.lines().iter().enumerate().map(|(index, line)| {
            let height = line_height(index, *line);
            size(px(0.0), u(height).to_pixels(rem))
        });
        self.sizes = Rc::new(heights.collect());
    }

    fn render_line(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(line) = self.list.lines().get(index).copied() else {
            return div().into_any_element();
        };
        let frame = div()
            .h(u(line_height(index, line)))
            .w_full()
            .px(u(LIST_PADDING));
        match line {
            Line::Header(title) => frame
                .flex()
                .flex_col()
                .justify_end()
                .child(SectionHeader::new(title))
                .into_any_element(),
            Line::Row(row) => {
                let entry = self.list.rows()[row].clone();
                if entry.kind == Kind::Image {
                    self.read_picture(&entry, cx);
                }
                frame
                    .child(self.render_row(row, &entry, cx))
                    .into_any_element()
            }
        }
    }

    fn render_row(&self, row: usize, entry: &Entry, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let is_marked = self.list.is_marked(row);
        let is_current = self.list.current() == row;
        let is_selected = is_marked || (is_current && self.list.targets().len() == 1);
        let (rest, hovered, pressed) = if is_selected {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        let quiet = if is_selected {
            tokens.text_secondary
        } else {
            tokens.text_tertiary
        };
        // Which of the marked ones the keys go on from.
        let ring = tokens
            .accent
            .opacity(if is_current && is_marked { 1.0 } else { 0.0 });

        let title = title_of(entry);
        let ranges = highlight(self.list.query(), &title);
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let title_text = StyledText::new(title.clone())
            .with_highlights(ranges.into_iter().map(|range| (range, bold)));
        let mut about = Vec::new();
        if !entry.note.is_empty() {
            about.push(content_line(entry));
        }
        about.extend(entry.app.clone());
        about.push(ago(entry.copied, now()));
        let about = about.join(" \u{b7} ");

        let lead = div()
            .size(u(30.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(radius::SMALL))
            .bg(tokens.raised);
        let lead = match (entry.color, self.pictures.get(&entry.id)) {
            (Some(color), _) => lead
                .bg(theme::color(color))
                .border_1()
                .border_color(tokens.outline),
            (None, Some(Some(picture))) => lead.child(
                img(ImageSource::Image(picture.clone()))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            ),
            _ => lead.child(icon(icon_of(entry.kind), 16.0, tokens.text_secondary)),
        };
        let label = format!("{}, {title}, {about}", entry.kind.name());
        let quick = (self.mode == Mode::Popup && row < QUICK).then(|| quick_keys(row));
        div()
            .id(("entry", row))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .aria_selected(is_selected)
            .aria_position_in_set(row + 1)
            .aria_size_of_set(self.list.rows().len())
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .gap(u(ICON_GAP - 2.0))
            .px(u(LIST_PADDING))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(ring)
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .child(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().line_height(u(19.0)).child(title_text))
                    .child(
                        div()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(quiet)
                            .child(about),
                    ),
            )
            .when_some(quick.flatten(), |this, keys| {
                this.child(div().flex_none().child(Keycaps::new(keys)))
            })
            .on_click(cx.listener(move |this, event, window, cx| {
                this.click_row(row, event, window, cx);
            }))
    }

    fn render_search(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let mut names = vec![SharedString::from("All")];
        names.extend(Kind::ALL.map(|kind| SharedString::from(plural(kind))));
        let chosen = self.list.kind().map_or(0, |kind| kind_index(kind) + 1);
        let view = cx.weak_entity();
        let kinds = Segmented::new("clipboard-kinds", "Kind", names, Some(chosen)).on_change(
            move |index, window, cx| {
                // Fails only while the window is being closed.
                let _ = view.update(cx, |this, cx| {
                    let kind = index.checked_sub(1).map(|index| Kind::ALL[index]);
                    this.filter(kind, cx);
                    this.focus(window, cx);
                });
            },
        );
        let beside = width >= KINDS_BESIDE;
        let field = div()
            .h(u(SEARCH_HEIGHT))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .child(icon("search", 16.0, tokens.text_tertiary).flex_none())
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.input)
                        .id("clipboard-search")
                        .aria_label("Search the clipboard history")
                        .appearance(false)
                        .px_0()
                        .text_size(u(match self.mode {
                            Mode::Popup => text::TITLE,
                            Mode::Page => text::BODY,
                        })),
                ),
            );
        div()
            .flex_none()
            .flex()
            .gap(u(12.0))
            .pl(u(LIST_PADDING + ROW_INSET))
            .pr(u(LIST_PADDING + ROW_INSET))
            .map(|this| match beside {
                true => this.items_center().child(field).child(kinds),
                false => this.flex_col().gap_0().child(field).child(
                    div()
                        .id("clipboard-kinds-scroll")
                        .flex()
                        .w_full()
                        .overflow_x_scroll()
                        .pb(u(8.0))
                        .child(kinds),
                ),
            })
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tabs = &self.snapshot.tabs;
        if tabs.len() < 2 && self.mode == Mode::Popup {
            return None;
        }
        let names = tabs.iter().map(|tab| tab.name.clone().into()).collect();
        let chosen = tabs.iter().position(|tab| tab.id == self.list.tab());
        let view = cx.weak_entity();
        let choice = Segmented::new("clipboard-tabs", "Tab", names, chosen).on_change(
            move |index, window, cx| {
                // Fails only while the window is being closed.
                let _ = view.update(cx, |this, cx| {
                    if let Some(id) = this.snapshot.tabs.get(index).map(|tab| tab.id) {
                        this.show_tab(id, cx);
                    }
                    this.focus(window, cx);
                });
            },
        );
        let tokens = cx.tokens();
        let button = |id: &'static str, name: &str, label: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon(name, 16.0, tokens.text_secondary))
                .accessibility_label(label)
                .tooltip(label)
        };
        let is_own = self.list.tab() != HISTORY;
        let row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .px(u(LIST_PADDING + ROW_INSET))
            .pb(u(8.0))
            .child(
                div()
                    .id("clipboard-tabs-scroll")
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(choice),
            )
            .when(self.mode == Mode::Page, |this| {
                this.child(
                    button("new-tab", "plus", "New tab")
                        .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx))),
                )
                .when(is_own, |this| {
                    this.child(
                        button("rename-tab", "pencil", "Rename this tab").on_click(
                            cx.listener(|this, _, window, cx| this.rename_tab(window, cx)),
                        ),
                    )
                    .child(
                        button("delete-tab", "trash-2", "Delete this tab").on_click(
                            cx.listener(|this, _, window, cx| this.ask_to_delete_tab(window, cx)),
                        ),
                    )
                })
            });
        Some(row.into_any_element())
    }

    fn ask_to_delete_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab() else { return };
        let (id, name, count) = (tab.id, tab.name.clone(), tab.len());
        let text = match count {
            0 => "It is empty.".to_owned(),
            1 => "Its entry goes with it.".to_owned(),
            count => format!("Its {count} entries go with it."),
        };
        let view = cx.weak_entity();
        crate::ui::confirm(
            format!("Delete the tab \u{201c}{name}\u{201d}?"),
            text,
            "Delete tab",
            window,
            cx,
            move |_, cx| {
                // Fails when the window was closed meanwhile.
                let _ = view.update(cx, |this, cx| {
                    let removed = this.engine.as_ref().map(|engine| engine.remove_tab(id));
                    if let Some(Err(error)) = removed {
                        this.fail(&error);
                    }
                    this.show_tab(HISTORY, cx);
                });
            },
        );
    }

    /// Why nothing is recorded, below the search field.
    fn render_problem(&self, cx: &App) -> Option<AnyElement> {
        let problem = Services::global(cx).clipboard.problem()?;
        let tokens = cx.tokens();
        let problem = SharedString::from(sentence(&problem));
        Some(
            div()
                .id("clipboard-problem")
                .role(Role::Alert)
                .aria_label(problem.clone())
                .test_support()
                .flex_none()
                .flex()
                .items_start()
                .gap(u(ICON_GAP))
                .px(u(LIST_PADDING + ROW_INSET))
                .py(u(8.0))
                .border_b_1()
                .border_color(tokens.separator)
                .line_height(u(20.0))
                .child(
                    icon("triangle-alert", 16.0, tokens.danger)
                        .flex_none()
                        .mt(u(2.0)),
                )
                .child(div().flex_1().min_w_0().child(problem))
                .into_any_element(),
        )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let is_empty = self.tab().is_none_or(Tab::is_empty);
        let query = self.input.read(cx).value();
        let query = query.trim();
        if !is_empty {
            let text = match (query, self.list.kind()) {
                ("", Some(kind)) => format!("There are no {} here.", plural(kind).to_lowercase()),
                (query, _) => format!("Nothing matches \u{201c}{query}\u{201d}."),
            };
            return EmptyState::new("search-x", "No results", text).into_any_element();
        }
        if self.list.tab() != HISTORY {
            let text = "Move or copy entries here from another tab, with the list of actions.";
            return EmptyState::new("folder", "This tab is empty", text).into_any_element();
        }
        if self.status.paused.is_some() {
            let text = "Nothing that you copy is kept.";
            return EmptyState::new("pause", "Recording is paused", text)
                .action(resume_button(cx))
                .into_any_element();
        }
        let text = "What you copy from now on appears here. Passwords that a password manager marks \
                    as secret do not.";
        EmptyState::new("clipboard-list", "Nothing copied yet", text).into_any_element()
    }

    fn render_list(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.list.rows().is_empty() {
            return self.render_empty(cx);
        }
        self.measure_lines(window);
        div()
            .id("clipboard-entries")
            .test_support()
            .role(Role::ListBox)
            .aria_label("Entries")
            .size_full()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "clipboard-list",
                    self.sizes.clone(),
                    |this, range, _, cx| {
                        range
                            .map(|index| this.render_line(index, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .py(u(LIST_PADDING))
                .track_scroll(&self.scroll),
            )
            .vertical_scrollbar(self.scroll.base_handle())
            .into_any_element()
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let title = editor.subject.title();
        let is_long = editor.subject.is_long();
        let field = Textarea::new(&editor.field).aria_label(title);
        div()
            .id("clipboard-editing")
            .key_context(EDITOR_CONTEXT)
            .size_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .p(u(16.0))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(match is_long {
                true => div().flex_1().min_h_0().child(field.h_full()),
                false => div().flex_none().child(field),
            })
            .when_some(editor.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("clipboard-editor-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .test_support()
                        .flex_none()
                        .text_color(tokens.danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_end()
                    .gap(u(8.0))
                    .child(
                        Button::new("cancel-edit")
                            .outline()
                            .small()
                            .named("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_editor(window, cx);
                            })),
                    )
                    .child(
                        Button::new("save-edit")
                            .primary()
                            .small()
                            .named("Save")
                            .tooltip_with_action("Save", &Save, Some(EDITOR_CONTEXT))
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// What is going on, at the left of the footer.
    fn render_message(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let line = div().flex_1().min_w_0().truncate();
        let count = self.list.rows().len();
        let marked = self.list.targets().len();
        match (&self.notice, self.status.paused) {
            (Some(Notice::Failed(text)), _) => line
                .id("clipboard-message")
                .role(Role::Alert)
                .aria_label(text.clone())
                .test_support()
                .text_color(tokens.danger)
                .child(text.clone())
                .into_any_element(),
            (Some(Notice::Done(text)), _) => line
                .id("clipboard-message")
                .role(Role::Status)
                .aria_label(text.clone())
                .test_support()
                .text_color(tokens.text_secondary)
                .child(text.clone())
                .into_any_element(),
            _ if marked > 1 => line
                .text_color(tokens.text_secondary)
                .child(format!("{marked} selected"))
                .into_any_element(),
            (None, Some(pause)) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(u(8.0))
                .text_color(tokens.warning)
                .child(icon("pause", 14.0, tokens.warning).flex_none())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(describe_pause(pause, now())),
                )
                .into_any_element(),
            (None, None) => {
                let entries = match count {
                    1 => "1 entry".to_owned(),
                    count => format!("{count} entries"),
                };
                let size = bytes(self.status.size);
                line.text_color(tokens.text_tertiary)
                    .child(format!("{entries} \u{b7} {size}"))
                    .into_any_element()
            }
        }
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let message = self.render_message(cx);
        let items = self.items(Level::Main, cx);
        let tokens = cx.tokens();
        let (hovered, pressed) = (tokens.hovered, tokens.pressed);
        let key_button = |id: &'static str, label: SharedString, keycap: &str, color| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .test_support()
                .h(u(28.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(u(8.0))
                .px(u(8.0))
                .rounded(px(radius::CONTROL))
                .hover(|style| style.bg(hovered))
                .active(|style| style.bg(pressed))
                .text_color(color)
                .child(label)
                .child(Keycaps::parse(keycap))
        };
        let primary = items
            .first()
            .filter(|item| matches!(item.act, Act::Deliver(..)))
            .cloned();
        // What is done with many entries at once has buttons in the page.
        let bulk: Vec<_> = match self.mode == Mode::Page && self.list.targets().len() > 1 {
            true => (items.iter())
                .filter(|item| matches!(item.act, Act::Pin(_) | Act::Merge | Act::Remove))
                .cloned()
                .collect(),
            false => Vec::new(),
        };
        let footer = div()
            .h(u(FOOTER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .pl(u(LIST_PADDING + ROW_INSET))
            .pr(u(8.0))
            .child(message);
        // The keys belong to the editor, which has buttons of its own.
        if self.editor.is_some() {
            return footer;
        }
        footer
            .children(bulk.into_iter().enumerate().map(|(index, item)| {
                let act = item.act.clone();
                Button::new(("bulk", index))
                    .ghost()
                    .small()
                    .named(item.title)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.perform(act.clone(), window, cx);
                    }))
            }))
            .when_some(primary, |this, item| {
                this.child(
                    key_button("clipboard-primary", item.title, "Enter", tokens.text).on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.perform(item.act.clone(), window, cx);
                        }),
                    ),
                )
                .child(div().w(px(1.0)).h(u(16.0)).bg(tokens.separator))
            })
            .child(
                key_button(
                    "clipboard-actions",
                    "Actions".into(),
                    "Mod+K",
                    tokens.text_secondary,
                )
                .on_prepaint({
                    let button = self.actions_button.clone();
                    move |bounds, _, _| button.set(bounds)
                })
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.toggle_menu(window, cx);
                })),
            )
    }

    fn render_menu(&self, menu: &Menu, cx: &mut Context<Self>) -> AnyElement {
        let (title, items) = self.with_situation(cx, |situation| {
            (situation.title(menu.level), situation.items(menu.level))
        });
        let tokens = cx.tokens();
        let count = items.len();
        div()
            .id("clipboard-menu")
            .role(Role::ListBox)
            .aria_label("Actions")
            .key_context(MENU_CONTEXT)
            .test_support()
            .track_focus(&self.menu_focus)
            .occlude()
            .absolute()
            .right(u(8.0))
            .bottom(u(FOOTER_HEIGHT + 8.0))
            .w(u(ACTIONS_WIDTH))
            .flex()
            .flex_col()
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .shadow_lg()
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                // The click on the button closes the actions; closing them now would make it open
                // them again.
                if !this.actions_button.get().contains(&event.position) {
                    this.close_menu(window, cx);
                }
            }))
            .child(div().px(u(LIST_PADDING)).child(SectionHeader::new(title)))
            .child(
                div()
                    .id("clipboard-menu-list")
                    .track_scroll(&self.menu_scroll)
                    .overflow_y_scroll()
                    .max_h(u(ACTION_HEIGHT * 9.5))
                    .px(u(LIST_PADDING))
                    .pt(u(4.0))
                    .pb(u(LIST_PADDING))
                    .children(items.into_iter().enumerate().map(|(index, item)| {
                        let act = item.act;
                        ListRow::new(("clipboard-action", index), item.title)
                            .height(ACTION_HEIGHT)
                            .selected(index == menu.selected)
                            .destructive(item.is_destructive)
                            .position(index, count)
                            .when_some(item.shortcut, |row, keys| row.trailing(Keycaps::new(keys)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.perform(act.clone(), window, cx);
                            }))
                    })),
            )
            .into_any_element()
    }
}

/// Goes on with recording.
pub(crate) fn resume_button(cx: &App) -> Button {
    let services = Services::global(cx).clone();
    Button::new("resume-recording")
        .outline()
        .named("Resume")
        .on_click(move |_, _, _| {
            let engine = services.clipboard.engine();
            let resumed = engine.map(|engine| engine.resume());
            if let Ok(Err(error)) = resumed {
                services.notify.error("Recording stays paused", error);
            }
        })
}

/// An error as a sentence.
fn words(error: &ClipboardError) -> SharedString {
    sentence(&error.to_string()).into()
}

fn kind_index(kind: Kind) -> usize {
    Kind::ALL.iter().position(|it| *it == kind).unwrap_or(0)
}

/// Ctrl+1 for the first row, and so on.
fn quick_keys(row: usize) -> Option<Shortcut> {
    keys::parse(&format!("Mod+{}", row + 1))
}

/// The height of a line, in design pixels.
fn line_height(index: usize, line: Line) -> f32 {
    match line {
        // Room between the sections; the first has the padding of the list.
        Line::Header(_) if index == 0 => SectionHeader::HEIGHT,
        Line::Header(_) => SectionHeader::HEIGHT + LIST_PADDING,
        Line::Row(_) => ROW_HEIGHT,
    }
}

impl Focusable for HistoryView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            Mode::Popup => self.input.focus_handle(cx),
            Mode::Page => self.list_focus.clone(),
        }
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.engine.is_none() {
            let error = Services::global(cx).clipboard.engine().err();
            let problem = error.map(|error| error.to_string()).unwrap_or_default();
            return div()
                .id("clipboard-history")
                .key_context(CONTEXT)
                .track_focus(&self.focus)
                .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
                .size_full()
                .child(Unavailable::new(
                    "The clipboard history does not run",
                    sentence(&problem),
                ))
                .into_any_element();
        }
        let width = self.width(window);
        let is_wide = width >= WIDE;
        let list = self.render_list(window, cx);
        let separator = cx.tokens().separator;
        let side = match &self.editor {
            Some(editor) => Some(self.render_editor(editor, cx)),
            None if is_wide => self.render_preview(cx),
            None => None,
        };
        let mut context = LIST_CONTEXT.to_owned();
        if self.mode == Mode::Popup {
            context = format!("{LIST_CONTEXT} {POPUP_CONTEXT}");
        }
        let has_rows = !self.list.rows().is_empty();
        let only_side = self.editor.is_some() && !is_wide;
        let list = div()
            .id("clipboard-list-area")
            .key_context(context.as_str())
            .track_focus(&self.list_focus)
            .size_full()
            .child(list);
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .when(!only_side, |this| {
                let is_split = side.is_some() && (has_rows || self.editor.is_some());
                this.child(match is_split {
                    true => div().w(u(LIST_WIDTH)).flex_none().h_full().child(list),
                    false => div().flex_1().min_w_0().h_full().child(list),
                })
                .when(is_split, |this| {
                    this.child(div().w(px(1.0)).h_full().flex_none().bg(separator))
                })
            })
            .children(side.map(|side| div().flex_1().min_w_0().h_full().child(side)));
        let menu = self.menu.as_ref().map(|menu| self.render_menu(menu, cx));
        let undo = self.removed.as_ref().map(|removed| {
            let count = removed.what.len();
            let title = match count {
                1 => "Removed the entry".to_owned(),
                count => format!("Removed {count} entries"),
            };
            UndoBar::titled(title, cx.listener(|this, _, _, cx| this.undo(cx))).on_close(
                cx.listener(|this, _, _, cx| {
                    this.removed = None;
                    cx.notify();
                }),
            )
        });
        let search = div()
            .key_context(context.as_str())
            .flex_none()
            .child(self.render_search(width, cx));
        div()
            .id("clipboard-history")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_by(1, false, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_by(-1, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| this.move_by(1, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| this.move_by(-1, true, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.move_by(PAGE, false, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.move_by(-PAGE, false, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.move_by(isize::MIN, false, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.move_by(isize::MAX, false, cx);
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, _, cx| this.step_tab(-1, cx)))
            .on_action(cx.listener(|this, _: &NextKind, _, cx| this.next_kind(cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.input.update(cx, |input, cx| input.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleActions, window, cx| {
                this.toggle_menu(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                if !event.modified() {
                    this.hand_over(cx);
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(search)
            .children(self.render_tabs(cx))
            .child(div().h(px(1.0)).flex_none().bg(separator))
            .children(self.render_problem(cx))
            .child(body.relative().children(undo))
            .child(div().h(px(1.0)).flex_none().bg(separator))
            .child(self.render_footer(cx))
            .children(menu)
            .into_any_element()
    }
}
