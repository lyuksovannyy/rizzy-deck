//! The fader, which the parameter sliders of the effects are made of, too.

use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::DISABLED;
use crate::ui::wheel::Turning;
use deck_audio::gain::{MAX_DB, MIN_DB, db_to_fader, fader_to_db};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

/// How much slower everything moves while Shift is held.
const FINE: f32 = 0.1;
/// The thumb, along the fader and across it, in design pixels.
const THUMB: (f32, f32) = (10.0, 20.0);
const TRACK: f32 = 4.0;
/// The track is much longer than that of a switch, so it is quieter.
pub const TRACK_OPACITY: f32 = 0.45;
/// How much of the thumb is left when the value has no effect.
const DIMMED: f32 = 0.5;
/// How wide the control is across the track, in design pixels.
pub const THICKNESS: f32 = 24.0;

/// How a value is spread over the length of a fader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Taper {
    /// Evenly.
    Linear,
    /// Evenly by ratio, for frequencies and times. Both ends are above zero.
    Log,
    /// Decibels as on a mixing desk, with most of the way for the upper part.
    Fader,
}

/// The values a [`Fader`] goes through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    /// The lowest value.
    pub min: f32,
    /// The highest value.
    pub max: f32,
    /// What a double click brings back.
    pub default: f32,
    /// How the values are spread.
    pub taper: Taper,
    /// How far an arrow key goes. A share of the way for [`Taper::Log`], a value otherwise.
    pub step: f32,
    /// How far a notch of the wheel goes with Ctrl, as a value.
    pub wheel: f32,
}

/// One of the unit, or about a hundredth of a range that has only a few of them.
fn notch(min: f32, max: f32) -> f32 {
    let range = max - min;
    if range >= 10.0 || range <= 0.0 {
        return 1.0;
    }
    // To one digit, so that the values stay short: 0.1 for what goes from 0.1 to 10.
    let hundredth = range / 100.0;
    let digit = 10_f32.powf(hundredth.log10().floor());
    (hundredth / digit).round() * digit
}

impl Scale {
    /// The levels of a channel or a mix.
    pub const LEVEL: Self = Self {
        min: MIN_DB,
        max: MAX_DB,
        default: 0.0,
        taper: Taper::Fader,
        step: 1.0,
        wheel: 1.0,
    };

    /// Evenly spread values, with a hundred steps from end to end.
    pub fn linear(min: f32, max: f32, default: f32) -> Self {
        Self {
            min,
            max,
            default,
            taper: Taper::Linear,
            step: (max - min) / 100.0,
            wheel: notch(min, max),
        }
    }

    /// Values spread by ratio.
    pub fn log(min: f32, max: f32, default: f32) -> Self {
        if min <= 0.0 {
            return Self::linear(min, max, default);
        }
        Self {
            min,
            max,
            default,
            taper: Taper::Log,
            step: 0.01,
            wheel: notch(min, max),
        }
    }

