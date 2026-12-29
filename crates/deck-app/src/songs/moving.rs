//! Moving the window in which a song is recognized. The places are in [`super::place`].
//!
//! It is moved by anything in it that does nothing else: the header, the texts, the cover, the bars that show how
//! loud it is. Only the buttons and lists are not for that. A double click on the bar or on the header puts it
//! back to the middle of the screen, as "Reset Position" in the menu does.

use super::morph::{mix, size_at};
use super::place::{Ground, Middle, OnDesktop, STEP, SongPlaces, placed};
use super::view::{SongPlace, SongView};
use crate::builtin_keys as all;
use crate::services::Services;
use crate::system::native_window;
use crate::theme::{self, Frame, u};
use gpui_kit::base::Root;
use gpui_kit::component::window_paddings;
use gpui_kit::*;

/// How many frames may go by until the desktop says on which screen the window is. It says so after the first.
const PATIENCE: usize = 20;
/// How often a window is asked to have the right size.
const REFUSALS: usize = 5;

/// The room in a layer. The Kit keeps the width of a shadow and a line free at its edges.
pub(super) fn layer_area(window: &Window) -> Bounds<Pixels> {
    let around = window_paddings(window);
    let line = match window.window_decorations() {
        Decorations::Client { .. } => px(1.0),
        Decorations::Server => px(0.0),
    };
    let size = window.viewport_size();
    Bounds::from_corners(
        point(around.left + line, around.top + line),
        point(
            size.width - around.right - line,
            size.height - around.bottom - line,
        ),
    )
}

/// The name of the screen that a layer is on, which stays the same after a restart.
fn screen_of(window: &Window, cx: &App) -> Option<String> {
    let id = window.display(cx)?.uuid().ok()?;
    Some(id.to_string())
}

impl SongView {
    /// Says that its window is a layer over the whole screen, in which it draws itself.
    pub(crate) fn put_on_layer(&mut self, root: &Root, window: &Window, cx: &mut App) {
        self.placement.ground = Ground::Layer;
        self.frame = Frame::set_ground(root, cx);
        // Nothing of it is there yet.
        window.set_input_region(Some(&[]));
    }

    pub(super) fn is_on_layer(&self) -> bool {
        self.placement.ground == Ground::Layer
    }

    /// Whether it can be put somewhere. Not on the page, and not where only the desktop can do that.
    pub(super) fn can_be_put(&self) -> bool {
        self.place == SongPlace::Window && self.placement.screen.is_some()
    }

    fn places(cx: &App) -> SongPlaces {
        Services::global(cx).settings.get()
    }

    /// Where it is in the layer with this share of the card. `None` as long as the screen is not known, which
    /// may have a place for it.
    pub(super) fn bounds_on_layer(
        &mut self,
        share: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.placement.screen.is_none() {
            match screen_of(window, cx) {
                Some(screen) => {
                    self.placement.middle = Self::places(cx).on(&screen);
                    self.placement.screen = Some(screen);
                }
                None if self.placement.waited < PATIENCE => {
                    self.placement.waited += 1;
                    window.request_animation_frame();
                    return None;
                }
                None => {}
            }
        }
        let area = layer_area(window);
        let end = self.morph.end();
        let is_dragged = self.placement.is_dragged();
        let at = |share| self.layer_bounds_at(share, area, cx);
        let (bar, card) = (at(0.0), at(1.0));
        let between = |bar: Pixels, card: Pixels| px(mix(bar.into(), card.into(), share)).round();
        let shown = Bounds::from_corners(
            point(
                between(bar.left(), card.left()),
                between(bar.top(), card.top()),
            ),
            point(
                between(bar.right(), card.right()),
                between(bar.bottom(), card.bottom()),
            ),
        );
        // What is beside it is for the windows below. While it is dragged, the pointer may be ahead of it.
        let region = match is_dragged {
            true => vec![Bounds::new(Point::default(), window.viewport_size())],
            false if share == end => vec![shown],
            false => vec![bar, card],
        };
        if self.placement.region.as_ref() != Some(&region) {
            self.placement.region = Some(region.clone());
            // Not while it is being drawn, as this shows at once.
            window.defer(cx, move |window, _| window.set_input_region(Some(&region)));
        }
        if let Some(frame) = self.frame.clone() {
            frame.update(cx, |frame, cx| frame.set_floating(shown, window, cx));
        }
        Some(shown)
    }

