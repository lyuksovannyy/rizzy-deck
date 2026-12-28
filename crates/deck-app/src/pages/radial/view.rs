//! How the page looks.

use super::choices;
use super::ring::{self, Face, Look, Motion, Part, symbol};
use super::{
    COLUMNS, Colored, Field, Panel, RadialPage, arguments_form, next_choice, page_name, size_of,
};
use crate::builtin_keys::{self, BuiltinKey};
use crate::pages::Page as _;
use crate::services::{Request, ServiceError, ServiceId, Services, sentence};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, color, radius, text, u};
use crate::ui::{
    DISABLED, EmptyState, EntryMenu as _, EntryMenus as _, Keycaps, ListRow, MoreModifiers,
    Named as _, PageScaffold, PaneEdge, PaneSide, RevealOnTab as _, SearchField, SectionHeader,
    Segmented, SteadyTooltip as _, Swatches, Switch, Unavailable, UndoBar, Weight, color_button,
    confirm, does, icon, keyed_danger, keyed_item, page_action, pane_edge, percent,
};
use deck_core::accent::Accent;
use deck_core::platform::Platform;
use deck_core::settings::Appearance as Looks;
use deck_radial::cursor::{Aim as Pointed, Feel};
use deck_radial::{
    Activation, Appearance, Icon, MAX_SLOTS, OpenAt, PageId, Paging, RadialItem, RadialMenu,
    RadialSettings,
};
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    Input, MoveEnd, MoveHome, MoveLeft, MovePageDown, MovePageUp, MoveRight,
};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;

/// The width of the column with the menus or the settings of one, in design pixels.
const MENUS: f32 = 240.0;
/// The width of the panel for the selected slot until the user changes it, in design pixels.
pub(super) const PANEL: f32 = 256.0;
/// The least and the greatest that the user can make of it. A window may have less room.
const PANEL_LIMITS: (f32, f32) = (240.0, 520.0);
/// The space inside the column and the panel, in design pixels.
const INSET: f32 = 20.0;
/// The space around the ring, in design pixels.
const MARGIN: f32 = 12.0;
/// From the disc to the outline that shows the keyboard focus, in design pixels.
const RING_GAP: f64 = 4.0;
/// The height of a row in the lists, in design pixels.
const ROW: f32 = 36.0;
/// The room for a shortcut in the list of menus, in design pixels.
const KEYS: f32 = 94.0;
/// How the ring makes room for the panel: in about a quarter of a second, without going too far.
const MAKE_ROOM: SpringConfig = SpringConfig::new(900.0, 60.0, 1.0);
/// The key that moves an item together with an arrow.
const MOVE_KEY: &str = if cfg!(target_os = "macos") {
    "Option"
} else {
    "Alt"
};

/// What can be done with the item that is selected, with the keys that no shortcut of the user has.
fn item_hints(has_pages: bool, works: impl Fn(&BuiltinKey) -> bool) -> Vec<SharedString> {
    use builtin_keys::{MOVE_ITEM_LEFT, MOVE_ITEM_RIGHT, MOVE_ITEM_TO_NEXT, MOVE_ITEM_TO_PREVIOUS};
    let beside = match (works(&MOVE_ITEM_LEFT), works(&MOVE_ITEM_RIGHT)) {
        (true, true) => Some("Left or Right swaps it with the next item"),
        (true, false) => Some("Left swaps it with the previous item"),
        (false, true) => Some("Right swaps it with the next item"),
        (false, false) => None,
    };
    let page = match (works(&MOVE_ITEM_TO_PREVIOUS), works(&MOVE_ITEM_TO_NEXT)) {
        (true, true) => Some("Page Up or Down moves it to another page"),
        (true, false) => Some("Page Up moves it to the previous page"),
        (false, true) => Some("Page Down moves it to the next page"),
        (false, false) => None,
    };
    let lines = [beside, page.filter(|_| has_pages)].into_iter().flatten();
    let lines: Vec<SharedString> = lines
        .map(|does| format!("{MOVE_KEY}+{does}").into())
        .collect();
    match (lines.is_empty(), has_pages) {
        (false, _) => lines,
        (true, true) => vec!["Drag to swap, or drop on a page to move.".into()],
        (true, false) => vec!["Drag to swap.".into()],
    }
}

/// What fits next to each other. The ring is always as large as in an open menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Room {
    /// The ring. The menus or the settings of one are below it, and the panel takes the place of
    /// everything while something is edited.
    Ring,
    /// The ring and the column. The panel takes the place of what is in the column.
    Column,
    /// All three.
    Panel,
}

impl Room {
    fn of(width: f32) -> Self {
        let ring = ring_room();
        if width >= MENUS + PANEL + ring + 1.0 {
            Self::Panel
        } else if width >= MENUS + ring {
            Self::Column
        } else {
            Self::Ring
        }
    }

    /// How wide the panel is until the user changes it, in design pixels, if there is something beside it.
    fn usual(self) -> f32 {
        if self == Self::Panel { PANEL } else { MENUS }
    }
}

/// The width that the ring needs with one of the lines beside it, in design pixels.
fn ring_room() -> f32 {
    2.0 * (ring_side() / 2.0 + f64::from(MARGIN)) as f32 + 1.0
}

/// How wide the panel can be in a page of this width. The ring always keeps its room, and the menus do not.
fn panel_limits(page: f32) -> RangeInclusive<f32> {
    let (least, greatest) = PANEL_LIMITS;
    least..=greatest.min(page - ring_room()).max(least)
}

/// How wide the panel is drawn, and whether the menus are beside the ring as well.
fn panel_in(room: Room, page: f32, wanted: Option<f32>) -> (f32, bool) {
    if room == Room::Ring {
        // As wide as the page, and what is in it as wide as ever.
        return (room.usual(), false);
    }
    let limits = panel_limits(page);
    let width = (wanted.unwrap_or(room.usual())).clamp(*limits.start(), *limits.end());
    let has_menus = room == Room::Panel && width + MENUS + ring_room() + 1.0 <= page;
    (width, has_menus)
}

/// Whether everything is below the ring and scrolls with it.
pub(super) fn is_stacked(window: &Window) -> bool {
    Room::of(page_width(window)) == Room::Ring
}

/// The width of the ring with its outline, in design pixels.
fn ring_side() -> f64 {
    2.0 * (ring::disc(&Appearance::default()) + RING_GAP)
}

/// Finds what is at a place of the window. Clones are the same.
#[derive(Clone)]
struct Aim {
    bounds: Rc<Cell<Bounds<Pixels>>>,
    appearance: Appearance,
    slots: usize,
}

impl Aim {
    /// From the middle of the ring.
    fn offset(&self, at: gpui_kit::Point<Pixels>) -> deck_radial::Point {
        let from = at - self.bounds.get().center();
        deck_radial::Point::new(from.x.into(), from.y.into())
    }

    fn part(&self, at: gpui_kit::Point<Pixels>) -> Option<Part> {
        ring::part_at(&self.appearance, self.slots, self.offset(at))
    }

    /// Where the pointer is on the ring, if it is on it.
    fn pointer(&self, at: gpui_kit::Point<Pixels>) -> Option<deck_radial::Point> {
        self.part(at).map(|_| self.offset(at))
    }

    fn slot(&self, at: gpui_kit::Point<Pixels>) -> Option<usize> {
        match self.part(at)? {
            Part::Slot(slot) => Some(slot),
            Part::Center => None,
        }
    }
}

/// An item on its way to another slot or page. GPUI wants it before it is known where the mouse
/// goes down, so it is looked up when it is needed.
struct DraggedItem {
    items: Vec<Option<RadialItem>>,
    from: Rc<Cell<Option<usize>>>,
}

impl DraggedItem {
    fn item(&self) -> Option<&RadialItem> {
        self.items.get(self.from.get()?)?.as_ref()
    }
}

/// A page on its way to another place.
#[derive(Clone)]
struct DraggedPage {
    id: PageId,
    name: SharedString,
}

/// What follows the pointer.
struct Ghost {
    icon: Option<Icon>,
    label: SharedString,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let length = u(16.0).to_pixels(cx.global::<gpui_kit::component::Theme>().font_size);
        if self.label.is_empty() && self.icon.is_none() {
            return div();
        }
        div()
            .flex()
            .items_center()
            .gap(u(6.0))
            .px(u(10.0))
            .h(u(32.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent)
            .bg(tokens.panel)
            .shadow_md()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .children((self.icon.as_ref()).map(|it| symbol(it, length.into(), tokens.text)))
            .child(self.label.clone())
    }
}

/// A title above a control, and what there is to say below it.
fn row(
    title: &'static str,
    control: impl IntoElement,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let tokens = cx.tokens();
    div()
        .flex()
        .flex_col()
        .gap(u(4.0))
        .text_size(u(text::BODY))
        .child(div().text_color(tokens.text_secondary).child(title))
        .child(div().flex().child(control))
        .children(hint.map(|hint| {
            div()
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(tokens.text_tertiary)
                .child(hint)
        }))
}

/// Buttons at the end of a panel.
fn buttons() -> Div {
    div().flex().gap(u(8.0))
}

/// A button that shows a choice and opens a list of others.
///
/// A button with a menu is as wide as it says, so `width` is what there is room for, in design
/// pixels.
fn choice_button(
    id: &'static str,
    label: &'static str,
    shown: SharedString,
    width: f32,
    cx: &App,
) -> Button {
    Button::new(id)
        .outline()
        .w(u(width))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(u(8.0))
                .text_size(u(text::BODY))
                .child(div().min_w_0().truncate().child(shown.clone()))
                .child(icon("chevrons-up-down", 14.0, cx.tokens().text_tertiary)),
        )
        .accessibility_label(format!("{label}: {shown}"))
}

