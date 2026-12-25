//! How the page looks.

use super::choices;
use super::ring::{self, Look, Motion, symbol};
use super::{Field, Panel, RadialPage, size_of};
use crate::pages::Page as _;
use crate::services::{Request, ServiceId, Services};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, color, radius, text, u};
use crate::ui::{EmptyState, ListRow, PageScaffold, SectionHeader, Segmented, icon};
use deck_core::accent::Accent;
use deck_core::platform::Platform;
use deck_core::settings::Appearance as Looks;
use deck_radial::{
    Activation, Icon, MAX_SLOTS, OpenAt, PageId, Paging, RadialItem, RadialMenu, RadialSettings,
    StartPage,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;

/// The width of the list of menus, in design pixels.
const MENUS: f32 = 200.0;
/// The width of the panel, in design pixels.
const PANEL: f32 = 292.0;
/// With less room than this the three parts are below each other.
const SIDE_BY_SIDE: f32 = 780.0;
/// How many icons are in a row of the list.
const COLUMNS: usize = 7;

/// An item on its way to another slot or page.
#[derive(Clone)]
struct DraggedItem {
    item: RadialItem,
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

fn page_name(menu: &RadialMenu, index: usize) -> SharedString {
    match menu.pages.get(index) {
        Some(page) if !page.name.is_empty() => page.name.clone().into(),
        _ => format!("Page {}", index + 1).into(),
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
        .gap(u(5.0))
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
        Button::new(id)
            .ghost()
            .small()
            .icon(icon(name, 15.0, cx.tokens().text_secondary))
            .tooltip(what)
            .accessibility_label(what)
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
    }

    fn input(&self, field: Field, label: &'static str) -> Input {
        Input::new(self.fields.input(field))
            .id(label)
            .aria_label(label)
            .text_size(u(text::BODY))
    }

    // The list of menus

    fn menus(&self, is_wide: bool, cx: &mut Context<Self>) -> Div {
        let count = self.library.menus.len();
        let rows = self.library.menus.iter().enumerate().map(|(index, menu)| {
            let keys = menu.shortcut.map_or_else(
                || "No shortcut".to_owned(),
                |shortcut| shortcut.display_for(Platform::current()),
            );
            let id = menu.id.clone();
            ListRow::new(("menu", index), menu.name.clone())
                .height(34.0)
                .subtitle(keys)
                .selected(self.menu.as_ref() == Some(&menu.id))
                .position(index, count)
                .tab_stop()
                .on_click(cx.listener(move |this, _, _, cx| this.select_menu(&id, cx)))
        });
        let rows: Vec<_> = rows.collect();
        div()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .when(is_wide, |this| this.w(u(MENUS)).flex_none())
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .child(div().flex_1().min_w_0().child(SectionHeader::new("Menus")))
                    .child(
                        self.small_button("add-menu", "plus", "New menu", cx, |this, _, cx| {
                            this.add_empty_menu(cx);
                        }),
                    ),
            )
            .children(rows)
    }

    // The ring

    /// The menu as it is drawn here: as large as there is room, with what is being typed.
    fn shown_menu(&self, menu: &RadialMenu, room: f32, cx: &App) -> Arc<RadialMenu> {
        let settings = Services::global(cx).settings.clone();
        let mut menu = menu.clone();
        // The size of the menu itself would only make it harder to edit.
        let normal = deck_radial::Appearance::default();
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
        let fit = f64::from(room) / (2.0 * ring::reach(&normal));
        let scale = settings.get::<Looks>().ui_scale * fit.min(1.0);
        Arc::new(plain.prepare(&menu, scale))
    }

    fn stage(&self, menu: &RadialMenu, room: f32, cx: &mut Context<Self>) -> Div {
        let shown = self.shown_menu(menu, room, cx);
        let index = (self.page.as_ref())
            .and_then(|page| menu.page_index(page))
            .unwrap_or(0);
        let look = Look {
            page: index,
            highlighted: self.slot,
            selected: self.slot.filter(|_| self.item().is_none()),
            hovered: self.hovered,
            is_editor: true,
            menu: shown.clone(),
        };
        let appearance = shown.appearance;
        let full = ring::reach(&appearance) as f32;
        let page = &shown.pages[index];
        let targets = ring::layout(&appearance, page.slots.len())
            .into_iter()
            .zip(page.slots.iter())
            .map(|(place, item)| {
                let room = ring::slot_size(&appearance, &place);
                self.target(place.slot, item, cx)
                    .absolute()
                    .left(px(full + place.center.x as f32) - room.width / 2.0)
                    .top(px(full + place.center.y as f32) - room.height / 2.0)
                    .w(room.width)
                    .h(room.height)
            })
            .collect::<Vec<_>>();
        let accent = cx.tokens().accent;
        let slots = page.slots.len();
        let picture = div()
            .id("ring")
            .role(Role::ListBox)
            .aria_label("Slots of the page")
            .test_support()
            .track_focus(&self.focus)
            .tab_index(0)
            .relative()
            .rounded_full()
            .border_1()
            .border_color(accent.opacity(0.0))
            .focus_visible(|style| style.border_color(accent))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.ring_key(event, slots, window, cx);
            }))
            .child(ring::ring(&look, Motion::default(), cx))
            .children(targets);
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(u(8.0))
            .child(picture)
            .child(self.pages(menu, index, cx))
            .child(self.page_tools(menu, index, cx))
    }

    fn ring_key(
        &mut self,
        event: &KeyDownEvent,
        slots: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "delete" | "backspace" => self.remove_item(cx),
            "enter" | "space" => {
                if let Some(slot) = self.slot {
                    self.select_slot(slot, window, cx);
                }
            }
            _ => {
                let Some(slot) = crate::ui::step(key, self.slot, slots) else {
                    return;
                };
                self.flush(cx);
                self.slot = Some(slot);
                // An empty slot only asks what to do on Enter, so that the arrows can pass it.
                self.panel = if self.item().is_some() {
                    Panel::Item
                } else {
                    Panel::Menu
                };
                self.is_stale = true;
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    /// What takes clicks and drops for a slot. The ring below it draws the slot.
    fn target(
        &self,
        slot: usize,
        item: Option<&RadialItem>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + Styled + use<> {
        let tokens = cx.tokens();
        let (fill, edge) = (tokens.selected, tokens.accent);
        let label = item.map_or_else(
            || format!("Empty slot {}", slot + 1),
            |item| item.label.clone(),
        );
        div()
            .id(("slot", slot))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .aria_selected(self.slot == Some(slot))
            .test_support()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(edge.opacity(0.0))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, is_over: &bool, _, cx| {
                if *is_over {
                    this.hovered = Some(slot);
                } else if this.hovered == Some(slot) {
                    this.hovered = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_slot(slot, window, cx);
            }))
            .drag_over::<DraggedItem>(move |style, _, _, _| style.bg(fill).border_color(edge))
            .on_drop(cx.listener(move |this, dragged: &DraggedItem, _, cx| {
                this.drop_on_slot(&dragged.item.id, slot, cx);
            }))
            .when_some(item.cloned(), |this, item| {
                this.on_drag(DraggedItem { item }, |dragged, _, _, cx| {
                    cx.new(|_| Ghost {
                        icon: dragged.item.icon.clone(),
                        label: dragged.item.label.clone().into(),
                    })
                })
            })
    }

    /// The pages: the dots of the ring, large enough for a name and for dropping items on them.
    fn pages(&self, menu: &RadialMenu, current: usize, cx: &mut Context<Self>) -> Div {
        let tokens = cx.tokens().clone();
        let pages = menu.pages.iter().enumerate().map(|(index, page)| {
            let is_current = index == current;
            let is_initial = menu.start_index(None) == index;
            let name = page_name(menu, index);
            let (id, dropped_on, before) = (page.id.clone(), page.id.clone(), index);
            let dragged = DraggedPage {
                id: page.id.clone(),
                name: name.clone(),
            };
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
                .gap(u(6.0))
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
                .when(is_initial, |this| {
                    this.child(icon("flag", 11.0, tokens.accent_text))
                        .tooltip(|window, cx| Tooltip::new("Opens first").build(window, cx))
                })
                .child(div().min_w_0().truncate().child(name))
                .on_click(cx.listener(move |this, _, _, cx| this.select_page(&id, cx)))
                .drag_over::<DraggedItem>(move |style, _, _, _| style.bg(fill).border_color(edge))
                .on_drop(cx.listener(move |this, dragged: &DraggedItem, _, cx| {
                    this.drop_on_page(&dragged.item.id, &dropped_on, cx);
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
        });
        let pages: Vec<_> = pages.collect();
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(u(4.0))
            .children(pages)
            .child(
                self.small_button("add-page", "plus", "Add a page", cx, |this, _, cx| {
                    this.add_page(cx);
                }),
            )
    }

    fn page_tools(&self, menu: &RadialMenu, index: usize, cx: &mut Context<Self>) -> Div {
        let count = menu.pages.len();
        let page = &menu.pages[index];
        let slots = page.slots.len();
        let can_shrink = slots > 1 && page.slots.get(slots - 1).is_none();
        let is_initial = menu.start_index(None) == index;
        let tokens = cx.tokens().clone();
        let id = page.id.clone();
        let (left, right) = (id.clone(), id);
        let slot_tools = div()
            .flex()
            .items_center()
            .gap(u(2.0))
            .child(
                self.small_button("fewer", "minus", "Fewer slots", cx, move |this, _, cx| {
                    this.resize_page(slots - 1, cx);
                })
                .disabled(!can_shrink),
            )
            .child(
                div()
                    .min_w(u(48.0))
                    .text_center()
                    .child(format!("{slots} slot{}", if slots == 1 { "" } else { "s" })),
            )
            .child(
                self.small_button("more", "plus", "More slots", cx, move |this, _, cx| {
                    this.resize_page(slots + 1, cx);
                })
                .disabled(slots >= MAX_SLOTS),
            );
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(u(4.0))
            .text_size(u(text::SMALL))
            .text_color(tokens.text_secondary)
            .child(
                div()
                    .w(u(132.0))
                    .child(self.input(Field::PageName, "Name of the page").small()),
            )
            .child(
                Button::new("initial")
                    .ghost()
                    .small()
                    .icon(icon(
                        "flag",
                        15.0,
                        if is_initial {
                            tokens.accent_text
                        } else {
                            tokens.text_secondary
                        },
                    ))
                    .tooltip(if is_initial {
                        "The menu opens with this page"
                    } else {
                        "Set as initial page"
                    })
                    .accessibility_label("Set as initial page")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.edit_page(
                            |library, menu, page| library.set_initial_page(menu, page),
                            cx,
                        );
                    })),
            )
            .child(
                self.small_button(
                    "page-left",
                    "chevron-left",
                    "Move page to the left",
                    cx,
                    move |this, _, cx| this.move_page(&left, index.saturating_sub(1), cx),
                )
                .disabled(index == 0),
            )
            .child(
                self.small_button(
                    "page-right",
                    "chevron-right",
                    "Move page to the right",
                    cx,
                    move |this, _, cx| this.move_page(&right, index + 1, cx),
                )
                .disabled(index + 1 == count),
            )
            .child(
                self.small_button("copy-page", "copy", "Duplicate page", cx, |this, _, cx| {
                    this.duplicate_page(cx);
                }),
            )
            .child(
                self.small_button(
                    "delete-page",
                    "trash",
                    "Delete page",
                    cx,
                    |this, window, cx| {
                        this.ask_to_delete_page(window, cx);
                    },
                )
                .disabled(count == 1),
            )
            .child(slot_tools)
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
        let run = std::rc::Rc::new(run);
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, run) = (this.clone(), run.clone());
            dialog
                .confirm()
                .title(title)
                .description(text.clone())
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    // Fails when the window closes.
                    let _ = this.update(cx, |this, cx| run(this, cx));
                    true
                })
        });
    }

    // The panel

    fn panel_view(
        &self,
        menu: &RadialMenu,
        is_wide: bool,
        cx: &mut Context<Self>,
    ) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
        let is_list = matches!(self.panel, Panel::Actions | Panel::Icons);
        let content = match (self.panel, self.item()) {
            (Panel::Actions, _) => self.action_list(cx),
            (Panel::Icons, Some(_)) => self.icon_list(cx),
            (Panel::Item, Some(item)) => self.item_panel(item, cx),
            _ => self.menu_panel(menu, cx),
        };
        div()
            .id("panel")
            .test_support()
            .flex()
            .flex_col()
            .when(is_wide, |this| {
                this.w(u(PANEL)).flex_none().h_full().p(u(16.0))
            })
            .when(is_wide && !is_list, |this| this.overflow_y_scroll())
            // A list scrolls by itself and needs a height for that.
            .when(!is_wide && is_list, |this| this.h(u(360.0)))
            .child(content)
    }

    fn item_panel(&self, item: &RadialItem, cx: &mut Context<Self>) -> Div {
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
        let rem = cx.global::<gpui_kit::component::Theme>().font_size;
        let shown = match &item.icon {
            Some(it) if ring::exists(it) => symbol(it, u(18.0).to_pixels(rem).into(), tokens.text),
            _ => icon("image-plus", 18.0, tokens.text_tertiary).into_any_element(),
        };
        let takes = command.map(|command| command.subtitle).unwrap_or_default();
        let arguments_hint = match (&self.arguments_error, takes.contains('{')) {
            (Some(error), _) => error.clone(),
            (None, true) => takes.into(),
            (None, false) => "Only for commands that take some, as JSON.".into(),
        };
        div()
            .flex()
            .flex_col()
            .gap(u(14.0))
            .child(row(
                "Icon and label",
                div()
                    .w_full()
                    .flex()
                    .gap(u(6.0))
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
            .child(row(
                "Action",
                div().w_full().child(
                    Button::new("action")
                        .outline()
                        .w_full()
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(u(8.0))
                                .child(div().min_w_0().truncate().child(title))
                                .child(icon("chevrons-up-down", 14.0, tokens.text_tertiary)),
                        )
                        .accessibility_label("Choose an action")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show(Panel::Actions, window, cx);
                        })),
                ),
                hint,
                cx,
            ))
            .child(row(
                "Arguments",
                self.input(Field::Arguments, "Arguments"),
                Some(arguments_hint),
                cx,
            ))
            .child(row("Color", self.swatches(item.color, cx), None, cx))
            .child(line(
                "Can be picked",
                Switch::new("enabled")
                    .checked(item.enabled)
                    .accessibility_label("Can be picked")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit_item(|item| item.enabled = on, cx);
                    })),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .gap(u(6.0))
                    .child(
                        Button::new("copy-item")
                            .outline()
                            .small()
                            .label("Duplicate")
                            .text_size(u(text::BODY))
                            .on_click(cx.listener(|this, _, _, cx| this.duplicate_item(cx))),
                    )
                    .child(
                        Button::new("remove-item")
                            .outline()
                            .small()
                            .label("Remove")
                            .text_size(u(text::BODY))
                            .on_click(cx.listener(|this, _, _, cx| this.remove_item(cx))),
                    ),
            )
    }

    fn swatches(
        &self,
        current: Option<deck_core::color::Rgb>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens().clone();
        let presets = Accent::presets().iter();
        let presets = presets.map(|preset| (preset.title(), Some(preset.color(tokens.dark))));
        let all = std::iter::once(("Same as the app", None)).chain(presets);
        let swatches = all.map(|(title, own)| {
            let is_selected = own == current;
            let fill = own.map_or(tokens.accent, color);
            div()
                .id(title)
                .role(Role::RadioButton)
                .aria_label(title)
                .aria_selected(is_selected)
                .test_support()
                .tab_index(0)
                .p(px(2.0))
                .rounded_full()
                .border_2()
                .border_color(if is_selected {
                    tokens.accent
                } else {
                    tokens.accent.opacity(0.0)
                })
                .hover(|style| style.border_color(tokens.outline))
                .focus_visible(|style| style.border_color(tokens.accent))
                .child(
                    div()
                        .size(u(16.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(fill)
                        // The accent follows the settings, unlike the others.
                        .when(own.is_none(), |this| {
                            this.child(icon("link", 10.0, tokens.on_accent))
                        }),
                )
                .tooltip(move |window, cx| Tooltip::new(title).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.set_color(own, cx)))
        });
        div()
            .flex()
            .flex_wrap()
            .ml(px(-4.0))
            .children(swatches.collect::<Vec<_>>())
    }

    fn menu_panel(&self, menu: &RadialMenu, cx: &mut Context<Self>) -> Div {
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
        let start = segments(
            "start",
            "Opens with",
            &["Initial page", "Last used page"],
            usize::from(menu.start_page == StartPage::LastUsed),
            |menu, index| menu.start_page = [StartPage::Initial, StartPage::LastUsed][index],
        );
        let paging = segments(
            "paging",
            "After the last page",
            &["Start over", "Stop"],
            usize::from(menu.paging == Paging::Clamp),
            |menu, index| menu.paging = [Paging::Wrap, Paging::Clamp][index],
        );
        let place = segments(
            "place",
            "Where it opens",
            &["Default", "Pointer", "Screen center"],
            match menu.open_at {
                None => 0,
                Some(OpenAt::ScreenCenter) => 2,
                Some(OpenAt::Pointer | OpenAt::LastPosition) => 1,
            },
            |menu, index| {
                menu.open_at = [None, Some(OpenAt::Pointer), Some(OpenAt::ScreenCenter)][index];
            },
        );
        let how = match menu.activation {
            Activation::Hold => {
                "Open while the keys are down. Letting go picks what the pointer is on."
            }
            Activation::Tap => "Stays open until you click an item. Escape closes it.",
        };
        let shortcut = (self.shortcut.as_ref())
            .filter(|(of, _)| *of == menu.id)
            .map(|(_, field)| field.clone());
        let size = size_of(&menu.appearance);
        div()
            .flex()
            .flex_col()
            .gap(u(14.0))
            .child(row("Name", self.input(Field::MenuName, "Name"), None, cx))
            .child(row("Shortcut", div().children(shortcut), None, cx))
            .child(row("Activation", activation, Some(how.into()), cx))
            // There is nothing to choose between with one page.
            .when(menu.pages.len() > 1, |this| {
                this.child(row("Opens with", start, None, cx)).child(row(
                    "After the last page",
                    paging,
                    None,
                    cx,
                ))
            })
            .child(row("Where it opens", place, None, cx))
            .child(row(
                "Size",
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(&self.fields.size).accessibility_label("Size")),
                    )
                    .child(
                        div()
                            .w(u(44.0))
                            .text_right()
                            .text_color(tokens.text_secondary)
                            .child(format!("{:.0} %", size * 100.0)),
                    ),
                None,
                cx,
            ))
            .child(line(
                "Labels of all items",
                Switch::new("labels")
                    .checked(menu.appearance.labels)
                    .accessibility_label("Labels of all items")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit_menu(|menu| menu.appearance.labels = on, cx);
                    })),
                cx,
            ))
            .child(row(
                "Highlight",
                self.swatches(menu.appearance.color, cx),
                None,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .gap(u(6.0))
                    .child(
                        Button::new("copy-menu")
                            .outline()
                            .small()
                            .label("Duplicate")
                            .text_size(u(text::BODY))
                            .on_click(cx.listener(|this, _, _, cx| this.duplicate_menu(cx))),
                    )
                    .child(
                        Button::new("delete-menu")
                            .outline()
                            .small()
                            .label("Delete")
                            .text_size(u(text::BODY))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.ask_to_delete_menu(window, cx);
                            })),
                    ),
            )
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
                let step = match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        this.back(window, cx);
                        return;
                    }
                    "down" => columns as isize,
                    "up" => -(columns as isize),
                    _ => return,
                };
                cx.stop_propagation();
                let next = this.choice.saturating_add_signed(step);
                if next < count && this.choice != next {
                    this.choice = next;
                    (this.list).scroll_to_item(next / columns, ScrollStrategy::Center);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .child(self.small_button("back", "arrow-left", "Back", cx, Self::back))
                    .child(
                        div()
                            .text_size(u(text::BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(cx.tokens().text)
                            .child(title),
                    ),
            )
            .child(
                Input::new(&self.fields.search)
                    .id("search")
                    .aria_label(title)
                    .text_size(u(text::BODY)),
            )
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
                        .height(36.0)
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
                            Icon::Lucide(name) => name.replace('-', " ").into(),
                            Icon::Emoji(emoji) => emoji.clone().into(),
                        };
                        let this = this.clone();
                        let (hovered, pressed) = (tokens.hovered, tokens.pressed);
                        div()
                            .id(("icon", index))
                            .role(Role::ListBoxOption)
                            .aria_label(name.clone())
                            .test_support()
                            .size(u(36.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(radius::CONTROL))
                            .when(index == choice, |this| this.bg(tokens.selected))
                            .hover(|style| style.bg(hovered))
                            .active(|style| style.bg(pressed))
                            .child(symbol(shown, length, tokens.text))
                            .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
                            .on_click(move |_, window, cx| {
                                this.update(cx, |this, cx| this.choose(index, window, cx));
                            })
                    });
                    div().flex().h(u(38.0)).children(cells.collect::<Vec<_>>())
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
                    Button::new("starter")
                        .primary()
                        .label("Start with a ready menu")
                        .text_size(u(text::BODY))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let menu = choices::starter(&Services::global(cx).commands);
                            this.add_menu(menu, cx);
                        })),
                )
                .child(
                    Button::new("empty")
                        .outline()
                        .label("Empty menu")
                        .text_size(u(text::BODY))
                        .on_click(cx.listener(|this, _, _, cx| this.add_empty_menu(cx))),
                ),
        )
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
        let page = PageScaffold::new(Self::TITLE);
        if let Some(problem) = &self.problem {
            let empty = EmptyState::new(
                Self::ICON,
                "Radial menus are not available",
                problem.clone(),
            );
            return page.content(empty);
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
        let page = page.action(settings).action(
            Button::new("try")
                .primary()
                .small()
                .label("Try it")
                .text_size(u(text::BODY))
                .tooltip("Opens the menu as its shortcut does")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.flush(cx);
                    this.try_it(cx);
                })),
        );

        let room = page_width(window);
        let is_wide = room >= SIDE_BY_SIDE;
        let menus = self.menus(is_wide, cx);
        let panel = self.panel_view(&menu, is_wide, cx);
        let separator = cx.tokens().separator;
        if is_wide {
            let stage = self.stage(&menu, room - MENUS - PANEL - 60.0, cx);
            page.content(
                div()
                    .size_full()
                    .flex()
                    .child(
                        div()
                            .id("menus")
                            .h_full()
                            .flex_none()
                            .overflow_y_scroll()
                            .px(u(8.0))
                            .py(u(8.0))
                            .child(menus),
                    )
                    .child(div().w(px(1.0)).h_full().bg(separator))
                    .child(
                        div()
                            .id("stage")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(u(16.0))
                            .p(u(12.0))
                            .child(stage.my_auto())
                            .children(self.warning(cx)),
                    )
                    .child(div().w(px(1.0)).h_full().bg(separator))
                    .child(panel),
            )
        } else {
            let stage = self.stage(&menu, room - 40.0, cx);
            page.content(
                div()
                    .id("stage")
                    .size_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(u(16.0))
                    .p(u(20.0))
                    .child(menus)
                    .child(stage)
                    .children(self.warning(cx))
                    .child(div().h(px(1.0)).flex_none().bg(separator))
                    .child(panel.flex_none()),
            )
        }
    }
}
