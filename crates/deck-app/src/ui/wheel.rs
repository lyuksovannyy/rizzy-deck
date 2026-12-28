//! Ctrl and the mouse wheel change the value of a slider by 1 of what it shows, up for more. With Shift as
//! well it goes in tenths. On macOS Cmd does the same, because Ctrl and the wheel can be the zoom of the
//! screen there.
//!
//! Everything that is a slider lays a [`Turning`] over itself; [`wheel_slider`] does that for the Kit's.
//!
//! - A turn of the wheel belongs to what it began on, until nothing has scrolled for [`PAUSE`]. So a slider
//!   that slides under the pointer while a page scrolls does not change.
//! - A slider takes the wheel at the end of its range, too, so that nothing behind it jumps.
//! - Without Ctrl nothing here does anything.

use super::tooltip;
use crate::system::wheel::lines_per_notch;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::{
    App, BorrowAppContext as _, Bounds, DispatchPhase, Div, Entity, EntityId, Global,
    HitboxBehavior, IntoElement, Modifiers, ParentElement as _, Pixels, ScrollDelta, ScrollEvent,
    Styled as _, Task, TouchPhase, Window, canvas, div, px,
};
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long nothing scrolls between two turns of the wheel.
const PAUSE: Duration = Duration::from_millis(250);
/// How long after the last step the value is final.
const REST: Duration = Duration::from_millis(300);
/// How far two fingers on a touchpad go for a step, in pixels.
const SWIPE: f32 = 40.0;
/// The most steps that one event makes.
const MOST: i32 = 5;
/// How much smaller the steps are with Shift.
const FINE: f64 = 0.1;
/// How far the Kit's thumb reaches over the end of its track, in pixels.
const THUMB: Pixels = px(8.0);

/// A slider, or one of several in the same entity.
type Key = (EntityId, usize);

/// Whether these are the keys with which the wheel is for a slider.
fn is_asked(modifiers: &Modifiers) -> bool {
    let command = cfg!(target_os = "macos") && modifiers.platform;
    let other = modifiers.alt || modifiers.function || (modifiers.platform && !command);
    (modifiers.control || command) && !other
}

/// How many notches of a wheel an event is worth, upwards. `lines` are those of one notch; without them
/// every event of a wheel is one, however far the system says it went.
pub(crate) fn notches(event: &ScrollEvent, lines: Option<f32>) -> f32 {
    // Shift makes the wheel go sideways, in GPUI or in the system.
    let along = |x: f32, y: f32| match event.modifiers.shift && x.abs() > y.abs() {
        true => x,
        false => y,
    };
    match event.delta {
        ScrollDelta::Pixels(by) => along(by.x.into(), by.y.into()) / SWIPE,
        ScrollDelta::Pages(by) => along(by.x, by.y),
        ScrollDelta::Lines(by) => {
            let by = along(by.x, by.y);
            match lines {
                Some(lines) => by / lines,
                None if by == 0.0 => 0.0,
                None => by.signum(),
            }
        }
    }
}

/// What the wheel belongs to until it pauses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Owner {
    /// Nothing yet: it has just begun to turn.
    #[default]
    Nobody,
    /// Something that scrolls.
    Page,
    Slider(Key),
}

/// The step that a slider made last.
#[derive(Debug, Clone, Copy)]
struct Step {
    of: Key,
    /// What the slider showed.
    from: f64,
    /// What it was asked to show.
    to: f64,
}

/// What is to be done once a slider rests.
struct Resting {
    of: Key,
    act: Option<AtRest>,
    _wait: Task<()>,
}

/// The wheel. There is one, as there is one pointer.
#[derive(Default)]
struct Wheel {
    owner: Owner,
    /// When something scrolled last.
    last: Option<Instant>,
    /// Whether the event that is being handled was noted. Every slider in the window hears of it.
    is_noted: bool,
    /// The part of a step that was turned already.
    part: f32,
    /// Whether the fingers left the touchpad. What still comes is only the page rolling on.
    is_let_go: bool,
    /// Whether what changes right now is changed by the wheel.
    is_changing: bool,
    step: Option<Step>,
    resting: Option<Resting>,
}

impl Global for Wheel {}

