//! The pads: one for each sound of the open board, or for each sound that was found.

use super::boards::DragLabel;
use super::look::{length, pad_paint, picture, stop_mark};
use super::{Playing, SoundboardPage};
use crate::builtin_keys;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    DISABLED, EntryMenu as _, EntryMenus as _, Keycaps, SteadyTooltip as _, confirm, icon,
    keyed_danger, keyed_item,
};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_soundboard::{BoardId, PlayMode, Sound, SoundId, Soundboard, SoundboardError};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;

/// The height of a pad, in design pixels.
const HEIGHT: f32 = 72.0;
/// The space between pads, in design pixels.
const GAP: f32 = 8.0;
/// The least width of a pad, in design pixels, when as many as fit are wanted. Narrower ones, which
/// the user can ask for, show less.
const MIN_WIDTH: f32 = 136.0;
/// The least width of any pad: a short name still fits.
const LEAST_WIDTH: f32 = 112.0;
/// The space between the edge of a pad and what is on it, in design pixels.
const INSET: f32 = 12.0;
/// The size of the picture on a pad, in design pixels.
const FACE: f32 = 20.0;
/// The space at the left and right of the grid, in design pixels.
const PADDING: f32 = 20.0;
/// More keys than this do not fit on a pad as keycaps.
const MOST_KEYCAPS: usize = 3;

/// A sound on the page.
#[derive(Clone)]
pub(super) struct Item {
    pub sound: Sound,
    /// How it was found, while sounds of every board are shown.
    pub found: Option<Found>,
}

/// Why a sound is in the results of a search, and where it is.
#[derive(Clone)]
pub(super) struct Found {
    pub board: String,
    /// What matches in the name, if it does.
    pub name: Option<Vec<Range<usize>>>,
    /// The tag that matches instead, and what of it.
    pub tag: Option<(String, Vec<Range<usize>>)>,
}

impl Found {
    /// The tag and the board, with what matches.
    fn note(&self) -> (String, Vec<Range<usize>>) {
        match &self.tag {
            Some((tag, matches)) => (format!("{tag} \u{b7} {}", self.board), matches.clone()),
            None => (self.board.clone(), Vec::new()),
        }
    }
}

/// What holds a pad down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum HeldBy {
    Space,
    Enter,
    Pointer,
}

impl HeldBy {
    /// The key with this name, if it plays pads.
    pub fn key(name: &str) -> Option<Self> {
        match name {
            "space" => Some(Self::Space),
            "enter" => Some(Self::Enter),
            _ => None,
        }
    }
}

/// A pad on its way to another place.
#[derive(Clone)]
pub(super) struct DraggedPad {
    pub id: SoundId,
    name: SharedString,
}

/// How many pads of a grid this wide, in design pixels, are next to each other: as many as `wanted`
/// if there is room for them.
pub(super) fn columns(width: f32, wanted: Option<u8>) -> usize {
    let fitting = ((width + GAP) / (MIN_WIDTH + GAP)).floor().max(1.0) as usize;
    match wanted {
        Some(wanted) => {
            let most = ((width + GAP) / (LEAST_WIDTH + GAP)).floor().max(1.0) as usize;
            usize::from(wanted.max(1)).min(most)
        }
        None => fitting,
    }
}

/// Where a pad goes from `from` in a grid of `count`, when it has to be before the pad that is at
/// `before` now. The result does not count the pad itself. `None` if it stays.
fn landing(from: usize, before: usize, count: usize) -> Option<usize> {
    let to = if from < before { before - 1 } else { before };
    (to != from && from < count).then_some(to.min(count.saturating_sub(1)))
}

impl SoundboardPage {
    /// The index of the pad that the keyboard is at.
    pub(super) fn cursor(&self) -> Option<usize> {
        let selected = self.selected.as_ref();
        let at = (self.items.iter()).position(|item| Some(&item.sound.id) == selected);
        at.or((!self.items.is_empty()).then_some(0))
    }

