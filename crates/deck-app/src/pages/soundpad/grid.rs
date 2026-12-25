//! The pads: one for each sound of the open board, or for each sound that was found.

use super::boards::{DragLabel, confirm};
use super::look::{length, picture};
use super::{Playing, SoundpadPage};
use crate::theme::{ActiveTokens as _, alpha, radius, text, u};
use crate::ui::{Keycaps, icon};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_soundpad::{BoardId, PlayMode, Sound, SoundId};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;

/// The height of a pad, in design pixels.
const HEIGHT: f32 = 72.0;
/// The space between pads, in design pixels.
const GAP: f32 = 8.0;
/// The least width of a pad, in design pixels.
const MIN_WIDTH: f32 = 136.0;
/// The space at the left and right of the grid, in design pixels.
const PADDING: f32 = 20.0;
/// More keys than this do not fit on a pad as keycaps.
const MOST_KEYCAPS: usize = 3;
/// How much of its color a pad shows.
const TINT: f32 = 0.20;

/// A sound on the page.
#[derive(Clone)]
pub(super) struct Item {
    pub sound: Sound,
    /// The board it is on, while sounds of every board are shown.
    pub board: Option<SharedString>,
    /// What matches the search, in the name.
    pub matches: Vec<Range<usize>>,
}

/// A pad on its way to another place.
#[derive(Clone)]
pub(super) struct DraggedPad {
    pub id: SoundId,
    name: SharedString,
}

/// How many pads of a grid this wide, in design pixels, are next to each other.
pub(super) fn columns(width: f32, wanted: Option<u8>) -> usize {
    let fitting = ((width + GAP) / (MIN_WIDTH + GAP)).floor().max(1.0) as usize;
    match wanted {
        // Somewhat narrower than usual is what the user asked for.
        Some(wanted) => usize::from(wanted.max(1)).min(((width + GAP) / 80.0).max(1.0) as usize),
        None => fitting,
    }
}

/// Where a pad goes from `from` in a grid of `count`, when it has to be before the pad that is at
/// `before` now. The result does not count the pad itself. `None` if it stays.
fn landing(from: usize, before: usize, count: usize) -> Option<usize> {
    let to = if from < before { before - 1 } else { before };
    (to != from && from < count).then_some(to.min(count.saturating_sub(1)))
}

impl SoundpadPage {
    /// The index of the pad that the keyboard is at.
    pub(super) fn cursor(&self) -> Option<usize> {
        let selected = self.selected.as_ref();
        let at = (self.items.iter()).position(|item| Some(&item.sound.id) == selected);
        at.or((!self.items.is_empty()).then_some(0))
    }

    /// A pad goes down, by pointer or key. `held` says that somebody will tell when it goes up.
    pub(super) fn press_pad(&mut self, id: &SoundId, held: bool, cx: &mut Context<Self>) {
        let Some(pad) = &self.pad else { return };
        let mode = self.sound(id).map(|sound| sound.mode);
        let result = if held && mode == Some(PlayMode::Hold) {
            self.held = Some(id.clone());
            pad.press(id)
        } else {
            pad.trigger(id)
        };
        if let Err(error) = result {
            self.on_failed(id, error.to_string());
        }
        cx.notify();
    }

    /// The pad that is held goes up.
    pub(super) fn release_pad(&mut self) {
        if let (Some(id), Some(pad)) = (self.held.take(), &self.pad) {
            pad.release(&id);
        }
    }

    pub(super) fn stop_sound(&mut self, id: &SoundId) {
        if let Some(pad) = &self.pad {
            pad.player().stop_sound(id);
        }
    }

    /// Moves a sound by this many places on its board.
    fn shift_pad(&mut self, id: &SoundId, by: isize) {
        let Some(edits) = &self.edits else { return };
        let id = id.clone();
        edits.run(move |library| {
            let Some(board) = library.board_of(&id) else {
                return Ok(());
            };
            let from = board.sounds.iter().position(|sound| sound.id == id);
            let last = board.sounds.len() - 1;
            let to = from.and_then(|from| from.checked_add_signed(by));
            let board = board.id.clone();
            match to {
                Some(to) if to <= last => library.move_sound(&id, &board, to),
                _ => Ok(()),
            }
        });
    }

