//! The bar over the picture. It goes when nobody needs it.

use super::keys::hint;
use super::menu::Act;
use super::picture::Zoom;
use super::playing::{NEXT, TURN};
use super::{State, ViewerView};
use crate::pages::recorder::widgets::icon_button;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{Named as _, does, percent};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::{Duration, Instant};

/// How long the bar stays after the pointer has come to rest.
pub const REST: Duration = Duration::from_secs(2);
/// How long it takes to go or to come back.
const FADE: Duration = Duration::from_millis(150);

/// The widest that the controls of a video get, in design pixels.
const CLIP: f32 = 760.0;

/// The sizes to choose from, besides those with a key.
const SIZES: [f32; 4] = [0.5, 2.0, 4.0, 8.0];

/// Whether the bar is seen.
pub(super) struct Bar {
    /// Whether the pointer has moved lately.
    is_awake: bool,
    /// Whether the pointer is on it.
    pub is_hovered: bool,
    /// Has the keyboard while one of its buttons has it.
    pub focus: FocusHandle,
    /// Where the pointer was.
    pointer: Point<Pixels>,
    /// What was drawn last, and since when, if it was something else before.
    drawn: (bool, Option<Instant>),
    rests: Option<Task<()>>,
}

impl Bar {
    pub fn new(cx: &mut App) -> Self {
        Self {
            is_awake: true,
            is_hovered: false,
            focus: cx.focus_handle(),
            pointer: Point::default(),
            drawn: (true, None),
            rests: None,
        }
    }
}

