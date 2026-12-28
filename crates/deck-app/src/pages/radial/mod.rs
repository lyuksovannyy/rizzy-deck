//! Radial menus: the editor, and the overlay that shows an open one.
//!
//! The ring in the middle of the page is the editor: a click selects a slot, an item can be
//! dragged to another slot or onto another page, and the panel to the right of it edits what is
//! selected. The column to the left has the list of menus, or the settings of the one that was
//! picked there. Every change is saved at once, and an open menu is not affected by it.
//!
//! The module has the state of the page and its edits. `view` draws it, [`ring`] the ring, and
//! [`overlay`] is the window that opens over other applications.

pub mod choices;
pub mod overlay;
pub mod ring;
mod view;

use super::Page;
use crate::bridge;
use crate::services::radial::OWNER;
use crate::services::{BindingId, ServiceError, ServiceId, Services};
use crate::ui::{Removed, SearchField, ShortcutField, ShortcutFieldEvent};
use choices::Action;
use deck_core::color::Rgb;
use deck_core::command::Invocation;
use deck_core::serde_json::{self, Value};
use deck_core::settings::{Section, SettingDescriptor};
use deck_radial::cursor::Shape;
use deck_radial::{
    Appearance, Cursor, EditError, Icon, ItemId, LibraryChange, MAX_SLOTS, MenuId, PageId, Point,
    RadialItem, RadialLibrary, RadialMenu, RadialPage as MenuPage, Slots,
};
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long typing must pause before a text is saved. Enter and leaving the field do it at once.
const TYPING_PAUSE: Duration = Duration::from_millis(400);
/// How many icons are in a row of the list.
const COLUMNS: usize = 6;
/// How many rows of a list the page keys pass.
const ROWS: usize = 8;

/// The section "radial_editor" of the settings: how the page was left. It has no descriptors, as it is changed on
/// the page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorSettings {
    /// How wide the user made the panel for a slot, in design pixels. A window without that much room shows it
    /// narrower.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_width: Option<f32>,
}

impl Section for EditorSettings {
    const NAME: &'static str = "radial_editor";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

/// What the panel for the selected slot shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// Nothing is selected, and there is no panel.
    Closed,
    /// The selected slot: its item, or that it has none.
    Item,
    /// What happens when nothing is picked, while the middle of the ring is selected.
    Center,
    /// The list of actions, for the selected slot or the middle.
    Actions,
    /// The list of icons, for the selected item.
    Icons,
}

/// What has a color of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Colored {
    /// The highlight of the selected menu.
    Menu,
    /// The selected item.
    Item,
}

/// Where the page is, for the next window after this one is closed.
#[derive(Default, PartialEq)]
struct LastPlace {
    menu: Option<MenuId>,
    is_open: bool,
}

impl Global for LastPlace {}

/// What is where on the page. The ring and what is beside it move when this changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Arrangement {
    is_open: bool,
    panel: Panel,
    is_sheet: bool,
}

/// A text field of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    MenuName,
    PageName,
    Label,
    Arguments,
}

const FIELDS: [Field; 4] = [
    Field::MenuName,
    Field::PageName,
    Field::Label,
    Field::Arguments,
];

struct Fields {
    menu_name: Entity<InputState>,
    page_name: Entity<InputState>,
    label: Entity<InputState>,
    arguments: Entity<InputState>,
    /// Of the lists of actions and icons.
    search: Entity<InputState>,
    /// How large the menu is, compared with the default.
    size: Entity<SliderState>,
    /// For colors that are not among the swatches.
    menu_color: Entity<ColorPickerState>,
    item_color: Entity<ColorPickerState>,
}

/// An item that was removed a moment ago, and where it was.
struct RemovedItem {
    item: RadialItem,
    page: PageId,
    slot: usize,
}

/// The page's view.
pub struct RadialPage {
    library: Arc<RadialLibrary>,
    /// Why there are no menus to edit, if the service does not run.
    problem: Option<ServiceError>,
    /// Of the library.
    changes: Option<Task<()>>,
    menu: Option<MenuId>,
    /// The column shows the settings of the menu, and not the list.
    is_open: bool,
    page: Option<PageId>,
    slot: Option<usize>,
    /// The middle of the ring is selected, and no slot.
    is_center: bool,
    hovered: Option<usize>,
    /// Where the mouse is on the ring, from its middle.
    pointer: Option<Point>,
    /// The highlight, on its way to what is pointed at or selected.
    cursor: RefCell<Option<Cursor>>,
    /// The texts on the ring.
    face: RefCell<Option<Arc<ring::Face>>>,
    /// The slot that the mouse went down on, for a drag that starts there.
    pressed: Rc<Cell<Option<usize>>>,
    /// Where the ring is in the window.
    ring_bounds: Rc<Cell<Bounds<Pixels>>>,
    panel: Panel,
    /// How wide the user made it, and how wide it is drawn, in design pixels.
    panel_width: Option<f32>,
    panel_drawn: f32,
    /// Saves the width after a pause.
    widening: Option<Task<()>>,
    /// Without room next to the ring, the panel takes the whole page, which somebody has to ask
    /// for: the arrow keys only select.
    is_sheet: bool,
    /// The chip of the page is a field.
    is_renaming: bool,
    removed: Option<Removed<RemovedItem>>,
    fields: Fields,
    /// The shortcut of [`Self::menu`]. Made anew for each menu, as it belongs to one.
    shortcut: Option<(MenuId, Entity<ShortcutField>)>,
    /// Saves what was typed after a pause.
    typing: Option<(Field, Task<()>)>,
    /// What the slider was moved to, and the pause after which it counts.
    sizing: Option<(f64, Task<()>)>,
    /// Why the arguments that were typed are not saved.
    arguments_error: Option<SharedString>,
    /// The fields do not show what is selected yet.
    is_stale: bool,
    actions: Rc<Vec<Action>>,
    /// `None` is the choice to have none.
    icons: Rc<Vec<Option<Icon>>>,
    /// The entry of the list that Enter takes.
    choice: usize,
    list: UniformListScrollHandle,
    /// Of the ring, for the arrow keys.
    focus: FocusHandle,
    /// Of the swatches.
    edge_focus: FocusHandle,
    menu_color_focus: FocusHandle,
    item_color_focus: FocusHandle,
    /// Of the selected menu in the list. The arrow keys take it along.
    menu_focus: FocusHandle,
    /// Where the selected item is on the ring, for its menu.
    current_item: FocusHandle,
    /// Of the settings of the menu, as long as none of them has it.
    settings_focus: FocusHandle,
    /// The keyboard goes to the list of menus as soon as it is drawn.
    wants_list: bool,
    /// The selected menu is scrolled to as soon as the list is laid out below the ring.
    wants_row: Rc<Cell<bool>>,
    /// How the page was at the first click. The second of a double click is not for something that
    /// has come there since.
    clicked: Arrangement,
    menus_scroll: ScrollHandle,
    settings_scroll: ScrollHandle,
    stage_scroll: ScrollHandle,
    panel_scroll: ScrollHandle,
}

