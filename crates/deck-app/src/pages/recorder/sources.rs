//! The sources of the scene from the top to the bottom.

use super::RecorderPage;
use super::geometry::Rect;
use super::studio::{DragLabel, keyed_item};
use super::text::{free_name, item_name, source_icon, source_kind};
use super::undo::Gone;
use super::widgets::{Lead, Row, Titled as _, hint, reveal, toggle_button};
use crate::builtin_keys;
use crate::services::Media;
use crate::theme::{ActiveTokens as _, u};
use crate::ui::{EntryMenu as _, EntryMenus as _, ROW_INSET, SteadyTooltip as _, does, icon};
use deck_capture::PickTarget;
use deck_recorder::{IsoMedia, ItemId, SceneItem, SourceSpec};
use deck_sunbird::protocol::{SourceType, parse_source_id};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;

/// An item that is dragged to another place.
#[derive(Clone)]
struct DraggedItem(ItemId, SharedString);

/// Where a new item goes.
#[derive(Clone, Copy)]
pub enum Place {
    /// All of the canvas.
    Full,
    /// A small picture in the corner.
    Corner,
    /// The middle.
    Middle,
}

impl RecorderPage {
    /// The title of the panel, and the list.
    pub(super) fn render_sources(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Vec<AnyElement>) {
        if self.adding {
            return self.render_adder(window, cx);
        }
        let items: Vec<SceneItem> = self
            .scene()
            .map(|scene| scene.items.iter().rev().cloned().collect())
            .unwrap_or_default();
        let count = items.len();
        let has_keys = self.items_focus.is_focused(window) && window.last_input_was_keyboard();
        let must_show = std::mem::take(&mut self.reveal_item) || (has_keys && !self.had_keys);
        self.had_keys = has_keys;
        // Where the keys are: at the selected source, or else at the first one.
        let at = items
            .iter()
            .position(|item| Some(&item.id) == self.selected.as_ref());
        let scroll = self.panel_scroll();
        let rows: Vec<AnyElement> = items
            .iter()
            .enumerate()
            .map(|(row, item)| {
                let is_at = row == at.unwrap_or(0);
                let element = self.render_item(item, count - 1 - row, count, is_at && has_keys, cx);
                let element = div().w_full().child(element);
                if is_at && must_show {
                    reveal(element, &scroll).into_any_element()
                } else {
                    element.into_any_element()
                }
            })
            .collect();
        let head = div()
            .h(u(40.0))
            .flex()
            .items_center()
            .justify_between()
            .pl(u(ROW_INSET))
            .child(
                div()
                    .id("sources-title")
                    .text_color(cx.tokens().text_secondary)
                    .steady_tooltip(|window, cx| {
                        Tooltip::new("The top one covers the ones below").build(window, cx)
                    })
                    .child("Sources"),
            )
            .child(
                Button::new("add-source")
                    .outline()
                    .small()
                    .track_focus(&self.adder.source_button)
                    .icon(icon("plus", 14.0, cx.tokens().text_secondary))
                    .title("Add source")
                    .on_click(cx.listener(|this, _, _, cx| this.open_add_source(cx))),
            );
        let list = if count == 0 {
            hint("No sources yet. Add a screen, window or camera.", cx)
        } else {
            div()
                .id("items")
                .role(Role::ListBox)
                .aria_label("Sources of this scene")
                .test_support()
                .track_focus(&self.items_focus)
                .entry_menus(&self.current_item)
                .w_full()
                .flex()
                .flex_col()
                .gap(u(2.0))
                .on_key_down(cx.listener(|this, event, _, cx| this.item_key(event, cx)))
                .children(rows)
                .into_any_element()
        };
        (Some(head.into_any_element()), vec![list])
    }

