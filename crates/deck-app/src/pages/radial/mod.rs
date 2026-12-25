//! Radial menus: the editor, and the overlay that shows an open one.
//!
//! The ring in the middle of the page is the editor: a click selects a slot, an item can be
//! dragged to another slot or onto another page, and the panel next to it edits what is selected.
//! Every change is saved at once, and an open menu is not affected by it.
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
use crate::services::{BindingId, ServiceId, Services};
use crate::ui::{ShortcutField, ShortcutFieldEvent};
use choices::Action;
use deck_core::color::Rgb;
use deck_core::command::Invocation;
use deck_core::serde_json::{self, Value};
use deck_radial::{
    Appearance, EditError, Icon, ItemId, LibraryChange, MAX_SLOTS, MenuId, PageId, RadialItem,
    RadialLibrary, RadialMenu, RadialPage as MenuPage, Slots,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How long typing must pause before a text is saved. Enter and leaving the field do it at once.
const TYPING_PAUSE: Duration = Duration::from_millis(400);

/// What the panel next to the ring shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// The selected item.
    Item,
    /// The selected menu.
    Menu,
    /// The list of actions, for the selected slot.
    Actions,
    /// The list of icons, for the selected item.
    Icons,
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
}

/// The page's view.
pub struct RadialPage {
    library: Arc<RadialLibrary>,
    /// Why there are no menus to edit, if the service does not run.
    problem: Option<SharedString>,
    /// Of the library.
    changes: Option<Task<()>>,
    menu: Option<MenuId>,
    page: Option<PageId>,
    slot: Option<usize>,
    hovered: Option<usize>,
    panel: Panel,
    fields: Fields,
    /// The shortcut of [`Self::menu`]. Made anew for each menu, as it belongs to one.
    shortcut: Option<(MenuId, Entity<ShortcutField>)>,
    /// Saves what was typed after a pause.
    typing: Option<(Field, Task<()>)>,
    /// Why the arguments that were typed are not saved.
    arguments_error: Option<SharedString>,
    /// The fields do not show what is selected yet.
    is_stale: bool,
    actions: Rc<Vec<Action>>,
    icons: Rc<Vec<Icon>>,
    /// The entry of the list that Enter takes.
    choice: usize,
    list: UniformListScrollHandle,
    /// Of the ring, for the arrow keys.
    focus: FocusHandle,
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
            search: field("Search", window, cx),
            size: cx.new(|_| {
                SliderState::new()
                    .min(0.6)
                    .max(2.0)
                    .step(0.05)
                    .default_value(1.0)
            }),
        };
        for field in FIELDS {
            let input = fields.input(field).clone();
            cx.subscribe_in(&input, window, move |this, _, event, _, cx| match event {
                InputEvent::Change => this.typed(field, cx),
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.flush(cx);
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
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            this.resize_menu(f64::from(value.start()), cx);
        })
        .detach();
        cx.on_release(|this, cx| this.flush_quietly(cx)).detach();

        let mut this = Self {
            library: Arc::default(),
            problem: None,
            changes: None,
            menu: None,
            page: None,
            slot: None,
            hovered: None,
            panel: Panel::Menu,
            fields,
            shortcut: None,
            typing: None,
            arguments_error: None,
            is_stale: true,
            actions: Rc::default(),
            icons: Rc::default(),
            choice: 0,
            list: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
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
}

/// How much larger than the default a menu is.
fn size_of(appearance: &Appearance) -> f64 {
    appearance.item_size / Appearance::default().item_size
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

    /// What the panel shows.
    pub fn panel(&self) -> Panel {
        self.panel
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
            Err(error) => self.problem = Some(error.to_string().into()),
        }
        self.refresh(cx);
    }

    /// Takes over the library, and finds something else to select if the selected is gone.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.library = Services::global(cx).radial.library();
        if self.menu().is_none() {
            self.menu = self.library.menus.first().map(|menu| menu.id.clone());
            self.slot = None;
        }
        if self.page().is_none() {
            self.page = self.menu().map(|menu| {
                let start = menu.start_index(None);
                menu.pages[start].id.clone()
            });
            self.slot = None;
        }
        let slots = self.page().map_or(0, |page| page.slots.len());
        self.slot = self.slot.filter(|slot| *slot < slots);
        let needs_item = matches!(self.panel, Panel::Item | Panel::Icons);
        if self.slot.is_none() || (needs_item && self.item().is_none()) {
            self.panel = Panel::Menu;
        }
        self.is_stale = true;
        cx.notify();
    }

    /// Selects a menu, at the page it opens with.
    pub fn select_menu(&mut self, id: &MenuId, cx: &mut Context<Self>) {
        self.flush(cx);
        self.menu = Some(id.clone());
        self.page = None;
        self.panel = Panel::Menu;
        self.refresh(cx);
    }

    /// Shows a page of the menu.
    pub fn select_page(&mut self, id: &PageId, cx: &mut Context<Self>) {
        self.flush(cx);
        self.page = Some(id.clone());
        self.slot = None;
        self.panel = Panel::Menu;
        self.refresh(cx);
    }

    /// Selects a slot. An empty one asks at once what it should do.
    pub fn select_slot(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        self.slot = Some(slot);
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
        if matches!(panel, Panel::Actions | Panel::Icons) {
            self.fields.search.update(cx, |search, cx| {
                search.set_value("", window, cx);
                search.focus(window, cx);
            });
            self.search(cx);
        }
        cx.notify();
    }

    /// Leaves a list without choosing.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = if self.item().is_some() {
            Panel::Item
        } else {
            self.slot = None;
            Panel::Menu
        };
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

    fn flush_quietly(&mut self, cx: &mut App) {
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
        let Some(menu) = self.menu() else {
            return;
        };
        let (id, shortcut) = (menu.id.clone(), menu.shortcut);
        let size = size_of(&menu.appearance) as f32;
        if (self.fields.size.read(cx).value().start() - size).abs() > 0.01 {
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
                let own = BindingId::Owned {
                    owner: OWNER.into(),
                    id: id.to_string(),
                };
                let field = cx.new(|cx| {
                    ShortcutField::new("Shortcut", shortcut, window, cx).belonging_to(own)
                });
                let of = id.clone();
                cx.subscribe(&field, move |this, field, event, cx| {
                    let ShortcutFieldEvent::Changed(shortcut) = event else {
                        return;
                    };
                    let set = change(cx, |library| library.set_shortcut(&of, *shortcut));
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

    fn add_menu(&mut self, menu: RadialMenu, cx: &mut Context<Self>) {
        if let Some(id) = self.edit(|library| library.add_menu(menu), cx) {
            self.select_menu(&id, cx);
        }
    }

    fn add_empty_menu(&mut self, cx: &mut Context<Self>) {
        let taken = |name: &String| self.library.menus.iter().any(|menu| menu.name == *name);
        let name = (1..)
            .map(|number| match number {
                1 => "New menu".to_owned(),
                number => format!("New menu {number}"),
            })
            .find(|name| !taken(name))
            .unwrap_or_default();
        self.add_menu(RadialMenu::new(name), cx);
    }

    fn duplicate_menu(&mut self, cx: &mut Context<Self>) {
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
            self.select_menu(&copy, cx);
        }
    }

    /// Deletes a menu with everything on it.
    pub fn delete_menu(&mut self, id: &MenuId, cx: &mut Context<Self>) {
        self.edit(|library| library.remove_menu(id), cx);
    }

    fn resize_menu(&mut self, size: f64, cx: &mut Context<Self>) {
        // The slider also reports what it was given.
        let current = self.menu().map(|menu| size_of(&menu.appearance));
        if current.is_none_or(|current| (current - size).abs() < 0.01) {
            return;
        }
        let normal = Appearance::default().scaled(size);
        self.edit_menu(
            |menu| {
                menu.appearance.radius = normal.radius;
                menu.appearance.item_size = normal.item_size;
            },
            cx,
        );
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
            self.panel = Panel::Item;
            self.is_stale = true;
        }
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
            self.select_page(page, cx);
            self.slot = Some(slot);
            self.panel = Panel::Item;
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

    fn remove_item(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.item().map(|item| item.id.clone()) {
            self.edit(|library| library.remove_item(&id), cx);
            self.slot = None;
            self.panel = Panel::Menu;
        }
    }
}

// The lists

impl RadialPage {
    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.fields.search.read(cx).value().to_string();
        match self.panel {
            Panel::Actions => {
                let all = choices::actions(Services::global(cx));
                self.actions = Rc::new(choices::search_actions(&query, &all));
            }
            Panel::Icons => self.icons = Rc::new(choices::search_icons(&query)),
            Panel::Item | Panel::Menu => return,
        }
        self.choice = 0;
        self.list.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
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
                    self.edit_item(|item| item.icon = Some(icon), cx);
                    self.panel = Panel::Item;
                    self.focus.focus(window, cx);
                }
            }
            Panel::Item | Panel::Menu => {}
        }
    }

    /// Lets the selected slot do this: its item, or a new one with the name of the action.
    fn take_action(&mut self, action: &Action, cx: &mut Context<Self>) {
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

    fn set_color(&mut self, color: Option<Rgb>, cx: &mut Context<Self>) {
        if self.panel == Panel::Item {
            self.edit_item(|item| item.color = color, cx);
        } else {
            self.edit_menu(|menu| menu.appearance.color = color, cx);
        }
    }
}
