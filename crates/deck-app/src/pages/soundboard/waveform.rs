//! The picture of a sound, with handles for where it starts, ends and fades.

use super::details::SoundDetails;
use super::look::moment;
use crate::theme::{ActiveTokens as _, radius, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::wheel::Turning;
use deck_soundboard::{MAX_FADE, Sound, Waveform};
use gpui_kit::accesskit::ActionData;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;
use std::time::Duration;

/// The least that is left of a sound, in seconds.
const LEAST: f64 = 0.02;
/// The height of the picture, in design pixels.
const HEIGHT: f32 = 80.0;
/// How far an arrow key moves a handle, and with Shift, in seconds.
const STEPS: (f64, f64) = (0.01, 0.1);
/// The width of what the pointer can take hold of.
const GRIP: f32 = 16.0;
/// The space at the left and right of the picture, in design pixels. The handles at its ends reach
/// into it.
const INSET: f32 = 8.0;
/// A bar of the picture and the space behind it, in pixels.
const BAR: (f32, f32) = (2.0, 1.0);

/// Something on the picture that can be dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handle {
    Start,
    FadeIn,
    FadeOut,
    End,
}

impl Handle {
    /// In the order of the Tab key, which is that of the enum, for lists of one thing per handle.
    pub const ALL: [Self; 4] = [Self::Start, Self::FadeIn, Self::FadeOut, Self::End];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::End => "End",
            Self::FadeIn => "Fade in",
            Self::FadeOut => "Fade out",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Start => "trim-start",
            Self::End => "trim-end",
            Self::FadeIn => "fade-in",
            Self::FadeOut => "fade-out",
        }
    }
}

