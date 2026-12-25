//! The tabs of the boards.

use super::SoundpadPage;
use super::grid::DraggedPad;
use super::look::{pad_paint, picture};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{icon, step};
use deck_core::color::Rgb;
use deck_soundpad::{Board, BoardId, SoundIcon};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::*;

/// The most pads per row that can be chosen.
const MOST_COLUMNS: u8 = 8;

/// The tab of a board on its way to another place.
#[derive(Clone)]
pub(super) struct DraggedBoard {
    pub id: BoardId,
    pub name: SharedString,
}

/// The width a tab may have, in design pixels, on a page with room and on a narrow one.
const TAB: (f32, f32) = (180.0, 120.0);
/// The width in which tabs that go on fade out, in design pixels.
const FADE: f32 = 24.0;

/// What follows the pointer while something is dragged: it looks like what it was taken from.
pub(super) struct DragLabel {
    pub name: SharedString,
    pub icon: Option<SoundIcon>,
    pub color: Option<Rgb>,
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let fill = match self.color {
            Some(_) => pad_paint(self.color, tokens).fill,
            None => tokens.raised.opacity(0.0),
        };
        div()
            .max_w(u(200.0))
            .rounded(px(radius::CONTROL))
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(
                div()
                    .px(u(12.0))
                    .h(u(32.0))
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .rounded(px(radius::CONTROL))
                    .border_1()
                    .border_color(tokens.outline)
                    .bg(fill)
                    .children(
                        (self.icon.as_ref()).map(|icon| picture(icon, 16.0, tokens.text_secondary)),
                    )
                    .child(div().min_w_0().truncate().child(self.name.clone())),
            )
    }
}

/// A tab whose name is being typed.
pub(super) struct Renaming {
    board: BoardId,
    field: Entity<InputState>,
    _events: Subscription,
}