/// A title in front of a control at the other end.
fn line(title: &'static str, control: impl IntoElement, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(u(8.0))
        .text_size(u(text::BODY))
        .text_color(cx.tokens().text_secondary)
        .child(title)
        .child(control)
}

impl RadialPage {
    fn small_button(
        &self,
        id: &'static str,
        name: &'static str,
        what: &'static str,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        self.small_button_if(true, id, name, what, cx, run)
    }

    /// A small button that may not be of use right now. `what` says why then.
    fn small_button_if(
        &self,
        is_enabled: bool,
        id: &'static str,
        name: &'static str,
        what: &'static str,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        let ink = cx.tokens().text_secondary;
        // The Kit dims its own colors only.
        let ink = if is_enabled {
            ink
        } else {
            ink.opacity(DISABLED)
        };
        Button::new(id)
            .ghost()
            .small()
            .icon(icon(name, 15.0, ink))
            .tooltip(what)
            .accessibility_label(what)
            .disabled(!is_enabled)
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
    }

    fn input(&self, field: Field, label: &'static str) -> Input {
        Input::new(self.fields.input(field))
            .id(label)
            .aria_label(label)
            .text_size(u(text::BODY))
    }

    // The menus

    /// The column: the list of menus, or the settings of the one that is open.
    fn column(&self, menu: &RadialMenu, room: Room, cx: &mut Context<Self>) -> AnyElement {
        if self.is_open {
            self.menu_settings(menu, room, cx).into_any_element()
        } else {
            self.menus(room, cx).into_any_element()
        }
    }

    fn menus(&self, room: Room, cx: &mut Context<Self>) -> Div {
        let count = self.library.menus.len();
        let rows = self.library.menus.iter().enumerate().map(|(index, menu)| {
            let id = menu.id.clone();
            let is_selected = self.menu.as_ref() == Some(&menu.id);
            let row = ListRow::new(("menu", index), menu.name.clone())
                .height(ROW)
                .reveals()
                .selected(is_selected)
                .position(index, count)
                .track_focus(is_selected.then_some(&self.menu_focus))
                .on_click(cx.listener(move |this, _, window, cx| this.open_menu(&id, window, cx)));
            let (view, of) = (cx.weak_entity(), menu.id.clone());
            let place = |row: ListRow| {
                let is_wanted = is_selected && room == Room::Ring;
                let row = div()
                    .id(("menu-entry", index))
                    .child(row)
                    .when(is_wanted, |this| self.reveal_row(this));
                // The row has the keyboard itself.
                row.entry_menu_of(
                    view,
                    None,
                    move |this, window, cx| {
                        this.select_menu(&of, cx);
                        this.menu_focus.focus(window, cx);
                    },
                    // It is the selected one by now.
                    |this, popup, _, _| menu_items(popup, this),
                )
            };
            let Some(shortcut) = menu.shortcut else {
                return place(row);
            };
            // About as wide as the caps will be. They are never cut.
            let keys = shortcut.parts_for(Platform::current());
            let wide: f32 = (keys.iter())
                .map(|key| (key.chars().count() as f32 * 6.3 + 10.0).max(20.0) + 4.0)
                .sum();
            if wide - 4.0 <= KEYS {
                return place(row.trailing(Keycaps::new(shortcut)));
            }
            place(
                row.trailing(
                    div()
                        .max_w(u(KEYS))
                        .truncate()
                        .text_size(u(text::SMALL))
                        .text_color(cx.tokens().text_secondary)
                        .child(shortcut.display_for(Platform::current())),
                ),
            )
        });
        let rows: Vec<_> = rows.collect();
        let add = self.small_button("add-menu", "plus", "New menu", cx, |this, window, cx| {
            this.add_empty_menu(window, cx);
        });
        let header = div()
            .flex_none()
            .flex()
            .items_end()
            .justify_between()
            .px(u(8.0))
            .child(div().flex_1().min_w_0().child(SectionHeader::new("Menus")))
            .child(add);
        let list = div()
            .id("menus")
            .role(Role::ListBox)
            .aria_label("Menus")
            .test_support()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .px(u(8.0))
            .on_key_down(cx.listener(Self::list_key))
            .children(rows);
        let column = div().flex().flex_col().gap(u(2.0)).child(header);
        if room == Room::Ring {
            return column.w_full().child(list);
        }
        column
            .w(u(MENUS))
            .h_full()
            .flex_none()
            // The title is on the same line as the one of the panel.
            .pt(u(16.0))
            .child(scrolling(list.pb(u(16.0)), &self.menus_scroll, cx))
    }

    /// Scrolls the page to the row of the selected menu when that is asked for. Where the row is
    /// below the ring is only known once it is laid out.
    fn reveal_row(&self, row: Stateful<Div>) -> Stateful<Div> {
        let (wants, scroll) = (self.wants_row.clone(), self.stage_scroll.clone());
        row.on_prepaint(move |row, window, cx| {
            if !wants.take() {
                return;
            }
            let (view, offset) = (scroll.bounds(), scroll.offset());
            let space = u(MARGIN).to_pixels(window.rem_size());
            let (above, below) = (
                view.top() + space - row.top(),
                row.bottom() + space - view.bottom(),
            );
            let by = if above > px(0.0) {
                above
            } else if below > px(0.0) {
                -below
            } else {
                return;
            };
            let y = (offset.y + by).clamp(-scroll.max_offset().y, px(0.0));
            scroll.set_offset(point(offset.x, y));
            window.defer(cx, |window, _| window.refresh());
        })
    }