impl Page for RadialPage {
    // Not "radial": the command that opens the page would have the name of the one that opens a
    // menu.
    const ID: &'static str = "radial_menus";
    const TITLE: &'static str = "Radial";
    const ICON: &'static str = "aperture";

    fn install(cx: &mut App) {
        overlay::install(cx);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        bridge::deliver(services.changes(), cx, |this, changed, cx| {
            if changed.contains(&ServiceId::Radial) {
                this.connect(cx);
            }
        })
        .detach();
        // Whether an action exists, and what is wrong with the mouse.
        bridge::deliver(services.commands.subscribe(), cx, |_, _, cx| cx.notify()).detach();
        bridge::deliver(services.diagnostics.subscribe(), cx, |_, _, cx| cx.notify()).detach();

        let field = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let fields = Fields {
            menu_name: field("Name", window, cx),
            page_name: field("Name of the page", window, cx),
            label: field("Label", window, cx),
            arguments: field("None", window, cx),
            search: SearchField::state("actions", window, cx),
            size: cx.new(|_| {
                SliderState::new()
                    .min(0.6)
                    .max(2.0)
                    .step(0.05)
                    .default_value(1.0)
            }),
            menu_color: cx.new(|cx| ColorPickerState::new(window, cx)),
            item_color: cx.new(|cx| ColorPickerState::new(window, cx)),
        };
        for field in FIELDS {
            let input = fields.input(field).clone();
            cx.subscribe_in(&input, window, move |this, _, event, _, cx| match event {
                InputEvent::Change => this.typed(field, cx),
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.flush(cx);
                    this.is_renaming &= field != Field::PageName;
                    // Shows what was saved if the text was not taken.
                    this.is_stale = this.arguments_error.is_none();
                    cx.notify();
                }
                InputEvent::Focus => {}
            })
            .detach();
        }
        cx.subscribe_in(
            &fields.search,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { .. } => this.choose(this.choice, window, cx),
                _ => {}
            },
        )
        .detach();
        cx.subscribe(&fields.size, |this, _, event, cx| {
            match event {
                SliderEvent::Change(value) => this.size_menu(f64::from(value.start()), cx),
                SliderEvent::Release(_) => this.flush(cx),
            }
            cx.notify();
        })
        .detach();
        for of in [Colored::Menu, Colored::Item] {
            cx.subscribe(fields.color(of), move |this, _, event, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    let picked = Some(crate::theme::to_rgb(*color));
                    // The picker also reports the color it was given.
                    if this.color(of) != picked {
                        this.set_color(of, picked, cx);
                    }
                }
            })
            .detach();
        }
        cx.on_release(|this, cx| this.flush_quietly(cx)).detach();
        cx.observe_self(|this, cx| {
            let now = LastPlace {
                menu: this.menu.clone(),
                is_open: this.is_open,
            };
            if cx.try_global::<LastPlace>() != Some(&now) {
                cx.set_global(now);
            }
        })
        .detach();
        let last = cx.default_global::<LastPlace>();
        let (menu, is_open) = (last.menu.clone(), last.is_open);

        let mut this = Self {
            library: Arc::default(),
            problem: None,
            changes: None,
            menu,
            is_open,
            page: None,
            slot: None,
            is_center: false,
            hovered: None,
            pointer: None,
            cursor: RefCell::default(),
            face: RefCell::default(),
            pressed: Rc::default(),
            ring_bounds: Rc::default(),
            panel: Panel::Closed,
            panel_width: services.settings.get::<EditorSettings>().panel_width,
            panel_drawn: view::PANEL,
            widening: None,
            is_sheet: false,
            is_renaming: false,
            removed: None,
            fields,
            shortcut: None,
            typing: None,
            sizing: None,
            arguments_error: None,
            is_stale: true,
            actions: Rc::default(),
            icons: Rc::default(),
            choice: 0,
            list: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            edge_focus: cx.focus_handle(),
            menu_color_focus: cx.focus_handle(),
            item_color_focus: cx.focus_handle(),
            menu_focus: cx.focus_handle(),
            current_item: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            wants_list: false,
            wants_row: Rc::default(),
            clicked: Arrangement {
                is_open: false,
                panel: Panel::Closed,
                is_sheet: false,
            },
            menus_scroll: ScrollHandle::new(),
            settings_scroll: ScrollHandle::new(),
            stage_scroll: ScrollHandle::new(),
            panel_scroll: ScrollHandle::new(),
        };
        this.connect(cx);
        this
    }
}