impl ViewerView {
    /// Shows the bar for a while.
    pub(super) fn wake_bar(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.bar.is_awake, true) {
            cx.notify();
        }
        self.bar.rests = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                this.bar.is_awake = false;
                cx.notify();
            });
        }));
    }

    pub(super) fn pointer_moved(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        // GPUI also tells of the pointer when something under it has changed.
        if std::mem::replace(&mut self.bar.pointer, to) != to {
            self.wake_bar(cx);
        }
    }

    /// Whether the bar is seen. With reduced motion nothing comes and goes.
    pub fn has_bar(&self, window: &Window, cx: &App) -> bool {
        let is_used = self.bar.is_hovered || self.bar.focus.contains_focused(window, cx);
        // There is nothing below it that it could hide.
        let is_sound = matches!(self.state, State::Clip)
            && (self.clip.as_ref()).is_some_and(|clip| !clip.has_video(cx));
        self.bar.is_awake || is_used || is_sound || cx.reduce_motion()
    }

    fn bar_button(
        &self,
        id: &'static str,
        sign: &'static str,
        title: &'static str,
        act: Act,
        cx: &mut Context<Self>,
    ) -> Button {
        icon_button(id, sign, title, cx)
            .tooltip(hint(title, act, cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    // So that the keys go on working.
                    this.focus.focus(window, cx);
                }
                this.perform(act, window, cx);
            }))
    }

    /// What the size is called.
    pub fn zoom_label(&self) -> String {
        match self.placement.zoom {
            Zoom::Fit => "Fit".to_owned(),
            Zoom::At(scale) => percent(f64::from(scale)),
        }
    }

    fn render_sizes(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, now) = (cx.entity(), self.placement.zoom);
        let label = self.zoom_label();
        Button::new("zoom")
            .ghost()
            .small()
            .named(label.clone())
            .dropdown_caret(true)
            .accessibility_label(format!("Size: {label}"))
            .tooltip("Size")
            .dropdown_menu_with_anchor(Anchor::BottomCenter, move |menu, _, _| {
                let with_keys = [("Fit", Zoom::Fit), ("100 %", Zoom::At(1.0))];
                let named = with_keys.map(|(title, zoom)| (title.to_owned(), zoom));
                let others = SIZES.map(|size| (percent(f64::from(size)), Zoom::At(size)));
                named
                    .into_iter()
                    .chain(others)
                    .fold(menu, |menu, (title, zoom)| {
                        let item = PopupMenuItem::new(title).checked(zoom == now);
                        menu.item(does(&view, item, move |view, window, cx| {
                            view.zoom_to(zoom, cx);
                            view.focus.focus(window, cx);
                        }))
                    })
            })
    }

    pub(super) fn render_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_seen = self.has_bar(window, cx);
        if self.bar.drawn.0 != is_seen {
            self.bar.drawn = (is_seen, Some(Instant::now()));
        }
        let clip = (self.render_clip_bar(cx)).filter(|_| matches!(self.state, State::Clip));
        let is_clip = clip.is_some();
        let parts = match clip {
            Some(clip) => vec![clip],
            None => self.render_buttons(cx),
        };
        let tokens = cx.tokens();
        let bar = div()
            .id("viewer-bar")
            .role(Role::Toolbar)
            .aria_label("Viewer")
            .test_support()
            .track_focus(&self.bar.focus)
            .occlude()
            .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
                this.bar.is_hovered = *is_hovered;
                this.wake_bar(cx);
            }))
            .when(is_clip, |this| this.w_full().max_w(u(CLIP)))
            .flex()
            .items_center()
            .gap(u(2.0))
            .p(u(4.0))
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .children(parts);
        bar.opacity(self.fade(window, cx))
    }

    pub(super) fn next_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.buttons(NEXT, cx)
    }

    pub(super) fn turn_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.buttons(TURN, cx)
    }

    fn buttons(
        &self,
        all: [(&'static str, &'static str, &'static str, Act); 2],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let button = |(id, sign, title, act)| {
            let button = self.bar_button(id, sign, title, act, cx);
            button.into_any_element()
        };
        all.map(button).into()
    }

    pub(super) fn full_screen_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let (sign, title) = match self.is_full {
            true => ("minimize", "Leave full screen"),
            false => ("maximize", "Full screen"),
        };
        let button = self.bar_button("fill-screen", sign, title, Act::FullScreen, cx);
        button.into_any_element()
    }

    /// The buttons for a picture.
    fn render_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut parts: Vec<AnyElement> = Vec::new();
        let is_editing = self.is_editing();
        if self.count() > 1 && !is_editing {
            parts.extend(self.next_buttons(cx));
            parts.push(gap());
        }
        if let Some(playing) = self.playing.as_ref().filter(|playing| playing.moves()) {
            let (sign, title) = match playing.is_on {
                true => ("pause", "Pause"),
                false => ("play", "Play"),
            };
            let play = self.bar_button("play", sign, title, Act::Play, cx);
            parts.push(play.into_any_element());
            parts.push(gap());
        }
        if self.shown.is_some() {
            let smaller = self.bar_button("smaller", "minus", "Zoom out", Act::Zoom(false), cx);
            let larger = self.bar_button("larger", "plus", "Zoom in", Act::Zoom(true), cx);
            parts.push(smaller.into_any_element());
            parts.push(self.render_sizes(cx).into_any_element());
            parts.push(larger.into_any_element());
            parts.push(gap());
            // While it is edited they are beside the picture.
            if !is_editing {
                parts.extend(self.turn_buttons(cx));
                parts.push(gap());
            }
        }
        parts.push(self.full_screen_button(cx));
        parts
    }

    /// How much of the bar is seen now. An animation of GPUI would be a part of the ids of the buttons, and they would
    /// lose the keyboard each time one begins.
    fn fade(&self, window: &Window, cx: &App) -> f32 {
        let (is_seen, since) = self.bar.drawn;
        let passed = since.map_or(1.0, |since| since.elapsed().div_duration_f32(FADE));
        let progress = if cx.reduce_motion() {
            1.0
        } else {
            passed.min(1.0)
        };
        if progress < 1.0 {
            window.request_animation_frame();
        }
        let progress = ease_in_out(progress);
        if is_seen { progress } else { 1.0 - progress }
    }
}

fn gap() -> AnyElement {
    div().w(u(8.0)).into_any_element()
}
