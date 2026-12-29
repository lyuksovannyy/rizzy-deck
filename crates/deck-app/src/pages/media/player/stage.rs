//! The videos on the stage, and moving them by hand in the custom layout.

use super::actions::Entry;
use super::effects::Target;
use super::keys::{self, Press};
use super::transport::TRANSPORT;
use super::{FullScreen, RecordingPlayer, Status};
use crate::builtin_keys as all;
use crate::pages::recorder::picture::filled;
use crate::pages::recorder::widgets::Titled as _;
use crate::theme::{ActiveTokens as _, radius, text, to_px, u};
use crate::ui::{Keycaps, SteadyTooltip as _, icon};
use deck_recorder::CanvasSize;
use deck_recorder::takes::{
    CustomLayout, Edit, LayoutMode, PlaceHandle, Placed, ProblemWith, SNAP_REACH, SnapGuides,
    SnapLines, StageRect, StageSize, arrange_edited, grow_place, move_place, resize_place,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, ShowContextMenu};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// How near the pointer has to be to a handle, in the units of the stage.
const REACH: f32 = 8.0;
/// How far the pointer goes before a click becomes a drag.
pub(super) const SHAKE: f32 = 3.0;
/// The side of a handle.
pub(super) const HANDLE: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    Move,
    Resize(PlaceHandle),
}

struct Gesture {
    drag: Drag,
    /// The place of the video when the button went down, and that of the pointer.
    start: StageRect,
    pressed: (f32, f32),
    lines: SnapLines,
    guides: SnapGuides,
    /// The layout before, to go back to.
    before: (Option<LayoutMode>, Option<CustomLayout>),
    has_moved: bool,
}

/// While the videos of the custom layout are moved.
#[derive(Default)]
pub struct Arranging {
    /// The place in the videos of the take of the one that keys move.
    pub selected: Option<usize>,
    gesture: Option<Gesture>,
}

impl RecordingPlayer {
    /// The videos on the stage by their places in the take, and where each is. [`Placed::input`] is a place
    /// in the first.
    pub(super) fn places(&self, stage: StageSize) -> (Vec<usize>, Vec<Placed>) {
        let Some(take) = &self.take else {
            return (Vec::new(), Vec::new());
        };
        // A single file has one at most.
        let only = self.session().is_none().then_some(0);
        if let Some(tile) = self.solo.or(only.filter(|_| !take.tiles.is_empty())) {
            let whole = StageRect::new(0.0, 0.0, stage.width, stage.height);
            let size = take.tiles.get(tile).map(|tile| self.shape_of(tile));
            let rect = whole.fitted(size.unwrap_or((1280, 720)));
            return (vec![tile], vec![Placed { input: 0, rect }]);
        }
        let videos = self.videos();
        let (usual, custom) = (self.settings.layout, self.settings.custom.as_ref());
        let none = Edit::default();
        let edit = if self.is_editing() { &self.edit } else { &none };
        let places = arrange_edited(take, &videos, &self.view, (usual, custom), edit, stage);
        (videos, places)
    }

    /// Lets the user move the videos of the custom layout.
    pub fn arrange(&mut self, cx: &mut Context<Self>) {
        self.solo = None;
        self.is_used = true;
        self.arranging = Some(Arranging::default());
        cx.notify();
    }

    pub(super) fn stop_arranging(&mut self, cx: &mut Context<Self>) {
        self.arranging = None;
        cx.notify();
    }

    /// Escape gives up a drag, then the selection, then ends it.
    pub(super) fn leave_arranging_by_one(&mut self, cx: &mut Context<Self>) {
        let Some(arranging) = &mut self.arranging else {
            return;
        };
        if let Some(gesture) = arranging.gesture.take() {
            if gesture.has_moved {
                (self.view.layout, self.view.custom) = gesture.before;
                // What was dragged so far may have been saved already.
                self.unsaved.view = true;
                self.changed(cx);
            }
        } else if arranging.selected.take().is_none() {
            self.stop_arranging(cx);
        }
    }