impl Fields {
    fn input(&self, field: Field) -> &Entity<InputState> {
        match field {
            Field::MenuName => &self.menu_name,
            Field::PageName => &self.page_name,
            Field::Label => &self.label,
            Field::Arguments => &self.arguments,
        }
    }

    fn color(&self, of: Colored) -> &Entity<ColorPickerState> {
        match of {
            Colored::Menu => &self.menu_color,
            Colored::Item => &self.item_color,
        }
    }
}

/// How much larger than the default a menu is.
fn size_of(appearance: &Appearance) -> f64 {
    appearance.item_size / Appearance::default().item_size
}

/// What a page of a menu is called.
fn page_name(menu: &RadialMenu, index: usize) -> SharedString {
    match menu.pages.get(index) {
        Some(page) if !page.name.is_empty() => page.name.clone().into(),
        _ => format!("Page {}", index + 1).into(),
    }
}

/// The form of the arguments of a command, which it writes in its subtitle: `Takes {"id": "..."}`.
fn arguments_form(subtitle: &str) -> Option<&str> {
    let (start, end) = (subtitle.find('{')?, subtitle.rfind('}')?);
    subtitle.get(start..=end)
}

/// The entry of a list that a key leads to from `choice`. `None` leaves the key to the search
/// field. `is_free` says that the field has no use for the keys that move its caret.
fn next_choice(
    key: &str,
    choice: usize,
    count: usize,
    columns: usize,
    is_free: bool,
) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let down = |rows: usize| match choice + rows * columns {
        next if next <= last => next,
        // The last row can be a short one.
        _ if choice / columns < last / columns => last,
        _ => choice,
    };
    let up = |rows: usize| choice - rows.min(choice / columns) * columns;
    Some(match key {
        "down" => down(1),
        "up" => up(1),
        "pagedown" => down(ROWS),
        "pageup" => up(ROWS),
        "right" if is_free && columns > 1 => (choice + 1).min(last),
        // From the first one, the caret can be moved again.
        "left" if is_free && columns > 1 && choice > 0 => choice - 1,
        "home" if is_free => 0,
        "end" if is_free => last,
        _ => return None,
    })
}

/// The arguments of an action as a person writes them. Nothing for none.
fn arguments_text(action: &Invocation) -> String {
    if action.args.is_null() {
        String::new()
    } else {
        action.args.to_string()
    }
}

// What is selected

impl RadialPage {
    /// The selected menu.
    pub fn menu(&self) -> Option<&RadialMenu> {
        self.library.menu(self.menu.as_ref()?)
    }

    /// The page of the menu that is shown.
    pub fn page(&self) -> Option<&MenuPage> {
        self.menu()?.page(self.page.as_ref()?)
    }

    /// The selected slot.
    pub fn slot(&self) -> Option<usize> {
        self.slot
    }

    /// The item in the selected slot.
    pub fn item(&self) -> Option<&RadialItem> {
        self.page()?.slots.get(self.slot?)
    }

    /// The color that this has instead of the one of the app.
    fn color(&self, of: Colored) -> Option<Rgb> {
        match of {
            Colored::Menu => self.menu()?.appearance.color,
            Colored::Item => self.item()?.color,
        }
    }

    /// Whether the settings of the selected menu are open, in place of the list.
    pub fn is_menu_open(&self) -> bool {
        self.is_open
    }

    fn arrangement(&self) -> Arrangement {
        Arrangement {
            is_open: self.is_open,
            panel: self.panel,
            is_sheet: self.is_sheet,
        }
    }

    /// The moving highlight of the ring at this time, if there is one to see.
    pub fn highlight(&self, now: Instant) -> Option<Shape> {
        let cursor = self.cursor.borrow();
        cursor.as_ref()?.frame(now).shapes().next().copied()
    }

    /// What the panel shows.
    pub fn panel(&self) -> Panel {
        self.panel
    }

    /// The slider with the size of the menu.
    pub fn size_slider(&self) -> &Entity<SliderState> {
        &self.fields.size
    }

    /// Follows the library of the service, which may have just started.
    fn connect(&mut self, cx: &mut Context<Self>) {
        match Services::global(cx).radial.store() {
            Ok(store) => {
                self.problem = None;
                if self.changes.is_none() {
                    let changes = store.subscribe();
                    self.changes = Some(bridge::deliver(
                        changes,
                        cx,
                        |this, _: Vec<LibraryChange>, cx| this.refresh(cx),
                    ));
                }
            }
            Err(error) => self.problem = Some(error),
        }
        self.refresh(cx);
    }