    /// The arrow keys go through the menus, and the ring shows each. Enter clicks the row.
    fn list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.modified() || matches!(key, "left" | "right") {
            return;
        }
        let count = self.library.menus.len();
        let Some(next) = crate::ui::step(key, self.menu_index(), count) else {
            return;
        };
        cx.stop_propagation();
        if let Some(id) = self.library.menus.get(next).map(|menu| menu.id.clone()) {
            self.select_menu(&id, cx);
            self.focus_list(window, cx);
        }
    }

    /// The settings of the menu, with the way back to the list, which is always in sight.
    fn menu_settings(
        &self,
        menu: &RadialMenu,
        room: Room,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let header = self.panel_header(
            "menu-back",
            menu.name.clone(),
            "Back to the menus",
            cx,
            Self::close_menu,
        );
        let settings = self.settings_of(menu, cx);
        let column = div()
            .id("menu-settings")
            .role(Role::Group)
            .aria_label(format!("Settings of {}", menu.name))
            .test_support()
            .track_focus(&self.settings_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if is_escape(event) {
                    cx.stop_propagation();
                    this.leave_menu(window, cx);
                }
            }))
            .on_mouse_down(
                BACK,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.leave_menu(window, cx);
                }),
            )
            .flex()
            .flex_col();
        if room == Room::Ring {
            let inset = u(INSET - MARGIN);
            return column
                .w_full()
                .gap(u(16.0))
                .p(inset)
                .child(header)
                .child(settings);
        }
        let body = div()
            .id("settings-list")
            .test_support()
            .px(u(INSET))
            .pt(u(4.0))
            .pb(u(INSET))
            .child(settings);
        column
            .w(u(MENUS))
            .h_full()
            .flex_none()
            .child(header.mx(u(INSET)).mt(u(INSET)).mb(u(12.0)))
            .child(scrolling(body, &self.settings_scroll, cx))
    }

    /// Scrolls to the settings of the menu where they are below the ring.
    pub(super) fn reveal_settings(&self, window: &Window, cx: &App) {
        if is_stacked(window) {
            // After the ring, the warning if there is one, and the line.
            let has_warning = has_warning(cx);
            (self.stage_scroll).scroll_to_top_of_item(2 + usize::from(has_warning));
        }
    }

    /// The menus as one button, for the header.
    fn menu_picker(&self, menu: &RadialMenu, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let menus: Vec<_> = (self.library.menus.iter())
            .map(|menu| (menu.id.clone(), SharedString::from(menu.name.clone())))
            .collect();
        let current = menu.id.clone();
        let button =
            choice_button("menu-picker", "Menu", menu.name.clone().into(), 168.0, cx).small();
        button.dropdown_menu(move |mut popup, _, _| {
            for (id, name) in &menus {
                let (this, id) = (this.clone(), id.clone());
                let is_current = id == current;
                popup = popup.item(
                    PopupMenuItem::new(name.clone())
                        .checked(is_current)
                        .on_click(move |_, _, cx| {
                            // Fails when the window is closing, as below.
                            let _ = this.update(cx, |this, cx| this.select_menu(&id, cx));
                        }),
                );
            }
            let this = this.clone();
            popup.separator().item(
                PopupMenuItem::new("New menu").on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.add_empty_menu(window, cx));
                }),
            )
        })
    }

    // The ring

    /// The menu as it is drawn here: with what is being typed, and in the default size, because
    /// its own would only make it harder to edit.
    fn shown_menu(&self, menu: &RadialMenu, cx: &App) -> Arc<RadialMenu> {
        let settings = Services::global(cx).settings.clone();
        let mut menu = menu.clone();
        let normal = Appearance::default();
        menu.appearance.radius = normal.radius;
        menu.appearance.item_size = normal.item_size;
        let commands = &Services::global(cx).commands;
        for item in menu
            .pages
            .iter_mut()
            .flat_map(|page| page.slots.items_mut())
        {
            item.enabled &= commands.get(item.action.command.as_str()).is_some();
        }
        let selected = self.item().map(|item| item.id.clone());
        if matches!(self.typing, Some((Field::Label, _))) {
            let mut items = (menu.pages.iter_mut()).flat_map(|page| page.slots.items_mut());
            if let Some(item) = items.find(|item| Some(&item.id) == selected.as_ref()) {
                item.label = self.fields.label.read(cx).value().to_string();
            }
        }
        let plain = RadialSettings {
            size: 1.0,
            ..settings.get()
        };
        Arc::new(plain.prepare(&menu, settings.get::<Looks>().ui_scale))
    }

    fn stage(&self, menu: &RadialMenu, window: &Window, cx: &mut Context<Self>) -> Div {
        let shown = self.shown_menu(menu, cx);
        let index = (self.page.as_ref())
            .and_then(|page| menu.page_index(page))
            .unwrap_or(0);
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(u(16.0))
            .child(self.picture(shown, index, window, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(u(8.0))
                    .child(self.pages(menu, index, cx))
                    .child(self.slot_counter(menu, index, cx)),
            )
            .child(self.hint(menu, index, cx))
    }

    /// The ring. What is under the pointer follows from the angle, as it does in an open menu.
    fn picture(
        &self,
        shown: Arc<RadialMenu>,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let appearance = shown.appearance;
        let page = &shown.pages[index];
        let slots = page.slots.len();
        // A slot that an item is held over is marked like the selected one.
        let is_dragging = cx.has_active_drag();
        let target = self.hovered.filter(|_| is_dragging);
        // The highlight is under the mouse, as in an open menu. Without a mouse it is on what is
        // selected, which has an outline otherwise.
        let is_usable = |slot: &usize| page.slots.get(*slot).is_some_and(|item| item.enabled);
        let highlighted = if is_dragging {
            None
        } else if self.pointer.is_some() {
            self.hovered.filter(is_usable)
        } else {
            // The highlight of an open menu is never on what cannot be picked.
            self.slot.filter(is_usable)
        };
        let pointed = Pointed {
            slot: highlighted,
            pointer: self.pointer.filter(|_| !is_dragging),
            is_blocked: self.hovered.is_some_and(|slot| !is_usable(&slot)),
        };
        let settings = Services::global(cx).settings.get::<RadialSettings>();
        let feel = Feel {
            shows_dot: settings.show_cursor,
            reduce_motion: cx.reduce_motion(),
        };
        let shapes = ring::follow(
            &mut self.cursor.borrow_mut(),
            ring::stage(&appearance, page, cx),
            pointed,
            feel,
            window,
            cx,
        );
        let face = Face::of(&mut self.face.borrow_mut(), &shown, index, cx);
        let look = face.map(|face| Look {
            face,
            highlighted,
            selected: target.or(self.slot.filter(|_| self.slot != highlighted)),
            hovered: self.hovered,
            is_center_selected: self.is_center,
            is_editor: true,
        });
        let gap = RING_GAP * appearance.item_size / Appearance::default().item_size;
        let half = ring::disc(&appearance) + gap;
        let accent = cx.tokens().accent;
        let aim = Aim {
            bounds: self.ring_bounds.clone(),
            appearance,
            slots,
        };
        // Only for assistive technology: the ring takes the pointer.
        let options: Vec<_> = ring::layout(&appearance, slots)
            .into_iter()
            .zip(page.slots.iter())
            .map(|(place, item)| {
                let room = ring::slot_size(&appearance, &place);
                let slot = place.slot;
                let this = cx.weak_entity();
                let (view, on_right) = (cx.weak_entity(), aim.clone());
                let is_selected = self.slot == Some(slot);
                let option = div()
                    .id(("slot", slot))
                    .role(Role::ListBoxOption)
                    .aria_label(item.map_or_else(
                        || format!("Empty slot {}", slot + 1),
                        |item| item.label.clone(),
                    ))
                    .aria_selected(is_selected)
                    .test_support()
                    .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                        // Fails when the window is closing.
                        let _ = this.update(cx, |this, cx| this.select_slot(slot, window, cx));
                    })
                    .absolute()
                    .left(px((half + place.center.x) as f32) - room.width / 2.0)
                    .top(px((half + place.center.y) as f32) - room.height / 2.0)
                    .w(room.width)
                    .h(room.height);
                if item.is_none() {
                    return option.into_any_element();
                }
                // The menu of the item is for the keyboard here. The area is not the one of the slot,
                // so a right click means what the ring says.
                option
                    .entry_menu_of(
                        view,
                        is_selected.then_some(&self.current_item),
                        move |this, window, cx| this.right_click(&on_right, window, cx),
                        |this, popup, window, cx| item_menu(popup, this, window, cx),
                    )
                    .into_any_element()
            })
            .collect();
        let has_item = |slot: usize| page.slots.get(slot).is_some();
        let is_over_item = self.hovered.is_some_and(has_item);
        let bounds = self.ring_bounds.clone();
        let pressed = self.pressed.clone();
        let dragged = DraggedItem {
            items: page.slots.iter().map(|item| item.cloned()).collect(),
            from: pressed.clone(),
        };
        let (on_move, on_drag, on_down) = (aim.clone(), aim.clone(), aim.clone());
        let (on_drop, on_right) = (aim.clone(), aim.clone());
        let ring = div()
            .id("ring")
            .role(Role::ListBox)
            .aria_label("Slots of the page")
            .test_support()
            .track_focus(&self.focus)
            .entry_menus(&self.current_item)
            .tab_index(0)
            .relative()
            .flex_none()
            .size(px(2.0 * half as f32))
            .rounded_full()
            .border_1()
            .border_color(accent.opacity(0.0))
            .focus_visible(|style| style.border_color(accent))
            .when(is_over_item, |this| this.cursor_grab())
            .when(!is_over_item, |this| this.cursor_pointer())
            .on_prepaint(move |now, _, _| bounds.set(now))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.ring_key(event, slots, window, cx);
            }))
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let at = event.position;
                this.hover(on_move.slot(at), on_move.pointer(at), cx);
            }))
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedItem>, _, cx| {
                    let at = event.event.position;
                    this.hover(on_drag.slot(at), on_drag.pointer(at), cx);
                }),
            )
            .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                if !is_over {
                    this.hover(None, None, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, move |event, _, _| {
                pressed.set(on_down.slot(event.position));
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if matches!(event, ClickEvent::Keyboard(_)) {
                    // The slots have keys of their own.
                    return;
                }
                match aim.part(event.position()) {
                    Some(Part::Slot(slot)) => this.select_slot(slot, window, cx),
                    Some(Part::Center) => this.select_center(window, cx),
                    None => this.deselect(cx),
                }
            }))
            .on_drag(dragged, |dragged, _, _, cx| {
                let item = dragged.item();
                let icon = item.and_then(|item| item.icon.clone());
                let label = item.map(|item| item.label.clone().into());
                cx.new(|_| Ghost {
                    icon,
                    label: label.unwrap_or_default(),
                })
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedItem, window, cx| {
                let slot = on_drop.slot(window.mouse_position());
                if let Some((slot, item)) = slot.zip(dragged.item()) {
                    this.drop_on_slot(&item.id, slot, cx);
                }
            }))
            .children(look.map(|look| {
                // With its shadow the ring is larger than what is laid out.
                let out = px((ring::reach(&appearance) - half + 1.0) as f32);
                div().absolute().left(-out).top(-out).child(ring::ring(
                    &look,
                    Motion::default(),
                    shapes,
                    cx,
                ))
            }))
            .children(options)
            .reveal_on_tab();
        div().id("ring-menu").flex_none().child(ring).entry_menu_of(
            cx.weak_entity(),
            None,
            move |this, window, cx| this.right_click(&on_right, window, cx),
            |this, popup, window, cx| item_menu(popup, this, window, cx),
        )
    }

    /// Selects the item below the pointer, whose menu opens then. Beside the items there is none. A
    /// closed panel stays closed, because the ring would move over for it.
    fn right_click(&mut self, aim: &Aim, window: &mut Window, cx: &mut Context<Self>) {
        let slot = aim.slot(window.mouse_position());
        let has_item = |slot: &usize| {
            let page = self.page();
            page.is_some_and(|page| page.slots.get(*slot).is_some())
        };
        match slot.filter(has_item) {
            Some(slot) => {
                self.focus.focus(window, cx);
                self.flush(cx);
                self.slot = Some(slot);
                self.is_center = false;
                self.is_stale = true;
                if self.panel != Panel::Closed {
                    self.panel = Panel::Item;
                }
                cx.notify();
            }
            None => cx.stop_propagation(),
        }
    }

    /// Shows the page below the pointer, whose menu opens then. A closed panel stays closed here, too.
    fn right_click_page(&mut self, id: &PageId, cx: &mut Context<Self>) {
        let was_closed = self.panel == Panel::Closed;
        self.select_page(id, cx);
        if was_closed {
            self.panel = Panel::Closed;
        }
    }

    fn hover(
        &mut self,
        slot: Option<usize>,
        pointer: Option<deck_radial::Point>,
        cx: &mut Context<Self>,
    ) {
        if self.hovered != slot || self.pointer != pointer {
            self.hovered = slot;
            self.pointer = pointer;
            cx.notify();
        }
    }

    fn ring_key(
        &mut self,
        event: &KeyDownEvent,
        slots: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        let to_previous = builtin_keys::MOVE_ITEM_TO_PREVIOUS.pressed(stroke);
        match key {
            _ if builtin_keys::MOVE_ITEM_LEFT.pressed(stroke) => self.move_item(-1, cx),
            _ if builtin_keys::MOVE_ITEM_RIGHT.pressed(stroke) => self.move_item(1, cx),
            _ if to_previous || builtin_keys::MOVE_ITEM_TO_NEXT.pressed(stroke) => {
                let page = self.page_after(if to_previous { -1 } else { 1 });
                let item = self.item().map(|item| item.id.clone());
                if let Some((page, item)) = page.zip(item) {
                    self.drop_on_page(&item, &page, cx);
                }
            }
            _ if builtin_keys::UNDO_ITEM.pressed(stroke) => self.undo(cx),
            _ if stroke.modifiers.modified() => return,
            "delete" | "backspace" => self.remove_item(cx),
            "escape" if self.slot.is_some() || self.is_center => self.deselect(cx),
            "enter" | "space" => {
                if let Some(slot) = self.slot {
                    self.select_slot(slot, window, cx);
                } else if self.is_center {
                    self.select_center(window, cx);
                }
            }
            "pageup" | "pagedown" => {
                if let Some(page) = self.page_after(if key == "pageup" { -1 } else { 1 }) {
                    self.select_page(&page, cx);
                }
            }
            _ => {
                let Some(slot) = crate::ui::step(key, self.slot, slots) else {
                    return;
                };
                self.flush(cx);
                self.slot = Some(slot);
                self.is_center = false;
                // The highlight shows what the keys do until the mouse moves again.
                self.hover(None, None, cx);
                // An empty slot only asks what to do on Enter, so that the arrows can pass it.
                self.panel = Panel::Item;
                self.is_stale = true;
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    /// What can be done with the ring right now.
    fn hint(&self, menu: &RadialMenu, index: usize, cx: &App) -> Div {
        let has_pages = menu.pages.len() > 1;
        let mut lines = Vec::<SharedString>::new();
        if menu.pages[index].slots.items().next().is_none() {
            lines.push("Click a slot to add an action.".into());
        } else if self.item().is_some() {
            let works = |key: &BuiltinKey| !builtin_keys::are_replaced(key.keys, cx);
            lines = item_hints(has_pages, works);
        } else if has_pages {
            lines.push("Click a slot to edit it. Drag to swap, or drop on a page to move.".into());
        } else {
            lines.push("Click a slot to edit it. Drag to swap.".into());
        }
        div()
            .max_w(u(ring_side() as f32))
            // Two lines, so that nothing moves when it changes.
            .h(u(32.0))
            .text_center()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(cx.tokens().text_secondary)
            .children(lines.into_iter().map(|line| div().child(line)))
    }

    // The pages

    /// What can be done with a page.
    fn page_menu(
        popup: PopupMenu,
        this: &WeakEntity<Self>,
        id: &PageId,
        (index, count): (usize, usize),
        is_initial: bool,
    ) -> PopupMenu {
        let does =
            |item: PopupMenuItem,
             run: fn(&mut Self, &PageId, usize, &mut Window, &mut Context<Self>)| {
                let (this, id) = (this.clone(), id.clone());
                item.on_click(move |_, window, cx| {
                    // Fails when the window is closing.
                    let _ = this.update(cx, |this, cx| run(this, &id, index, window, cx));
                })
            };
        popup
            .item(does(
                PopupMenuItem::new("Rename\u{2026}"),
                |this, id, _, window, cx| this.rename_page(id, window, cx),
            ))
            .item(does(
                PopupMenuItem::new("Set as initial page").disabled(is_initial),
                |this, id, _, _, cx| {
                    this.select_page(id, cx);
                    this.edit_page(
                        |library, menu, page| library.set_initial_page(menu, page),
                        cx,
                    );
                },
            ))
            .item(does(
                PopupMenuItem::new("Move left").disabled(index == 0),
                |this, id, index, _, cx| this.move_page(id, index.saturating_sub(1), cx),
            ))
            .item(does(
                PopupMenuItem::new("Move right").disabled(index + 1 == count),
                |this, id, index, _, cx| this.move_page(id, index + 1, cx),
            ))
            .item(does(
                PopupMenuItem::new("Duplicate"),
                |this, id, _, _, cx| {
                    this.select_page(id, cx);
                    this.duplicate_page(cx);
                },
            ))
            .separator()
            .item(does(
                PopupMenuItem::new("Delete").danger().disabled(count == 1),
                |this, id, _, window, cx| {
                    this.select_page(id, cx);
                    this.ask_to_delete_page(window, cx);
                },
            ))
    }

    /// The pages: the dots of the ring, large enough for a name and for dropping items on them.
    fn pages(&self, menu: &RadialMenu, current: usize, cx: &mut Context<Self>) -> Div {
        let tokens = cx.tokens().clone();
        let count = menu.pages.len();
        let initial = menu.start_index();
        let pages = menu.pages.iter().enumerate().map(|(index, page)| {
            let is_current = index == current;
            if is_current && self.is_renaming {
                return div()
                    .w(u(140.0))
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.keep_page_name(window, cx);
                        }
                    }))
                    .child(self.input(Field::PageName, "Name of the page").small())
                    .into_any_element();
            }
            let is_initial = initial == index;
            let name = page_name(menu, index);
            let (id, dropped_on, before) = (page.id.clone(), page.id.clone(), index);
            let dragged = DraggedPage {
                id: page.id.clone(),
                name: name.clone(),
            };
            let (selected, of) = (page.id.clone(), page.id.clone());
            let (fill, edge) = (tokens.selected, tokens.accent);
            let (rest, hovered) = if is_current {
                (tokens.selected, tokens.selected_hover)
            } else {
                (tokens.raised, tokens.pressed)
            };
            div()
                .id(("page", index))
                .role(Role::Tab)
                .aria_label(name.clone())
                .aria_selected(is_current)
                .test_support()
                .tab_index(0)
                .h(u(26.0))
                .max_w(u(140.0))
                .px(u(10.0))
                .flex()
                .items_center()
                .gap(u(5.0))
                .rounded_full()
                .border_1()
                .border_color(tokens.separator)
                .bg(rest)
                .text_size(u(text::SMALL))
                .text_color(if is_current {
                    tokens.text
                } else {
                    tokens.text_secondary
                })
                .hover(|style| style.bg(hovered))
                .focus_visible(|style| style.border_color(edge))
                .when(is_initial && count > 1, |this| {
                    this.child(icon("flag", 11.0, tokens.accent_text))
                        .steady_tooltip(|window, cx| Tooltip::new("Opens first").build(window, cx))
                })
                .child(div().min_w_0().truncate().child(name))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.rename_page(&id, window, cx);
                    } else {
                        this.select_page(&id, cx);
                        // The pages stay where they are, so the second click is for this one.
                        this.clicked = this.arrangement();
                    }
                }))
                .drag_over::<DraggedItem>(move |style, _, _, _| style.bg(fill).border_color(edge))
                .on_drop(cx.listener(move |this, dragged: &DraggedItem, _, cx| {
                    if let Some(item) = dragged.item() {
                        this.drop_on_page(&item.id, &dropped_on, cx);
                    }
                }))
                .drag_over::<DraggedPage>(move |style, _, _, _| style.border_color(edge))
                .on_drop(cx.listener(move |this, dragged: &DraggedPage, _, cx| {
                    this.move_page(&dragged.id, before, cx);
                }))
                .on_drag(dragged, |dragged, _, _, cx| {
                    cx.new(|_| Ghost {
                        icon: None,
                        label: dragged.name.clone(),
                    })
                })
                .entry_menu_of(
                    cx.weak_entity(),
                    None,
                    move |this, _, cx| this.right_click_page(&selected, cx),
                    move |this, popup, _, _| {
                        let this = this.downgrade();
                        Self::page_menu(popup, &this, &of, (index, count), is_initial)
                    },
                )
                .into_any_element()
        });
        let pages: Vec<_> = pages.collect();
        let (this, of) = (cx.weak_entity(), menu.pages[current].id.clone());
        let more = "More for this page";
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(u(4.0))
            .children(pages)
            .child(
                Button::new("page-menu")
                    .ghost()
                    .small()
                    .icon(icon("ellipsis", 15.0, tokens.text_secondary))
                    .tooltip(more)
                    .accessibility_label(more)
                    .dropdown_menu(move |popup, _, _| {
                        Self::page_menu(popup, &this, &of, (current, count), initial == current)
                    }),
            )
            .child(
                self.small_button("add-page", "plus", "Add a page", cx, |this, _, cx| {
                    this.add_page(cx);
                }),
            )
    }

    fn slot_counter(&self, menu: &RadialMenu, index: usize, cx: &mut Context<Self>) -> Div {
        let page = &menu.pages[index];
        let slots = page.slots.len();
        let can_shrink = slots > 1 && page.slots.get(slots - 1).is_none();
        let fewer = match slots {
            1 => "A page has at least one slot",
            _ if can_shrink => "Fewer slots",
            _ => "Empty the last slot first",
        };
        let can_grow = slots < MAX_SLOTS;
        let more = if can_grow {
            "More slots"
        } else {
            "A page has at most 9 slots"
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(4.0))
            .text_size(u(text::SMALL))
            .text_color(cx.tokens().text_secondary)
            .whitespace_nowrap()
            .child(self.small_button_if(
                can_shrink,
                "fewer",
                "minus",
                fewer,
                cx,
                move |this, _, cx| this.resize_page(slots - 1, cx),
            ))
            .child(
                div()
                    .min_w(u(48.0))
                    .text_center()
                    .child(format!("{slots} slot{}", if slots == 1 { "" } else { "s" })),
            )
            .child(
                self.small_button_if(can_grow, "more", "plus", more, cx, move |this, _, cx| {
                    this.resize_page(slots + 1, cx)
                }),
            )
    }

    fn ask_to_delete_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.page().map_or(0, |page| page.slots.items().count());
        if count == 0 {
            self.delete_page(cx);
            return;
        }
        let text = match count {
            1 => "The item on it is deleted as well.".to_owned(),
            count => format!("The {count} items on it are deleted as well."),
        };
        self.ask("Delete this page?", text, window, cx, |this, cx| {
            this.delete_page(cx)
        });
    }

    fn ask_to_delete_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu() else {
            return;
        };
        let id = menu.id.clone();
        let text = format!("\"{}\" is deleted with all of its pages.", menu.name);
        self.ask("Delete this menu?", text, window, cx, move |this, cx| {
            this.delete_menu(&id, cx);
        });
    }

    fn ask(
        &self,
        title: &'static str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let this = cx.weak_entity();
        confirm(title, text, "Delete", window, cx, move |_, cx| {
            // Fails when the window closes.
            let _ = this.update(cx, |this, cx| run(this, cx));
        });
    }

    // The panel

    fn panel_view(&self, menu: &RadialMenu, room: Room, cx: &mut Context<Self>) -> Div {
        let is_list = matches!(self.panel, Panel::Actions | Panel::Icons);
        let content = match (self.panel, self.item()) {
            (Panel::Actions, _) => self.action_list(cx),
            (Panel::Icons, Some(_)) => self.icon_list(cx),
            (Panel::Center, _) => self.center_panel(menu, cx),
            (_, Some(item)) => self.item_panel(menu, item, cx),
            _ => self.empty_panel(cx),
        };
        let is_beside = room > Room::Ring;
        // A list scrolls by itself and needs a height for that.
        let has_height = is_beside || self.is_sheet;
        let scrolls = has_height && !is_list;
        let panel = div()
            .id("panel")
            .test_support()
            .flex()
            .flex_col()
            .w_full()
            .when(has_height, |this| this.h_full().p(u(INSET)))
            .when(!has_height, |this| this.p(u(INSET - MARGIN)))
            .when(scrolls, |this| {
                this.overflow_y_scroll().track_scroll(&self.panel_scroll)
            })
            // The keyboard was on the ring, which is not there now.
            .when(!is_beside && self.is_sheet, |this| {
                this.track_focus(&self.focus)
            })
            .child(content);
        div()
            .relative()
            .child(panel)
            .map(|this| {
                if is_beside {
                    this.w(u(self.panel_drawn)).flex_none()
                } else {
                    this.w_full()
                }
            })
            .when(has_height, |this| this.h_full())
            .when(scrolls, |this| this.vertical_scrollbar(&self.panel_scroll))
    }

    /// The panel or the menus beside the ring, which moves over to make room for them. This is also there
    /// without them, to move the ring back.
    fn beside_ring(
        &self,
        id: &'static str,
        width: f32,
        part: Option<Div>,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let rem = cx.global::<gpui_kit::component::Theme>().font_size;
        let wide = u(width).to_pixels(rem) + px(1.0);
        let share = if part.is_some() { 1.0 } else { 0.0 };
        div()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .children(part.map(|part| part.flex().h_full().w(wide)))
            .with_spring(
                id,
                SpringAnimation::new(MAKE_ROOM).to(share),
                move |this, share| this.w(wide * share.clamp(0.0, 1.0)),
            )
    }

    /// The first line of the panel and of the settings of a menu, with an arrow that leads back.
    fn panel_header(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        back: &'static str,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(4.0))
            .h(u(24.0))
            // The arrow lines up with what is below it, not its button.
            .child(
                self.small_button(id, "arrow-left", back, cx, run)
                    .flex_none()
                    .ml(u(-5.0)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(u(text::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.tokens().text)
                    .child(title.into()),
            )
    }

    /// The button with the action of an item or the middle.
    fn action_button(&self, title: String, cx: &mut Context<Self>) -> Button {
        let width = self.panel_drawn - 2.0 * INSET;
        choice_button("action", "Action", title.into(), width, cx).on_click(cx.listener(
            |this, _, window, cx| {
                this.show(Panel::Actions, window, cx);
            },
        ))
    }

    /// A slot without an item, which the arrow keys can be on.
    fn empty_panel(&self, cx: &mut Context<Self>) -> Div {
        let button = self.action_button("Choose an action".to_owned(), cx);
        div()
            .flex()
            .flex_col()
            .gap(u(16.0))
            .child(self.panel_header("back", "Empty slot", "Back", cx, Self::back))
            .child(row("Action", button, None, cx))
    }

    fn center_panel(&self, menu: &RadialMenu, cx: &mut Context<Self>) -> Div {
        let commands = &Services::global(cx).commands;
        let title = match &menu.center {
            None => choices::cancel().title,
            Some(action) => choices::title_of(action, commands).unwrap_or_else(|id| id),
        };
        let when = match menu.activation {
            Activation::Hold => "Runs when you let go without pointing at an item.",
            Activation::Tap => "Runs when you click in the middle of the ring.",
        };
        let button = self.action_button(title, cx);
        div()
            .flex()
            .flex_col()
            .gap(u(16.0))
            .child(self.panel_header("back", "Middle", "Back", cx, Self::back))
            .child(row("Action", button, Some(when.into()), cx))
    }

    fn item_panel(&self, menu: &RadialMenu, item: &RadialItem, cx: &mut Context<Self>) -> Div {
        let tokens = cx.tokens().clone();
        let services = Services::global(cx);
        let command = services.commands.get(item.action.command.as_str());
        let title = choices::title_of(&item.action, &services.commands);
        let (title, hint) = match title {
            Ok(title) => (title, None),
            Err(id) => (
                id,
                Some("Nothing has this name right now, so the item cannot be picked.".into()),
            ),
        };
        let theme = cx.global::<gpui_kit::component::Theme>();
        let (rem, mono) = (theme.font_size, theme.mono_font_family.clone());
        let shown = match &item.icon {
            Some(it) if ring::exists(it) => symbol(it, u(18.0).to_pixels(rem).into(), tokens.text),
            _ => icon("image-plus", 18.0, tokens.text_tertiary).into_any_element(),
        };
        // Most commands take nothing, and the row would only be a riddle.
        let takes_arguments = command.is_some_and(|it| arguments_form(&it.subtitle).is_some())
            || !item.action.args.is_null()
            || self.arguments_error.is_some()
            || matches!(self.typing, Some((Field::Arguments, _)));
        let arguments = takes_arguments.then(|| {
            let error = self.arguments_error.clone().map(|error| {
                div()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.danger)
                    .child(error)
            });
            let input = self.input(Field::Arguments, "Arguments").font_family(mono);
            row("Arguments", input, None, cx).children(error)
        });
        let action = self.action_button(title, cx);
        let page = (menu.pages.len() > 1).then(|| row("Page", self.page_of(menu, cx), None, cx));
        div()
            .flex()
            .flex_col()
            .gap(u(16.0))
            .child(self.panel_header("back", "Item", "Back", cx, Self::back))
            .child(row(
                "Icon and label",
                div()
                    .w_full()
                    .flex()
                    .gap(u(8.0))
                    .child(
                        Button::new("icon")
                            .outline()
                            .child(shown)
                            .tooltip("Choose an icon")
                            .accessibility_label("Choose an icon")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show(Panel::Icons, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.input(Field::Label, "Label")),
                    ),
                None,
                cx,
            ))
            .child(row("Action", action, hint, cx))
            .children(arguments)
            .children(page)
            .child(row("Color", self.swatches(Colored::Item, cx), None, cx))
            .child(line(
                "Can be picked",
                Switch::new("enabled")
                    .checked(item.enabled)
                    .accessibility_label("Can be picked")
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit_item(|item| item.enabled = on, cx);
                    })),
                cx,
            ))
            .child(
                buttons()
                    .child(
                        Button::new("copy-item")
                            .outline()
                            .small()
                            .named("Duplicate")
                            .on_click(cx.listener(|this, _, _, cx| this.duplicate_item(cx))),
                    )
                    .child(
                        Button::new("remove-item")
                            .outline()
                            .small()
                            .named("Remove")
                            .on_click(cx.listener(|this, _, _, cx| this.remove_item(cx))),
                    ),
            )
    }

    /// The page of the selected item. Another one moves it there.
    fn page_of(&self, menu: &RadialMenu, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let index = self.page.as_ref().and_then(|page| menu.page_index(page));
        let shown = page_name(menu, index.unwrap_or(0));
        let width = self.panel_drawn - 2.0 * INSET;
        choice_button("move-to-page", "Move to page", shown, width, cx).dropdown_menu(
            move |popup, _, cx| match this.upgrade() {
                Some(this) => pages_menu(popup, &this, cx),
                None => popup,
            },
        )
    }

    fn swatches(&self, of: Colored, cx: &mut Context<Self>) -> SwatchRow {
        let current = self.color(of);
        let (id, name, focus) = match of {
            Colored::Menu => ("highlight", "Highlight", &self.menu_color_focus),
            Colored::Item => ("color", "Color", &self.item_color_focus),
        };
        // As on the ring, which is always dark.
        let dark = true;
        let own: Vec<_> = Accent::presets()
            .iter()
            .map(|preset| preset.color(dark))
            .collect();
        let colors: Vec<_> = (Accent::presets().iter())
            .zip(&own)
            .map(|(preset, own)| (preset.title().into(), color(*own)))
            .collect();
        let selected = match current {
            None => Some(0),
            Some(current) => own.iter().position(|own| *own == current).map(|at| at + 1),
        };
        let featured = colors.iter().map(|(_, color)| *color).collect();
        let this = cx.weak_entity();
        SwatchRow {
            swatches: Swatches::new(id, name, colors, selected)
                .follow("Same as the app")
                .track_focus(focus)
                .on_change(move |index, _, cx| {
                    let picked = index.checked_sub(1).and_then(|at| own.get(at)).copied();
                    // Fails when the window is closing.
                    let _ = this.update(cx, |this, cx| this.set_color(of, picked, cx));
                }),
            picker: self.fields.color(of).clone(),
            custom: current.filter(|_| selected.is_none()).map(color),
            featured,
        }
    }

    /// The option of a menu's shortcut to work with more modifiers held.
    fn render_more_modifiers(
        &self,
        menu: &RadialMenu,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let own = super::binding_of(&menu.id);
        let more = match menu.activation {
            Activation::Hold => {
                MoreModifiers::of_held(&own, menu.shortcut, menu.more_modifiers, None, cx)
            }
            Activation::Tap => MoreModifiers::of(&own, menu.shortcut, menu.more_modifiers, cx),
        };
        let more = more?.on_change(cx.listener(|this, on: &bool, _, cx| {
            let on = *on;
            this.edit_menu(|menu| menu.more_modifiers = on, cx);
        }));
        Some(div().text_size(u(text::BODY)).child(more))
    }

    /// Everything about a menu that is not on the ring.
    fn settings_of(&self, menu: &RadialMenu, cx: &mut Context<Self>) -> Div {
        let tokens = cx.tokens().clone();
        let this = cx.entity();
        let segments = |id: &'static str,
                        title: &'static str,
                        options: &[&'static str],
                        selected: usize,
                        pick: fn(&mut RadialMenu, usize)| {
            let this = this.clone();
            let options = options.iter().map(|option| (*option).into()).collect();
            Segmented::new(id, title, options, Some(selected)).on_change(move |index, _, cx| {
                this.update(cx, |this, cx| {
                    this.edit_menu(|menu| pick(menu, index), cx);
                });
            })
        };
        let activation = segments(
            "activation",
            "How the shortcut works",
            &["Hold", "Tap"],
            usize::from(menu.activation == Activation::Tap),
            |menu, index| {
                menu.activation = [Activation::Hold, Activation::Tap][index];
            },
        );
        let paging = segments(
            "paging",
            "After the last page",
            &["Start over", "Stop"],
            usize::from(menu.paging == Paging::Clamp),
            |menu, index| menu.paging = [Paging::Wrap, Paging::Clamp][index],
        );
        let place = self.place_of(menu, cx);
        let how = match menu.activation {
            Activation::Hold => "Open while the keys are down. Letting go picks the item.",
            // The menu never has the keyboard, so Escape has to come from the shortcuts service.
            Activation::Tap if Services::global(cx).shortcuts.can_capture() => {
                "Stays open until you click an item. Escape or a right click closes it."
            }
            Activation::Tap => {
                "Stays open until you click an item. A right click or the same keys close it."
            }
        };
        let shortcut = (self.shortcut.as_ref())
            .filter(|(of, _)| *of == menu.id)
            .map(|(_, field)| field.clone());
        let size = (self.sizing.as_ref()).map_or(size_of(&menu.appearance), |(size, _)| *size);
        div()
            .flex()
            .flex_col()
            .gap(u(16.0))
            .child(row("Name", self.input(Field::MenuName, "Name"), None, cx))
            .child(row(
                "Shortcut",
                div().min_w_0().children(shortcut),
                None,
                cx,
            ))
            .children(self.render_more_modifiers(menu, cx))
            .child(row("Activation", activation, Some(how.into()), cx))
            // There is nothing to choose between with one page.
            .when(menu.pages.len() > 1, |this| {
                this.child(row("After the last page", paging, None, cx))
            })
            .child(row("Where it opens", place, None, cx))
            .child(row(
                "Size",
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(div().flex_1().child(crate::ui::wheel_slider(
                        &self.fields.size,
                        0.01,
                        Slider::new(&self.fields.size).accessibility_label("Size"),
                        cx,
                    )))
                    .child(
                        div()
                            .w(u(44.0))
                            .text_right()
                            .text_color(tokens.text_secondary)
                            .child(percent(size)),
                    ),
                None,
                cx,
            ))
            .child(line(
                "Labels of all items",
                Switch::new("labels")
                    .checked(menu.appearance.labels)
                    .accessibility_label("Labels of all items")
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit_menu(|menu| menu.appearance.labels = on, cx);
                    })),
                cx,
            ))
            .child(row("Highlight", self.swatches(Colored::Menu, cx), None, cx))
            .child(
                buttons()
                    .justify_between()
                    .child(
                        Button::new("copy-menu")
                            .outline()
                            .small()
                            .named("Duplicate")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.duplicate_menu(window, cx);
                            })),
                    )
                    .child(
                        Button::new("delete-menu")
                            .outline()
                            .small()
                            .child(
                                div()
                                    .text_size(u(text::BODY))
                                    .text_color(tokens.danger)
                                    .child("Delete"),
                            )
                            .accessibility_label("Delete")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.ask_to_delete_menu(window, cx);
                            })),
                    ),
            )
    }

    /// Where the menu opens. The names are too long for buttons next to each other.
    fn place_of(&self, menu: &RadialMenu, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const PLACES: [(Option<OpenAt>, &str); 4] = [
            (None, "Same as in the settings"),
            (Some(OpenAt::Pointer), "At the pointer"),
            (Some(OpenAt::ScreenCenter), "Middle of the screen"),
            (Some(OpenAt::LastPosition), "Where the last menu was"),
        ];
        let (this, current) = (cx.weak_entity(), menu.open_at);
        let shown = (PLACES.iter()).find(|(place, _)| *place == current);
        let shown = shown.map_or("", |(_, name)| *name);
        let width = MENUS - 2.0 * INSET;
        choice_button("place", "Where it opens", shown.into(), width, cx).dropdown_menu(
            move |popup, _, _| {
                PLACES.into_iter().fold(popup, |popup, (place, name)| {
                    let this = this.clone();
                    let entry = PopupMenuItem::new(name).checked(place == current);
                    popup.item(entry.on_click(move |_, _, cx| {
                        // Fails when the window is closing.
                        let _ = this.update(cx, |this, cx| {
                            this.edit_menu(|menu| menu.open_at = place, cx);
                        });
                    }))
                })
            },
        )
    }

    /// Moves in the list that is open. `false` leaves the key to the search field.
    fn move_choice(
        &mut self,
        key: &str,
        count: usize,
        columns: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_free = self.is_search_over(cx);
        let Some(next) = next_choice(key, self.choice, count, columns, is_free) else {
            return false;
        };
        if self.choice != next {
            self.choice = next;
            (self.list).scroll_to_item(next / columns, ScrollStrategy::Center);
            cx.notify();
        }
        true
    }

    fn moves<A: Action>(
        &self,
        key: &'static str,
        count: usize,
        columns: usize,
        cx: &Context<Self>,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static + use<A> {
        let this = cx.weak_entity();
        move |_, _, cx| {
            // Fails when the window is closing.
            let moved = this.update(cx, |this, cx| this.move_choice(key, count, columns, cx));
            if moved.unwrap_or(false) {
                cx.stop_propagation();
            }
        }
    }

    /// A list with a search field. Enter takes the entry that the arrows are on.
    fn list_panel(
        &self,
        title: &'static str,
        columns: usize,
        count: usize,
        list: AnyElement,
        nothing: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if event.keystroke.modifiers.modified() {
                    return;
                }
                if key == "escape" {
                    cx.stop_propagation();
                    this.back(window, cx);
                    return;
                }
                if this.move_choice(key, count, columns, cx) {
                    cx.stop_propagation();
                }
            }))
            // The search field would take these before any key is heard.
            .capture_action(self.moves::<MoveLeft>("left", count, columns, cx))
            .capture_action(self.moves::<MoveRight>("right", count, columns, cx))
            .capture_action(self.moves::<MoveHome>("home", count, columns, cx))
            .capture_action(self.moves::<MoveEnd>("end", count, columns, cx))
            .capture_action(self.moves::<MovePageUp>("pageup", count, columns, cx))
            .capture_action(self.moves::<MovePageDown>("pagedown", count, columns, cx))
            .child(self.panel_header("back", title, "Back", cx, Self::back))
            .child(SearchField::new("search", &self.fields.search, title))
            .child(if count == 0 {
                div()
                    .p(u(12.0))
                    .text_size(u(text::BODY))
                    .text_color(cx.tokens().text_tertiary)
                    .child(nothing)
                    .into_any_element()
            } else {
                list
            })
    }

    fn action_list(&self, cx: &mut Context<Self>) -> Div {
        let (actions, choice, this) = (self.actions.clone(), self.choice, cx.entity());
        let count = actions.len();
        let list = uniform_list("actions", count, move |range, _, _| {
            range
                .filter_map(|index| {
                    let action = actions.get(index)?;
                    let this = this.clone();
                    let row = ListRow::new(("action", index), action.title.clone())
                        .subtitle(action.detail.clone())
                        .icon(action.icon.clone().unwrap_or_else(|| "zap".into()))
                        .height(ROW)
                        .reveals()
                        .selected(index == choice)
                        .position(index, actions.len())
                        .on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| this.choose(index, window, cx));
                        });
                    Some(row)
                })
                .collect()
        });
        let list = list.track_scroll(&self.list).flex_1().min_h_0();
        self.list_panel(
            "What should it do?",
            1,
            count,
            list.into_any_element(),
            "No command is called that.",
            cx,
        )
    }

    fn icon_list(&self, cx: &mut Context<Self>) -> Div {
        let (icons, choice, this) = (self.icons.clone(), self.choice, cx.entity());
        let count = icons.len();
        let current = self.item().and_then(|item| {
            let icon = &item.icon;
            icons.iter().position(|it| it == icon)
        });
        let list = uniform_list("icons", count.div_ceil(COLUMNS), move |range, _, cx| {
            let tokens = cx.tokens();
            let rem = cx.global::<gpui_kit::component::Theme>().font_size;
            let length: f64 = u(18.0).to_pixels(rem).into();
            range
                .map(|line| {
                    let first = line * COLUMNS;
                    let cells = (first..(first + COLUMNS).min(icons.len())).map(|index| {
                        let shown = &icons[index];
                        let name: SharedString = match shown {
                            None => "No icon".into(),
                            Some(Icon::Lucide(name)) => name.replace('-', " ").into(),
                            Some(Icon::Emoji(emoji)) => emoji.clone().into(),
                        };
                        let picture = match shown {
                            None => icon("ban", 18.0, tokens.text_tertiary).into_any_element(),
                            Some(shown) => symbol(shown, length, tokens.text),
                        };
                        let is_current = current == Some(index);
                        let this = this.clone();
                        let (hovered, pressed) = (tokens.hovered, tokens.pressed);
                        div()
                            .id(("icon", index))
                            .role(Role::ListBoxOption)
                            .aria_label(name.clone())
                            .aria_selected(is_current)
                            .test_support()
                            // As many as fit, in a panel of any width.
                            .w(relative(1.0 / COLUMNS as f32))
                            .h(u(36.0))
                            .border_2()
                            .border_color(tokens.accent.opacity(f32::from(is_current)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(radius::CONTROL))
                            .when(index == choice, |this| this.bg(tokens.selected))
                            .hover(|style| style.bg(hovered))
                            .active(|style| style.bg(pressed))
                            .child(picture)
                            .steady_tooltip(move |window, cx| {
                                Tooltip::new(name.clone()).build(window, cx)
                            })
                            .on_click(move |_, window, cx| {
                                this.update(cx, |this, cx| this.choose(index, window, cx));
                            })
                    });
                    div()
                        .w_full()
                        .flex()
                        .h(u(38.0))
                        .children(cells.collect::<Vec<_>>())
                })
                .collect()
        });
        let list = list.track_scroll(&self.list).flex_1().min_h_0();
        self.list_panel(
            "Icon",
            COLUMNS,
            count,
            list.into_any_element(),
            "No icon is called that. You can also paste an emoji here.",
            cx,
        )
    }

    // The whole

    /// What is wrong with the mouse, which only shows once a menu is open.
    fn warning(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let problems = Services::global(cx).diagnostics.of(ServiceId::Radial);
        let problem = problems.into_iter().next()?;
        let tokens = cx.tokens();
        let text = [Some(problem.problem), problem.fix];
        let text = text.into_iter().flatten().collect::<Vec<_>>().join(" ");
        Some(
            div()
                .id("warning")
                .test_support()
                .flex()
                .items_start()
                .gap(u(8.0))
                .p(u(10.0))
                .rounded(px(radius::CONTROL))
                .bg(tokens.raised)
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(tokens.text_secondary)
                .child(icon("info", 14.0, tokens.text_secondary))
                .child(div().flex_1().min_w_0().child(text))
                .into_any_element(),
        )
    }

    fn first_use(&self, cx: &mut Context<Self>) -> EmptyState {
        EmptyState::new(
            Self::ICON,
            "No radial menus yet",
            "A shortcut opens a ring of up to nine actions around the pointer, over any \
             application. Point at one to run it, and turn the wheel for more pages.",
        )
        .action(
            div()
                .flex()
                .gap(u(8.0))
                .child(
                    page_action(
                        "starter",
                        "Start with a ready menu",
                        None,
                        Weight::Main,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let menu = choices::starter(&Services::global(cx).commands);
                        this.add_menu(menu, window, cx);
                    })),
                )
                .child(
                    Button::new("empty")
                        .outline()
                        .named("Empty menu")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_empty_menu(window, cx);
                        })),
                ),
        )
    }

    /// The way back for a removed item.
    fn undo_bar(&self, cx: &mut Context<Self>) -> Option<UndoBar> {
        let removed = &self.removed.as_ref()?.what;
        let undo = cx.listener(|this, _, _, cx| this.undo(cx));
        let bar = UndoBar::new(&removed.item.label, "the item", undo);
        Some(bar.on_close(cx.listener(|this, _, _, cx| {
            this.removed = None;
            cx.notify();
        })))
    }

    fn try_it(&self, cx: &App) {
        let Some(menu) = &self.menu else {
            return;
        };
        let services = Services::global(cx);
        if let Err(error) = services.radial.open(menu, self.page.clone()) {
            services.notify.error("The radial menu did not open", error);
        }
    }
}