/// The parts of a sound that the handles change, in seconds of the file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Cut {
    pub length: f64,
    pub start: f64,
    pub end: f64,
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Cut {
    /// The cut of a sound whose file is this long.
    pub fn of(sound: &Sound, length: Duration) -> Self {
        let length = length.as_secs_f64().max(0.001);
        let end = (sound.trim_end).map_or(length, |end| end.as_secs_f64().min(length));
        let mut cut = Self {
            length,
            start: sound.trim_start.as_secs_f64().min(end),
            end,
            fade_in: sound.fade_in.as_secs_f64(),
            fade_out: sound.fade_out.as_secs_f64(),
        };
        cut.fit_fades(Handle::FadeIn);
        cut
    }

    /// Writes the cut into the sound.
    pub fn write(self, sound: &mut Sound) {
        let time = |seconds: f64| Duration::from_secs_f64(seconds.max(0.0));
        sound.trim_start = time(self.start);
        // The end of the file is no trim, so that nothing is lost to rounding.
        sound.trim_end = (self.length - self.end > 0.0005).then(|| time(self.end));
        sound.fade_in = time(self.fade_in);
        sound.fade_out = time(self.fade_out);
    }

    /// Whether it is the whole file, without fades.
    pub fn is_whole(self) -> bool {
        self.start <= 0.0 && self.end >= self.length && self.fade_in <= 0.0 && self.fade_out <= 0.0
    }

    /// Where a handle is in the file.
    pub fn at(self, handle: Handle) -> f64 {
        match handle {
            Handle::Start => self.start,
            Handle::End => self.end,
            Handle::FadeIn => self.start + self.fade_in,
            Handle::FadeOut => self.end - self.fade_out,
        }
    }

    /// The time of a handle: a moment of the file, or how long a fade is.
    pub fn time(self, handle: Handle) -> f64 {
        match handle {
            Handle::FadeIn => self.fade_in,
            Handle::FadeOut => self.fade_out,
            Handle::Start | Handle::End => self.at(handle),
        }
    }

    /// Changes the time of a handle, as far as the others let it.
    pub fn set_time(&mut self, handle: Handle, seconds: f64) {
        let fade = |room: f64| {
            let most = room.min(MAX_FADE.as_secs_f64()).max(0.0);
            ((seconds * 100.0).round() / 100.0).clamp(0.0, most)
        };
        match handle {
            Handle::Start | Handle::End => self.move_to(handle, seconds),
            Handle::FadeIn => self.fade_in = fade(self.end - self.start - self.fade_out),
            Handle::FadeOut => self.fade_out = fade(self.end - self.start - self.fade_in),
        }
    }

    /// The time of a handle as it is written.
    pub fn text(self, handle: Handle) -> String {
        let time = self.time(handle);
        match handle {
            Handle::Start | Handle::End => moment(Duration::from_secs_f64(time.max(0.0))),
            Handle::FadeIn | Handle::FadeOut => format!("{time:.2} s"),
        }
    }

    /// The handles in the order in which they take the pointer where they lie on each other. The end comes
    /// first, except near the end of the file, where it could not be moved off the start.
    pub fn on_top(self) -> [Handle; 4] {
        let mut handles = Handle::ALL;
        if self.start + self.end <= self.length {
            handles.reverse();
        }
        handles
    }

    /// Moves a handle to this second of the file, as far as the others let it.
    pub fn move_to(&mut self, handle: Handle, to: f64) {
        // Hundredths of a second are what the times are shown in.
        let to = (to * 100.0).round() / 100.0;
        let least = LEAST.min(self.length);
        match handle {
            Handle::Start => self.start = to.clamp(0.0, (self.end - least).max(0.0)),
            Handle::End => {
                let to = if self.length - to < 0.005 {
                    self.length
                } else {
                    to
                };
                self.end = to.clamp((self.start + least).min(self.length), self.length);
            }
            Handle::FadeIn => {
                let most = (self.end - self.fade_out - self.start).min(MAX_FADE.as_secs_f64());
                self.fade_in = (to - self.start).clamp(0.0, most.max(0.0));
            }
            Handle::FadeOut => {
                let most = (self.end - self.start - self.fade_in).min(MAX_FADE.as_secs_f64());
                self.fade_out = (self.end - to).clamp(0.0, most.max(0.0));
            }
        }
        self.fit_fades(handle);
    }

    /// Shortens the fades that a shorter sound has no room for.
    fn fit_fades(&mut self, moved: Handle) {
        let room = (self.end - self.start).max(0.0);
        if moved == Handle::End {
            self.fade_in = self.fade_in.min(room);
            self.fade_out = self.fade_out.min(room - self.fade_in);
        } else {
            self.fade_out = self.fade_out.min(room);
            self.fade_in = self.fade_in.min(room - self.fade_out);
        }
    }
}

/// What is known of the picture.
pub(super) enum Picture {
    Loading,
    Ready(Arc<Waveform>),
    Failed(SharedString),
}

/// The colors of the picture.
#[derive(Clone, Copy)]
struct Paint {
    kept: Hsla,
    cut: Hsla,
    played: Hsla,
    line: Hsla,
}

impl SoundDetails {
    /// Follows the pointer that holds a handle.
    fn drag_handle(&mut self, x: Pixels, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let (Some(handle), Some(mut cut)) = (self.dragged, self.cut()) else {
            return;
        };
        let share = f64::from((x - bounds.left()) / bounds.size.width.max(px(1.0)));
        cut.move_to(handle, share * cut.length);
        cut.write(&mut self.sound);
        cx.notify();
    }

    fn on_handle_key(&mut self, handle: Handle, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let Some(mut cut) = self.cut() else { return };
        let step = if modifiers.shift { STEPS.1 } else { STEPS.0 };
        let to = match event.keystroke.key.as_str() {
            "left" | "down" => cut.at(handle) - step,
            "right" | "up" => cut.at(handle) + step,
            "home" => 0.0,
            "end" => cut.length,
            _ => return,
        };
        cx.stop_propagation();
        cut.move_to(handle, to);
        self.set_cut(cut, cx);
    }