    /// Goes back to the custom layout of the settings, or to a spiral.
    fn reset_custom(&mut self, cx: &mut Context<Self>) {
        self.view.custom = None;
        self.unsaved.view = true;
        self.changed(cx);
    }

    fn use_for_others(&mut self, cx: &mut Context<Self>) {
        let Some(take) = self.take.clone() else {
            return;
        };
        let (videos, places) = self.places(self.size);
        let usual = CustomLayout::by_rank(&take, &videos, &places, self.size);
        self.settings.custom = Some(usual);
        self.settings.layout = LayoutMode::Custom;
        self.unsaved.settings = true;
        self.changed(cx);
        let notify = &self.services.notify;
        notify.success("Recordings without their own layout use this one", "");
    }

    /// Puts a video there, above all others.
    fn put(&mut self, tile: usize, rect: StageRect, cx: &mut Context<Self>) {
        let Some(take) = self.take.clone() else {
            return;
        };
        let (videos, mut places) = self.places(self.size);
        let Some(at) = places.iter().position(|place| videos[place.input] == tile) else {
            return;
        };
        let moved = Placed {
            rect,
            ..places.remove(at)
        };
        places.push(moved);
        let before = self.view.custom.take();
        let new = CustomLayout::of(&take, &videos, &places, self.size, before.as_ref());
        self.view.custom = Some(new);
        // It may have been the usual layout until now, which another one can take the place of.
        self.view.layout = Some(LayoutMode::Custom);
        self.unsaved.view = true;
        self.changed(cx);
    }

    /// Where the selected video is.
    fn selected_place(&self) -> Option<(usize, StageRect)> {
        let tile = self.arranging.as_ref()?.selected?;
        let (videos, places) = self.places(self.size);
        let mut places = places.iter();
        let place = places.find(|place| videos[place.input] == tile)?;
        Some((tile, place.rect))
    }

    pub(super) fn nudge(&mut self, by: (f32, f32), cx: &mut Context<Self>) -> bool {
        let Some((tile, rect)) = self.selected_place() else {
            return false;
        };
        let lines = SnapLines::new(self.size, []);
        let (rect, _) = move_place(rect, by, &lines, 0.0);
        self.put(tile, rect, cx);
        true
    }

    pub(super) fn grow(&mut self, by: f32, cx: &mut Context<Self>) -> bool {
        let Some((tile, rect)) = self.selected_place() else {
            return false;
        };
        self.put(tile, grow_place(rect, by, self.size), cx);
        true
    }

    pub(super) fn on_stage(&self, at: Point<Pixels>) -> (f32, f32) {
        let (origin, unit) = self.place;
        let from = at - origin;
        (f32::from(from.x) / unit, f32::from(from.y) / unit)
    }