    /// Takes over the library, and finds something else to select if the selected is gone.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.library = Services::global(cx).radial.library();
        if self.menu().is_none() {
            self.menu = self.library.menus.first().map(|menu| menu.id.clone());
            self.is_open = false;
            self.slot = None;
        }
        if self.page().is_none() {
            self.page = self.menu().map(|menu| {
                let start = menu.start_index();
                menu.pages[start].id.clone()
            });
            self.slot = None;
        }
        let slots = self.page().map_or(0, |page| page.slots.len());
        self.slot = self.slot.filter(|slot| *slot < slots);
        self.is_center &= self.slot.is_none();
        let has_place = match self.panel {
            Panel::Closed => true,
            Panel::Center => self.is_center,
            Panel::Actions => self.is_center || self.slot.is_some(),
            Panel::Item => self.slot.is_some(),
            Panel::Icons => self.item().is_some(),
        };
        if !has_place {
            self.panel = Panel::Closed;
            self.is_sheet = false;
        }
        self.is_stale = true;
        cx.notify();
    }

    /// Selects a menu, at the page it opens with. The list or the settings stay.
    pub fn select_menu(&mut self, id: &MenuId, cx: &mut Context<Self>) {
        self.flush(cx);
        self.menu = Some(id.clone());
        self.page = None;
        self.deselect(cx);
    }

    /// Shows the settings of a menu in place of the list.
    pub fn open_menu(&mut self, id: &MenuId, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.as_ref() != Some(id) {
            self.select_menu(id, cx);
        }
        self.is_open = true;
        self.settings_scroll.set_offset(gpui_kit::Point::default());
        self.settings_focus.focus(window, cx);
        self.reveal_settings(window, cx);
        cx.notify();
    }

    /// Opens a menu that was just made, at its name.
    fn open_new(&mut self, id: &MenuId, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu(id, window, cx);
        self.load(window, cx);
        self.fields.menu_name.update(cx, |name, cx| {
            name.focus(window, cx);
            name.select_all(window, cx);
        });
    }

    /// Goes back to the list, at the menu that was open.
    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        self.is_open = false;
        self.focus_list(window, cx);
    }

    fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.menu_index() {
            self.menus_scroll.scroll_to_item(index);
        }
        self.wants_row.set(view::is_stacked(window));
        self.menu_focus.focus(window, cx);
        cx.notify();
    }

    /// Where the selected menu is in the list.
    fn menu_index(&self) -> Option<usize> {
        let id = self.menu.as_ref()?;
        self.library.menus.iter().position(|menu| menu.id == *id)
    }

    /// Ends the typing into a field and keeps the text. `false` if there is none.
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let field = FIELDS.into_iter().find(|field| {
            let input = self.fields.input(*field);
            input.focus_handle(cx).is_focused(window)
        });
        let is_recording =
            (self.shortcut.as_ref()).is_some_and(|(_, shortcut)| shortcut.read(cx).is_recording());
        // Leaving a field tells the page about it later.
        self.flush(cx);
        match field {
            Some(Field::PageName | Field::Label | Field::Arguments) => self.focus.focus(window, cx),
            Some(Field::MenuName) => self.settings_focus.focus(window, cx),
            None if is_recording => self.settings_focus.focus(window, cx),
            None => return false,
        }
        true
    }

    /// Goes back from the settings of the menu, unless a field is being edited.
    fn leave_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_field(window, cx) {
            self.close_menu(window, cx);
        }
    }

    /// Goes one step back, from wherever the page is.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leave_field(window, cx) {
            return;
        }
        if self.panel != Panel::Closed {
            self.back(window, cx);
        } else if self.is_open {
            self.close_menu(window, cx);
        }
    }

    /// Shows a page of the menu. The same slot stays selected, as in an open menu, so that the
    /// pages do not move away from the pointer.
    pub fn select_page(&mut self, id: &PageId, cx: &mut Context<Self>) {
        self.flush(cx);
        if self.page.as_ref() != Some(id) {
            self.page = Some(id.clone());
            self.is_renaming = false;
        }
        if self.slot.is_some() {
            self.panel = Panel::Item;
        } else if self.is_center {
            self.panel = Panel::Center;
        }
        self.is_sheet = false;
        self.refresh(cx);
    }

    /// Selects neither a slot nor the middle, so that there is no panel.
    pub fn deselect(&mut self, cx: &mut Context<Self>) {
        self.flush(cx);
        self.slot = None;
        self.is_center = false;
        self.is_renaming = false;
        self.panel = Panel::Closed;
        self.is_sheet = false;
        self.refresh(cx);
    }

    /// Selects the middle of the ring.
    pub fn select_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deselect(cx);
        self.is_center = true;
        self.show(Panel::Center, window, cx);
    }

    /// Selects a slot. An empty one asks at once what it should do.
    pub fn select_slot(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        self.slot = Some(slot);
        self.is_center = false;
        self.is_stale = true;
        if self.item().is_some() {
            self.show(Panel::Item, window, cx);
        } else {
            self.show(Panel::Actions, window, cx);
        }
    }

    /// Changes the panel. The lists start with an empty search that has the keyboard.
    pub fn show(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        self.panel = panel;
        self.is_sheet = panel != Panel::Closed;
        self.panel_scroll.set_offset(gpui_kit::Point::default());
        if matches!(panel, Panel::Actions | Panel::Icons) {
            let placeholder = match panel {
                Panel::Icons => "Search icons\u{2026}",
                _ => "Search actions\u{2026}",
            };
            self.fields.search.update(cx, |search, cx| {
                search.set_placeholder(placeholder, window, cx);
                search.set_value("", window, cx);
                search.focus(window, cx);
            });
            self.search(cx);
        }
        cx.notify();
    }

    /// Leaves a list without choosing, or what is selected.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_list = matches!(self.panel, Panel::Actions | Panel::Icons);
        if is_list && self.is_center {
            self.panel = Panel::Center;
        } else if is_list && self.item().is_some() {
            self.panel = Panel::Item;
        } else {
            self.deselect(cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Turns the chip of the page into a field.
    fn rename_page(&mut self, id: &PageId, window: &mut Window, cx: &mut Context<Self>) {
        self.select_page(id, cx);
        self.is_renaming = true;
        self.load(window, cx);
        self.fields.page_name.update(cx, |name, cx| {
            name.focus(window, cx);
            name.select_all(window, cx);
        });
    }

    /// Leaves the name of the page as it was.
    fn keep_page_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typing = None;
        self.is_renaming = false;
        self.is_stale = true;
        self.focus.focus(window, cx);
        cx.notify();
    }
}