    /// Changes the time of a handle to what this makes of it, for assistive technology.
    fn change_time(
        &mut self,
        handle: Handle,
        change: impl FnOnce(f64) -> f64,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut cut) = self.cut() {
            cut.set_time(handle, change(cut.time(handle)));
            self.set_cut(cut, cx);
        }
    }

    /// Lets Ctrl and the wheel change the time of a handle, which is saved when the wheel rests.
    fn turning(handle: Handle, cut: Cut, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (shown, turned, rested) = (cx.weak_entity(), cx.weak_entity(), cx.weak_entity());
        let layer = Turning::new(
            cx.entity_id(),
            handle as usize,
            move |cx| {
                let cut = shown.upgrade().and_then(|this| this.read(cx).cut());
                cut.map_or(0.0, |cut| cut.time(handle))
            },
            0.0..=cut.length,
            STEPS.0,
            move |time, _, cx| {
                // Fails when the panel was closed meanwhile.
                let _ = turned.update(cx, |this, cx| {
                    if let Some(mut cut) = this.cut() {
                        cut.set_time(handle, time);
                        cut.write(&mut this.sound);
                        this.cut_moves = true;
                        cx.notify();
                    }
                });
            },
        )
        .grain(STEPS.0)
        .at_rest(move |cx| {
            // The panel saves it by itself when it is closed.
            let _ = rested.update(cx, |this, _| {
                if std::mem::take(&mut this.cut_moves) {
                    this.save_cut();
                }
            });
        })
        .layer();
        Self::place(handle, cut).child(layer)
    }

    /// Cuts the sound like this from now on.
    pub(super) fn set_cut(&mut self, cut: Cut, cx: &mut Context<Self>) {
        cut.write(&mut self.sound);
        self.save_cut();
        cx.notify();
    }

    /// A box for a handle. The fades are taken at the top, the ends below them.
    fn place(handle: Handle, cut: Cut) -> Div {
        let place = div()
            .absolute()
            .left(relative((cut.at(handle) / cut.length) as f32))
            .ml(u(-GRIP / 2.0))
            .w(u(GRIP));
        match handle {
            Handle::FadeIn | Handle::FadeOut => place.top_0().h(u(GRIP)),
            Handle::Start | Handle::End => place.top(u(GRIP)).bottom_0(),
        }
    }

    fn render_handle(&self, handle: Handle, cut: Cut, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let accent = tokens.accent;
        let is_fade = matches!(handle, Handle::FadeIn | Handle::FadeOut);
        let hovered = tokens.accent_hover;
        let is_dragged = self.dragged == Some(handle);
        let ring = tokens.text;
        let value = cut.time(handle);
        let this = cx.weak_entity();
        // For assistive technology: a step up, a step down, or a time.
        let act = |change: fn(f64, Option<&ActionData>) -> f64| {
            let this = this.clone();
            move |data: Option<&ActionData>, _: &mut Window, cx: &mut App| {
                // Fails when the panel was closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    this.change_time(handle, |time| change(time, data), cx);
                });
            }
        };
        let tooltip = format!(
            "{}: drag, or use the arrow keys (Shift for larger steps)",
            handle.title()
        );
        let shape = if is_fade {
            div()
                .mt(u(4.0))
                .size(u(8.0))
                .rounded_full()
                .bg(accent)
                .group_hover(handle.id(), |style| style.bg(hovered))
        } else {
            div()
                .h_full()
                .w(px(2.0))
                .bg(accent)
                .group_hover(handle.id(), |style| style.bg(hovered))
        };
        Self::place(handle, cut)
            .id(handle.id())
            .role(Role::Slider)
            .aria_label(handle.title())
            .aria_value(format!("{value:.2} seconds"))
            .aria_numeric_value(value)
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(cut.length)
            .aria_numeric_value_step(STEPS.0)
            .on_a11y_action(AccessibleAction::Increment, act(|time, _| time + STEPS.0))
            .on_a11y_action(AccessibleAction::Decrement, act(|time, _| time - STEPS.0))
            .on_a11y_action(
                AccessibleAction::SetValue,
                act(|time, data| match data {
                    Some(ActionData::NumericValue(wanted)) if wanted.is_finite() => *wanted,
                    _ => time,
                }),
            )
            .test_support()
            .group(handle.id())
            .flex()
            .justify_center()
            .rounded(px(radius::SMALL))
            .border_1()
            .border_color(ring.opacity(0.0))
            .tab_index(0)
            .focus_visible(|style| style.border_color(ring))
            .cursor(CursorStyle::ResizeLeftRight)
            .when(is_dragged, |this| this.border_color(accent.opacity(0.5)))
            .steady_tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    // Every handle at this place hears of it.
                    let place = |handle| cut.on_top().iter().position(|other| *other == handle);
                    if (this.dragged).is_none_or(|other| place(handle) < place(other)) {
                        this.dragged = Some(handle);
                    }
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |this, event, _, cx| {
                this.on_handle_key(handle, event, cx);
            }))
            .child(shape)
            .into_any_element()
    }

    /// The picture with its handles.
    pub(super) fn render_waveform(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let frame = div()
            .id("waveform")
            .test_support()
            .relative()
            .h(u(HEIGHT))
            .w_full()
            .rounded(px(radius::CONTROL))
            .bg(tokens.raised);
        let waveform = match &self.picture {
            Picture::Ready(waveform) => waveform.clone(),
            Picture::Loading | Picture::Failed(_) => {
                let text = match &self.picture {
                    Picture::Failed(reason) => reason.clone(),
                    _ => "Reading the sound\u{2026}".into(),
                };
                return frame
                    .p(u(12.0))
                    .overflow_y_scroll()
                    .line_height(u(20.0))
                    .text_color(tokens.text_secondary)
                    .child(text)
                    .into_any_element();
            }
        };
        let Some(cut) = self.cut() else {
            return frame.into_any_element();
        };
        let paint = Paint {
            kept: tokens.text_secondary,
            cut: tokens.text_tertiary.opacity(0.35),
            played: tokens.accent,
            line: tokens.accent.opacity(0.7),
        };
        let playhead =
            (self.progress).map(|progress| cut.start + f64::from(progress) * (cut.end - cut.start));
        let dragging = self.dragged.is_some();
        let view = cx.entity();
        let picture = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(u(INSET))
            .right(u(INSET))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        draw(&waveform, cut, playhead, paint, bounds, window);
                        if dragging {
                            follow(&view, bounds, window);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(Handle::ALL.map(|handle| self.render_handle(handle, cut, cx)))
            .children(cut.on_top().map(|handle| Self::turning(handle, cut, cx)));
        frame.child(picture).into_any_element()
    }
}