    /// Where a value is, from 0 to 1.
    pub fn position(self, value: f32) -> f32 {
        let position = match self.taper {
            Taper::Linear => (value - self.min) / (self.max - self.min),
            Taper::Log => (value / self.min).ln() / (self.max / self.min).ln(),
            Taper::Fader => db_to_fader(value),
        };
        if position.is_finite() {
            position.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The value at a position from 0 to 1.
    pub fn value(self, position: f32) -> f32 {
        let position = position.clamp(0.0, 1.0);
        let value = match self.taper {
            Taper::Linear => self.min + position * (self.max - self.min),
            Taper::Log => self.min * (self.max / self.min).powf(position),
            Taper::Fader => fader_to_db(position),
        };
        value.clamp(self.min, self.max)
    }

    /// The value a key leads to, or `None` if it is not for the fader. `along` are the keys for
    /// more and less; Shift goes in tenths of a step.
    pub fn key(self, value: f32, key: &str, along: Axis, modifiers: Modifiers) -> Option<f32> {
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return None;
        }
        let steps = match (key, along) {
            ("up", Axis::Vertical) | ("right", Axis::Horizontal) => 1.0,
            ("down", Axis::Vertical) | ("left", Axis::Horizontal) => -1.0,
            ("pageup", _) => 6.0,
            ("pagedown", _) => -6.0,
            ("home", _) => return Some(self.min),
            ("end", _) => return Some(self.max),
            ("backspace" | "0", _) => return Some(self.default),
            _ => return None,
        };
        let step = self.step * steps * if modifiers.shift { FINE } else { 1.0 };
        let value = match self.taper {
            Taper::Log => self.value(self.position(value) + step),
            Taper::Linear | Taper::Fader => value + step,
        };
        Some(value.clamp(self.min, self.max))
    }
}

/// A level in decibels for the user.
pub fn decibels(db: f32) -> String {
    if db <= MIN_DB {
        return "-\u{221e}".into();
    }
    // Avoids "-0.0".
    let tenths = (db * 10.0).round() / 10.0 + 0.0;
    if tenths > 0.0 {
        format!("+{tenths:.1}")
    } else {
        format!("{tenths:.1}")
    }
}

/// Reads a level that somebody typed, and brings it into the range of a fader.
pub fn parse_level(text: &str) -> Option<f32> {
    let lower = text.trim().to_lowercase();
    if ["-\u{221e}", "-inf"]
        .iter()
        .any(|start| lower.starts_with(start))
    {
        return Some(MIN_DB);
    }
    super::values::parse(text).map(|db| db.clamp(MIN_DB, MAX_DB))
}

/// The levels written beside a vertical fader, in decibels.
const MARKS: [f32; 4] = [0.0, -12.0, -24.0, -48.0];

/// A scale to stand beside a vertical fader of the same height.
pub fn marks(cx: &App) -> Div {
    let color = cx.tokens().text_tertiary;
    div()
        .flex_none()
        .w(u(24.0))
        .h_full()
        .py(u(THUMB.0 / 2.0 + 2.0))
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(color)
        .child(div().relative().size_full().children(MARKS.map(|db| {
            div()
                .absolute()
                .right_0()
                .bottom(relative(Scale::LEVEL.position(db)))
                .mb(u(-8.0))
                .child(format!("{db:.0}"))
        })))
}

type ChangeHandler = Rc<dyn Fn(f32, &mut Window, &mut App)>;

/// A fader or a slider that is dragged from where it is, so that taking hold of it does not change
/// anything.
///
/// Ctrl and the wheel change it by 1 of what it shows. Holding Shift makes that, the drag and the arrow
/// keys ten times finer. A double click, Backspace and 0 bring back the default.
#[derive(IntoElement)]
pub struct Fader {
    id: ElementId,
    label: SharedString,
    text: SharedString,
    value: f32,
    scale: Scale,
    axis: Axis,
    fill: bool,
    jumps: bool,
    whole: bool,
    dimmed: bool,
    disabled: bool,
    tab_index: isize,
    on_change: Option<ChangeHandler>,
}

impl Fader {
    /// A fader; `text` is the value for people.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: f32,
        text: impl Into<SharedString>,
        scale: Scale,
        axis: Axis,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            text: text.into(),
            value,
            scale,
            axis,
            fill: false,
            jumps: false,
            whole: false,
            dimmed: false,
            disabled: false,
            tab_index: 0,
            on_change: None,
        }
    }

    /// Colors the way up to the thumb.
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    /// Moves the thumb to where the track is pressed. Not for levels, which must not leap.
    pub fn jumps(mut self) -> Self {
        self.jumps = true;
        self
    }

    /// The value is kept as a whole number.
    pub fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    /// Shows that the value has no effect now, such as the level of what is muted.
    pub fn dimmed(mut self, dimmed: bool) -> Self {
        self.dimmed = dimmed;
        self
    }

    /// Dims the fader and takes it out of reach.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// When Tab reaches it, among what is around it.
    pub fn tab_index(mut self, index: isize) -> Self {
        self.tab_index = index;
        self
    }

    /// Called with each new value.
    pub fn on_change(mut self, handler: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

/// A drag that is going on.
struct Grip {
    focus: FocusHandle,
    /// Where the pointer was last, and the position of the fader, which may be beyond its ends
    /// while the pointer is.
    held: Option<(Pixels, f32)>,
}

impl RenderOnce for Fader {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (scale, axis, value) = (self.scale, self.axis, self.value);
        let vertical = axis == Axis::Vertical;
        let position = scale.position(value);
        let unity = scale.position(scale.default);
        let grip = window.use_keyed_state(self.id.clone(), cx, |_, cx| Grip {
            focus: cx.focus_handle(),
            held: None,
        });
        let focus = grip.read(cx).focus.clone();
        let focus = focus.tab_index(self.tab_index).tab_stop(true);
        let held = grip.read(cx).held.is_some();
        let tokens = cx.tokens();
        let group = SharedString::from(format!("fader:{:?}", self.id));
        let on_change = self.on_change.filter(|_| !self.disabled);
        let on_key = on_change.clone();
        let turning = on_change.clone().map(|on_change| {
            Turning::new(
                grip.entity_id(),
                0,
                move |_| value.into(),
                scale.min.into()..=scale.max.into(),
                scale.wheel.into(),
                move |value, window, cx| on_change(value as f32, window, cx),
            )
            .painted()
            .grain(if self.whole { 1.0 } else { 0.0 })
            .layer()
        });
        let jumps = self.jumps;

        let thumb = {
            let (along, across) = THUMB;
            let color = if held {
                tokens.accent
            } else if self.dimmed {
                tokens.text_tertiary.opacity(DIMMED)
            } else {
                tokens.text_secondary
            };
            let hovered = if held { tokens.accent } else { tokens.text };
            div()
                .absolute()
                .rounded(u(3.0))
                .bg(color)
                .when(!self.disabled, |this| {
                    this.group_hover(group.clone(), |style| style.bg(hovered))
                })
                .map(|this| {
                    if vertical {
                        this.h(u(along))
                            .w(u(across))
                            .left(u((THICKNESS - across) / 2.0))
                            .bottom(relative(position))
                            .mb(u(-along / 2.0))
                    } else {
                        let across = across - 4.0;
                        this.w(u(along))
                            .h(u(across))
                            .top(u((THICKNESS - across) / 2.0))
                            .left(relative(position))
                            .ml(u(-along / 2.0))
                    }
                })
        };
        let bar = |from: f32, to: f32, color: Hsla| {
            let (from, to) = (from.min(to), from.max(to));
            div().absolute().rounded_full().bg(color).map(|this| {
                let side = u((THICKNESS - TRACK) / 2.0);
                if vertical {
                    this.left(side)
                        .w(u(TRACK))
                        .bottom(relative(from))
                        .h(relative(to - from))
                } else {
                    this.top(side)
                        .h(u(TRACK))
                        .left(relative(from))
                        .w(relative(to - from))
                }
            })
        };
        let tick = div()
            .absolute()
            .bg(tokens.outline)
            .map(|this| match vertical {
                true => this.left_0().right_0().h(px(1.0)).bottom(relative(unity)),
                false => this.top_0().bottom_0().w(px(1.0)).left(relative(unity)),
            });

        // Follows the pointer wherever it goes, for as long as the button is down.
        let drag = {
            let on_change = on_change.clone();
            canvas(
                |bounds: Bounds<Pixels>, window, _| {
                    let mouth = bounds.dilate(px(THICKNESS / 2.0));
                    window.insert_hitbox(mouth, HitboxBehavior::Normal)
                },
                move |bounds, mouth, window, cx| {
                    let Some(on_change) = on_change else { return };
                    let along = move |point: Point<Pixels>| match axis {
                        Axis::Vertical => bounds.bottom() - point.y,
                        Axis::Horizontal => point.x - bounds.left(),
                    };
                    let length = match axis {
                        Axis::Vertical => bounds.size.height,
                        Axis::Horizontal => bounds.size.width,
                    };
                    let state = grip.clone();
                    let set = on_change.clone();
                    let focus = grip.read(cx).focus.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || !mouth.is_hovered(window)
                        {
                            return;
                        }
                        // Not the drag of what the fader is in.
                        cx.stop_propagation();
                        focus.focus(window, cx);
                        if event.click_count == 2 {
                            state.update(cx, |state, cx| {
                                state.held = None;
                                cx.notify();
                            });
                            set(scale.default, window, cx);
                            return;
                        }
                        let at = along(event.position);
                        let mut start = position;
                        if jumps && f32::from(at - length * position).abs() > THUMB.0 {
                            start = (at / length).clamp(0.0, 1.0);
                            set(scale.value(start), window, cx);
                        }
                        state.update(cx, |state, cx| {
                            state.held = Some((at, start));
                            cx.notify();
                        });
                    });
                    let state = grip.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let Some((last, from)) = state.read(cx).held else {
                            return;
                        };
                        if event.pressed_button != Some(MouseButton::Left) {
                            state.update(cx, |state, cx| {
                                state.held = None;
                                cx.notify();
                            });
                            return;
                        }
                        let at = along(event.position);
                        let speed = if event.modifiers.shift { FINE } else { 1.0 };
                        let to = from + (at - last) / length.max(px(1.0)) * speed;
                        state.update(cx, |state, _| state.held = Some((at, to)));
                        on_change(scale.value(to), window, cx);
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture
                            && event.button == MouseButton::Left
                            && grip.read(cx).held.is_some()
                        {
                            grip.update(cx, |state, cx| {
                                state.held = None;
                                cx.notify();
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full()
        };

        let inset = u(THUMB.0 / 2.0 + 1.0);
        div()
            .id(self.id)
            .role(Role::Slider)
            .aria_label(self.label)
            .aria_value(self.text)
            .aria_numeric_value(f64::from(value))
            .aria_min_numeric_value(f64::from(scale.min))
            .aria_max_numeric_value(f64::from(scale.max))
            .aria_disabled(self.disabled)
            .test_support()
            .group(group)
            .rounded(u(4.0))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .when(self.disabled, |this| this.opacity(DISABLED))
            .when(!self.disabled, |this| {
                this.track_focus(&focus)
                    .cursor(match vertical {
                        true => CursorStyle::ResizeUpDown,
                        false => CursorStyle::ResizeLeftRight,
                    })
                    .focus_visible(|style| style.border_color(tokens.accent))
                    .on_key_down(move |event, window, cx| {
                        let Some(handler) = &on_key else { return };
                        let stroke = &event.keystroke;
                        let Some(new) = scale.key(value, &stroke.key, axis, stroke.modifiers)
                        else {
                            return;
                        };
                        cx.stop_propagation();
                        handler(new, window, cx);
                    })
            })
            .map(|this| match vertical {
                true => this.w(u(THICKNESS)).h_full().py(inset),
                false => this.h(u(THICKNESS)).w_full().px(inset),
            })
            .child(
                div()
                    .relative()
                    .size_full()
                    .child(tick)
                    .child(bar(0.0, 1.0, tokens.control_off.opacity(TRACK_OPACITY)))
                    .when(self.fill, |this| {
                        // From the middle for values around zero, such as gains.
                        let from = if scale.taper == Taper::Linear && scale.min < 0.0 {
                            scale.position(scale.default)
                        } else {
                            0.0
                        };
                        let color = match self.dimmed {
                            true => tokens.text_tertiary.opacity(DIMMED),
                            // Quiet, for the accent to say what is on or selected.
                            false => tokens.text_secondary,
                        };
                        this.child(bar(from, position, color))
                    })
                    .child(drag)
                    .child(thumb),
            )
            .children(turning)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn positions_and_values_agree() {
        for scale in [
            Scale::LEVEL,
            Scale::linear(-24.0, 24.0, 0.0),
            Scale::log(20.0, 20_000.0, 1000.0),
        ] {
            assert_eq!(scale.value(0.0), scale.min);
            assert!((scale.value(1.0) - scale.max).abs() < 0.01);
            for step in 1..10 {
                let position = step as f32 / 10.0;
                let back = scale.position(scale.value(position));
                assert!((back - position).abs() < 1e-3, "{scale:?} {position}");
            }
            assert_eq!(scale.position(f32::NAN), 0.0);
        }
        // A range that reaches zero has no logarithm.
        assert_eq!(Scale::log(0.0, 10.0, 1.0).taper, Taper::Linear);
    }

    #[test]
    fn keys_go_in_decibels() {
        let level = |value, key, shift| {
            let modifiers = Modifiers {
                shift,
                ..Default::default()
            };
            Scale::LEVEL.key(value, key, Axis::Vertical, modifiers)
        };
        assert_eq!(level(-3.0, "up", false), Some(-2.0));
        assert_eq!(level(-3.0, "down", true), Some(-3.1));
        assert_eq!(level(11.5, "up", false), Some(MAX_DB));
        assert_eq!(level(-3.0, "home", false), Some(MIN_DB));
        assert_eq!(level(-3.0, "backspace", false), Some(0.0));
        // Goes to the next channel.
        assert_eq!(level(-3.0, "left", false), None);
        let other = Modifiers::alt();
        assert_eq!(Scale::LEVEL.key(0.0, "up", Axis::Vertical, other), None);
    }

    #[test]
    fn a_notch_of_the_wheel_is_one_of_the_unit() {
        let notch = |min, max| Scale::linear(min, max, min).wheel;
        assert_eq!(Scale::LEVEL.wheel, 1.0);
        assert_eq!((notch(-24.0, 24.0), notch(0.0, 100.0)), (1.0, 1.0));
        assert_eq!(Scale::log(20.0, 20_000.0, 1000.0).wheel, 1.0);
        // A ratio or a share has no room for that.
        assert!((notch(0.0, 1.0) - 0.01).abs() < 1e-6);
        assert!((notch(0.05, 9.0) - 0.09).abs() < 1e-6);
        assert!((Scale::log(0.1, 10.0, 1.0).wheel - 0.1).abs() < 1e-6);
    }

    #[test]
    fn levels_are_typed() {
        assert_eq!(parse_level("-12,5 dB"), Some(-12.5));
        assert_eq!(parse_level("99"), Some(MAX_DB));
        assert_eq!(parse_level("-500"), Some(MIN_DB));
        assert_eq!(parse_level(&decibels(MIN_DB)), Some(MIN_DB));
        assert_eq!(parse_level("loud"), None);
    }

    #[test]
    fn decibels_are_short() {
        assert_eq!(decibels(-0.04), "0.0");
        assert_eq!(decibels(3.0), "+3.0");
        assert_eq!(decibels(-12.34), "-12.3");
        assert_eq!(decibels(MIN_DB), "-\u{221e}");
    }
}