// Typing

impl RadialPage {
    /// What the library has for a field.
    fn stored(&self, field: Field) -> Option<String> {
        match field {
            Field::MenuName => Some(self.menu()?.name.clone()),
            Field::PageName => Some(self.page()?.name.clone()),
            Field::Label => Some(self.item()?.label.clone()),
            Field::Arguments => Some(arguments_text(&self.item()?.action)),
        }
    }

    fn typed(&mut self, field: Field, cx: &mut Context<Self>) {
        let text = self.fields.input(field).read(cx).value();
        // The page itself put it there, or it was taken back.
        if self.stored(field).is_none_or(|stored| stored == *text) {
            if self
                .typing
                .as_ref()
                .is_some_and(|(typing, _)| *typing == field)
            {
                self.typing = None;
            }
            if field == Field::Arguments {
                self.arguments_error = None;
            }
            cx.notify();
            return;
        }
        let pause = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_PAUSE).await;
            // Fails when the page is gone, which saves by itself.
            let _ = this.update(cx, |this, cx| {
                this.flush(cx);
                cx.notify();
            });
        });
        self.typing = Some((field, pause));
        cx.notify();
    }

    /// Saves what was typed. Before anything else gets selected.
    fn flush(&mut self, cx: &mut Context<Self>) {
        self.flush_quietly(cx);
        self.library = Services::global(cx).radial.library();
    }

    /// The user makes the panel as wide as this.
    fn widen(&mut self, width: f32, cx: &mut Context<Self>) {
        self.panel_width = Some(width);
        self.widening = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_PAUSE).await;
            // Fails when the page is gone, which has saved it then.
            let _ = this.update(cx, |this, cx| this.save_width(cx));
        }));
        cx.notify();
    }

    fn save_width(&mut self, cx: &App) {
        if self.widening.take().is_none() {
            return;
        }
        let width = self.panel_width;
        let settings = &Services::global(cx).settings;
        if let Err(error) = settings.update::<EditorSettings>(|editor| editor.panel_width = width) {
            log::error!("the width of the panel is not kept: {error}");
        }
    }

    fn flush_quietly(&mut self, cx: &mut App) {
        self.save_width(cx);
        if let Some(((size, _), id)) = self.sizing.take().zip(self.menu.clone()) {
            let sized = Appearance::default().scaled(size);
            let result = change(cx, |library| {
                let menu = library.menu_mut(&id)?;
                menu.appearance.radius = sized.radius;
                menu.appearance.item_size = sized.item_size;
                Ok(())
            });
            if let Err(error) = result {
                tell(&error, cx);
            }
        }
        let Some((field, _)) = self.typing.take() else {
            return;
        };
        let text = self.fields.input(field).read(cx).value().to_string();
        let (menu, page) = (self.menu.clone(), self.page.clone());
        let item = self.item().map(|item| item.id.clone());
        let result = match field {
            // A menu without a name could not be told from the others.
            Field::MenuName if text.trim().is_empty() => Ok(()),
            Field::MenuName => change(cx, |library| {
                let menu = library.menu_mut(&menu.ok_or_else(nothing)?)?;
                menu.name = text;
                Ok(())
            }),
            Field::PageName => change(cx, |library| {
                library.page_mut(&page.ok_or_else(nothing)?)?.name = text;
                Ok(())
            }),
            Field::Label => change(cx, |library| {
                library.item_mut(&item.ok_or_else(nothing)?)?.label = text;
                Ok(())
            }),
            Field::Arguments => match parse_arguments(&text) {
                Ok(args) => {
                    self.arguments_error = None;
                    change(cx, |library| {
                        library.item_mut(&item.ok_or_else(nothing)?)?.action.args = args;
                        Ok(())
                    })
                }
                Err(error) => {
                    self.arguments_error = Some(error.into());
                    Ok(())
                }
            },
        };
        if let Err(error) = result {
            tell(&error, cx);
        }
    }

    /// Lets the fields show what is selected, except for the one that is being typed into.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_stale = false;
        for field in FIELDS {
            if self
                .typing
                .as_ref()
                .is_some_and(|(typing, _)| *typing == field)
            {
                continue;
            }
            let stored = self.stored(field).unwrap_or_default();
            let input = self.fields.input(field);
            if *input.read(cx).value() != stored {
                input.update(cx, |input, cx| input.set_value(stored, window, cx));
            }
            if field == Field::Arguments {
                self.arguments_error = None;
            }
        }
        let form = self.item().and_then(|item| {
            let command = Services::global(cx)
                .commands
                .get(item.action.command.as_str())?;
            arguments_form(&command.subtitle).map(str::to_owned)
        });
        (self.fields.arguments).update(cx, |input, cx| {
            input.set_placeholder(form.unwrap_or_else(|| "None".into()), window, cx);
        });
        for of in [Colored::Menu, Colored::Item] {
            let picker = self.fields.color(of);
            if let Some(color) = self.color(of).map(crate::theme::color)
                && picker.read(cx).value() != Some(color)
            {
                picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
            }
        }
        let Some(menu) = self.menu() else {
            return;
        };
        let (id, shortcut) = (menu.id.clone(), menu.shortcut);
        let size = size_of(&menu.appearance) as f32;
        let is_off = (self.fields.size.read(cx).value().start() - size).abs() > 0.01;
        if is_off && self.sizing.is_none() {
            (self.fields.size).update(cx, |slider, cx| slider.set_value(size, window, cx));
        }
        match &self.shortcut {
            Some((of, field)) if *of == id => {
                let field = field.clone();
                if field.read(cx).value() != shortcut && !field.read(cx).is_recording() {
                    field.update(cx, |field, cx| field.set_value(shortcut, cx));
                }
            }
            _ => {
                let own = binding_of(&id);
                let field = cx.new(|cx| {
                    ShortcutField::new("Shortcut", shortcut, window, cx).belonging_to(own)
                });
                let of = id.clone();
                cx.subscribe(&field, move |this, field, event, cx| {
                    let ShortcutFieldEvent::Changed(shortcut) = event else {
                        return;
                    };
                    let shortcuts = &Services::global(cx).shortcuts;
                    let more = shortcuts.starts_with_more_modifiers(*shortcut);
                    let set = change(cx, |library| {
                        library.set_shortcut(&of, *shortcut)?;
                        library.menu_mut(&of)?.more_modifiers = more;
                        Ok(())
                    });
                    if let Err(error) = set {
                        let stored = this.library.menu(&of).and_then(|menu| menu.shortcut);
                        field.update(cx, |field, cx| {
                            field.set_value(stored, cx);
                            field.set_error(Some(error.into()), cx);
                        });
                    }
                })
                .detach();
                self.shortcut = Some((id, field));
            }
        }
        cx.notify();
    }
}