/// Lets the pointer drag the handle, wherever it goes in the window.
fn follow(view: &Entity<SoundDetails>, bounds: Bounds<Pixels>, window: &mut Window) {
    let dragging = view.downgrade();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            // Fails when the panel was closed meanwhile.
            let _ = dragging.update(cx, |this, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.drag_handle(event.position.x, bounds, cx);
                } else {
                    // It was let go of where nobody saw it.
                    this.drop_handle(cx);
                }
            });
        }
    });
    let dropped = view.downgrade();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let _ = dropped.update(cx, |this, cx| this.drop_handle(cx));
        }
    });
}

fn draw(
    waveform: &Waveform,
    cut: Cut,
    playhead: Option<f64>,
    paint: Paint,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let width = f32::from(bounds.size.width);
    let (bar, gap) = BAR;
    let count = (width / (bar + gap)).floor().max(1.0) as usize;
    let middle = bounds.center().y;
    let room = f32::from(bounds.size.height) / 2.0 - 6.0;
    // Quiet files fill the picture, too: it is for finding places, not for reading levels.
    let scale = room / waveform.max_level().max(0.05);
    for (index, peak) in waveform.columns(count).into_iter().enumerate() {
        let second = (index as f64 + 0.5) / count as f64 * cut.length;
        let color = if second < cut.start || second > cut.end {
            paint.cut
        } else if playhead.is_some_and(|playhead| second <= playhead) {
            paint.played
        } else {
            paint.kept
        };
        let up = px((peak.max * scale).max(0.5));
        let down = px((-peak.min * scale).max(0.5));
        let left = bounds.left() + px(index as f32 * (bar + gap));
        window.paint_quad(fill(
            Bounds::new(point(left, middle - up), size(px(bar), up + down)),
            color,
        ));
    }
    let x = |second: f64| bounds.left() + bounds.size.width * (second / cut.length) as f32;
    // The dots of the fades are half a grip below the top.
    let top = bounds.top() + px(4.0);
    for (from, to) in [
        (cut.start, cut.at(Handle::FadeIn)),
        (cut.end, cut.at(Handle::FadeOut)),
    ] {
        if (to - from).abs() < 0.005 {
            continue;
        }
        let mut path = PathBuilder::stroke(px(1.5));
        path.move_to(point(x(from), bounds.bottom()));
        path.line_to(point(x(to), top));
        // Fails only for a path without points.
        if let Ok(path) = path.build() {
            window.paint_path(path, paint.line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_soundboard::SoundFile;

    fn sound() -> Sound {
        Sound::new("a", SoundFile::Stored { name: "a".into() })
    }

    #[test]
    fn handles_push_against_each_other() {
        let mut cut = Cut::of(&sound(), Duration::from_secs(4));
        assert!(cut.is_whole());
        cut.move_to(Handle::Start, 1.004);
        cut.move_to(Handle::End, 3.0);
        assert_eq!((cut.start, cut.end), (1.0, 3.0));
        cut.move_to(Handle::FadeIn, 1.5);
        cut.move_to(Handle::FadeOut, 1.2);
        assert_eq!((cut.fade_in, cut.fade_out), (0.5, 1.5));
        // The end comes closer than the fades have room for.
        cut.move_to(Handle::End, 2.0);
        assert_eq!((cut.fade_in, cut.fade_out), (0.5, 0.5));
        cut.move_to(Handle::Start, 9.0);
        assert!((cut.end - cut.start - LEAST).abs() < 1e-9);
        assert!(cut.fade_in + cut.fade_out <= LEAST + 1e-9);
    }

    #[test]
    fn a_handle_on_another_one_can_be_moved_away() {
        let mut cut = Cut::of(&sound(), Duration::from_secs(4));
        cut.move_to(Handle::End, 0.0);
        assert_eq!(cut.on_top()[0], Handle::End);
        cut.move_to(Handle::End, 4.0);
        cut.move_to(Handle::Start, 4.0);
        assert_eq!(cut.on_top()[0], Handle::Start);
    }

    #[test]
    fn times_are_set_as_they_are_typed() {
        let mut cut = Cut::of(&sound(), Duration::from_secs_f64(2.3448));
        cut.set_time(Handle::FadeOut, 0.5);
        assert_eq!(cut.text(Handle::FadeOut), "0.50 s");
        cut.set_time(Handle::FadeIn, 9.0);
        assert!((cut.fade_in + 0.5 - cut.end).abs() < 1e-9);
        cut.set_time(Handle::Start, 1.0);
        assert_eq!(cut.text(Handle::Start), "0:01.00");
        cut.set_time(Handle::End, 60.0);
        assert_eq!(cut.end, cut.length);
    }

    #[test]
    fn a_whole_sound_has_no_trim() {
        // The end is between two hundredths, and nearer to the one before it.
        let length = Duration::from_secs_f64(2.3448);
        let mut sound = sound();
        let mut cut = Cut::of(&sound, length);
        cut.move_to(Handle::End, 1.0);
        cut.write(&mut sound);
        assert_eq!(sound.trim_end, Some(Duration::from_secs(1)));
        let mut cut = Cut::of(&sound, length);
        cut.move_to(Handle::End, 2.3448);
        cut.write(&mut sound);
        assert_eq!(sound.trim_end, None);
    }

    #[test]
    fn a_cut_survives_a_file_that_got_shorter() {
        let mut sound = sound();
        sound.trim_start = Duration::from_secs(8);
        sound.trim_end = Some(Duration::from_secs(9));
        let mut cut = Cut::of(&sound, Duration::from_secs(2));
        for handle in Handle::ALL {
            cut.move_to(handle, 1.0);
        }
        assert!(cut.start < cut.end && cut.end <= 2.0);
    }
}