/// Whether [`RadialPage::warning`] has something to say.
fn has_warning(cx: &App) -> bool {
    let problems = Services::global(cx).diagnostics.of(ServiceId::Radial);
    !problems.is_empty()
}

/// The button of the mouse that goes back.
const BACK: MouseButton = MouseButton::Navigate(NavigationDirection::Back);

fn is_escape(event: &KeyDownEvent) -> bool {
    event.keystroke.key == "escape" && !event.keystroke.modifiers.modified()
}

/// Fills the rest of a column with something that scrolls, and shows where it is.
fn scrolling(
    content: impl StatefulInteractiveElement + Styled + IntoElement,
    scroll: &ScrollHandle,
    cx: &App,
) -> impl IntoElement {
    let (separator, at) = (cx.tokens().separator, scroll.clone());
    div()
        .flex_1()
        .min_h_0()
        .relative()
        // The line has the last pixel above what scrolls, so that nothing shows through it.
        .mt(px(-1.0))
        .pt(px(1.0))
        .child(content.size_full().overflow_y_scroll().track_scroll(scroll))
        // Something is cut off below the title. Where it was scrolled to is known by now.
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    if at.offset().y < px(0.0) {
                        window.paint_quad(fill(bounds, separator));
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(1.0)),
        )
        .vertical_scrollbar(scroll)
}