/// What the shortcuts service calls the shortcut of a menu.
fn binding_of(menu: &MenuId) -> BindingId {
    BindingId::Owned {
        owner: OWNER.into(),
        id: menu.to_string(),
    }
}

/// JSON, or nothing at all.
fn parse_arguments(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|_| "This is not JSON yet, so it is not saved.".to_owned())
}

/// The selected thing is gone. The page is about to notice.
fn nothing() -> EditError {
    EditError::NoMenu(MenuId::new(""))
}

/// Changes and saves the library.
fn change<T>(
    cx: &App,
    change: impl FnOnce(&mut RadialLibrary) -> Result<T, EditError>,
) -> Result<T, String> {
    let store = Services::global(cx).radial.store();
    let store = store.map_err(|error| error.to_string())?;
    store.edit(change).map_err(|error| error.to_string())
}

fn tell(error: &str, cx: &App) {
    (Services::global(cx).notify).error("The radial menu was not changed", error);
}

// Changes

impl RadialPage {
    fn edit<T>(
        &mut self,
        edit: impl FnOnce(&mut RadialLibrary) -> Result<T, EditError>,
        cx: &mut Context<Self>,
    ) -> Option<T> {
        self.flush(cx);
        let result = change(cx, edit);
        let result = result.inspect_err(|error| tell(error, cx)).ok();
        self.refresh(cx);
        result
    }

    /// Changes something about the selected menu.
    fn edit_menu(&mut self, edit: impl FnOnce(&mut RadialMenu), cx: &mut Context<Self>) {
        if let Some(id) = self.menu.clone() {
            self.edit(|library| library.menu_mut(&id).map(edit), cx);
        }
    }

    /// Changes something about the selected item.
    fn edit_item(&mut self, edit: impl FnOnce(&mut RadialItem), cx: &mut Context<Self>) {
        if let Some(id) = self.item().map(|item| item.id.clone()) {
            self.edit(|library| library.item_mut(&id).map(edit), cx);
        }
    }

    fn add_menu(&mut self, menu: RadialMenu, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.edit(|library| library.add_menu(menu), cx) {
            self.open_new(&id, window, cx);
        }
    }