    fn stage_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.arranging.is_none() {
            return;
        }
        self.focus.focus(window, cx);
        cx.stop_propagation();
        let at = self.on_stage(event.position);
        let handle = self.selected_place().and_then(|(tile, rect)| {
            let handle = PlaceHandle::ALL.into_iter().find(|handle| {
                let (x, y) = handle.on(rect);
                (x - at.0).abs() <= REACH && (y - at.1).abs() <= REACH
            })?;
            Some((tile, rect, Drag::Resize(handle)))
        });
        let (videos, places) = self.places(self.size);
        let hit = handle.or_else(|| {
            let is_under = |place: &&Placed| {
                let rect = place.rect;
                (rect.x..rect.x + rect.width).contains(&at.0)
                    && (rect.y..rect.y + rect.height).contains(&at.1)
            };
            // The last one is on top.
            let place = places.iter().rev().find(is_under)?;
            Some((videos[place.input], place.rect, Drag::Move))
        });
        let others = places.iter().filter(|place| {
            let tile = hit.map(|(tile, ..)| tile);
            Some(videos[place.input]) != tile
        });
        let lines = SnapLines::new(self.size, others.map(|place| place.rect));
        let before = (self.view.layout, self.view.custom.clone());
        if let Some(arranging) = &mut self.arranging {
            arranging.selected = hit.map(|(tile, ..)| tile);
            arranging.gesture = hit.map(|(_, start, drag)| Gesture {
                drag,
                start,
                pressed: at,
                lines,
                guides: SnapGuides::default(),
                before,
                has_moved: false,
            });
        }
        cx.notify();
    }

    fn stage_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        // The button went up where nobody saw it, such as outside of the window.
        if event.pressed_button != Some(MouseButton::Left) {
            self.stage_up(cx);
            return;
        }
        let at = self.on_stage(event.position);
        let Some(arranging) = &mut self.arranging else {
            return;
        };
        let (Some(tile), Some(gesture)) = (arranging.selected, &mut arranging.gesture) else {
            return;
        };
        let by = (at.0 - gesture.pressed.0, at.1 - gesture.pressed.1);
        if !gesture.has_moved && by.0.abs().max(by.1.abs()) < SHAKE {
            return;
        }
        gesture.has_moved = true;
        let modifiers = event.modifiers;
        let is_free = modifiers.secondary(cx) || modifiers.alt;
        let reach = if is_free { 0.0 } else { SNAP_REACH };
        let (rect, guides) = match gesture.drag {
            Drag::Move => move_place(gesture.start, by, &gesture.lines, reach),
            Drag::Resize(handle) => {
                let keep_shape = !modifiers.shift;
                resize_place(gesture.start, handle, by, keep_shape, &gesture.lines, reach)
            }
        };
        gesture.guides = guides;
        self.put(tile, rect, cx);
    }

    fn stage_up(&mut self, cx: &mut Context<Self>) {
        if let Some(arranging) = &mut self.arranging
            && arranging.gesture.take().is_some()
        {
            cx.notify();
        }
    }

    // Drawing

    /// What can be done while arranging, in the place of the time and the buttons for playing.
    pub(super) fn render_arrange_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.arranging.as_ref()?;
        let tokens = cx.tokens();
        let bar = div()
            .id("arrange-bar")
            .test_support()
            .flex_none()
            .w_full()
            .min_h(u(TRANSPORT))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(8.0))
            .child(
                div()
                    .id("arrange-hint")
                    .test_support()
                    .flex_1()
                    .min_w(u(180.0))
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_secondary)
                    .child("Drag a video to move it, or a handle to resize it.")
                    .steady_tooltip(|window, cx| {
                        Tooltip::element(|_, cx| render_keys(cx)).build(window, cx)
                    }),
            )
            .child(
                Button::new("reset-custom")
                    .outline()
                    .small()
                    .title("Reset")
                    .on_click(cx.listener(|this, _, _, cx| this.reset_custom(cx))),
            )
            .child(
                Button::new("use-for-others")
                    .outline()
                    .small()
                    .title("Use for other recordings")
                    .on_click(cx.listener(|this, _, _, cx| this.use_for_others(cx))),
            )
            .child(
                Button::new("stop-arranging")
                    .primary()
                    .small()
                    .title("Done")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.stop_arranging(cx);
                    })),
            );
        Some(bar.into_any_element())
    }

    pub(super) fn render_stage(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let is_arranging = self.arranging.is_some();
        let stage = div()
            .id("recording-stage")
            .role(Role::Group)
            .aria_label("Videos")
            .test_support()
            .size_full()
            .relative()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::stage_down));
        if let Some((sign, title, about)) = self.message() {
            // What is not seen is not decoded either.
            self.rooms.clear();
            self.tell();
            if self.session().is_none() {
                // The viewer says it.
                return stage.into_any_element();
            }
            return stage
                .child(render_message(sign, title, about, cx))
                .into_any_element();
        }
        let follow = (is_arranging || self.is_editing()).then(|| follow(cx.entity()));
        stage
            .child(filled(move |bounds, window, cx| {
                this.update(cx, |this, cx| this.render_videos(bounds, window, cx))
                    // The player is gone, and this with the next picture.
                    .unwrap_or_else(|_| div().into_any_element())
            }))
            .children(self.render_pill(cx))
            .children(follow)
            .into_any_element()
    }

    /// What stands in place of videos.
    fn message(&self) -> Option<(&'static str, SharedString, SharedString)> {
        if let Status::Failed(trouble) = &self.status {
            return Some((
                trouble.icon,
                trouble.title.clone().into(),
                trouble.text.clone().into(),
            ));
        }
        let take = self.take.as_ref()?;
        if take.tiles.is_empty() {
            let names: Vec<_> = take.sounds.iter().map(|sound| &*sound.label).collect();
            return Some(("audio-lines", "Sound only".into(), names.join(", ").into()));
        }
        if self.videos().is_empty() && self.solo.is_none() {
            let text = "Turn one on in the list below.";
            return Some(("eye-off", "All videos are hidden".into(), text.into()));
        }
        None
    }

    /// What is said over the videos.
    fn render_pill(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let tokens = cx.tokens();
        let is_opening = self.status == Status::Opening { is_slow: true };
        let (id, words) = if is_opening || self.state.is_loading {
            ("stage-loading", "Loading\u{2026}".to_owned())
        } else {
            let name = self.alone()?;
            let press = match self.full {
                FullScreen::Off => Press::Back,
                // There that leaves full screen first.
                _ => Press::All,
            };
            let keys = keys::key_of(press).and_then(|key| key.hint(cx));
            ("stage-alone", only_shown(name, keys))
        };
        let pill = div()
            .absolute()
            .bottom(u(8.0))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id(id)
                    .role(Role::Status)
                    .aria_label(words.clone())
                    .test_support()
                    .max_w(relative(0.9))
                    .truncate()
                    .px(u(8.0))
                    .py(u(4.0))
                    .rounded(px(radius::CONTROL))
                    .bg(tokens.panel)
                    .border_1()
                    .border_color(tokens.outline)
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text)
                    .child(words),
            );
        Some(pill.into_any_element())
    }

    fn render_videos(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unit = f32::from(to_px(u(1.0), window)).max(0.01);
        let side = |length: Pixels| f32::from(length) / unit;
        let stage = StageSize::new(side(bounds.size.width), side(bounds.size.height));
        (self.size, self.place) = (stage, (bounds.origin, unit));
        let ground = div().size_full().relative();
        if self.status != Status::Ready {
            // The sizes of the videos may not be known yet.
            return ground.into_any_element();
        }
        let (videos, places) = self.places(stage);
        let Some(take) = self.take.clone() else {
            return ground.into_any_element();
        };
        let scale = window.scale_factor() * unit;
        let rooms = places.iter().filter_map(|place| {
            let tile = videos[place.input];
            let size = self.shape_of(take.tiles.get(tile)?);
            let room = place.rect.fitted(size);
            let side = |length: f32| (length * scale).round().max(1.0) as u32;
            // What is decoded is turned afterwards.
            let (width, height) = self.turned_size((side(room.width), side(room.height)));
            Some((tile, CanvasSize::new(width, height)))
        });
        self.rooms = rooms.collect();
        self.tell();

        let is_arranging = self.arranging.is_some();
        let count = places.len();
        let mut parts: Vec<AnyElement> = Vec::with_capacity(count + 1);
        let mut above = Vec::new();
        if self.session().is_none() && !self.is_editing() {
            let films =
                (places.iter()).map(|place| self.render_film(videos[place.input], place.rect));
            return ground.children(films).into_any_element();
        }
        for place in &places {
            parts.push(self.render_video(videos[place.input], place.rect, count, cx));
            if is_arranging {
                // Right above its video, so that one that lies on top of it covers both.
                parts.push(self.render_outline(videos[place.input], place.rect, cx));
            } else {
                let [boxes, handles] = self.render_texts(videos[place.input], place.rect, cx);
                parts.extend(boxes);
                above.extend(handles);
            }
        }
        if is_arranging {
            parts.extend(self.render_selection(&videos, &places, cx));
        }
        parts.extend(above);
        ground.children(parts).into_any_element()
    }

    fn render_video(
        &self,
        tile: usize,
        rect: StageRect,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let video = self.take.as_ref().and_then(|take| take.tiles.get(tile));
        let (id, name) = video.map_or_else(Default::default, |video| {
            (video.id.clone(), SharedString::from(video.label.clone()))
        });
        let picture = self.pictures.get(&tile).cloned();
        let problem = self.problem_with(&ProblemWith::Tile(id.clone()));
        let is_arranging = self.arranging.is_some();
        let is_alone = self.solo.is_some();
        // With only one there is nothing to choose.
        let can_choose = !is_arranging && (is_alone || count > 1);
        let group = SharedString::from(format!("video-{id}"));
        let label = match is_alone {
            true => "Show all videos".to_owned(),
            false => format!("Show only {name}"),
        };
        let caption = |words: SharedString| {
            div()
                .max_w_full()
                .truncate()
                .px(u(6.0))
                .py(u(2.0))
                .rounded(px(radius::SMALL))
                .bg(tokens.panel)
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(tokens.text)
                .child(words)
        };
        let is_empty = picture.is_none() && problem.is_none();
        let is_left_out = self.is_editing() && !self.is_kept(Target::Video(tile));
        let focus = self.tile_focus(tile, can_choose, cx);
        let player = cx.weak_entity();
        let is_file = self.session().is_none();
        div()
            .id(group.clone())
            .track_focus(&focus)
            .role(if can_choose {
                Role::Button
            } else {
                Role::Image
            })
            .aria_label(if can_choose {
                label.into()
            } else {
                name.clone()
            })
            .test_support()
            .group(group.clone())
            .absolute()
            .left(u(rect.x))
            .top(u(rect.y))
            .w(u(rect.width))
            .h(u(rect.height))
            .rounded(px(radius::SMALL))
            .when(is_empty || problem.is_some(), |this| this.bg(tokens.raised))
            .children(picture.filter(|_| problem.is_none()).map(|picture| {
                img(picture)
                    .size_full()
                    .rounded(px(radius::SMALL))
                    .when(is_left_out, |this| this.opacity(0.35))
                    .object_fit(ObjectFit::Contain)
            }))
            .when(is_left_out, |this| {
                this.child(
                    div()
                        .absolute()
                        .left(u(4.0))
                        .bottom(u(4.0))
                        .right(u(4.0))
                        .flex()
                        .child(caption("Not saved".into())),
                )
            })
            .when_some(problem, |this, problem| {
                let why = SharedString::from(problem);
                this.flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(u(4.0))
                    .overflow_hidden()
                    .child(icon("triangle-alert", 16.0, tokens.danger))
                    .child(
                        div()
                            .max_w_full()
                            .px(u(8.0))
                            .text_center()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .child("Can\u{2019}t play this video"),
                    )
                    .steady_tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx))
            })
            .children(self.session().map(|_| {
                div()
                    .absolute()
                    .left(u(4.0))
                    .top(u(4.0))
                    .right(u(4.0))
                    .flex()
                    // While nothing is shown yet, and while they are moved, the names tell them apart.
                    .when(!is_empty && !is_arranging, |this| {
                        this.invisible()
                            .group_hover(group.clone(), |style| style.visible())
                    })
                    .child(caption(name.clone()))
            }))
            .when(can_choose, |this| {
                this.cursor_pointer()
                    .child(
                        // Over the picture, which would hide a border below it.
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(radius::SMALL))
                            .border_2()
                            .border_color(tokens.accent.opacity(0.0))
                            .group_hover(group, |style| {
                                style.border_color(tokens.accent.opacity(0.6))
                            }),
                    )
                    .focus_visible(|style| style.border_2().border_color(tokens.accent))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if !event.is_keyboard() {
                            // So that Space plays, and does not press the video again.
                            this.focus.focus(window, cx);
                        }
                        this.show_alone(Some(tile), cx);
                    }))
            })
            .when(is_arranging, |this| this.cursor(CursorStyle::OpenHand))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    // After the menu Space plays, as after a click.
                    this.focus.focus(window, cx);
                    window.prevent_default();
                }),
            )
            .map(|this| match is_file {
                // The menu is that of the viewer.
                true => this.into_any_element(),
                false => this
                    .context_menu(move |menu, _, cx| {
                        Self::entry_menu(&player, Entry::Video(tile), menu, cx)
                    })
                    .into_any_element(),
            })
    }

    /// The keyboard of a video. It is a stop for Tab only where a click does something.
    fn tile_focus(&self, tile: usize, is_stop: bool, cx: &App) -> FocusHandle {
        let mut all = self.tile_focus.borrow_mut();
        let focus = all.entry(tile).or_insert_with(|| cx.focus_handle());
        focus.clone().tab_index(0).tab_stop(is_stop)
    }

    /// Opens the menu of the text or the video that is selected, or of the only video on the stage, while the player
    /// itself has the keyboard. The menu of a video or a row with the keyboard goes first.
    pub(super) fn open_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.are_keys_for_text(window, cx) && self.open_text_menu(window, cx) {
            return;
        }
        let (videos, places) = self.places(self.size);
        let only = match &places[..] {
            [place] => Some(videos[place.input]),
            _ => None,
        };
        let selected = self.arranging.as_ref().and_then(|now| now.selected);
        let focus = selected.or(only);
        let focus = focus.and_then(|tile| self.tile_focus.borrow().get(&tile).cloned());
        match focus.filter(|focus| !focus.is_focused(window)) {
            Some(focus) => {
                focus.focus(window, cx);
                window.dispatch_action(Box::new(ShowContextMenu), cx);
            }
            None => cx.propagate(),
        }
    }

    fn render_outline(&self, tile: usize, rect: StageRect, cx: &Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let selected = self.arranging.as_ref().and_then(|now| now.selected);
        // Two lines side by side, one of which can be seen on any picture.
        let (outer, inner) = match selected == Some(tile) {
            true => (tokens.accent, tokens.on_accent),
            false => (tokens.text_secondary, tokens.panel),
        };
        div()
            .absolute()
            .left(u(rect.x))
            .top(u(rect.y))
            .w(u(rect.width))
            .h(u(rect.height))
            .border_1()
            .border_color(outer)
            .child(div().size_full().border_1().border_color(inner))
            .into_any_element()
    }

    /// The handles of the selected video, and the lines it has snapped to.
    fn render_selection(
        &self,
        videos: &[usize],
        places: &[Placed],
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let tokens = cx.tokens();
        let Some(arranging) = &self.arranging else {
            return Vec::new();
        };
        let mut parts: Vec<AnyElement> = Vec::new();
        let guides = arranging.gesture.as_ref().map(|gesture| gesture.guides);
        let guides = guides.unwrap_or_default();
        if let Some(x) = guides.x {
            let line = div().absolute().top_0().h_full().w(px(1.0));
            parts.push(line.left(u(x)).bg(tokens.accent).into_any_element());
        }
        if let Some(y) = guides.y {
            let line = div().absolute().left_0().w_full().h(px(1.0));
            parts.push(line.top(u(y)).bg(tokens.accent).into_any_element());
        }
        let mut all = places.iter();
        let selected = all.find(|place| arranging.selected == Some(videos[place.input]));
        let Some(selected) = selected else {
            return parts;
        };
        parts.extend(PlaceHandle::ALL.map(|handle| {
            let (x, y) = handle.on(selected.rect);
            let cursor = match (handle.x, handle.y) {
                (0, _) => CursorStyle::ResizeUpDown,
                (_, 0) => CursorStyle::ResizeLeftRight,
                (x, y) if x == y => CursorStyle::ResizeUpLeftDownRight,
                _ => CursorStyle::ResizeUpRightDownLeft,
            };
            let name = format!("place-handle{:+}{:+}", handle.x, handle.y);
            div()
                .id(SharedString::from(name))
                .test_support()
                .absolute()
                .left(u(x - HANDLE / 2.0))
                .top(u(y - HANDLE / 2.0))
                .size(u(HANDLE))
                .rounded(px(2.0))
                .bg(tokens.accent)
                .border_1()
                .border_color(tokens.on_accent)
                .cursor(cursor)
                .into_any_element()
        }));
        parts
    }

    /// Whether the stage covers the window.
    pub fn is_full_screen(&self) -> bool {
        self.full != FullScreen::Off
    }

    /// How far it is, for tests and pictures.
    pub fn has_pictures(&self) -> bool {
        self.status == Status::Ready
            && !self.pictures.is_empty()
            && (self.rooms.keys()).all(|tile| self.pictures.contains_key(tile))
    }

    /// Where the videos are, by name, in the units of the stage, for tests.
    pub fn placed(&self) -> Vec<(String, StageRect)> {
        let (videos, places) = self.places(self.size);
        let take = self.take.as_ref();
        let named = places.iter().filter_map(|place| {
            let tile = take?.tiles.get(videos[place.input])?;
            Some((tile.label.clone(), place.rect))
        });
        named.collect()
    }

    /// The size of the stage, for tests.
    pub fn stage_size(&self) -> StageSize {
        self.size
    }

    /// The length of the recording, for tests.
    pub fn duration(&self) -> Duration {
        self.length()
    }
}