impl Render for RadialPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.is_stale {
            // The fields are views of their own and must not change while this one is drawn.
            cx.defer_in(window, |this, window, cx| {
                if this.is_stale {
                    this.load(window, cx);
                }
            });
        }
        if std::mem::take(&mut self.wants_list) {
            // After the question, which gives the keyboard back to a button that is gone.
            cx.defer_in(window, |this, window, cx| this.focus_list(window, cx));
        }
        let page = PageScaffold::new(Self::TITLE);
        match &self.problem {
            None => {}
            Some(ServiceError::Starting(_)) => {
                let starting = EmptyState::new(
                    Self::ICON,
                    "Radial menus are starting",
                    "This takes a moment.",
                );
                return page.content(starting);
            }
            Some(problem) => {
                let (text, fix) = match problem {
                    ServiceError::Unavailable { problem, fix, .. } => {
                        (problem.clone(), fix.clone())
                    }
                    other => (sentence(&other.to_string()), None),
                };
                let title = "Radial menus are not available";
                return page.content(Unavailable::new(title, text).fix(fix));
            }
        }
        let Some(menu) = self.menu().cloned() else {
            return page.content(self.first_use(cx));
        };
        let settings = self.small_button(
            "settings",
            "settings-2",
            "Settings for all radial menus",
            cx,
            |_, _, cx| {
                let setting = Some("radial.open_at".to_owned());
                Services::global(cx).request(Request::OpenSetting(setting));
            },
        );
        let try_it = page_action("try", "Try it", None, Weight::Main, false, cx)
            .tooltip("Opens the menu as its shortcut does")
            .on_click(cx.listener(|this, _, _, cx| {
                this.flush(cx);
                this.try_it(cx);
            }));

        let room = Room::of(page_width(window));
        let (width, has_menus) = panel_in(room, page_width(window), self.panel_width);
        self.panel_drawn = width;
        let page = if room == Room::Ring {
            page.action(self.menu_picker(&menu, cx))
        } else {
            page
        };
        let page = page.action(settings).action(try_it);
        // The parts of the page that have a way back of their own come first.
        let whole = div()
            .id("radial")
            .test_support()
            .size_full()
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if event.click_count < 2 {
                    this.clicked = this.arrangement();
                } else if this.clicked != this.arrangement() {
                    // The first click moved something else under the pointer.
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if is_escape(event) {
                    this.leave(window, cx);
                }
            }))
            .on_mouse_down(
                BACK,
                cx.listener(|this, _, window, cx| this.leave(window, cx)),
            );
        let panel = (self.panel != Panel::Closed).then(|| self.panel_view(&menu, room, cx));
        let (panel, sheet) = if room == Room::Ring && self.is_sheet {
            (None, panel)
        } else {
            (panel, None)
        };
        if let Some(sheet) = sheet {
            return page.content(whole.child(sheet));
        }
        let separator = cx.tokens().separator;
        let stage = div()
            .id("stage")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.stage_scroll)
            .flex()
            .flex_col()
            .gap(u(16.0))
            .p(u(MARGIN));
        let ring = self.stage(&menu, window, cx);
        let with_undo = |stage: AnyElement, bar: Option<UndoBar>| {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(stage)
                .vertical_scrollbar(&self.stage_scroll)
                .children(bar)
        };
        if room == Room::Ring {
            let below = match panel {
                Some(panel) => panel.into_any_element(),
                None => self.column(&menu, room, cx),
            };
            let stage = stage
                .child(ring.flex_none().pt(u(8.0)))
                .children(self.warning(cx))
                .child(div().h(px(1.0)).flex_none().bg(separator))
                .child(div().flex_none().child(below));
            let bar = self.undo_bar(cx);
            return page.content(whole.child(with_undo(stage.into_any_element(), bar)));
        }
        let stage = stage.child(ring.my_auto()).children(self.warning(cx));
        let bar = self.undo_bar(cx);
        let line = || div().w(px(1.0)).h_full().flex_none().bg(separator);
        let this = cx.weak_entity();
        let edge = |side, cx: &App| {
            let this = this.clone();
            let edge = PaneEdge {
                id: "panel-edge".into(),
                label: "Width of the panel".into(),
                focus: self.edge_focus.clone(),
                side,
                width,
                limits: panel_limits(page_width(window)),
                usual: room.usual(),
            };
            let resize = move |width, _: &mut Window, cx: &mut App| {
                // Fails when the window is closing.
                let _ = this.update(cx, |this, cx| this.widen(width, cx));
            };
            pane_edge(edge, resize, cx)
        };
        // Without room for both, the ring stays where it is, and the panel is in the column.
        if room == Room::Column {
            let (column, line) = match panel {
                Some(panel) => (panel.into_any_element(), edge(PaneSide::Left, cx)),
                None => (self.column(&menu, room, cx), line().into_any_element()),
            };
            return page.content(
                (whole.flex())
                    .child(column)
                    .child(line)
                    .child(with_undo(stage.into_any_element(), bar)),
            );
        }
        // A wide panel takes the room of the menus, which are back once it is closed.
        let column = (panel.is_none() || has_menus)
            .then(|| div().child(self.column(&menu, room, cx)).child(line()));
        let panel = panel.map(|panel| div().child(edge(PaneSide::Right, cx)).child(panel));
        page.content(
            whole
                .flex()
                .child(self.beside_ring("menus-room", MENUS, column, cx))
                .child(with_undo(stage.into_any_element(), bar))
                .child(self.beside_ring("panel-room", width, panel, cx)),
        )
    }
}