    /// Puts the dragged pad where the mark was.
    fn drop_pad(&mut self, id: &SoundId, cx: &mut Context<Self>) {
        let (Some(before), Some(edits), Some(board)) =
            (self.drop_before.take(), &self.edits, self.board_id())
        else {
            return;
        };
        let from = self.items.iter().position(|item| item.sound.id == *id);
        let to = from.and_then(|from| landing(from, before, self.items.len()));
        if let Some(to) = to {
            let id = id.clone();
            edits.run(move |library| library.move_sound(&id, &board, to));
        }
        self.selected = Some(id.clone());
        cx.notify();
    }

    pub(super) fn move_to_board(&mut self, id: &SoundId, board: &BoardId) {
        let Some(edits) = &self.edits else { return };
        let (id, board) = (id.clone(), board.clone());
        edits.run(move |library| {
            if library.board_of(&id).is_some_and(|on| on.id == board) {
                return Ok(());
            }
            library.move_sound(&id, &board, usize::MAX)
        });
    }

    pub(super) fn duplicate(&mut self, id: &SoundId, cx: &mut Context<Self>) {
        let Some(edits) = &self.edits else { return };
        let id = id.clone();
        let copy = edits.run(move |library| library.duplicate_sound(&id));
        cx.spawn(async move |this, cx| {
            if let Ok(copy) = copy.recv_async().await {
                // Fails when the page was closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    this.select_soon = Some(copy);
                    this.refresh(cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn delete_sound(
        &mut self,
        id: &SoundId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(edits), Some(sound)) = (self.edits.clone(), self.sound(id)) else {
            return;
        };
        let title = format!("Delete \u{201c}{}\u{201d}?", sound.name);
        let id = id.clone();
        let text = match &sound.file {
            deck_soundpad::SoundFile::Stored { .. } => {
                "The sound and its copy in the library are deleted. This cannot be undone."
            }
            deck_soundpad::SoundFile::Linked { .. } => {
                "The sound leaves the soundpad. The original file stays where it is."
            }
        };
        let delete = move || {
            let id = id.clone();
            edits.run(move |library| library.remove_sound(&id).map(|_| ()));
        };
        confirm(title, text, "Delete sound", delete, window, cx);
    }

    /// Selects the pad at an index and brings it into view.
    fn go_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(index) else {
            return;
        };
        let id = item.sound.id.clone();
        let row = index / self.columns.max(1);
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        self.select(&id, window, cx);
    }

    pub(super) fn on_grid_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if key == "escape" && !modifiers.modified() {
            if !self.playing.is_empty() {
                self.stop_all(cx);
            } else if !self.query.is_empty() {
                self.clear_search(window, cx);
            } else if self.details.is_some() {
                self.close_details(window, cx);
            } else {
                return;
            }
            cx.stop_propagation();
            return;
        }
        let Some(cursor) = self.cursor() else { return };
        let id = self.items[cursor].sound.id.clone();
        let (columns, last) = (self.columns.max(1), self.items.len() - 1);
        if modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift {
            let by = match key {
                "left" => -1,
                "right" => 1,
                "up" => -(columns as isize),
                "down" => columns as isize,
                _ => return,
            };
            cx.stop_propagation();
            if self.query.is_empty() {
                self.selected = Some(id.clone());
                self.shift_pad(&id, by);
            }
            return;
        }
        if modifiers.modified() {
            return;
        }
        match key {
            "left" => self.go_to(cursor.saturating_sub(1), window, cx),
            "right" => self.go_to((cursor + 1).min(last), window, cx),
            "up" if cursor < columns => self.tabs_focus.focus(window, cx),
            "up" => self.go_to(cursor - columns, window, cx),
            "down" => {
                // The last row may be shorter.
                let is_last_row = cursor / columns == last / columns;
                let below = if is_last_row {
                    cursor
                } else {
                    (cursor + columns).min(last)
                };
                self.go_to(below, window, cx);
            }
            "home" => self.go_to(0, window, cx),
            "end" => self.go_to(last, window, cx),
            "enter" | "space" => {
                if !event.is_held {
                    self.select(&id, window, cx);
                    self.press_pad(&id, true, cx);
                }
            }
            "e" => self.open_details(&id, window, cx),
            "f2" => {
                self.open_details(&id, window, cx);
                if let Some(details) = self.details.clone() {
                    details.update(cx, |details, cx| details.focus_name(window, cx));
                }
            }
            "delete" => self.delete_sound(&id, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn on_grid_key_up(&mut self, event: &KeyUpEvent) {
        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
            self.release_pad();
        }
    }

    fn render_pad(
        &self,
        index: usize,
        item: &Item,
        shows_cursor: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let sound = &item.sound;
        let id = sound.id.clone();
        let name = SharedString::from(sound.name.clone());
        let playing = self.playing.get(&id);
        let failure = self.failures.get(&id).cloned();
        let selected = self.selected.as_ref() == Some(&id);
        let is_edited = selected && self.details.is_some();
        let (accent, quiet) = (tokens.accent, tokens.text_tertiary);
        let fill = match sound.color {
            Some(color) => alpha(color, TINT),
            None => tokens.raised,
        };
        let border = if is_edited || shows_cursor {
            accent
        } else if playing.is_some() {
            accent.opacity(0.4)
        } else if selected {
            tokens.outline
        } else {
            accent.opacity(0.0)
        };
        let label = match playing {
            Some(_) => format!("{name}, playing"),
            None => name.to_string(),
        };
        // The pointer is not in one place for as long as it is over a pad.
        let group = SharedString::from(format!("pad-{id}"));
        let is_hold = sound.mode == PlayMode::Hold;
        let (pressed, clicked, stopped, edited) = (id.clone(), id.clone(), id.clone(), id.clone());
        let page = cx.weak_entity();
        let menu_of = id.clone();
        let hovered = tokens.hovered;
        let dragged = DraggedPad {
            id: id.clone(),
            name: name.clone(),
        };

        let face = match &sound.icon {
            Some(icon) => picture(icon, 20.0, tokens.text_secondary),
            None => icon("audio-lines", 16.0, quiet).into_any_element(),
        };
        let stop = playing.is_some().then(|| {
            Button::new("stop")
                .ghost()
                .xsmall()
                .icon(icon("square", 12.0, tokens.accent_text))
                .tooltip("Stop")
                .accessibility_label(format!("Stop {name}"))
                .tab_stop(false)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.stop_sound(&stopped);
                }))
        });
        let keys = sound.shortcut.map(|shortcut| keys(shortcut, quiet));
        let edit = Button::new("edit")
            .ghost()
            .xsmall()
            .icon(icon("pencil", 12.0, tokens.text_secondary))
            .tooltip("Edit (E)")
            .accessibility_label(format!("Edit {name}"))
            .tab_stop(false)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_details(&edited, window, cx);
            }));
        let corner = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(u(20.0))
            .flex()
            .items_center()
            .justify_end()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .group_hover(group.clone(), |style| style.invisible())
                    .children(keys.filter(|_| stop.is_none())),
            )
            .child(
                // Nothing under these is clicked with them.
                div()
                    .absolute()
                    .right(px(-4.0))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(u(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            // Not hidden altogether, so that a screen reader can press it.
                            .opacity(0.0)
                            .group_hover(group.clone(), |style| style.opacity(1.0))
                            .child(edit),
                    )
                    .children(stop),
            );
        let highlight = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            color: Some(tokens.accent_text),
            ..HighlightStyle::default()
        };
        let title = StyledText::new(name.clone())
            .with_highlights(item.matches.iter().map(|range| (range.clone(), highlight)));
        let note = match (playing, &item.board) {
            (Some(playing), _) if playing.voices > 1 => format!("\u{d7}{}", playing.voices),
            (
                Some(Playing {
                    left: Some(left), ..
                }),
                _,
            ) => length(*left),
            (_, Some(board)) => board.to_string(),
            _ => sound.duration().map(length).unwrap_or_default(),
        };
        let is_board = playing.is_none() && item.board.is_some();

        let pad = div()
            .id(SharedString::from(format!("sound-{id}")))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .aria_selected(selected)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(self.items.len())
            .test_support()
            .group(group.clone())
            .active(|style| style.border_color(tokens.outline))
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_between()
            .p(u(9.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(border)
            .bg(fill)
            .children(playing.map(|playing| {
                sweep(
                    playing,
                    sound
                        .color
                        .map_or(accent.opacity(0.18), |color| alpha(color, TINT)),
                )
            }))
            // Over the fill, whatever color that has.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius::CONTROL - 1.0))
                    .group_hover(group.clone(), |style| style.bg(hovered)),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(div().h(u(20.0)).flex().items_center().child(face))
                    .child(corner),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .line_height(u(20.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .children(failure.map(|failure| {
                        div()
                            .id("failure")
                            .test_support()
                            .flex_none()
                            .child(icon("circle-alert", 14.0, tokens.danger))
                            .tooltip(move |window, cx| {
                                Tooltip::new(failure.clone()).build(window, cx)
                            })
                    }))
                    .child(
                        div()
                            .when(is_board, |this| this.max_w(relative(0.45)))
                            .when(!is_board, |this| this.flex_none())
                            .min_w_0()
                            .truncate()
                            .text_size(u(text::SMALL))
                            // On its own color a pad needs a stronger text.
                            .text_color(tokens.text_secondary)
                            .child(note),
                    ),
            )
            .on_drag(dragged, |dragged, _, _, cx| {
                let label = dragged.name.clone();
                cx.new(|_| DragLabel(label))
            })
            .map(|this| {
                if is_hold {
                    this.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.select(&pressed, window, cx);
                            this.press_pad(&pressed, true, cx);
                        }),
                    )
                } else {
                    this.on_click(cx.listener(move |this, _, window, cx| {
                        this.select(&clicked, window, cx);
                        this.press_pad(&clicked, false, cx);
                    }))
                }
            })
            .context_menu(move |menu, window, cx| match page.upgrade() {
                Some(page) => sound_menu(menu, &page, &menu_of, window, cx),
                None => menu,
            });
        pad.into_any_element()
    }

    fn render_row(
        &mut self,
        row: usize,
        shows_cursor: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let columns = self.columns.max(1);
        let accent = cx.tokens().accent;
        let cursor = self.cursor().filter(|_| shows_cursor);
        let mark = self.drop_before.filter(|_| cx.has_active_drag());
        let arranges = self.query.is_empty();
        let count = self.items.len();
        let cells: Vec<_> = (row * columns..(row + 1) * columns)
            .map(|index| {
                let cell = div().relative().flex_1().min_w_0().h_full();
                let Some(item) = self.items.get(index).cloned() else {
                    return cell;
                };
                let pad = self.render_pad(index, &item, cursor == Some(index), cx);
                // Between two pads; at the end of a row it is behind the last one.
                let is_end = index + 1 == count || (index + 1) % columns == 0;
                let before = mark == Some(index);
                let after = mark == Some(index + 1) && is_end;
                let line = |line: Div| {
                    line.absolute()
                        .top_0()
                        .bottom_0()
                        .w(px(2.0))
                        .rounded(px(1.0))
                        .bg(accent)
                };
                cell.child(pad)
                    .when(before, |cell| {
                        cell.child(line(div().left(u(-GAP / 2.0 - 1.0))))
                    })
                    .when(after, |cell| {
                        cell.child(line(div().right(u(-GAP / 2.0 - 1.0))))
                    })
                    .when(arranges, |cell| {
                        cell.on_drag_move(cx.listener(
                            move |this, event: &DragMoveEvent<DraggedPad>, _, cx| {
                                let position = event.event.position;
                                if event.bounds.contains(&position) {
                                    let behind = position.x > event.bounds.center().x;
                                    let before = Some(index + usize::from(behind));
                                    if this.drop_before != before {
                                        this.drop_before = before;
                                        cx.notify();
                                    }
                                }
                            },
                        ))
                    })
            })
            .collect();
        div()
            .h(u(HEIGHT + GAP))
            .w_full()
            .flex()
            .gap(u(GAP))
            .pb(u(GAP))
            .children(cells)
    }

    /// The pads, in a grid `width` design pixels wide.
    pub(super) fn render_grid(
        &mut self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let wanted = (self.boards.get(self.current))
            .and_then(|board| board.columns)
            .filter(|_| self.query.is_empty());
        self.columns = columns(width - 2.0 * PADDING, wanted);
        let rows = self.items.len().div_ceil(self.columns);
        let shows_cursor = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let render = cx.processor(move |this, range: Range<usize>, _, cx| {
            range
                .map(|row| this.render_row(row, shows_cursor, cx))
                .collect::<Vec<_>>()
        });
        div()
            .id("sounds")
            .role(Role::ListBox)
            .aria_label("Sounds")
            .test_support()
            .track_focus(&self.focus)
            .tab_index(0)
            .size_full()
            .on_key_down(cx.listener(Self::on_grid_key))
            .on_key_up(cx.listener(|this, event, _, _| this.on_grid_key_up(event)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.release_pad()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.release_pad()),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedPad>, _, cx| {
                    if !event.bounds.contains(&event.event.position) && this.drop_before.is_some() {
                        this.drop_before = None;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|this, dragged: &DraggedPad, _, cx| {
                // The button went up, which is all that is said about it here.
                this.release_pad();
                this.drop_pad(&dragged.id, cx);
            }))
            .child(
                uniform_list("pads", rows, render)
                    .track_scroll(&self.scroll)
                    .size_full()
                    .px(u(PADDING))
                    .pt(u(12.0))
                    .pb(u(4.0)),
            )
    }
}