    fn add_empty_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let taken = |name: &String| self.library.menus.iter().any(|menu| menu.name == *name);
        let name = (1..)
            .map(|number| match number {
                1 => "New menu".to_owned(),
                number => format!("New menu {number}"),
            })
            .find(|name| !taken(name))
            .unwrap_or_default();
        self.add_menu(RadialMenu::new(name), window, cx);
    }

    fn duplicate_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.menu.clone() else {
            return;
        };
        let copy = self.edit(
            |library| {
                let copy = library.duplicate_menu(&id)?;
                library.menu_mut(&copy)?.name.push_str(" copy");
                Ok(copy)
            },
            cx,
        );
        if let Some(copy) = copy {
            self.open_new(&copy, window, cx);
        }
    }

    /// Deletes a menu with everything on it. The list shows what took its place.
    pub fn delete_menu(&mut self, id: &MenuId, cx: &mut Context<Self>) {
        let index = self.menu_index().filter(|_| self.menu.as_ref() == Some(id));
        if self.edit(|library| library.remove_menu(id), cx).is_none() {
            return;
        }
        let Some(index) = index else {
            return;
        };
        self.is_open = false;
        let menus = &self.library.menus;
        if let Some(next) = menus
            .get(index)
            .or(menus.last())
            .map(|menu| menu.id.clone())
        {
            self.select_menu(&next, cx);
            self.wants_list = true;
        }
    }

    /// The slider was moved. The keyboard moves it as well, and does not say when it is done.
    fn size_menu(&mut self, size: f64, cx: &mut Context<Self>) {
        // The slider also reports what it was given.
        let current = self.menu().map(|menu| size_of(&menu.appearance));
        if current.is_none_or(|current| (current - size).abs() < 1e-4) {
            self.sizing = None;
            return;
        }
        let pause = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_PAUSE).await;
            // Fails when the page is gone, which saves by itself.
            let _ = this.update(cx, |this, cx| {
                this.flush(cx);
                cx.notify();
            });
        });
        self.sizing = Some((size, pause));
    }

    fn add_page(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.clone() else {
            return;
        };
        let page = MenuPage::new("");
        if let Some(id) = self.edit(|library| library.add_page(&menu, page, None), cx) {
            self.select_page(&id, cx);
        }
    }

    /// Runs an edit that needs the selected menu and page.
    fn edit_page<T>(
        &mut self,
        edit: impl FnOnce(&mut RadialLibrary, &MenuId, &PageId) -> Result<T, EditError>,
        cx: &mut Context<Self>,
    ) -> Option<T> {
        let (menu, page) = (self.menu.clone()?, self.page.clone()?);
        self.edit(|library| edit(library, &menu, &page), cx)
    }

    fn duplicate_page(&mut self, cx: &mut Context<Self>) {
        let copy = self.edit_page(|library, menu, page| library.duplicate_page(menu, page), cx);
        if let Some(copy) = copy {
            self.select_page(&copy, cx);
        }
    }

    fn delete_page(&mut self, cx: &mut Context<Self>) {
        self.edit_page(|library, menu, page| library.remove_page(menu, page), cx);
    }

    /// Moves a page in front of the one that is at `to` now.
    fn move_page(&mut self, page: &PageId, to: usize, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.clone() {
            self.edit(|library| library.move_page(&menu, page, to), cx);
        }
    }

    fn resize_page(&mut self, slots: usize, cx: &mut Context<Self>) {
        self.edit_page(|library, _, page| library.resize_page(page, slots), cx);
    }

    /// Puts an item into a slot of the page that is shown. What is there goes where it came from.
    pub fn drop_on_slot(&mut self, item: &ItemId, slot: usize, cx: &mut Context<Self>) {
        let moved = self.edit_page(|library, _, page| library.move_item(item, page, slot), cx);
        if moved.is_some() {
            self.slot = Some(slot);
            self.is_center = false;
            self.panel = Panel::Item;
            self.is_stale = true;
        }
    }

    /// Exchanges the selected item with what is next to it. The ends are connected.
    fn move_item(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.page().map_or(0, |page| page.slots.len()) as isize;
        if let Some((item, slot)) = self.item().map(|item| item.id.clone()).zip(self.slot) {
            let next = (slot as isize + by).rem_euclid(count.max(1));
            self.drop_on_slot(&item, next as usize, cx);
        }
    }

    /// The page this many pages after the one that is shown.
    fn page_after(&self, by: isize) -> Option<PageId> {
        let menu = self.menu()?;
        let index = menu.page_index(self.page.as_ref()?)?;
        let page = menu.pages.get(index.checked_add_signed(by)?)?;
        Some(page.id.clone())
    }

    /// Moves an item to the first empty slot of another page, which grows if it has none.
    pub fn drop_on_page(&mut self, item: &ItemId, page: &PageId, cx: &mut Context<Self>) {
        if self.page.as_ref() == Some(page) {
            return;
        }
        let moved = self.edit(
            |library| {
                let slots: &Slots = &library.page_mut(page)?.slots;
                let slot = match slots.first_empty() {
                    Some(slot) => slot,
                    None if slots.len() < MAX_SLOTS => {
                        let count = slots.len();
                        library.resize_page(page, count + 1)?;
                        count
                    }
                    None => return Err(EditError::PageFull),
                };
                library.move_item(item, page, slot)?;
                Ok(slot)
            },
            cx,
        );
        if let Some(slot) = moved {
            let is_sheet = self.is_sheet;
            self.select_page(page, cx);
            self.slot = Some(slot);
            self.panel = Panel::Item;
            self.is_sheet = is_sheet;
        }
    }

    fn duplicate_item(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.item().map(|item| item.id.clone()) else {
            return;
        };
        if let Some(copy) = self.edit(|library| library.duplicate_item(&id), cx) {
            self.slot = self.library.locate(&copy).map(|place| place.slot);
            self.panel = Panel::Item;
        }
    }

    /// Removes the selected item, and offers the way back.
    pub fn remove_item(&mut self, cx: &mut Context<Self>) {
        let place = self.page.clone().zip(self.slot);
        let Some(((page, slot), id)) = place.zip(self.item().map(|item| item.id.clone())) else {
            return;
        };
        let Some(item) = self.edit(|library| library.remove_item(&id), cx) else {
            return;
        };
        self.deselect(cx);
        let gone = RemovedItem { item, page, slot };
        self.removed = Some(Removed::new(gone, cx, |this, cx| {
            this.removed = None;
            cx.notify();
        }));
    }

    /// Brings back the item that was removed last, to its slot if that is still empty.
    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(removed) = self.removed.take() else {
            return;
        };
        let RemovedItem { item, page, slot } = removed.what;
        let id = item.id.clone();
        let added = self.edit(
            |library| match library.add_item(&page, Some(slot), item.clone()) {
                Err(EditError::SlotTaken(_)) => library.add_item(&page, None, item),
                result => result,
            },
            cx,
        );
        if added.is_some()
            && let Some(place) = self.library.locate(&id)
        {
            self.menu = Some(place.menu);
            self.select_page(&place.page, cx);
            self.slot = Some(place.slot);
            self.panel = Panel::Item;
        }
    }
}