/// Lets the pointer drag, wherever it goes in the window.
fn follow(player: Entity<RecordingPlayer>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            let on_move = player.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let is_held = (on_move.read(cx).arranging.as_ref())
                    .is_some_and(|arranging| arranging.gesture.is_some());
                if is_held {
                    on_move.update(cx, |player, cx| player.stage_move(event, cx));
                } else if on_move.read(cx).holds_text() {
                    on_move.update(cx, |player, cx| player.drag_text(event, cx));
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    player.update(cx, |player, cx| {
                        player.stage_up(cx);
                        player.drop_text(cx);
                    });
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// What the keys do while the videos are arranged.
fn render_keys(cx: &App) -> impl IntoElement + use<> {
    let line = |title: &'static str, keys: Vec<AnyElement>| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(u(24.0))
            .child(title)
            .child(div().flex().items_center().gap(u(10.0)).children(keys))
    };
    let number = |key: &all::BuiltinKey| Keycaps::parse(key.keys).at(key.place).into_any_element();
    let numbers = vec![
        number(&all::FIRST_VIDEO),
        "to".into_any_element(),
        number(&all::NINTH_VIDEO),
    ];
    let others = keys::for_arranging().into_iter();
    let others = others.map(|(title, keys)| {
        let keys = keys.into_iter().map(IntoElement::into_any_element);
        line(title, keys.collect())
    });
    div()
        .id("arrange-keys")
        .test_support()
        .flex()
        .flex_col()
        .gap(u(4.0))
        .child(line("Select a video", numbers))
        .children(others)
        .child(
            div()
                .text_size(u(text::SMALL))
                .text_color(cx.tokens().text_secondary)
                .child("Alt turns snapping off. Shift lets the shape change."),
        )
}

/// `keys` show all again, unless a shortcut of the user has them.
fn only_shown(name: &str, keys: Option<String>) -> String {
    let only = format!("Only {name} is shown.");
    match keys {
        Some(keys) => format!("{only} {keys} shows all."),
        None => only,
    }
}

fn render_message(
    sign: &'static str,
    title: SharedString,
    about: SharedString,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    div()
        .id("player-message")
        .role(Role::Status)
        .aria_label(title.clone())
        .test_support()
        .size_full()
        .overflow_hidden()
        .rounded(px(radius::CONTROL))
        .bg(tokens.raised)
        .p(u(12.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(u(4.0))
        .text_center()
        .child(icon(sign, 20.0, tokens.text_secondary))
        .child(
            div()
                .line_height(u(20.0))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(
            div()
                .max_w(u(400.0))
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(tokens.text_secondary)
                .child(about),
        )
}

#[cfg(test)]
mod tests {
    use super::only_shown;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_key_is_named_only_if_it_works() {
        let words = only_shown("Left", Some("0".into()));
        assert_eq!(words, "Only Left is shown. 0 shows all.");
        assert_eq!(only_shown("Left", None), "Only Left is shown.");
    }
}