    fn layer_bounds_at(&self, share: f32, area: Bounds<Pixels>, cx: &App) -> Bounds<Pixels> {
        let size = theme::window_size(size_at(share), cx);
        placed(self.placement.middle, size, area, px(0.0))
    }

    /// The window on a desktop that says where it is. The width of its shadow is not a part of it.
    fn on_desktop(&self, window: &Window) -> Option<OnDesktop> {
        if self.place != SongPlace::Window || self.is_on_layer() {
            return None;
        }
        let around = window_paddings(window);
        let shadow = point(around.left, around.top);
        OnDesktop::of(window, shadow, u(1.0).to_pixels(window.rem_size()))
    }

    /// Puts a window that has just opened where the user had the last one.
    pub(crate) fn open_in_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desktop) = self.on_desktop(window) else {
            return;
        };
        let places = Self::places(cx);
        let Some(screen) = desktop.first_screen(places.last.as_deref()) else {
            return;
        };
        self.placement.middle = places.on(&screen.name);
        self.placement.screen = Some(screen.name.clone());
        self.put_on_desktop(self.placed_size(window), window);
        cx.observe_window_bounds(window, |this, window, cx| this.follow_system(window, cx))
            .detach();
    }

    /// The size of what is seen of the window.
    fn placed_size(&self, window: &Window) -> Size<Pixels> {
        let around = window_paddings(window);
        self.size - size(around.left + around.right, around.top + around.bottom)
    }

    /// Moves the window to its place, for when it has this size.
    pub(super) fn put_on_desktop(&mut self, size: Size<Pixels>, window: &Window) {
        let Some(screen) = self.placement.screen.clone() else {
            return;
        };
        if let Some(desktop) = self.on_desktop(window) {
            self.placement.is_moved_by_system = false;
            desktop.put(window, &screen, self.placement.middle, size);
        }
    }

    /// The system has moved the window. That counts only if the user wanted it.
    fn follow_system(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // On X11 a window that has just opened gets the width of its shadow once more. It is asked again, but not
        // forever, as a window manager may insist.
        let is_at_rest = self.morph.share(cx.background_executor().now()) == self.morph.end();
        if is_at_rest && window.viewport_size() != self.size && self.placement.refused < REFUSALS {
            self.placement.refused += 1;
            self.size = window.viewport_size();
            cx.notify();
        }
        if !self.placement.is_moved_by_system {
            return;
        }
        let Some(desktop) = self.on_desktop(window) else {
            return;
        };
        let Some(screen) = desktop.screen() else {
            return;
        };
        self.placement.middle = Middle::of(desktop.bounds, screen.area);
        self.placement.screen = Some(screen.name.clone());
        self.keep_place(cx);
    }

    /// Remembers where it is. The settings are written a moment later.
    fn keep_place(&self, cx: &App) {
        let Some(screen) = &self.placement.screen else {
            return;
        };
        let middle = self.placement.middle;
        let settings = &Services::global(cx).settings;
        if let Err(error) = settings.update::<SongPlaces>(|places| places.put(screen, middle)) {
            log::error!("the place of the song window is not kept: {error}");
        }
    }

    /// Goes where it is wanted now, and stays there.
    fn go(&mut self, middle: Middle, window: &mut Window, cx: &mut Context<Self>) {
        self.placement.middle = middle;
        if self.is_on_layer() {
            // Without what lies beyond the edge, or a key back would do nothing at first.
            let area = layer_area(window);
            let shown = self.layer_bounds_at(self.morph.end(), area, cx);
            self.placement.middle = Middle::of(shown, area);
        } else {
            self.put_on_desktop(self.placed_size(window), window);
        }
        self.keep_place(cx);
        cx.notify();
    }

    /// Puts it back to the middle of the screen.
    pub fn reset_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.placement.held = None;
        let Some(screen) = self.placement.screen.clone() else {
            return;
        };
        self.placement.middle = Middle::default();
        self.put_on_desktop(self.placed_size(window), window);
        let settings = &Services::global(cx).settings;
        if let Err(error) = settings.update::<SongPlaces>(|places| places.reset(&screen)) {
            log::error!("the place of the song window is still kept: {error}");
        }
        cx.notify();
    }

    /// Moves it if the key is for that.
    pub(super) fn move_with(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let steps = [
            (&all::MOVE_SONG_WINDOW_LEFT, -1.0, 0.0),
            (&all::MOVE_SONG_WINDOW_RIGHT, 1.0, 0.0),
            (&all::MOVE_SONG_WINDOW_UP, 0.0, -1.0),
            (&all::MOVE_SONG_WINDOW_DOWN, 0.0, 1.0),
        ];
        let step = steps.into_iter().find(|(it, ..)| it.pressed(key));
        let Some((_, x, y)) = step.filter(|_| self.can_be_put()) else {
            return false;
        };
        let length = u(STEP).to_pixels(window.rem_size());
        let by = point(length * x, length * y);
        let middle = if self.is_on_layer() {
            self.placement.middle.moved(by, layer_area(window))
        } else {
            let Some(desktop) = self.on_desktop(window) else {
                return true;
            };
            let Some(screen) = desktop.screen() else {
                return true;
            };
            let by = point(desktop.length(by.x), desktop.length(by.y));
            Middle::of(desktop.bounds, screen.area).moved(by, screen.area)
        };
        self.go(middle, window, cx);
        true
    }

    /// The button went down on one that is not the Kit's.
    pub(super) fn control_pressed(
        &mut self,
        _: &MouseDownEvent,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.is_control_pressed = true;
    }

    /// The left button went down on something that does nothing with it, or on a button, which has said so.
    pub(super) fn pressed(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_control = std::mem::take(&mut self.is_control_pressed);
        // The Kit's buttons keep the focus from moving to what is below them with that.
        if is_control || window.default_prevented() || self.source.read(cx).is_open() {
            return;
        }
        self.placement.press(event);
        cx.notify();
    }

    /// The same twice on the bar or the header.
    pub(super) fn pressed_header(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.click_count == 2 && !self.is_control_pressed && !window.default_prevented() {
            self.is_control_pressed = true;
            self.reset_place(window, cx);
        }
    }

    fn pointer_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            // It came up where nobody told.
            self.released(window, cx);
            return;
        }
        let has_begun = self.placement.begins_drag(event.position);
        if self.is_on_layer() {
            if self.placement.drag(event.position, layer_area(window)) || has_begun {
                cx.notify();
            }
        } else if has_begun {
            // The system takes the pointer until the button comes up.
            self.placement.held = None;
            self.placement.is_moved_by_system = true;
            // The one of the tests has no way for it.
            if !cx.is_test() {
                native_window::start_move(window);
            }
            cx.notify();
        }
    }

    fn released(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.placement.held.take();
        if held.is_some_and(|held| held.is_drag) {
            self.go(self.placement.middle, window, cx);
        }
        cx.notify();
    }

    /// Hears of the pointer wherever it goes, while the button is held.
    pub(super) fn follow_pointer(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.placement.held?;
        let (moved, released) = (cx.weak_entity(), cx.weak_entity());
        let listen = move |_, (), window: &mut Window, _: &mut App| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    // Fails when the window is closing, as below.
                    let _ = moved.update(cx, |this, cx| this.pointer_moved(event, window, cx));
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    let _ = released.update(cx, |this, cx| this.released(window, cx));
                }
            });
        };
        Some(
            canvas(|_, _, _| (), listen)
                .absolute()
                .size_0()
                .into_any_element(),
        )
    }

    /// The pointer over what it is moved by.
    pub(super) fn grip_cursor(&self) -> CursorStyle {
        match self.placement.is_dragged() {
            true => CursorStyle::ClosedHand,
            false => CursorStyle::OpenHand,
        }
    }
}