    /// Lets the soundboard do something to a sound, which may fail to play.
    pub(super) fn play(
        &self,
        id: &SoundId,
        act: impl FnOnce(&Soundboard, &SoundId) -> Result<(), SoundboardError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(plays) = &self.plays else { return };
        let played = id.clone();
        let failed = plays.run(move |pad| act(pad, &played));
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(reason) = failed.recv_async().await {
                // Fails when the page was closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    this.on_failed(&id, reason);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// A pad goes down. `by` is what will be told of when it goes up, if anything.
    pub(super) fn press_pad(&mut self, id: &SoundId, by: Option<HeldBy>, cx: &mut Context<Self>) {
        let mode = self.sound(id).map(|sound| sound.mode);
        if let Some(by) = by.filter(|_| mode == Some(PlayMode::Hold)) {
            // Nobody saw it go up the last time.
            self.release(by);
            self.held.insert(by, id.clone());
            self.play(id, |pad, id| pad.press(id).map(drop), cx);
        } else {
            self.play(id, |pad, id| pad.trigger(id).map(drop), cx);
        }
    }

    /// A key or the pointer goes up.
    pub(super) fn release(&mut self, by: HeldBy) {
        let Some(id) = self.held.remove(&by) else {
            return;
        };
        let is_held = self.held.values().any(|held| *held == id);
        if let Some(plays) = self.plays.as_ref().filter(|_| !is_held) {
            plays.tell(move |pad| {
                pad.release(&id);
            });
        }
    }

    pub(super) fn release_keys(&mut self) {
        self.release(HeldBy::Space);
        self.release(HeldBy::Enter);
    }

    pub(super) fn release_all(&mut self) {
        self.release_keys();
        self.release(HeldBy::Pointer);
    }

    pub(super) fn stop_sound(&mut self, id: &SoundId) {
        if let Some(plays) = &self.plays {
            let id = id.clone();
            plays.tell(move |pad| {
                pad.player().stop_sound(&id);
            });
        }
    }

    /// Something is dragged now: the pad of a sound, or something else.
    pub(super) fn drag_begins(&mut self, pad: Option<SoundId>) {
        self.dragged = pad;
        // Not files, wherever those went.
        self.files_over = false;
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
                    // The library may have told of it before this did.
                    this.select_new(cx);
                });
            }
        })
        .detach();
    }

    /// Opens the panel of a sound at its name.
    fn rename_sound(&mut self, id: &SoundId, window: &mut Window, cx: &mut Context<Self>) {
        self.open_details(id, window, cx);
        if let Some(details) = self.details.clone() {
            details.update(cx, |details, cx| details.focus_name(window, cx));
        }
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
            deck_soundboard::SoundFile::Stored { .. } => {
                "The sound and its copy in the library are deleted. This cannot be undone."
            }
            deck_soundboard::SoundFile::Linked { .. } => {
                "The sound leaves the soundboard. The original file stays where it is."
            }
        };
        let delete = move || {
            let id = id.clone();
            edits.run(move |library| library.remove_sound(&id).map(|_| ()));
        };
        confirm(title, text, "Delete sound", window, cx, move |_, _| {
            delete()
        });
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
                self.stop_all();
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
        let moves = [
            (builtin_keys::MOVE_SOUND_LEFT, -1),
            (builtin_keys::MOVE_SOUND_RIGHT, 1),
            (builtin_keys::MOVE_SOUND_UP, -(columns as isize)),
            (builtin_keys::MOVE_SOUND_DOWN, columns as isize),
        ];
        let mut moves = moves.into_iter();
        if let Some((_, by)) = moves.find(|(key, _)| key.pressed(&event.keystroke)) {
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
                    self.press_pad(&id, HeldBy::key(key), cx);
                }
            }
            _ if builtin_keys::EDIT_SOUND.pressed(&event.keystroke) => {
                self.open_details(&id, window, cx)
            }
            _ if builtin_keys::RENAME_SOUND.pressed(&event.keystroke) => {
                self.rename_sound(&id, window, cx);
            }
            "delete" => self.delete_sound(&id, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_pad(
        &self,
        index: usize,
        item: &Item,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let sound = &item.sound;
        let id = sound.id.clone();
        let name = SharedString::from(sound.name.clone());
        let playing = self.playing.get(&id);
        let failure = self.failures.get(&id).cloned();
        let selected = self.selected.as_ref() == Some(&id);
        let is_dragged = self.dragged.as_ref() == Some(&id) && cx.has_active_drag();
        let is_small = self.pad_width < MIN_WIDTH;
        let paint = pad_paint(sound.color, tokens);
        // The accent is for the keyboard and for what plays.
        let border = if selected {
            tokens.text_secondary
        } else if playing.is_some() {
            tokens.accent.opacity(0.5)
        } else {
            tokens.separator
        };
        // On a color of its own a pad needs a stronger text.
        let quiet = if sound.color.is_some() {
            tokens.text
        } else {
            tokens.text_secondary
        };
        let label = match playing {
            Some(_) => format!("{name}, playing"),
            None => name.to_string(),
        };
        // The pointer is not in one place for as long as it is over a pad.
        let group = SharedString::from(format!("pad-{id}"));
        let is_hold = sound.mode == PlayMode::Hold;
        let (pressed, clicked, stopped, edited) = (id.clone(), id.clone(), id.clone(), id.clone());
        let menu_of = id.clone();
        let is_cursor = self.cursor() == Some(index);
        let hovered = tokens.hovered;
        let dragged = DraggedPad {
            id: id.clone(),
            name: name.clone(),
        };

        let face = match &sound.icon {
            Some(icon) => picture(icon, FACE, tokens.text_secondary),
            None => icon("audio-lines", 16.0, tokens.text_secondary).into_any_element(),
        };
        let stop = playing.is_some().then(|| {
            Button::new("stop")
                .ghost()
                .xsmall()
                .child(stop_mark(10.0, tokens.text))
                .tooltip("Stop")
                .accessibility_label(format!("Stop {name}"))
                .tab_stop(false)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.stop_sound(&stopped);
                }))
        });
        let room = self.pad_width - 2.0 * INSET - FACE - 8.0;
        let keys = (sound.shortcut).map(|shortcut| keys(shortcut, quiet, room, window));
        let hides_keys = matches!(keys, Some(None));
        let keys = keys.flatten();
        let length_of_sound = sound.duration().map(length).unwrap_or_default();
        let mut all = vec![name.to_string()];
        if is_small && !length_of_sound.is_empty() {
            all.push(length_of_sound.clone());
        }
        if let Some(shortcut) = sound.shortcut.filter(|_| hides_keys) {
            all.push(shortcut.display_for(Platform::current()).to_string());
        }
        // What a small pad has no room for.
        let hidden = (is_small || hides_keys).then(|| SharedString::from(all.join(" \u{b7} ")));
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
            ..HighlightStyle::default()
        };
        let title = StyledText::new(name.clone()).with_highlights(
            (item.found.iter())
                .flat_map(|found| found.name.iter().flatten())
                .map(|range| (range.clone(), highlight)),
        );
        let plain = |text: String| (text, Vec::new());
        let (note, note_matches) = match (playing, &item.found) {
            (Some(playing), _) if playing.voices > 1 => plain(format!("\u{d7}{}", playing.voices)),
            (
                Some(Playing {
                    left: Some(left), ..
                }),
                _,
            ) => plain(length(*left)),
            (_, Some(found)) => found.note(),
            // The name needs the room.
            (None, None) if is_small => plain(String::new()),
            _ => plain(length_of_sound),
        };
        let is_long = playing.is_none() && item.found.is_some();
        let has_note = !note.is_empty();
        let note = StyledText::new(note)
            .with_highlights((note_matches.into_iter()).map(|range| (range, highlight)));
        let (picture_of_pad, color_of_pad) = (sound.icon.clone(), sound.color);
        let dragged_from = cx.weak_entity();
        let read = id.clone();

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
            // With the border.
            .p(u(INSET - 1.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(border)
            .bg(paint.fill)
            .when(is_dragged, |this| this.opacity(DISABLED))
            .children(playing.map(|playing| sweep(playing, paint.sweep)))
            // Before the sign of a failure, which has a tooltip of its own.
            .when_some(hidden, |this, hidden| {
                this.steady_tooltip(move |window, cx| {
                    Tooltip::new(hidden.clone()).build(window, cx)
                })
            })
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
                            .steady_tooltip(move |window, cx| {
                                Tooltip::new(failure.clone()).build(window, cx)
                            })
                    }))
                    .when(has_note, |this| {
                        this.child(
                            div()
                                .when(is_long, |this| this.max_w(relative(0.5)))
                                .when(!is_long, |this| this.flex_none())
                                .min_w_0()
                                .truncate()
                                .text_size(u(text::SMALL))
                                .text_color(quiet)
                                .child(note),
                        )
                    }),
            )
            .on_drag(dragged, move |dragged, _, _, cx| {
                // Fails when the page is gone.
                let _ =
                    dragged_from.update(cx, |page, _| page.drag_begins(Some(dragged.id.clone())));
                let label = DragLabel {
                    name: dragged.name.clone(),
                    icon: picture_of_pad.clone(),
                    color: color_of_pad,
                };
                cx.new(|_| label)
            })
            .map(|this| {
                if is_hold {
                    // Nobody can hold it through a screen reader: it starts and stops in turn.
                    this.on_a11y_action(AccessibleAction::Click, {
                        let page = cx.weak_entity();
                        move |_, window, cx| {
                            // Fails when the page is gone.
                            let _ = page.update(cx, |this, cx| {
                                this.select(&read, window, cx);
                                this.press_pad(&read, None, cx);
                            });
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.select(&pressed, window, cx);
                            this.press_pad(&pressed, Some(HeldBy::Pointer), cx);
                        }),
                    )
                } else {
                    this.on_click(cx.listener(move |this, _, window, cx| {
                        this.select(&clicked, window, cx);
                        this.press_pad(&clicked, None, cx);
                    }))
                }
            })
            .entry_menu_of(
                cx.weak_entity(),
                is_cursor.then_some(&self.current_pad),
                move |this, window, cx| {
                    this.focus.focus(window, cx);
                    this.select(&id, window, cx);
                },
                move |page, menu, window, cx| sound_menu(menu, page, &menu_of, window, cx),
            );
        pad.into_any_element()
    }

    fn render_row(
        &mut self,
        row: usize,
        shows_cursor: bool,
        window: &Window,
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
                let pad = self.render_pad(index, &item, window, cx);
                let has_keyboard = cursor == Some(index);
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
                    .when(has_keyboard, |cell| {
                        cell.child(
                            div()
                                .id("keyboard-cursor")
                                .test_support()
                                .absolute()
                                .inset_0()
                                .rounded(px(radius::CONTROL))
                                .border_2()
                                .border_color(accent),
                        )
                    })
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
        let gaps = GAP * (self.columns - 1) as f32;
        self.pad_width = (width - 2.0 * PADDING - gaps) / self.columns as f32;
        let rows = self.items.len().div_ceil(self.columns);
        let shows_cursor = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let render = cx.processor(move |this, range: Range<usize>, window: &mut Window, cx| {
            range
                .map(|row| this.render_row(row, shows_cursor, window, cx))
                .collect::<Vec<_>>()
        });
        div()
            .id("sounds")
            .role(Role::ListBox)
            .aria_label("Sounds")
            .test_support()
            .track_focus(&self.focus)
            .entry_menus(&self.current_pad)
            .size_full()
            .on_key_down(cx.listener(Self::on_grid_key))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedPad>, _, cx| {
                    if !event.bounds.contains(&event.event.position) && this.drop_before.is_some() {
                        this.drop_before = None;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|this, dragged: &DraggedPad, _, cx| {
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

/// How wide a small text is, in design pixels.
fn width_of(text: String, window: &Window) -> f32 {
    let scale = u(1.0).to_pixels(window.rem_size());
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color: window.text_style().color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = (window.text_system()).shape_line(text.into(), scale * text::SMALL, &[run], None);
    line.width() / scale
}

/// The keys of a sound: as keycaps, or written if there are too many for a pad. Nothing if they do
/// not fit into this many design pixels.
fn keys(shortcut: Shortcut, color: Hsla, room: f32, window: &Window) -> Option<AnyElement> {
    let parts = shortcut.parts_for(Platform::current());
    if parts.len() <= MOST_KEYCAPS {
        let gaps = 4.0 * parts.len().saturating_sub(1) as f32;
        // Two borders and the space at the sides, as `Keycaps` has them.
        let caps = (parts.into_iter()).map(|part| (width_of(part, window) + 10.0).max(20.0));
        let fits = caps.sum::<f32>() + gaps <= room;
        return fits.then(|| Keycaps::new(shortcut).into_any_element());
    }
    let text = shortcut.display_for(Platform::current()).to_string();
    (width_of(text.clone(), window) <= room).then(|| {
        div()
            .text_size(u(text::SMALL))
            .text_color(color)
            .child(text)
            .into_any_element()
    })
}

const DELETE: &str = "Delete";

/// What can be done to a sound, for its pad and for the panel.
pub(super) fn sound_menu(
    menu: PopupMenu,
    page: &Entity<SoundboardPage>,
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
    let item = |label: &'static str,
                key: Option<&'static str>,
                act: fn(
        &mut SoundboardPage,
        &SoundId,
        &mut Window,
        &mut Context<SoundboardPage>,
    )| {
        let (page, id) = (page.clone(), id.clone());
        let item = match label {
            DELETE => keyed_danger(label, key),
            _ => keyed_item(label, key),
        };
        item.on_click(move |_, window, cx| {
            page.update(cx, |page, cx| act(page, &id, window, cx));
        })
    };
    let first = if is_playing {
        item("Stop", None, |page, id, _, _| page.stop_sound(id))
    } else {
        let key = builtin_keys::PLAY_SOUND.shown(cx);
        item("Play", key, |page, id, _, cx| page.press_pad(id, None, cx))
    };
    // As with the keys, not among what a search found.
    let place = (this.items.iter())
        .position(|item| item.sound.id == *id)
        .filter(|_| this.query.is_empty());
    let last = this.items.len().saturating_sub(1);
    let (left, right) = (
        builtin_keys::MOVE_SOUND_LEFT.shown(cx),
        builtin_keys::MOVE_SOUND_RIGHT.shown(cx),
    );
    let (edit, rename) = (
        builtin_keys::EDIT_SOUND.shown(cx),
        builtin_keys::RENAME_SOUND.shown(cx),
    );
    let (to_page, moved) = (page.clone(), id.clone());
    menu.item(first)
        .item(item("Edit", edit, |page, id, window, cx| {
            page.open_details(id, window, cx);
        }))
        .item(item("Rename", rename, |_, id, window, cx| {
            // The menu that is closing would take the keyboard from the field.
            let (id, page) = (id.clone(), cx.entity());
            window.defer(cx, move |window, cx| {
                page.update(cx, |page, cx| page.rename_sound(&id, window, cx));
            });
        }))
        .item(item("Duplicate", None, |page, id, _, cx| {
            page.duplicate(id, cx)
        }))
        .item(
            item("Move left", left, |page, id, _, _| page.shift_pad(id, -1))
                .disabled(place.is_none_or(|place| place == 0)),
        )
        .item(
            item("Move right", right, |page, id, _, _| page.shift_pad(id, 1))
                .disabled(place.is_none_or(|place| place == last)),
        )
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
        .item(item(DELETE, Some("Delete"), |page, id, window, cx| {
            page.delete_sound(id, window, cx)
        }))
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
        // Never so narrow that a name does not fit.
        assert_eq!(columns(326.0, Some(8)), 2);
        assert_eq!(columns(840.0, Some(8)), 7);
        assert_eq!(columns(40.0, Some(8)), 1);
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