    /// The keys of the list, which are about the selected source.
    fn item_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let modifiers = keys.modifiers;
        if modifiers.control || modifiers.platform || modifiers.shift || modifiers.function {
            return;
        }
        let Some(scene) = self.scene() else { return };
        let last = scene.items.len().saturating_sub(1);
        let mut items = scene.items.iter();
        let at = items.position(|item| Some(&item.id) == self.selected.as_ref());
        let on = at.and_then(|at| Some((at, scene.items.get(at)?.id.clone())));
        match (keys.key.as_str(), modifiers.alt, on) {
            (_, _, Some((at, id))) if builtin_keys::MOVE_SOURCE_UP.pressed(keys) => {
                self.move_item(&id, at + 1, cx)
            }
            (_, _, Some((at, id))) if builtin_keys::MOVE_SOURCE_DOWN.pressed(keys) => {
                self.move_item(&id, at.saturating_sub(1), cx)
            }
            ("up", false, _) => self.step_item(1, cx),
            ("down", false, _) => self.step_item(-1, cx),
            ("home", false, _) => self.select_at(last, cx),
            ("end", false, _) => self.select_at(0, cx),
            ("delete" | "backspace", false, Some((at, id))) => {
                self.remove_item(&id, cx);
                // The one that has taken its place on the screen.
                self.select_at(at.saturating_sub(1), cx);
                self.focus_items(cx);
            }
            ("l", false, Some((_, id))) => {
                self.edit_item(&id, |item| item.locked = !item.locked, cx);
            }
            (_, _, Some((_, id))) if builtin_keys::SHARE_AGAIN.pressed(keys) => {
                let item = self.selected_item();
                if item.is_some_and(|item| item.visible && self.is_unchosen(item)) {
                    self.choose(&id, cx);
                }
            }
            ("h", false, Some((_, id))) => {
                self.edit_item(&id, |item| item.visible = !item.visible, cx);
            }
            _ => return,
        }
        self.reveal_item = true;
        cx.stop_propagation();
    }

    /// Gives the keyboard to the list, or to the page if the list is empty.
    pub(super) fn focus_items(&mut self, cx: &mut Context<Self>) {
        let is_empty = self.scene().is_none_or(|scene| scene.items.is_empty());
        let focus = if is_empty {
            self.focus.clone()
        } else {
            self.items_focus.clone()
        };
        self.focus_on(&focus, cx);
    }

    /// Selects by the place, counted from the bottom.
    fn select_at(&mut self, at: usize, cx: &mut Context<Self>) {
        let mut items = self.scene().into_iter().flat_map(|scene| &scene.items);
        let id = items.nth(at).map(|item| item.id.clone());
        self.select(id, cx);
    }

    /// A source. `index` counts from the bottom, as in the scene.
    fn render_item(
        &self,
        item: &SceneItem,
        index: usize,
        count: usize,
        has_ring: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let accent = tokens.accent;
        let name = SharedString::from(item_name(item));
        let id = item.id.clone();
        let offer = self.offer_of(item).filter(|_| item.visible);
        let error = self
            .statuses
            .get(&item.id)
            .filter(|_| item.visible && offer.is_none())
            .and_then(|status| status.error.as_ref())
            .filter(|error| !Media::is_unshared(error));
        let (visible, locked) = (item.visible, item.locked);
        // The keys do the same, so these are no stops for Tab.
        let toggle = |button: &'static str,
                      icon: &'static str,
                      is_set: bool,
                      label: &'static str,
                      key: &'static str,
                      change: fn(&mut SceneItem)| {
            let id = id.clone();
            toggle_button(button, icon, label, (false, true), cx)
                .xsmall()
                .icon(super::widgets::state_icon(icon, is_set, cx))
                .tab_stop(false)
                .tooltip(format!("{label} ({key})"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.edit_item(&id, change, cx);
                }))
        };
        let warning = error.map(ToString::to_string);
        let ask = offer.as_ref().filter(|offer| offer.is_not_shared());
        let ask = ask.map(|offer| {
            let id = id.clone();
            Button::new("ask-again")
                .outline()
                .xsmall()
                // The key does the same.
                .tab_stop(false)
                .title(offer.short)
                .accessibility_label(offer.label.clone())
                .tooltip(ask_tip(&offer.reason, &offer.button, cx))
                .disabled(offer.is_waiting)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.choose(&id, cx);
                }))
        });
        let trailing = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(2.0))
            .children(ask)
            .children(warning.map(|warning| {
                div()
                    .id("item-warning")
                    .role(Role::Image)
                    .aria_label(warning.clone())
                    .test_support()
                    .pr(u(4.0))
                    .child(icon("triangle-alert", 14.0, tokens.danger))
                    .steady_tooltip(move |window, cx| {
                        Tooltip::new(warning.clone()).build(window, cx)
                    })
            }))
            .child(toggle(
                "lock",
                if locked { "lock" } else { "lock-open" },
                locked,
                if locked { "Unlock" } else { "Lock" },
                "L",
                |item| item.locked = !item.locked,
            ))
            .child(toggle(
                "eye",
                if visible { "eye" } else { "eye-off" },
                !visible,
                if visible { "Hide" } else { "Show" },
                "H",
                |item| item.visible = !item.visible,
            ));
        let mut row = Row::new(Lead::Icon(source_icon(&item.source)), name.clone());
        row.is_selected = self.selected.as_ref() == Some(&item.id);
        row.has_ring = has_ring;
        row.is_quiet = !visible;
        if let Some(offer) = &offer {
            // Beside the button there is no room for it.
            match offer.is_not_shared() {
                true => row.detail = offer.state.into(),
                false => row.about = offer.state.into(),
            }
        }
        let dragged = DraggedItem(id.clone(), name);
        let (on_click, on_right) = (id.clone(), id.clone());
        let is_selected = self.selected.as_ref() == Some(&item.id);
        row.render(
            SharedString::from(format!("item-{id}")),
            Some(trailing.into_any_element()),
            cx,
        )
        .aria_position_in_set(count - index)
        .aria_size_of_set(count)
        .on_drag(dragged, |dragged, _, _, cx| {
            cx.new(|_| DragLabel(dragged.1.clone()))
        })
        .drag_over::<DraggedItem>(move |style, _, _, _| style.border_color(accent))
        .on_drop(cx.listener(move |this, dragged: &DraggedItem, _, cx| {
            this.move_item(&dragged.0, index, cx);
        }))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select(Some(on_click.clone()), cx);
        }))
        .entry_menu_of(
            cx.weak_entity(),
            is_selected.then_some(&self.current_item),
            move |this, window, cx| {
                this.items_focus.focus(window, cx);
                this.select(Some(on_right.clone()), cx);
                // The row stays below the pointer.
                this.reveal_item = false;
            },
            move |page, menu, _, cx| item_menu(menu, page, &id, cx),
        )
        .into_any_element()
    }

    fn step_item(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(scene) = self.scene() else { return };
        let mut items = scene.items.iter();
        let at = items.position(|item| Some(&item.id) == self.selected.as_ref());
        let next = at.map_or(scene.items.len() as isize - 1, |at| at as isize + by);
        if let Ok(next) = usize::try_from(next)
            && let Some(item) = scene.items.get(next)
        {
            let id = item.id.clone();
            self.select(Some(id), cx);
        }
    }

    /// Puts an item at a place, counted from the bottom.
    pub(super) fn move_item(&mut self, id: &ItemId, to: usize, cx: &mut Context<Self>) {
        self.edit_scene(
            |scene| {
                if let Some(from) = scene.items.iter().position(|item| item.id == *id) {
                    let item = scene.items.remove(from);
                    scene.items.insert(to.min(scene.items.len()), item);
                }
            },
            cx,
        );
    }

    /// Removes an item, and offers to bring it back.
    pub(super) fn remove_item(&mut self, id: &ItemId, cx: &mut Context<Self>) {
        let scene_id = self.scenes.active.clone();
        let mut gone = None;
        self.edit_scene(
            |scene| {
                if let Some(at) = scene.items.iter().position(|item| item.id == *id) {
                    let item = Box::new(scene.items.remove(at));
                    gone = Some(Gone::Item {
                        scene: scene_id,
                        at,
                        item,
                    });
                }
            },
            cx,
        );
        if let Some(gone) = gone {
            self.unshaped.remove(id);
            self.offer_undo(gone, cx);
        }
    }

    /// Copies the selected item, a little to the side.
    pub(super) fn duplicate_item(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let mut copy = item.clone();
        copy.id = ItemId::unique();
        copy.locked = false;
        copy.position.x += 40.0;
        copy.position.y += 40.0;
        let names: Vec<String> = self.item_names();
        copy.name = free_name(&item_name(item), names.iter().map(String::as_str));
        let id = copy.id.clone();
        self.edit_scene(|scene| scene.items.push(copy), cx);
        self.select(Some(id), cx);
    }

    fn item_names(&self) -> Vec<String> {
        let items = self.scene().into_iter().flat_map(|scene| &scene.items);
        items.map(item_name).collect()
    }

    /// Adds a source on top and selects it.
    pub(super) fn add_item(
        &mut self,
        source: SourceSpec,
        name: &str,
        place: Place,
        cx: &mut Context<Self>,
    ) {
        let Some(scene) = self.scene() else { return };
        let (width, height) = (scene.canvas.width as f32, scene.canvas.height as f32);
        let rect = match place {
            Place::Full => Rect::new(0.0, 0.0, width, height),
            Place::Corner => {
                let (across, margin) = ((width * 0.28).round(), (width * 0.02).round());
                let down = (across * 9.0 / 16.0).round();
                Rect::new(
                    width - across - margin,
                    height - down - margin,
                    across,
                    down,
                )
            }
            Place::Middle => Rect::new(width / 4.0, height / 4.0, width / 2.0, height / 2.0),
        };
        let names = self.item_names();
        let mut item = SceneItem::new(source, rect.x, rect.y, rect.width, rect.height);
        item.name = free_name(name, names.iter().map(String::as_str));
        self.ask_for(&item.source, cx);
        let has_shape = matches!(
            item.source,
            SourceSpec::Color { .. } | SourceSpec::TestPattern { .. } | SourceSpec::Display { .. }
        );
        let id = item.id.clone();
        if !has_shape {
            self.unshaped.insert(id.clone());
        }
        self.adding = false;
        self.edit_scene(|scene| scene.items.push(item), cx);
        self.select(Some(id), cx);
    }

    /// Asks for a picture file and adds it.
    pub(super) fn add_image(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        let name = path.file_name().unwrap_or_default();
                        let name = name.to_string_lossy().into_owned();
                        this.add_item(SourceSpec::Image { path }, &name, Place::Middle, cx);
                        this.focus_items(cx);
                    }
                }
                Ok(Err(error)) => {
                    let notify = &this.services.notify;
                    notify.error("The file dialog could not be opened", error);
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Lets the user pick another screen or window for an item.
    pub(super) fn choose_again(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let (id, old) = (item.id.clone(), item.source.clone());
        let new = match &old {
            SourceSpec::Display { .. } => SourceSpec::Display {
                id: Media::new_picker_id(PickTarget::Display),
            },
            SourceSpec::Window { .. } => SourceSpec::Window {
                id: Media::new_picker_id(PickTarget::Window),
                title: String::new(),
            },
            _ => return,
        };
        // Before the preview opens it.
        self.ask_for(&new, cx);
        let spec = new.clone();
        self.edit_item(&id, |item| item.source = spec, cx);
        let mut items = self.scenes.scenes.iter().flat_map(|scene| &scene.items);
        if !items.any(|item| item.source == old) {
            // A file of its own goes on with the new choice.
            self.edit_setup(
                |setup| {
                    let skips = setup.skips_unchanged(&old);
                    setup.set_skips_unchanged(&old, false);
                    setup.set_skips_unchanged(&new, skips);
                    for source in &mut setup.sources {
                        if let IsoMedia::Video { source, .. } = &mut source.media
                            && *source == old
                        {
                            *source = new.clone();
                        }
                    }
                },
                cx,
            );
        }
        self.forget_choice(&old);
    }
}

