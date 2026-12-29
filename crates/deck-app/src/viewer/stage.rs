//! The place where the picture is, and what the mouse does there.

use super::edit::crop::ROOM;
use super::keys::hint;
use super::menu::{self, Act, Goal};
use super::picture::{Pair, Squares, Zoom, paint};
use super::{Note, ViewerView};
use crate::system::wheel::lines_per_notch;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::wheel::notches;
use crate::ui::{EntryMenu as _, Named as _, icon};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How far an arrow key moves a picture that is larger than the stage, as a share of that.
const KEY_STEP: f32 = 0.15;
/// How far a notch of the wheel moves it, in pixels of the window.
const NOTCH: f32 = 80.0;

/// What covers a view while files are dragged over it that it would open.
pub(crate) fn drop_target(cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let ground = Hsla {
        a: 0.85,
        ..tokens.window
    };
    div()
        .id("drop-target")
        .role(Role::Status)
        .aria_label("Drop to open")
        .test_support()
        .absolute()
        .inset(u(12.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(u(8.0))
        .rounded(px(radius::PANEL))
        .border_1()
        .border_color(tokens.accent)
        .bg(ground)
        .text_size(u(text::TITLE))
        .child(icon("image-down", 20.0, tokens.accent_text))
        .child("Drop to open")
}

impl ViewerView {
    /// The size of the stage in pixels of the screen.
    pub(super) fn room(&self) -> Pair {
        let (size, scale) = (self.stage.get().size, self.scale_factor);
        (
            f32::from(size.width) * scale,
            f32::from(size.height) * scale,
        )
    }

    /// A place in the window, on the stage and in its pixels.
    pub(super) fn on_stage(&self, at: Point<Pixels>) -> Pair {
        let (at, scale) = (at - self.stage.get().origin, self.scale_factor);
        (f32::from(at.x) * scale, f32::from(at.y) * scale)
    }

    /// Whether some of the picture is outside of the stage.
    fn is_larger(&self) -> bool {
        let size = self.seen_size();
        size.is_some_and(|size| self.placement.is_larger(size, self.room()))
    }

    /// Makes it larger or smaller around a place, or the middle.
    fn zoom_by(&mut self, factor: f32, around: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let Some(size) = self.seen_size() else {
            return;
        };
        let room = self.room();
        let around = around.map_or((room.0 / 2.0, room.1 / 2.0), |at| self.on_stage(at));
        self.placement.zoom_by(factor, around, size, room);
        cx.notify();
    }

    pub(super) fn zoom_step(&mut self, is_larger: bool, cx: &mut Context<Self>) {
        let step = super::picture::STEP;
        self.zoom_by(if is_larger { step } else { 1.0 / step }, None, cx);
    }

    /// Shows it in this size.
    pub fn zoom_to(&mut self, zoom: Zoom, cx: &mut Context<Self>) {
        let Some(size) = self.seen_size() else {
            return;
        };
        let room = self.room();
        let middle = (room.0 / 2.0, room.1 / 2.0);
        self.placement.zoom_to(zoom, middle, size, room);
        cx.notify();
    }

    fn pan(&mut self, by: Pair, cx: &mut Context<Self>) {
        if let Some(size) = self.seen_size() {
            self.placement.pan(by, size, self.room());
            cx.notify();
        }
    }

    /// Moves along a picture that is larger than the stage in this direction. False if it is not.
    pub(super) fn pan_step(&mut self, (x, y): (i8, i8), cx: &mut Context<Self>) -> bool {
        let size = self.seen_size();
        let overflows = size.map(|size| self.placement.overflows(size, self.room()));
        let is_larger = overflows
            .is_some_and(|(is_wider, is_higher)| (x != 0 && is_wider) || (y != 0 && is_higher));
        if is_larger {
            let room = self.room();
            let step = |way: i8, room: f32| f32::from(way) * room * KEY_STEP;
            self.pan((step(x, room.0), step(y, room.1)), cx);
        }
        is_larger
    }

    fn on_wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.wake_bar(cx);
        let turned = notches(event, lines_per_notch(event.modifiers.shift));
        if event.modifiers.secondary(cx) {
            let factor = super::picture::STEP.powf(turned);
            return self.zoom_by(factor, Some(event.position), cx);
        }
        let scale = self.scale_factor;
        match event.delta {
            ScrollDelta::Pixels(by) => {
                self.pan((f32::from(by.x) * scale, f32::from(by.y) * scale), cx);
            }
            _ if self.is_larger() => {
                let by = turned * NOTCH * scale;
                let by = if event.modifiers.shift {
                    (by, 0.0)
                } else {
                    (0.0, by)
                };
                self.pan(by, cx);
            }
            _ => {
                self.wheel += turned;
                // Some wheels tell of less than a notch.
                if self.wheel.abs() >= 0.99 {
                    let goal = if self.wheel < 0.0 {
                        Goal::Next
                    } else {
                        Goal::Previous
                    };
                    self.wheel = 0.0;
                    self.perform(Act::Go(goal), window, cx);
                }
            }
        }
    }

    fn on_press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.wake_bar(cx);
        if self.grab_crop(event.position) || self.grab_mark(event, cx) {
            return cx.notify();
        }
        if event.click_count == 2 {
            self.dragged = None;
            self.perform(Act::FullScreen, window, cx);
        } else {
            self.dragged = Some(event.position);
        }
    }

    fn on_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.drag_crop(event, cx) || self.drag_mark(event, cx) {
            return;
        }
        let Some(from) = self.dragged else {
            return;
        };
        // It may have been let go of outside of the window.
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragged = None;
            return;
        }
        self.dragged = Some(event.position);
        let (by, scale) = (event.position - from, self.scale_factor);
        self.pan((f32::from(by.x) * scale, f32::from(by.y) * scale), cx);
    }

    /// Follows the pointer wherever it goes while something is dragged.
    fn drawing(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (shown, placement) = (self.picture_seen().cloned(), self.placement);
        let tokens = cx.tokens();
        let squares = Squares {
            one: tokens.panel,
            other: tokens.pressed,
        };
        let (stage, view, known) = (self.stage.clone(), cx.weak_entity(), self.scale_factor);
        canvas(
            move |bounds, window, cx| {
                stage.set(bounds);
                let scale = window.scale_factor();
                if scale != known {
                    // Fails when the viewer is gone.
                    window.defer(cx, move |_, cx| {
                        let _ = view.update(cx, |view, cx| {
                            view.scale_factor = scale;
                            cx.notify();
                        });
                    });
                }
            },
            move |bounds, (), window, _| {
                if let Some(shown) = &shown {
                    paint(shown, &placement, squares, bounds, window);
                }
            },
        )
        .absolute()
        .map(|this| match self.is_cropping() {
            // All handles have to be within reach.
            true => {
                let (around, below) = (px(ROOM.0), px(ROOM.1));
                let this = this.top(around).left(around);
                this.right(around).bottom(below)
            }
            false => this.inset_0(),
        })
    }

    pub(super) fn render_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.draw_changes(cx);
        let crop = self.render_crop(cx);
        let chosen = self.render_chosen(cx);
        let is_drawing = self.is_drawing();
        let is_larger = self.is_larger() && crop.is_none();
        // The end of a drag outside of the window is not told.
        let is_target = self.is_target && cx.has_active_drag();
        let state = self.render_state(cx);
        let note = self.render_note(cx);
        // While a video or a sound is edited, its controls have a place of their own.
        let bar = match self.clip_editing.is_some() {
            true => None,
            false => Some(self.render_bar(window, cx)),
        };
        let drawing = self.drawing(cx);
        let tokens = cx.tokens();
        let ground = Hsla {
            a: 1.0,
            ..tokens.window
        };
        let name = self.name().unwrap_or_else(|| "Nothing is open".into());
        div()
            .id("stage")
            .role(Role::Image)
            .aria_label(name)
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(ground)
            .when(is_larger, |this| match self.dragged {
                Some(_) => this.cursor_grabbing(),
                None => this.cursor_grab(),
            })
            .when(is_drawing, |this| this.cursor_crosshair())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_press))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| match this.placement.zoom {
                    Zoom::Fit => this.zoom_to(Zoom::At(1.0), cx),
                    Zoom::At(_) => this.zoom_to(Zoom::Fit, cx),
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.on_drag(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragged = None;
                    this.drop_crop();
                    this.drop_mark(cx);
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(Self::on_wheel))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                this.zoom_by((1.0 + event.delta).max(0.1), Some(event.position), cx);
            }))
            .child(drawing)
            .children(crop)
            .children(chosen)
            .children(self.render_clip(cx))
            .children(state)
            .child(
                div()
                    .absolute()
                    .bottom(u(16.0))
                    .w_full()
                    .px(u(16.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(u(8.0))
                    .children(note)
                    .children(bar),
            )
            .when(is_target, |this| this.child(drop_target(cx)))
            .entry_menu_of(
                cx.weak_entity(),
                Some(&self.menu_focus),
                |view, window, cx| {
                    view.focus.focus(window, cx);
                    view.choose_at(window.mouse_position(), cx);
                },
                menu::fill_stage,
            )
    }

    /// A word about what was just done, above the bar.
    fn render_note(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Note { words, button, .. } = self.note.as_ref()?;
        let button = button.map(|(title, act)| {
            let (id, about) = match act {
                Act::Undo => ("viewer-undo", "Bring it back"),
                _ => ("viewer-note-act", title),
            };
            let about = match act {
                // The key is for what is edited then.
                Act::Undo if self.is_editing() => about.to_owned(),
                act => hint(about, act, cx),
            };
            Button::new(id)
                .outline()
                .small()
                .named(title)
                .tooltip(about)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.perform(act, window, cx);
                }))
        });
        let tokens = cx.tokens();
        Some(
            div()
                .id("viewer-note")
                .role(Role::Status)
                .aria_label(words.clone())
                .test_support()
                .max_w(u(420.0))
                .occlude()
                .flex()
                .items_center()
                .gap(u(12.0))
                .px(u(12.0))
                .py(u(6.0))
                .rounded(px(radius::CONTROL))
                .border_1()
                .border_color(tokens.outline)
                .bg(tokens.panel)
                .text_size(u(text::BODY))
                .child(div().min_w_0().child(words.clone()))
                .children(button),
        )
    }
}