/// How far a sound is, as a fill that grows over the pad.
fn sweep(playing: &Playing, color: Hsla) -> impl IntoElement {
    let share = playing.progress.unwrap_or(1.0);
    div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .w(relative(share))
        .rounded(px(radius::CONTROL - 1.0))
        .bg(color)
}

/// The keys of a sound: as keycaps, or written if there are too many for a pad.
fn keys(shortcut: Shortcut, color: Hsla) -> AnyElement {
    if shortcut.parts_for(Platform::current()).len() <= MOST_KEYCAPS {
        Keycaps::new(shortcut).into_any_element()
    } else {
        div()
            .truncate()
            .text_size(u(text::SMALL))
            .text_color(color)
            .child(shortcut.display_for(Platform::current()).to_string())
            .into_any_element()
    }
}

/// What can be done to a sound, for its pad and for the panel.
pub(super) fn sound_menu(
    menu: PopupMenu,
    page: &Entity<SoundpadPage>,
    id: &SoundId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let this = page.read(cx);
    let is_playing = this.playing.contains_key(id);
    let on = (this.boards.iter())
        .find(|board| board.sounds.iter().any(|sound| sound.id == *id))
        .map(|board| board.id.clone());
    let others: Vec<(BoardId, SharedString)> = (this.boards.iter())
        .filter(|board| Some(&board.id) != on.as_ref())
        .map(|board| (board.id.clone(), board.name.clone().into()))
        .collect();
    let item =
        |label: &'static str,
         act: fn(&mut SoundpadPage, &SoundId, &mut Window, &mut Context<SoundpadPage>)| {
            let (page, id) = (page.clone(), id.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                page.update(cx, |page, cx| act(page, &id, window, cx));
            })
        };
    let first = if is_playing {
        item("Stop", |page, id, _, _| page.stop_sound(id))
    } else {
        item("Play", |page, id, _, cx| page.press_pad(id, false, cx))
    };
    let (to_page, moved) = (page.clone(), id.clone());
    menu.item(first)
        .item(item("Edit", |page, id, window, cx| {
            page.open_details(id, window, cx);
        }))
        .item(item("Duplicate", |page, id, _, cx| page.duplicate(id, cx)))
        .when(!others.is_empty(), |menu| {
            menu.submenu("Move to board", window, cx, move |menu, _, _| {
                others.iter().fold(menu, |menu, (board, name)| {
                    let (page, moved, board) = (to_page.clone(), moved.clone(), board.clone());
                    menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                        page.update(cx, |page, _| page.move_to_board(&moved, &board));
                    }))
                })
            })
        })
        .separator()
        .item(
            item("Delete", |page, id, window, cx| {
                page.delete_sound(id, window, cx)
            })
            .danger(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn pads_fill_the_width() {
        assert_eq!(columns(840.0, None), 5);
        assert_eq!(columns(326.0, None), 2);
        assert_eq!(columns(40.0, None), 1);
        assert_eq!(columns(840.0, Some(3)), 3);
        assert_eq!(columns(326.0, Some(8)), 4);
    }

    #[test]
    fn a_pad_lands_where_the_mark_is() {
        // a b c d: a before d is b c a d.
        assert_eq!(landing(0, 3, 4), Some(2));
        assert_eq!(landing(3, 0, 4), Some(0));
        assert_eq!(landing(0, 4, 4), Some(3));
        // Next to itself.
        assert_eq!(landing(1, 1, 4), None);
        assert_eq!(landing(1, 2, 4), None);
    }
}