/// What can be done with the selected menu, as in its settings.
fn menu_items(popup: PopupMenu, this: &Entity<RadialPage>) -> PopupMenu {
    popup
        .item(does(
            this,
            PopupMenuItem::new("Duplicate"),
            |this, window, cx| {
                this.duplicate_menu(window, cx);
            },
        ))
        .separator()
        .item(does(
            this,
            PopupMenuItem::new("Delete").danger(),
            |this, window, cx| {
                this.ask_to_delete_menu(window, cx);
            },
        ))
}

/// The pages that the selected item can be moved to.
fn pages_menu(popup: PopupMenu, this: &Entity<RadialPage>, cx: &App) -> PopupMenu {
    let page = this.read(cx);
    let Some(menu) = page.menu() else {
        return popup;
    };
    let current = page.page.as_ref();
    (menu.pages.iter().enumerate()).fold(popup, |popup, (index, page)| {
        let is_full = page.slots.first_empty().is_none() && page.slots.len() >= MAX_SLOTS;
        let is_current = Some(&page.id) == current;
        let id = page.id.clone();
        let entry = PopupMenuItem::new(page_name(menu, index))
            .checked(is_current)
            .disabled(is_full && !is_current);
        popup.item(does(this, entry, move |this, _, cx| {
            if let Some(item) = this.item().map(|item| item.id.clone()) {
                this.drop_on_page(&item, &id, cx);
            }
        }))
    })
}