impl Wheel {
    /// Something scrolls, with or without the keys for a slider.
    fn note(&mut self, now: Instant, phase: TouchPhase, is_asked: bool) {
        let has_paused = (self.last.replace(now))
            .is_none_or(|last| now.saturating_duration_since(last) >= PAUSE);
        if has_paused || phase == TouchPhase::Started {
            self.is_let_go = false;
        }
        if has_paused {
            self.owner = Owner::Nobody;
            self.part = 0.0;
        } else if self.owner == Owner::Nobody {
            // No slider wanted the event before.
            self.owner = Owner::Page;
        }
        if !is_asked {
            self.owner = Owner::Page;
        }
    }

    /// Gives the wheel to a slider, if it is still free. Tells whose it is then.
    fn take(&mut self, key: Key) -> Owner {
        if self.owner == Owner::Nobody {
            self.owner = Owner::Slider(key);
        }
        self.owner
    }

    /// The whole steps after these notches. The rest counts with the next ones.
    fn steps(&mut self, notches: f32) -> i32 {
        if !notches.is_finite() {
            return 0;
        }
        if notches * self.part < 0.0 {
            // It turned back.
            self.part = 0.0;
        }
        let turned = self.part + notches;
        // Eight eighths of a notch are a whole one, whatever became of them on the way.
        let whole = (turned + 0.001_f32.copysign(turned)).trunc();
        let most = MOST as f32;
        if whole.abs() > most {
            self.part = 0.0;
            return whole.clamp(-most, most) as i32;
        }
        self.part = turned - whole;
        whole as i32
    }
}

/// Where this many steps lead.
fn stepped(from: f64, steps: i32, step: f64, range: &RangeInclusive<f64>) -> f64 {
    let to = from + f64::from(steps) * step;
    // Without the noise of floating point.
    let grid = step / 1000.0;
    let to = ((to / grid).round() * grid).clamp(*range.start(), *range.end());
    // A value from elsewhere can be outside the range. More is never less.
    match (to > from) == (steps > 0) {
        true => to,
        false => from,
    }
}

type Change = Rc<dyn Fn(f64, &mut Window, &mut App)>;
type AtRest = Rc<dyn Fn(&mut App)>;

/// Lets the wheel change a value. It covers the slider that it is a child of.
pub(crate) struct Turning {
    key: Key,
    value: Rc<dyn Fn(&App) -> f64>,
    range: RangeInclusive<f64>,
    step: f64,
    change: Change,
    is_painted: bool,
    grain: f64,
    reach: (Pixels, Pixels),
    is_kept: bool,
    at_rest: Option<AtRest>,
}

impl Turning {
    /// Changes by `step` with each notch. The entity and the number tell the slider from all others.
    pub fn new(
        of: EntityId,
        number: usize,
        value: impl Fn(&App) -> f64 + 'static,
        range: RangeInclusive<f64>,
        step: f64,
        change: impl Fn(f64, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            key: (of, number),
            value: Rc::new(value),
            range,
            step,
            change: Rc::new(change),
            is_painted: false,
            grain: 0.0,
            reach: (px(0.0), px(0.0)),
            is_kept: false,
            at_rest: None,
        }
    }

    /// The value is that of the last frame, so there can be several events before a new one shows.
    pub fn painted(mut self) -> Self {
        self.is_painted = true;
        self
    }

    /// The value is kept in steps of this. The tenths of Shift add up all the same.
    pub fn grain(mut self, grain: f64) -> Self {
        self.grain = grain;
        self
    }

    /// Reaches this far over the element to its left and right, and above and below it.
    pub fn reach(mut self, x: Pixels, y: Pixels) -> Self {
        self.reach = (x, y);
        self
    }

    /// Keeps the wheel until it pauses, wherever the pointer is. For what goes away from under the pointer as it is
    /// turned, and lies on something that wants the wheel as well.
    pub fn kept(mut self) -> Self {
        self.is_kept = true;
        self
    }

    /// Called when the wheel has rested for a moment after a change.
    pub fn at_rest(mut self, act: impl Fn(&mut App) + 'static) -> Self {
        self.at_rest = Some(Rc::new(act));
        self
    }