impl SoundpadPage {
    /// Adds an empty board and asks for its name.
    pub(super) fn add_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The name that is being typed counts.
        self.end_renaming(true, cx);
        let Some(edits) = &self.edits else { return };
        let added = edits.run(|library| {
            let id = library.add_board("New board")?;
            library.set_current_board(&id)?;
            Ok(id)
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(id) = added.recv_async().await else {
                return;
            };
            // Fails when the window was closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| {
                // Its tab comes with the next copy of the library, if it is not there yet.
                this.rename_soon = Some(id);
                this.go_to_new(window, cx);
            });
        })
        .detach();
    }

    /// Turns the tab of a board into a field for its name.
    pub(super) fn rename_board(
        &mut self,
        id: &BoardId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_renaming(true, cx);
        let Some(board) = self.boards.iter().find(|board| board.id == *id) else {
            return;
        };
        let name = board.name.clone();
        let field = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let events = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.end_renaming(true, cx);
                this.tabs_focus.focus(window, cx);
            }
            InputEvent::Blur => this.end_renaming(true, cx),
            _ => {}
        });
        let input = field.clone();
        self.renaming = Some(Renaming {
            board: id.clone(),
            field,
            _events: events,
        });
        // The field can take the keyboard once it was drawn.
        window.defer(cx, move |window, cx| {
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        });
        cx.notify();
    }

    pub(super) fn end_renaming(&mut self, keep: bool, cx: &mut Context<Self>) {
        if self.renaming.is_some() {
            self.store_renaming(keep, cx);
            cx.notify();
        }
    }

    /// Ends typing the name of a board, and stores it if it is to be kept.
    pub(super) fn store_renaming(&mut self, keep: bool, cx: &App) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let name = renaming.field.read(cx).value().trim().to_owned();
        let Some(board) = self.boards.iter_mut().find(|b| b.id == renaming.board) else {
            return;
        };
        if !keep || name.is_empty() || name == board.name {
            return;
        }
        board.name.clone_from(&name);
        if let Some(edits) = &self.edits {
            edits.run(move |library| {
                library.update_board(&renaming.board, |board| board.name = name)
            });
        }
    }

    /// Moves a board by this many places.
    pub(super) fn shift_board(&mut self, id: &BoardId, by: isize) {
        let Some(edits) = &self.edits else { return };
        let id = id.clone();
        edits.run(move |library| {
            let from = library.boards().iter().position(|board| board.id == id);
            let last = library.boards().len() - 1;
            let to = from.and_then(|from| from.checked_add_signed(by));
            match to {
                Some(to) if to <= last => library.move_board(&id, to),
                _ => Ok(()),
            }
        });
    }

    /// Puts the dragged board where `target` is.
    fn drop_board(&mut self, dragged: &BoardId, target: &BoardId) {
        let Some(edits) = &self.edits else { return };
        let (dragged, target) = (dragged.clone(), target.clone());
        edits.run(move |library| {
            let place = |id| library.boards().iter().position(|board| board.id == id);
            match (place(dragged.clone()), place(target)) {
                (Some(from), Some(to)) if from != to => library.move_board(&dragged, to),
                _ => Ok(()),
            }
        });
    }

    /// Deletes a board, after a question if there is something on it.
    pub(super) fn delete_board(
        &mut self,
        id: &BoardId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(edits), Some(board)) = (
            self.edits.clone(),
            self.boards.iter().find(|board| board.id == *id),
        ) else {
            return;
        };
        let id = id.clone();
        let delete = move || {
            let id = id.clone();
            edits.run(move |library| library.remove_board(&id).map(|_| ()));
        };
        let sounds = match board.sounds.len() {
            0 => return delete(),
            1 => "its sound".to_owned(),
            count => format!("its {count} sounds"),
        };
        confirm(
            format!("Delete \u{201c}{}\u{201d}?", board.name),
            format!(
                "This also deletes {sounds}. Files that were linked instead of copied stay where they are. This cannot be undone."
            ),
            "Delete board",
            delete,
            window,
            cx,
        );
    }

    pub(super) fn on_tabs_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.board_id() else { return };
        // Keys for the name that is being typed are not for the tabs.
        if self.renaming.is_some() {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                self.end_renaming(false, cx);
                self.tabs_focus.focus(window, cx);
            }
            return;
        }
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "left" if modifiers.alt => self.shift_board(&id, -1),
            "right" if modifiers.alt => self.shift_board(&id, 1),
            _ if modifiers.modified() => return,
            "f2" => self.rename_board(&id, window, cx),
            "delete" => self.delete_board(&id, window, cx),
            "down" => self.focus.focus(window, cx),
            key => {
                let Some(index) = step(key, Some(self.current), self.boards.len()) else {
                    return;
                };
                let id = self.boards[index].id.clone();
                self.show_board(&id, window, cx);
            }
        }
        cx.stop_propagation();
    }

    fn render_tab(
        &self,
        index: usize,
        board: &Board,
        searching: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        if let Some(renaming) = self.renaming.as_ref().filter(|r| r.board == board.id) {
            return div()
                .w(u(144.0))
                .flex_none()
                .child(
                    Input::new(&renaming.field)
                        .id("board-name")
                        .aria_label("Name of the board")
                        .small()
                        .text_size(u(text::BODY)),
                )
                .into_any_element();
        }
        let selected = index == self.current && !searching;
        let (rest, hovered, pressed) = if selected {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        let accent = tokens.accent;
        let id = board.id.clone();
        let (open, rename) = (id.clone(), id.clone());
        let (target, target_of_pad) = (id.clone(), id.clone());
        let (picture_of_tab, page) = (board.icon.clone(), cx.weak_entity());
        let name = SharedString::from(board.name.clone());
        let dragged = DraggedBoard {
            id: id.clone(),
            name: name.clone(),
        };
        div()
            .id(SharedString::from(format!("board-{id}")))
            .role(Role::Tab)
            .aria_label(name.clone())
            .aria_selected(selected)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(self.boards.len())
            .test_support()
            .flex_none()
            .max_w(u(if narrow { TAB.1 } else { TAB.0 }))
            .h(u(28.0))
            .px(u(12.0))
            .flex()
            .items_center()
            .gap(u(8.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(accent.opacity(0.0))
            .text_color(if selected {
                tokens.text
            } else {
                tokens.text_secondary
            })
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .children((board.icon.as_ref()).map(|icon| picture(icon, 16.0, tokens.text_secondary)))
            .child(div().min_w_0().truncate().child(name))
            .drag_over::<DraggedPad>(move |style, _, _, _| style.border_color(accent))
            .drag_over::<DraggedBoard>(move |style, _, _, _| style.border_color(accent))
            .on_drag(dragged, move |dragged, _, _, cx| {
                // Fails when the page is gone.
                let _ = page.update(cx, |page, _| page.drag_begins(None));
                let label = DragLabel {
                    name: dragged.name.clone(),
                    icon: picture_of_tab.clone(),
                    color: None,
                };
                cx.new(|_| label)
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedBoard, _, _| {
                this.drop_board(&dragged.id, &target);
            }))
            .on_drop(cx.listener(move |this, dragged: &DraggedPad, _, _| {
                this.move_to_board(&dragged.id, &target_of_pad);
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.rename_board(&rename, window, cx);
                } else {
                    this.show_board(&open, window, cx);
                }
            }))
            .into_any_element()
    }

    /// The tabs, with what can be done to the open board behind them.
    pub(super) fn render_boards(
        &self,
        searching: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tabs: Vec<_> = self
            .boards
            .iter()
            .enumerate()
            .map(|(index, board)| self.render_tab(index, board, searching, narrow, cx))
            .collect();
        let tokens = cx.tokens();
        let (accent, quiet) = (tokens.accent, tokens.text_secondary);
        let page = cx.weak_entity();
        let (scroll, window_color) = (self.tabs_scroll.clone(), tokens.window);
        // Tabs go on where they fade out.
        let fades = canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                let width = u(FADE).to_pixels(window.rem_size());
                let clear = window_color.opacity(0.0);
                let (behind, most) = (-scroll.offset().x, scroll.max_offset().x);
                let mut fade = |left: Pixels, angle: f32| {
                    let edge =
                        Bounds::new(point(left, bounds.top()), size(width, bounds.size.height));
                    let gradient = linear_gradient(
                        angle,
                        linear_color_stop(clear, 0.0),
                        linear_color_stop(window_color, 1.0),
                    );
                    window.paint_quad(fill(edge, gradient));
                };
                if behind > px(1.0) {
                    fade(bounds.left(), 270.0);
                }
                if behind < most - px(1.0) {
                    fade(bounds.right() - width, 90.0);
                }
            },
        )
        .absolute()
        .inset_0();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(u(4.0))
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .child(
                        div()
                            .id("boards")
                            .role(Role::TabList)
                            .aria_label("Boards")
                            .test_support()
                            .track_focus(&self.tabs_focus)
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.tabs_scroll)
                            .flex()
                            .gap(u(2.0))
                            .rounded(px(radius::CONTROL))
                            .border_1()
                            // The first tab is in line with the title.
                            .ml(px(-1.0))
                            .border_color(accent.opacity(0.0))
                            .focus_visible(|style| style.border_color(accent))
                            .on_key_down(cx.listener(Self::on_tabs_key))
                            .children(tabs),
                    )
                    .child(fades),
            )
            .child(
                Button::new("add-board")
                    .ghost()
                    .small()
                    .icon(icon("plus", 16.0, quiet))
                    .tooltip("Add a board")
                    .accessibility_label("Add a board")
                    .on_click(cx.listener(|this, _, window, cx| this.add_board(window, cx))),
            )
            .child(
                Button::new("board-menu")
                    .ghost()
                    .small()
                    .icon(icon("ellipsis", 16.0, quiet))
                    .tooltip("Change this board")
                    .accessibility_label("Change this board")
                    .dropdown_menu(move |menu, window, cx| match page.upgrade() {
                        Some(page) => board_menu(menu, &page, window, cx),
                        None => menu,
                    }),
            )
    }
}