/// What can be done with the selected item, as in its panel.
fn item_menu(
    popup: PopupMenu,
    this: &Entity<RadialPage>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let page = this.read(cx);
    let Some(enabled) = page.item().map(|item| item.enabled) else {
        return popup;
    };
    let has_pages = page.menu().is_some_and(|menu| menu.pages.len() > 1);
    let can_move = page.page().is_some_and(|page| page.slots.len() > 1);
    let (left, right) = (
        builtin_keys::MOVE_ITEM_LEFT.shown(cx),
        builtin_keys::MOVE_ITEM_RIGHT.shown(cx),
    );
    let of = this.clone();
    popup
        .item(does(
            this,
            PopupMenuItem::new("Can be picked").checked(enabled),
            move |this, _, cx| this.edit_item(|item| item.enabled = !enabled, cx),
        ))
        .item(does(
            this,
            PopupMenuItem::new("Duplicate"),
            |this, _, cx| this.duplicate_item(cx),
        ))
        .item(does(
            this,
            keyed_item("Move left", left).disabled(!can_move),
            |this, _, cx| this.move_item(-1, cx),
        ))
        .item(does(
            this,
            keyed_item("Move right", right).disabled(!can_move),
            |this, _, cx| this.move_item(1, cx),
        ))
        .when(has_pages, |popup| {
            popup.submenu("Move to page", window, cx, move |popup, _, cx| {
                pages_menu(popup, &of, cx)
            })
        })
        .separator()
        .item(does(
            this,
            keyed_danger("Remove", "Delete"),
            |this, _, cx| this.remove_item(cx),
        ))
}