    /// The layer over the slider.
    ///
    /// Where sliders can lie on each other, the layer that comes first in the tree has the wheel. So those
    /// go behind all of the sliders and in the opposite order, for the one on top to have it.
    pub fn layer(self) -> impl IntoElement {
        let (x, y) = self.reach;
        canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                let around = Bounds::from_corners(
                    bounds.origin - gpui_kit::point(x, y),
                    bounds.bottom_right() + gpui_kit::point(x, y),
                );
                window.insert_hitbox(around, HitboxBehavior::Normal)
            },
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    // Before the Kit's scroll areas, which act in this phase.
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let is_asked = is_asked(&event.modifiers);
                    note(event, is_asked, cx);
                    let is_ours =
                        self.is_kept && cx.global::<Wheel>().owner == Owner::Slider(self.key);
                    if is_asked && (is_ours || hitbox.should_handle_scroll(window)) {
                        self.turn(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn turn(&self, event: &ScrollEvent, window: &mut Window, cx: &mut App) {
        let owner = cx.global_mut::<Wheel>().take(self.key);
        if owner == Owner::Page {
            return;
        }
        cx.stop_propagation();
        // As with every other scroll, of which the window does not hear now.
        tooltip::dismiss(window, cx);
        if owner != Owner::Slider(self.key) {
            return;
        }
        if (cx.global::<Wheel>().resting.as_ref()).is_some_and(|resting| resting.of != self.key) {
            rest(cx);
        }
        if tooltip::is_button_held(cx) {
            return;
        }
        let is_over = matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
        let is_sideways = event.modifiers.shift;
        let notches = notches(event, lines_per_notch(is_sideways));
        let steps = cx.update_global(|wheel: &mut Wheel, _| {
            let is_rolling = wheel.is_let_go && event.delta.precise();
            wheel.is_let_go |= is_over;
            match is_rolling {
                true => 0,
                false => wheel.steps(notches),
            }
        });
        if steps == 0 {
            return;
        }
        let shown = (self.value)(cx);
        let step = self.step * if event.modifiers.shift { FINE } else { 1.0 };
        let from = self.from(shown, cx.global::<Wheel>().step);
        let to = stepped(from, steps, step, &self.range);
        if to == from {
            return;
        }
        cx.global_mut::<Wheel>().step = Some(Step {
            of: self.key,
            from: shown,
            to,
        });
        cx.global_mut::<Wheel>().is_changing = true;
        (self.change)(to, window, cx);
        // Once those who follow the slider have heard of it: that is queued before this.
        cx.defer(|cx| cx.global_mut::<Wheel>().is_changing = false);
        self.wait(cx);
    }

    /// Where the next step starts: at what is shown, or at what the last step asked for if that is
    /// not to be seen yet.
    fn from(&self, shown: f64, last: Option<Step>) -> f64 {
        match last {
            Some(last)
                if last.of == self.key
                    && ((self.is_painted && last.from == shown)
                        || (last.to - shown).abs() <= self.grain / 2.0 + 1e-9) =>
            {
                last.to
            }
            _ => shown,
        }
    }

    fn wait(&self, cx: &mut App) {
        let of = self.key;
        let is_painted = self.is_painted;
        let wait = cx.spawn(async move |cx| {
            cx.background_executor().timer(REST).await;
            cx.update(|cx| {
                if is_painted {
                    // It was drawn since, so what is shown counts from now on.
                    let step = &mut cx.global_mut::<Wheel>().step;
                    if let Some(step) = step.as_mut().filter(|step| step.of == of) {
                        step.from = f64::NAN;
                    }
                }
                rest(cx);
            });
        });
        cx.global_mut::<Wheel>().resting = Some(Resting {
            of,
            act: self.at_rest.clone(),
            _wait: wait,
        });
    }
}

/// Notes an event once.
fn note(event: &ScrollEvent, is_asked: bool, cx: &mut App) {
    let now = cx.background_executor().now();
    let wheel = cx.default_global::<Wheel>();
    if std::mem::replace(&mut wheel.is_noted, true) {
        return;
    }
    wheel.note(now, event.touch_phase, is_asked);
    // Once everything in the window has heard of it.
    cx.defer(|cx| cx.global_mut::<Wheel>().is_noted = false);
}

/// Whether the [`SliderEvent::Change`] that is being handled comes from the wheel. GPUI does not tell: for it
/// the wheel is neither the mouse nor the keyboard, and the last input stays what it was before.
pub(crate) fn is_turning(cx: &App) -> bool {
    cx.try_global::<Wheel>()
        .is_some_and(|wheel| wheel.is_changing)
}

/// Tells the slider that was turned last that its value is final.
fn rest(cx: &mut App) {
    let resting = cx.global_mut::<Wheel>().resting.take();
    if let Some(act) = resting.and_then(|resting| resting.act) {
        act(cx);
    }
}

/// A slider of the Kit that Ctrl and the wheel change by `step`, which need not be its own. `None` for one
/// that is disabled.
///
/// It says [`SliderEvent::Change`] for each step and [`SliderEvent::Release`] when the wheel rests, as if
/// it was dragged.
pub(crate) fn wheel_slider(
    state: &Entity<SliderState>,
    step: impl Into<Option<f64>>,
    slider: Slider,
    cx: &App,
) -> Div {
    let turning = step.into().map(|step| {
        let now = state.read(cx);
        let range = f64::from(now.min_value())..=f64::from(now.max_value());
        // The layer goes with the next frame, and may be the last to know the slider until then.
        let (value, changed, rested) = (state.clone(), state.clone(), state.downgrade());
        Turning::new(
            state.entity_id(),
            0,
            move |cx| value.read(cx).value().end().into(),
            range,
            step,
            move |to, window, cx| {
                changed.update(cx, |slider, cx| {
                    slider.set_value(to as f32, window, cx);
                    cx.emit(SliderEvent::Change(slider.value()));
                });
            },
        )
        .reach(THUMB, px(0.0))
        .at_rest(move |cx| {
            // Fails when the slider is gone.
            let _ = rested.update(cx, |slider, cx| {
                cx.emit(SliderEvent::Release(slider.value()));
            });
        })
        .layer()
    });
    div().w_full().child(slider).children(turning)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use gpui_kit::point;

    fn event(delta: ScrollDelta, modifiers: Modifiers) -> ScrollEvent {
        ScrollEvent {
            delta,
            modifiers,
            ..Default::default()
        }
    }

    const CTRL: Modifiers = Modifiers {
        control: true,
        alt: false,
        shift: false,
        platform: false,
        function: false,
    };
    const FINER: Modifiers = Modifiers {
        shift: true,
        ..CTRL
    };

    #[test]
    fn a_notch_is_one_on_every_system() {
        let lines = |y| event(ScrollDelta::Lines(point(0.0, y)), CTRL);
        assert_eq!(notches(&lines(3.0), Some(3.0)), 1.0);
        assert_eq!(notches(&lines(-6.0), Some(3.0)), -2.0);
        assert_eq!(notches(&lines(5.0), Some(5.0)), 1.0);
        // Sped up by the system.
        assert_eq!(notches(&lines(0.1), None), 1.0);
        assert_eq!(notches(&lines(-17.0), None), -1.0);
        assert_eq!(notches(&lines(0.0), None), 0.0);
        let pages = event(ScrollDelta::Pages(point(0.0, -1.0)), CTRL);
        assert_eq!(notches(&pages, Some(3.0)), -1.0);
        let swipe = event(ScrollDelta::Pixels(point(px(0.0), px(60.0))), CTRL);
        assert_eq!(notches(&swipe, Some(3.0)), 1.5);
    }

    #[test]
    fn shift_turns_the_wheel_sideways() {
        let sideways = ScrollDelta::Lines(point(-3.0, 0.0));
        assert_eq!(notches(&event(sideways, FINER), Some(3.0)), -1.0);
        // A swipe to the side is not for a slider.
        assert_eq!(notches(&event(sideways, CTRL), Some(3.0)), 0.0);
        let upwards = ScrollDelta::Lines(point(0.0, 3.0));
        assert_eq!(notches(&event(upwards, FINER), Some(3.0)), 1.0);
    }

    #[test]
    fn only_ctrl_asks_for_it() {
        let with = |change: fn(&mut Modifiers)| {
            let mut modifiers = CTRL;
            change(&mut modifiers);
            is_asked(&modifiers)
        };
        assert!(with(|_| {}) && with(|keys| keys.shift = true));
        assert!(!with(|keys| keys.alt = true));
        assert!(!with(|keys| keys.control = false));
        let command = with(|keys| (keys.control, keys.platform) = (false, true));
        assert_eq!(command, cfg!(target_os = "macos"));
    }

    #[test]
    fn parts_of_a_step_add_up() {
        let mut wheel = Wheel::default();
        let eighths: Vec<_> = (0..16).map(|_| wheel.steps(0.125)).collect();
        assert_eq!(eighths.iter().sum::<i32>(), 2);
        assert_eq!((eighths[7], eighths[15]), (1, 1));
        let fifteenths: i32 = (0..15).map(|_| wheel.steps(1.0 / 15.0)).sum();
        assert_eq!(fifteenths, 1);
        // Turned back, it starts over.
        assert_eq!(wheel.steps(0.9), 0);
        assert_eq!(wheel.steps(-0.5), 0);
        assert_eq!(wheel.steps(-0.5), -1);
        // A jump is cut off, and nothing of it is left over.
        assert_eq!(wheel.steps(40.7), 5);
        assert_eq!(wheel.steps(0.5), 0);
        assert_eq!(wheel.steps(-40.0), -5);
        assert_eq!(wheel.steps(f32::NAN), 0);
    }

    fn keys() -> (Key, Key) {
        ((EntityId::from(1), 0), (EntityId::from(1), 1))
    }

    #[test]
    fn a_turn_belongs_to_what_it_began_on() {
        let (one, other) = keys();
        let start = Instant::now();
        let mut wheel = Wheel::default();
        let mut turn = |millis: u64, is_asked: bool, key: Option<Key>| {
            let now = start + Duration::from_millis(millis);
            wheel.note(now, TouchPhase::Moved, is_asked);
            key.map(|key| wheel.take(key))
        };
        assert_eq!(turn(0, true, Some(one)), Some(Owner::Slider(one)));
        // Another one under the pointer has to wait for a pause, however long the turn is.
        for millis in [200, 400, 600] {
            assert_eq!(turn(millis, true, Some(other)), Some(Owner::Slider(one)));
        }
        assert_eq!(turn(850, true, Some(other)), Some(Owner::Slider(other)));
        // A page that scrolls keeps it, with Ctrl as well.
        turn(2000, false, None);
        assert_eq!(turn(2100, true, Some(one)), Some(Owner::Page));
        assert_eq!(turn(2349, true, Some(one)), Some(Owner::Page));
        assert_eq!(turn(2599, true, Some(one)), Some(Owner::Slider(one)));
        // So does what is no slider.
        turn(4000, true, None);
        assert_eq!(turn(4100, true, Some(one)), Some(Owner::Page));
        // And letting go of Ctrl gives it to the page.
        assert_eq!(turn(5000, true, Some(one)), Some(Owner::Slider(one)));
        turn(5050, false, None);
        assert_eq!(turn(5100, true, Some(one)), Some(Owner::Page));
    }

    #[test]
    fn steps_are_clean_and_stay_in_the_range() {
        let level = -80.0..=12.0;
        assert_eq!(stepped(f64::from(-3.4_f32), 1, 1.0, &level), -2.4);
        assert_eq!(stepped(-79.4, -1, 1.0, &level), -80.0);
        assert_eq!(stepped(11.5, 3, 1.0, &level), 12.0);
        assert_eq!(stepped(12.0, 1, 1.0, &level), 12.0);
        let share = 0.0..=2.0;
        let mut volume = 0.0;
        for _ in 0..35 {
            volume = stepped(volume, 1, 0.01, &share);
        }
        assert_eq!(volume as f32, 0.35);
        // Louder than the slider goes: more leaves it, less brings it back.
        assert_eq!(stepped(3.0, 1, 0.01, &share), 3.0);
        assert_eq!(stepped(3.0, -1, 0.01, &share), 2.0);
    }

    #[test]
    fn a_step_starts_at_what_was_asked_for() {
        let (key, other) = keys();
        let turning = |is_painted: bool, grain: f64| Turning {
            is_painted,
            ..Turning::new(key.0, key.1, |_| 0.0, 0.0..=200.0, 1.0, |_, _, _| {}).grain(grain)
        };
        let last = |of, from, to| Some(Step { of, from, to });
        let painted = turning(true, 0.0);
        assert_eq!(painted.from(5.0, None), 5.0);
        // The frame with 6 is still to come.
        assert_eq!(painted.from(5.0, last(key, 5.0, 6.0)), 6.0);
        assert_eq!(painted.from(6.0, last(key, 5.0, 6.0)), 6.0);
        // It was changed in another way.
        assert_eq!(painted.from(9.0, last(key, 5.0, 6.0)), 9.0);
        assert_eq!(painted.from(5.0, last(other, 5.0, 6.0)), 5.0);
        // Where the value is read when it is needed, nothing is on its way.
        assert_eq!(turning(false, 0.0).from(5.0, last(key, 5.0, 6.0)), 5.0);
        // Tenths of a value that is kept in whole numbers.
        let whole = turning(true, 1.0);
        assert_eq!(whole.from(100.0, last(key, f64::NAN, 100.4)), 100.4);
        assert_eq!(whole.from(101.0, last(key, f64::NAN, 100.4)), 101.0);
    }
}