/// What can be done to the open board.
fn board_menu(
    menu: PopupMenu,
    page: &Entity<SoundpadPage>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let this = page.read(cx);
    let Some(board) = this.boards.get(this.current) else {
        return menu;
    };
    let (index, count) = (this.current, this.boards.len());
    let (id, columns) = (board.id.clone(), board.columns);
    let item =
        |label: &'static str,
         act: fn(&mut SoundpadPage, &BoardId, &mut Window, &mut Context<SoundpadPage>)| {
            let (page, id) = (page.clone(), id.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                page.update(cx, |page, cx| act(page, &id, window, cx));
            })
        };
    let rows = page.clone();
    let board = id.clone();
    menu.item(item("Rename board", |page, id, window, cx| {
        page.rename_board(id, window, cx);
    }))
    .item(item("Move left", |page, id, _, _| page.shift_board(id, -1)).disabled(index == 0))
    .item(item("Move right", |page, id, _, _| page.shift_board(id, 1)).disabled(index + 1 == count))
    .submenu("Pads per row", window, cx, move |menu, _, _| {
        let choice = |label: String, wanted: Option<u8>| {
            let (page, board) = (rows.clone(), board.clone());
            PopupMenuItem::new(label)
                .checked(columns == wanted)
                .on_click(move |_, _, cx| {
                    let board = board.clone();
                    page.update(cx, |page, _| {
                        if let Some(edits) = &page.edits {
                            edits.run(move |library| {
                                library.update_board(&board, |board| board.columns = wanted)
                            });
                        }
                    });
                })
        };
        (2..=MOST_COLUMNS).fold(
            menu.item(choice("As many as fit".into(), None)),
            |menu, count| menu.item(choice(count.to_string(), Some(count))),
        )
    })
    .separator()
    .item(item("Add a folder of sounds\u{2026}", |page, _, _, cx| {
        page.choose_folder(cx);
    }))
    .item(item("Import a board\u{2026}", |page, _, _, cx| {
        page.choose_bundle(cx)
    }))
    .item(item("Export this board\u{2026}", |page, _, _, cx| {
        page.export_board(cx)
    }))
    .separator()
    .item(
        item("Delete board", |page, id, window, cx| {
            page.delete_board(id, window, cx)
        })
        .danger(),
    )
}

/// Asks before something that cannot be undone.
pub(super) fn confirm(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    ok: &'static str,
    act: impl Fn() + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, text) = (title.into(), text.into());
    let act = std::rc::Rc::new(act);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let act = act.clone();
        dialog
            .confirm()
            .title(title.clone())
            .description(text.clone())
            .ok_text(ok)
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, _| {
                act();
                true
            })
    });
}
