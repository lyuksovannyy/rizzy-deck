//! The time, the buttons for playing, the layout and the volume.

use super::RecordingPlayer;
use super::keys::{Press, hint};
use crate::pages::recorder::text::clock;
use crate::pages::recorder::widgets::{Titled as _, icon_button};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{SteadyTooltip as _, percent};
use deck_recorder::takes::{LayoutMode, Seek};
use gpui_kit::accesskit::ActionData;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// Its height, where there is room for everything in one row, in design pixels.
pub const TRANSPORT: f32 = 48.0;
/// The width of the volume slider, in design pixels.
const VOLUME: f32 = 72.0;
/// The side of the knob on the bar.
const KNOB: f32 = 12.0;

/// "0:03.20".
pub fn precise(time: Duration) -> String {
    format!("{}.{:02}", clock(time), time.subsec_millis() / 10)
}

impl RecordingPlayer {
    pub(super) fn render_transport(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens().clone();
        let is_playing = self.is_playing();
        let (sign, title) = match is_playing {
            true => ("pause", "Pause"),
            false => ("play", "Play"),
        };
        let button = |id: &'static str,
                      sign: &'static str,
                      title: &'static str,
                      press: Press,
                      cx: &mut Context<Self>| {
            icon_button(id, sign, title, cx)
                .tooltip(hint(title, press, cx))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if !event.is_keyboard() {
                        // So that the keys go on working, and Space plays.
                        this.focus.focus(window, cx);
                    }
                    this.press(press, false, window, cx);
                }))
        };
        let is_silent = self.settings.is_muted || self.settings.volume <= 0.0;
        let (volume_sign, volume_title) = match (self.settings.is_muted, is_silent) {
            (true, _) => ("volume-x", "Unmute"),
            (_, true) => ("volume-x", "Mute"),
            _ => ("volume-2", "Mute"),
        };
        let (full_sign, full_title) = match self.is_full_screen() {
            true => ("minimize", "Leave full screen"),
            false => ("maximize", "Full screen"),
        };
        let has_video = self
            .take
            .as_ref()
            .is_some_and(|take| !take.tiles.is_empty());
        let time = format!("{} / {}", precise(self.position), precise(self.length()));
        let small = |words: String| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(u(text::SMALL))
                .text_color(tokens.text_secondary)
                .child(words)
        };
        let reduced = self.state.reduced_fps.map(|fps| {
            div()
                .id("reduced-rate")
                .flex_none()
                .child(small(format!("{fps} fps")))
                .steady_tooltip(|window, cx| {
                    let why = "This computer is too slow to show every picture.";
                    Tooltip::new(why).build(window, cx)
                })
        });
        let play = button("play", sign, title, Press::Play, cx);
        let mut steps = Vec::new();
        if has_video {
            steps.push(button(
                "step-back",
                "step-back",
                "Previous picture",
                Press::Step(-1),
                cx,
            ));
            steps.push(button(
                "step-forward",
                "step-forward",
                "Next picture",
                Press::Step(1),
                cx,
            ));
        }
        let mute = button("mute", volume_sign, volume_title, Press::Mute, cx);
        let is_file = self.session().is_none();
        let around = self.around(window, cx);
        let [before, after] = around.unwrap_or_default();
        let full = (has_video && !is_file).then(|| {
            button(
                "full-screen-button",
                full_sign,
                full_title,
                Press::FullScreen,
                cx,
            )
        });
        let volume_name = format!("Volume, {}", percent(f64::from(self.settings.volume)));
        let row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(8.0))
            .gap_y(u(4.0))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(2.0))
                    .children(before)
                    .child(play)
                    .children(steps),
            )
            .child(small(time))
            .children(reduced)
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(4.0))
                    .children(self.render_layouts(cx))
                    .children(self.render_file_choices(cx))
                    .child(mute)
                    .child(div().w(u(VOLUME)).flex_none().px(u(4.0)).child(
                        crate::ui::wheel_slider(
                            &self.volume,
                            0.01,
                            Slider::new(&self.volume).accessibility_label(volume_name),
                            cx,
                        ),
                    ))
                    .children(full)
                    .when(!after.is_empty(), |this| {
                        // The knob of the volume reaches over its end.
                        let group = div().ml(u(6.0)).flex().items_center().gap(u(2.0));
                        this.child(group.children(after))
                    }),
            );
        let bar = match self.render_trim(cx) {
            Some(trim) => trim,
            None => self.render_bar(cx),
        };
        div()
            .id("transport")
            .test_support()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .child(bar)
            .child(row)
            .into_any_element()
    }

    /// The choice of a layout, where there is more than one video.
    fn render_layouts(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let count = self.take.as_ref().map_or(0, |take| take.tiles.len());
        if count < 2 {
            return Vec::new();
        }
        let now = self.layout_mode();
        let player = cx.weak_entity();
        let pick = Button::new("layout")
            .outline()
            .small()
            .title(now.title())
            .dropdown_caret(true)
            .accessibility_label(format!("Layout: {}", now.title()))
            .tooltip("Layout")
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                LayoutMode::ALL.into_iter().fold(menu, |menu, mode| {
                    let player = player.clone();
                    let item = PopupMenuItem::new(mode.title()).checked(mode == now);
                    menu.item(item.on_click(move |_, window, cx| {
                        // Fails when the player is gone.
                        let _ = player.update(cx, |player, cx| {
                            player.pick_layout(mode, cx);
                            player.focus.focus(window, cx);
                        });
                    }))
                })
            })
            .into_any_element();
        let arrange = (now == LayoutMode::Custom && self.arranging.is_none()).then(|| {
            Button::new("arrange")
                .outline()
                .small()
                .title("Arrange")
                .tooltip("Move and resize the videos")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.arrange(cx);
                }))
                .into_any_element()
        });
        arrange.into_iter().chain([pick]).collect()
    }

    /// Lets Ctrl and the wheel go through the recording by the second.
    fn turning(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (shown, turned) = (cx.weak_entity(), cx.weak_entity());
        let position = |player: &Self| player.position.as_secs_f64();
        crate::ui::wheel::Turning::new(
            cx.entity_id(),
            0,
            move |cx| (shown.upgrade()).map_or(0.0, |player| position(player.read(cx))),
            0.0..=self.length().as_secs_f64(),
            1.0,
            move |to, _, cx| {
                // Fails when the player is gone.
                let _ = turned.update(cx, |player, cx| {
                    player.seek(Duration::from_secs_f64(to), Seek::Exact, cx);
                });
            },
        )
        .layer()
    }

    /// The bar that shows the time and changes it.
    fn render_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let length = self.length().as_secs_f64().max(0.001);
        let share = |at: Duration| (at.as_secs_f64() / length).clamp(0.0, 1.0) as f32;
        let now = share(self.position);
        let player = cx.weak_entity();
        // For assistive technology: a step forward, a step back, or a time.
        let act = |to: fn(f64, Option<&ActionData>) -> f64| {
            let player = player.clone();
            move |data: Option<&ActionData>, _: &mut Window, cx: &mut App| {
                // Fails when the player is gone.
                let _ = player.update(cx, |this, cx| {
                    let to = to(this.position.as_secs_f64(), data).max(0.0);
                    this.seek(Duration::from_secs_f64(to), Seek::Exact, cx);
                });
            }
        };
        let marks = self
            .marks()
            .into_iter()
            .enumerate()
            .map(|(index, (at, title))| {
                let title = SharedString::from(format!("{title}, {}", clock(at)));
                div()
                    .id(("mark", index))
                    .test_support()
                    .absolute()
                    .left(relative(share(at)))
                    .ml(u(-3.0))
                    .top_0()
                    .w(u(6.0))
                    .h_full()
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(div().w(px(2.0)).h(u(12.0)).bg(tokens.text_secondary))
                    .steady_tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            });
        let marks: Vec<_> = marks.collect();
        let (bounds, is_seeking) = (self.bar.clone(), self.is_seeking);
        let held = cx.entity();
        div()
            .id("time")
            .role(Role::Slider)
            .aria_label("Time")
            .aria_value(precise(self.position))
            .aria_numeric_value(self.position.as_secs_f64())
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(length)
            .on_a11y_action(AccessibleAction::Increment, act(|now, _| now + 5.0))
            .on_a11y_action(AccessibleAction::Decrement, act(|now, _| now - 5.0))
            .on_a11y_action(
                AccessibleAction::SetValue,
                act(|now, data| match data {
                    Some(ActionData::NumericValue(wanted)) if wanted.is_finite() => *wanted,
                    _ => now,
                }),
            )
            .test_support()
            .flex_none()
            .w_full()
            .h(u(20.0))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    cx.stop_propagation();
                    this.is_seeking = true;
                    this.seek_to(event.position.x, Seek::Drag, cx);
                }),
            )
            .child(
                div()
                    .relative()
                    .h_full()
                    // The knob at either end stays inside.
                    .mx(u(KNOB / 2.0))
                    .child(
                        div()
                            .absolute()
                            .top(u(8.0))
                            .w_full()
                            .h(u(4.0))
                            .rounded_full()
                            .bg(tokens.control_off)
                            .child(
                                div()
                                    .w(relative(now))
                                    .h_full()
                                    .rounded_full()
                                    .bg(tokens.accent),
                            ),
                    )
                    .children(marks)
                    .child(
                        div()
                            .absolute()
                            .left(relative(now))
                            .ml(u(-KNOB / 2.0))
                            .top(u(4.0))
                            .size(u(KNOB))
                            .rounded_full()
                            .bg(tokens.accent)
                            .border_2()
                            .border_color(tokens.panel),
                    )
                    .child(
                        canvas(
                            move |area, _, _| bounds.set(area),
                            move |_, (), window, _| {
                                if is_seeking {
                                    follow(&held, window);
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
            .child(self.turning(cx))
            .into_any_element()
    }

    /// Goes to where the pointer is on the bar.
    fn seek_to(&mut self, x: Pixels, how: Seek, cx: &mut Context<Self>) {
        let bar = self.bar.get();
        let share = (x - bar.left()) / bar.size.width.max(px(1.0));
        let at = self.length().mul_f64(f64::from(share).clamp(0.0, 1.0));
        self.seek(at, how, cx);
    }

    pub(super) fn let_go(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.is_seeking) {
            self.seek(self.position, Seek::Exact, cx);
            self.transport.update(cx, |_, cx| cx.notify());
        }
    }
}

/// Lets the pointer drag the time, wherever it goes in the window.
fn follow(player: &Entity<RecordingPlayer>, window: &mut Window) {
    let dragged = player.downgrade();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            // Fails when the player is gone.
            let _ = dragged.update(cx, |this, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.seek_to(event.position.x, Seek::Drag, cx);
                } else {
                    // It was let go of where nobody saw it.
                    this.let_go(cx);
                }
            });
        }
    });
    let dropped = player.downgrade();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let _ = dropped.update(cx, |this, cx| this.let_go(cx));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn times_have_hundredths() {
        assert_eq!(precise(Duration::from_millis(3204)), "0:03.20");
        assert_eq!(precise(Duration::from_millis(3_661_999)), "1:01:01.99");
    }
}