// The lists

impl RadialPage {
    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.fields.search.read(cx).value().to_string();
        match self.panel {
            Panel::Actions => {
                let mut all = choices::actions(Services::global(cx));
                if self.is_center {
                    all.insert(0, choices::cancel());
                }
                self.actions = Rc::new(choices::search_actions(&query, &all));
                self.choice = 0;
            }
            Panel::Icons => {
                let is_all = query.trim().is_empty();
                let none = is_all.then_some(None);
                let found = choices::search_icons(&query).into_iter().map(Some);
                self.icons = Rc::new(none.into_iter().chain(found).collect());
                // At first the one the item has.
                let current = self.item().filter(|_| is_all).map(|item| &item.icon);
                let current = current.and_then(|icon| self.icons.iter().position(|it| it == icon));
                self.choice = current.unwrap_or(0);
            }
            Panel::Item | Panel::Closed | Panel::Center => return,
        }
        let row = match self.panel {
            Panel::Icons => self.choice / COLUMNS,
            _ => self.choice,
        };
        self.list.scroll_to_item(row, ScrollStrategy::Center);
        cx.notify();
    }

    /// Whether the keys that move the caret of the search field have nothing to do there.
    fn is_search_over(&self, cx: &App) -> bool {
        let search = self.fields.search.read(cx);
        search.selected_range().is_empty() && search.cursor() == search.value().len()
    }

    /// Takes an entry of the list that is open.
    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.panel {
            Panel::Actions => {
                if let Some(action) = self.actions.get(index).cloned() {
                    self.take_action(&action, cx);
                    self.focus.focus(window, cx);
                }
            }
            Panel::Icons => {
                if let Some(icon) = self.icons.get(index).cloned() {
                    self.edit_item(|item| item.icon = icon, cx);
                    self.panel = Panel::Item;
                    self.focus.focus(window, cx);
                }
            }
            Panel::Item | Panel::Closed | Panel::Center => {}
        }
    }

    /// Lets the selected slot do this: its item, or a new one with the name of the action.
    fn take_action(&mut self, action: &Action, cx: &mut Context<Self>) {
        if self.is_center {
            let action =
                Some(action.invocation.clone()).filter(|it| *it != choices::cancel().invocation);
            self.edit_menu(|menu| menu.center = action, cx);
            self.panel = Panel::Center;
            return;
        }
        let Some(slot) = self.slot else {
            return;
        };
        if let Some(item) = self.item() {
            // A label the user chose stays.
            let commands = &Services::global(cx).commands;
            let had_own = choices::title_of(&item.action, commands).as_deref() != Ok(&item.label);
            let icon = action.icon.clone().map(Icon::Lucide);
            let action = action.clone();
            self.edit_item(
                move |item| {
                    if !had_own || item.label.is_empty() {
                        item.label = action.title;
                        item.icon = icon.or(item.icon.take());
                    }
                    item.action = action.invocation;
                },
                cx,
            );
        } else {
            let item = action.item();
            self.edit_page(
                |library, _, page| library.add_item(page, Some(slot), item),
                cx,
            );
        }
        self.slot = Some(slot);
        self.panel = Panel::Item;
        self.is_stale = true;
    }

    fn set_color(&mut self, of: Colored, color: Option<Rgb>, cx: &mut Context<Self>) {
        match of {
            Colored::Menu => self.edit_menu(|menu| menu.appearance.color = color, cx),
            Colored::Item => self.edit_item(|item| item.color = color, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{arguments_form, next_choice};
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn keys_move_in_a_grid() {
        // Three rows of seven, and one of two.
        let go = |key: &str, choice, is_free| next_choice(key, choice, 23, 7, is_free);
        assert_eq!(go("right", 0, true), Some(1));
        assert_eq!(go("left", 8, true), Some(7));
        assert_eq!(go("down", 3, true), Some(10));
        assert_eq!(go("up", 10, true), Some(3));
        // There is nothing below it in the short row.
        assert_eq!(go("down", 18, true), Some(22));
        assert_eq!(go("down", 22, true), Some(22));
        assert_eq!(go("up", 3, true), Some(3));
        assert_eq!(go("pagedown", 3, true), Some(22));
        assert_eq!(go("pageup", 17, false), Some(3));
        assert_eq!(
            (go("home", 9, true), go("end", 9, true)),
            (Some(0), Some(22))
        );
        // The caret is in the middle of a word.
        for key in ["left", "right", "home", "end"] {
            assert_eq!(go(key, 9, false), None);
        }
        assert_eq!(go("a", 9, true), None);
        assert_eq!(next_choice("down", 0, 0, 7, true), None);
        assert_eq!(next_choice("right", 3, 9, 1, true), None);
        assert_eq!(next_choice("down", 8, 9, 1, true), Some(8));
    }

    #[test]
    fn a_command_says_what_it_takes() {
        assert_eq!(
            arguments_form("Takes {\"id\": \"...\"}."),
            Some("{\"id\": \"...\"}")
        );
        assert_eq!(arguments_form("Recorder"), None);
        assert_eq!(arguments_form("} {"), None);
    }
}