/// Whether a source of sound is a voice of a call.
pub fn is_voice(id: &str) -> bool {
    parse_source_id(id)
        .is_some_and(|(_, kind)| matches!(kind, SourceType::Voice | SourceType::Microphone))
}

/// Why something is not shared, and what the button does, with its key.
pub fn ask_tip(reason: &str, button: &str, cx: &App) -> String {
    match builtin_keys::SHARE_AGAIN.hint(cx) {
        Some(key) => format!("{reason} {button} ({key})"),
        None => format!("{reason} {button}"),
    }
}

/// What can be done with a source of the scene, in the list and on the canvas.
pub(super) fn item_menu(
    menu: PopupMenu,
    page: &Entity<RecorderPage>,
    id: &ItemId,
    cx: &App,
) -> PopupMenu {
    let this = page.read(cx);
    let items = this.scene().map(|scene| &scene.items[..]);
    let items = items.unwrap_or_default();
    let Some(index) = items.iter().position(|item| item.id == *id) else {
        return menu;
    };
    let (item, count) = (&items[index], items.len());
    let (locked, visible) = (item.locked, item.visible);
    let offer = this.offer_of(item).filter(|_| visible);
    let menu = match offer.filter(|offer| !offer.is_waiting) {
        Some(offer) => {
            let id = id.clone();
            let ask = keyed_item(offer.button, builtin_keys::SHARE_AGAIN.keys);
            menu.item(does(page, ask, move |page, _, cx| page.choose(&id, cx)))
                .separator()
        }
        None => menu,
    };
    let item =
        |title: &'static str,
         key: &'static str,
         run: fn(&mut RecorderPage, &ItemId, usize, &mut Context<RecorderPage>)| {
            let id = id.clone();
            let item = if key.is_empty() {
                PopupMenuItem::new(title)
            } else {
                keyed_item(title, key)
            };
            does(page, item, move |page, _, cx| run(page, &id, index, cx))
        };
    menu.item(item(
        "Duplicate",
        builtin_keys::DUPLICATE_SOURCE.keys,
        |page, id, _, cx| {
            page.select(Some(id.clone()), cx);
            page.duplicate_item(cx);
        },
    ))
    .item(item(
        if locked { "Unlock" } else { "Lock" },
        "L",
        |page, id, _, cx| {
            page.edit_item(id, |item| item.locked = !item.locked, cx);
        },
    ))
    .item(item(
        if visible { "Hide" } else { "Show" },
        "H",
        |page, id, _, cx| {
            page.edit_item(id, |item| item.visible = !item.visible, cx);
        },
    ))
    .separator()
    .item(
        item(
            "Move up",
            builtin_keys::MOVE_SOURCE_UP.keys,
            |page, id, at, cx| page.move_item(id, at + 1, cx),
        )
        .disabled(index + 1 >= count),
    )
    .item(
        item(
            "Move down",
            builtin_keys::MOVE_SOURCE_DOWN.keys,
            |page, id, at, cx| {
                page.move_item(id, at.saturating_sub(1), cx);
            },
        )
        .disabled(index == 0),
    )
    .item(
        item("Move to top", "", |page, id, _, cx| {
            page.move_item(id, usize::MAX, cx);
        })
        .disabled(index + 1 >= count),
    )
    .item(
        item("Move to bottom", "", |page, id, _, cx| {
            page.move_item(id, 0, cx)
        })
        .disabled(index == 0),
    )
    .separator()
    .item(
        item("Remove", "Delete", |page, id, at, cx| {
            page.remove_item(id, cx);
            page.select_at(at.saturating_sub(1), cx);
            page.focus_items(cx);
        })
        .danger(),
    )
}

/// What the inspector says about an item under its name.
pub fn describe(item: &SceneItem, size: Option<(u32, u32)>) -> String {
    let kind = source_kind(&item.source);
    // An area of one color has no size of its own.
    let size = size.filter(|_| !matches!(item.source, SourceSpec::Color { .. }));
    match size {
        Some((width, height)) => format!("{kind}, {width} \u{d7} {height}"),
        None => kind.to_owned(),
    }
}