/// The colors to choose from, with a button for any other.
#[derive(IntoElement)]
struct SwatchRow {
    swatches: Swatches,
    picker: Entity<gpui_kit::component::color_picker::ColorPickerState>,
    custom: Option<Hsla>,
    featured: Vec<Hsla>,
}

impl RenderOnce for SwatchRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_custom = self.custom.is_some();
        let name = "Custom color".into();
        let custom = color_button(
            &self.picker,
            self.custom,
            is_custom,
            self.featured,
            name,
            window,
            cx,
        );
        div()
            .flex_1()
            .min_w_0()
            // The circles line up with the other controls; the rings around them stick out.
            .mx(px(-7.0))
            .child(self.swatches.custom(custom))
    }
}

#[cfg(test)]
mod tests {
    use super::{MOVE_KEY, Room, item_hints, panel_in, panel_limits};
    use crate::builtin_keys::{MOVE_ITEM_LEFT, MOVE_ITEM_RIGHT, MOVE_ITEM_TO_NEXT};
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    /// The ring needs 352 and 24 around it.
    #[test]
    fn the_ring_never_shrinks() {
        assert_eq!(Room::of(874.0), Room::Panel);
        assert_eq!(Room::of(873.0), Room::Column);
        assert_eq!(Room::of(617.0), Room::Column);
        assert_eq!(Room::of(616.0), Room::Ring);
        // The window as it opens at first, and the smallest one, without the sidebar.
        assert_eq!(Room::of(880.0), Room::Panel);
        assert_eq!(Room::of(620.0), Room::Column);
    }

    #[test]
    fn the_panel_takes_the_room_of_the_menus_but_never_of_the_ring() {
        // As the window opens at first.
        assert_eq!(panel_in(Room::Panel, 880.0, None), (256.0, true));
        assert_eq!(panel_in(Room::Panel, 880.0, Some(400.0)), (400.0, false));
        assert_eq!(panel_in(Room::Panel, 880.0, Some(900.0)), (503.0, false));
        assert_eq!(panel_in(Room::Panel, 1400.0, Some(500.0)), (500.0, true));
        assert_eq!(panel_in(Room::Panel, 1400.0, Some(900.0)), (520.0, true));
        assert_eq!(panel_in(Room::Panel, 1400.0, Some(20.0)), (240.0, true));
        // The panel in the column.
        assert_eq!(panel_in(Room::Column, 700.0, None), (240.0, false));
        assert_eq!(panel_in(Room::Column, 700.0, Some(400.0)), (323.0, false));
        assert_eq!(panel_limits(617.0), 240.0..=240.0);
    }

    #[test]
    fn the_hints_name_only_keys_that_work() {
        let all = item_hints(true, |_| true);
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0],
            format!("{MOVE_KEY}+Left or Right swaps it with the next item")
        );
        assert_eq!(item_hints(false, |_| true), all[..1]);
        let without_left = item_hints(true, |key| *key != MOVE_ITEM_LEFT);
        assert_eq!(
            without_left[0],
            format!("{MOVE_KEY}+Right swaps it with the next item")
        );
        assert_eq!(without_left[1], all[1]);
        let only_next = item_hints(true, |key| *key == MOVE_ITEM_TO_NEXT);
        assert_eq!(
            only_next,
            [format!("{MOVE_KEY}+Page Down moves it to the next page")]
        );
        let only_right = item_hints(false, |key| *key == MOVE_ITEM_RIGHT);
        assert_eq!(only_right, without_left[..1]);
        assert_eq!(item_hints(false, |_| false), ["Drag to swap."]);
        assert_eq!(
            item_hints(true, |_| false),
            ["Drag to swap, or drop on a page to move."]
        );
    }
}
