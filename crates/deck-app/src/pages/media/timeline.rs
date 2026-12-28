//! A strip of time with small pictures and sounds, an edge at either end that is dragged to cut something off, and
//! bars for what is there only for a while.
//!
//! It knows times, pictures and sounds, and nothing about recordings or players: whoever has one tells it what to
//! show and does what its [`TimelineEvent`]s ask for. All times count from the start of what is shown, uncut.

use crate::builtin_keys::{self as all, BuiltinKey};
use crate::pages::recorder::picture;
use crate::pages::recorder::text::clock;
use crate::theme::{ActiveTokens as _, radius, text, to_px, u};
use crate::ui::wheel::Turning;
use crate::ui::{DISABLED, EntryMenu as _, SteadyTooltip as _};
use deck_recorder::FrameRate;
use deck_recorder::takes::{KeyPictures, MIN_LENGTH};
use deck_soundboard::Waveform;
use gpui_kit::accesskit::ActionData;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The heights of its parts, in design pixels: the numbers, the pictures, and each sound.
const RULER: f32 = 20.0;
const STRIP: f32 = 44.0;
const SOUND: f32 = 20.0;
/// The height of each where there are more than [`MANY`].
const LOW_SOUND: f32 = 13.0;
const MANY: usize = 3;
/// The height of a row of bars, and of a bar in it.
const BARS: f32 = 20.0;
const BAR_HEIGHT: f32 = 16.0;
/// How many rows there are at most. More bars at the same time lie on each other.
const BAR_ROWS: usize = 3;
/// How much of either end of a bar moves only that end, unless the bar is too short for it.
const BAR_END: f32 = 6.0;
/// How far the pointer goes before a click on a bar becomes a drag, in pixels.
const SHAKE: f32 = 3.0;
/// The space at the left and right. The edges reach into it.
const INSET: f32 = 8.0;
/// The width of what the pointer can take hold of.
const GRIP: f32 = 16.0;
/// An edge that is dragged jumps to something this near, in design pixels.
const REACH: f32 = 6.0;
/// The least room between two numbers, in design pixels.
const APART: f32 = 72.0;
/// Where there are no pictures, everything goes by this.
const FINE: Duration = Duration::from_millis(10);
/// The least time that fills the whole width.
const CLOSEST: f64 = 0.5;
/// How much closer it gets with one key.
const ZOOM: f64 = 1.6;
/// How long the keys or the wheel rest before an edge that was moved with them counts as let go of.
const REST: Duration = Duration::from_millis(250);
/// A bar of a sound and the space behind it, in pixels.
const BAR: (f32, f32) = (2.0, 1.0);

/// One of the ends of what is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

impl Edge {
    const ALL: [Self; 2] = [Self::Start, Self::End];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::End => "End",
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::Start => "trim-start",
            Self::End => "trim-end",
        }
    }
}

/// What the user wants. `is_held` says that it goes on, and that small pictures are enough; the last one is followed
/// by [`Self::Released`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimelineEvent {
    /// Go to this time.
    Seek { at: Duration, is_held: bool },
    /// Let what is kept begin or end here.
    Trim {
        edge: Edge,
        at: Duration,
        is_held: bool,
    },
    /// This bar was clicked.
    Pick { bar: usize },
    /// Let a bar go from here to there.
    Bar {
        bar: usize,
        from: Duration,
        to: Duration,
        is_held: bool,
    },
    /// The pointer or the key was let go of.
    Released,
}

/// Something that is there from one time to another. It is called by its place in the list of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub title: SharedString,
    pub time: Range<Duration>,
    pub is_selected: bool,
}

/// Adds what can be done with a bar to a menu.
pub type BarMenu = Rc<dyn Fn(usize, PopupMenu, &mut App) -> PopupMenu>;

/// The row of every bar: the first one that is free then.
fn rows(bars: &[Bar]) -> Vec<usize> {
    let mut ends: Vec<Duration> = Vec::new();
    let mut found = vec![0; bars.len()];
    let mut order: Vec<usize> = (0..bars.len()).collect();
    order.sort_by_key(|bar| bars[*bar].time.start);
    for bar in order {
        let Range { start, end } = bars[bar].time;
        let row = match ends.iter().position(|taken| *taken <= start) {
            Some(row) => row,
            None if ends.len() < BAR_ROWS => {
                ends.push(Duration::ZERO);
                ends.len() - 1
            }
            None => BAR_ROWS - 1,
        };
        ends[row] = ends[row].max(end);
        found[bar] = row;
    }
    found
}

/// The times it shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Times {
    /// How long all of it is.
    pub length: Duration,
    /// What is kept of it.
    pub kept: Range<Duration>,
    /// Where the player is.
    pub now: Duration,
}

/// A sound below the pictures.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub title: SharedString,
    /// When its file begins.
    pub from: Duration,
    /// `None` while it is read, and if it cannot be.
    pub waveform: Option<Arc<Waveform>>,
}

/// The part of the time that is seen, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    length: f64,
    from: f64,
    across: f64,
}

impl Span {
    fn whole(length: Duration) -> Self {
        let length = length.as_secs_f64().max(0.001);
        Self {
            length,
            from: 0.0,
            across: length,
        }
    }

    fn is_whole(self) -> bool {
        self.across >= self.length
    }

    /// Where a time is, from 0 at the left to 1 at the right; outside of that it is not seen.
    fn share(self, at: Duration) -> f32 {
        ((at.as_secs_f64() - self.from) / self.across) as f32
    }

    fn at(self, share: f32) -> Duration {
        let seconds = self.from + f64::from(share) * self.across;
        Duration::from_secs_f64(seconds.clamp(0.0, self.length))
    }

    /// Shows less of it, or more with a number below 1. `around` stays where it is.
    fn zoom(&mut self, by: f64, around: Duration) {
        let share = f64::from(self.share(around)).clamp(0.0, 1.0);
        let around = self.from + share * self.across;
        self.across = (self.across / by).clamp(CLOSEST.min(self.length), self.length);
        self.move_to(around - share * self.across);
    }

    fn move_to(&mut self, from: f64) {
        self.from = from.clamp(0.0, self.length - self.across);
    }

    /// Moves so far that a time is seen, with some of what follows.
    fn reveal(&mut self, at: Duration) {
        if !(0.0..=1.0).contains(&self.share(at)) {
            self.move_to(at.as_secs_f64() - self.across * 0.1);
        }
    }

    /// The times to write above it, where there is room for so many. Their distance is one that people count in.
    fn numbers(self, room: usize) -> Vec<Duration> {
        const STEPS: [f64; 16] = [
            0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0,
            1800.0, 3600.0,
        ];
        let least = self.across / room.max(1) as f64;
        let step = STEPS.into_iter().find(|step| *step >= least);
        let step = step.unwrap_or_else(|| (least / 3600.0).ceil() * 3600.0);
        let first = (self.from / step).ceil() as u64;
        let last = ((self.from + self.across) / step + 1e-6) as u64;
        let all = (first..=last).map(|n| Duration::from_secs_f64(n as f64 * step));
        all.collect()
    }
}

/// Whether an edge there is seen. At the very ends it is, whatever the rounding.
fn is_in_view(share: f32) -> bool {
    (-0.001..=1.001).contains(&share)
}

/// How a number above the timeline is written: with tenths only where they differ.
fn number(at: Duration, all: &[Duration]) -> String {
    let is_fine = all.iter().any(|at| at.subsec_millis() > 0);
    match is_fine {
        true => format!("{}.{}", clock(at), at.subsec_millis() / 100),
        false => clock(at),
    }
}

/// The closest of these, if one is within reach.
fn snapped(at: Duration, to: &[Duration], reach: Duration) -> Duration {
    let near = to.iter().filter(|to| to.abs_diff(at) <= reach);
    near.min_by_key(|to| to.abs_diff(at)).copied().unwrap_or(at)
}

/// The start of the picture that begins closest to this time, or the end.
fn to_picture(at: Duration, rate: Option<FrameRate>, length: Duration) -> Duration {
    let (step, near) = match rate {
        Some(rate) => (rate.interval(), rate.time_of(rate.nearest(at))),
        None => {
            let fine = FINE.as_nanos() as f64;
            let count = (at.as_nanos() as f64 / fine).round() as u32;
            (FINE, FINE * count)
        }
    };
    // The end is seldom where a picture begins.
    if near + step / 2 > length || at >= length {
        length
    } else {
        near
    }
}

/// When this picture begins. There is one more than there are, which is the end.
fn picture_start(index: u64, rate: Option<FrameRate>, length: Duration) -> Duration {
    let at = match rate {
        Some(rate) => rate.time_of(index),
        None => FINE.saturating_mul(u32::try_from(index).unwrap_or(u32::MAX)),
    };
    at.min(length)
}

/// The number of the picture that begins closest to this time. That of the end is how many there are.
fn picture_at(at: Duration, rate: Option<FrameRate>, length: Duration) -> u64 {
    let count = match rate {
        Some(rate) => {
            let last = rate.index_at(length);
            // The end may lie between two pictures.
            last + u64::from(rate.time_of(last) < length)
        }
        None => length.as_nanos().div_ceil(FINE.as_nanos()) as u64,
    };
    if at >= length {
        return count;
    }
    let nearest = match rate {
        Some(rate) => rate.nearest(at),
        None => (at.as_nanos() as f64 / FINE.as_nanos() as f64).round() as u64,
    };
    nearest.min(count)
}

/// So many pictures later, or earlier.
fn stepped(at: Duration, by: i64, rate: Option<FrameRate>, length: Duration) -> Duration {
    let index = picture_at(at, rate, length).saturating_add_signed(by);
    picture_start(index, rate, length)
}

/// What moves with the pointer that holds a bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    First,
    Last,
    Both,
}

/// Where a bar goes that is moved to `at`: that end, or its start if all of it moves. It keeps the times of pictures,
/// and a shortest length.
fn moved_bar(
    time: &Range<Duration>,
    end: End,
    at: Duration,
    rate: Option<FrameRate>,
    length: Duration,
) -> Range<Duration> {
    let long = time.end.saturating_sub(time.start);
    match end {
        End::First => {
            let last = time.end.saturating_sub(MIN_LENGTH);
            to_picture(at, rate, length).min(last)..time.end
        }
        End::Last => {
            let first = time.start + MIN_LENGTH;
            time.start..to_picture(at, rate, length).max(first).min(length)
        }
        End::Both => {
            let last = length.saturating_sub(long);
            let start = to_picture(at.min(last), rate, length).min(last);
            start..start + long
        }
    }
}

/// What the pointer holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Grab {
    Time,
    Edge(Edge),
    Bar(usize, End),
}

struct Held {
    grab: Grab,
    /// How far the pointer is from the middle of what it holds.
    off: Pixels,
    /// What an edge jumps to.
    snaps: Vec<Duration>,
    pressed: Pixels,
    has_moved: bool,
}

/// See the [module](self).
pub struct Timeline {
    times: Times,
    rate: Option<FrameRate>,
    marks: Vec<(Duration, SharedString)>,
    pictures: Option<Arc<KeyPictures>>,
    /// Whether there are pictures, or will be.
    has_pictures: bool,
    sounds: Vec<Sound>,
    bars: Vec<Bar>,
    bar_menu: Option<BarMenu>,
    /// Where the menu of the selected bar opens for a key. It never has the keyboard.
    bar_mark: FocusHandle,
    span: Span,
    held: Option<Held>,
    /// Where the time was drawn last.
    area: Rc<Cell<Bounds<Pixels>>>,
    /// The pictures that are drawn, by their number.
    drawn: HashMap<usize, Arc<RenderImage>>,
    edges: [FocusHandle; 2],
    /// Until the keys or the wheel that moved an edge rest.
    resting: Option<Task<()>>,
    /// The edges stay where they are for now.
    is_fixed: bool,
}

impl EventEmitter<TimelineEvent> for Timeline {}

impl Timeline {
    /// One without anything. `has_pictures` keeps their place until they come.
    pub fn new(has_pictures: bool, cx: &mut Context<Self>) -> Self {
        Self {
            times: Times::default(),
            rate: None,
            marks: Vec::new(),
            pictures: None,
            has_pictures,
            sounds: Vec::new(),
            bars: Vec::new(),
            bar_menu: None,
            bar_mark: cx.focus_handle(),
            span: Span::whole(Duration::ZERO),
            held: None,
            area: Rc::default(),
            drawn: HashMap::new(),
            edges: [(); 2].map(|()| cx.focus_handle().tab_index(0).tab_stop(true)),
            resting: None,
            is_fixed: false,
        }
    }

    /// Keeps the edges where they are, or lets them move again.
    pub fn set_fixed(&mut self, is_fixed: bool, cx: &mut Context<Self>) {
        if self.is_fixed == is_fixed {
            return;
        }
        self.is_fixed = is_fixed;
        if is_fixed && matches!(&self.held, Some(held) if held.grab != Grab::Time) {
            self.let_go(cx);
        }
        cx.notify();
    }

    pub fn set_times(&mut self, times: Times, cx: &mut Context<Self>) {
        if self.times == times {
            return;
        }
        if self.times.length != times.length {
            self.span = Span::whole(times.length);
        }
        let has_moved = self.times.now != times.now;
        self.times = times;
        if has_moved && self.held.is_none() {
            self.span.reveal(self.times.now);
        }
        cx.notify();
    }

    /// The pictures per second that its times go by; `None` for sound alone.
    pub fn set_rate(&mut self, rate: Option<FrameRate>) {
        self.rate = rate;
    }

    pub fn set_marks(&mut self, marks: Vec<(Duration, String)>, cx: &mut Context<Self>) {
        self.marks = marks
            .into_iter()
            .map(|(at, title)| (at, title.into()))
            .collect();
        cx.notify();
    }

    pub fn set_pictures(&mut self, pictures: Option<Arc<KeyPictures>>, cx: &mut Context<Self>) {
        let is_same = match (&self.pictures, &pictures) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (old, new) => old.is_none() && new.is_none(),
        };
        if is_same {
            return;
        }
        self.pictures = pictures;
        self.drawn.clear();
        cx.notify();
    }

    pub fn set_sounds(&mut self, sounds: Vec<Sound>, cx: &mut Context<Self>) {
        if self.sounds != sounds {
            self.sounds = sounds;
            cx.notify();
        }
    }

    pub fn set_bars(&mut self, bars: Vec<Bar>, cx: &mut Context<Self>) {
        if self.bars != bars {
            if self.bars.len() != bars.len()
                && matches!(&self.held, Some(held) if matches!(held.grab, Grab::Bar(..)))
            {
                // It may be another one now.
                self.held = None;
            }
            self.bars = bars;
            cx.notify();
        }
    }

    /// What a right click on a bar offers.
    pub fn set_bar_menu(&mut self, menu: BarMenu) {
        self.bar_menu = Some(menu);
    }

    /// What opens the menu of the selected bar with `ShowContextMenu`, if that is in view.
    pub fn bar_mark(&self) -> &FocusHandle {
        &self.bar_mark
    }

    /// Whether one of its edges has the keyboard.
    pub fn has_keyboard(&self, window: &Window) -> bool {
        self.edges.iter().any(|edge| edge.is_focused(window))
    }

    /// Shows less time at once, around the player, or more.
    pub fn zoom(&mut self, is_closer: bool, cx: &mut Context<Self>) {
        self.zoom_by(
            if is_closer { ZOOM } else { 1.0 / ZOOM },
            self.times.now,
            cx,
        );
    }

    fn zoom_by(&mut self, by: f64, around: Duration, cx: &mut Context<Self>) {
        self.span.zoom(by, around);
        cx.notify();
    }

    /// The part of the time that is seen, for tests.
    pub fn seen(&self) -> Range<Duration> {
        self.span.at(0.0)..self.span.at(1.0)
    }

    /// How high it is, in design pixels.
    pub fn height(&self) -> f32 {
        let strip = if self.has_pictures { STRIP } else { 0.0 };
        // Without anything below the numbers there would be nothing to hold.
        let sounds = self.sounds.len().max(usize::from(!self.has_pictures));
        RULER + strip + self.bars_height() + self.sound_height() * sounds as f32
    }

    fn sound_height(&self) -> f32 {
        match self.sounds.len() > MANY {
            true => LOW_SOUND,
            false => SOUND,
        }
    }

    fn bars_height(&self) -> f32 {
        let last = rows(&self.bars).into_iter().max();
        last.map_or(0.0, |last| (last + 1) as f32 * BARS)
    }

    // What the user does

    fn edge(&self, edge: Edge) -> Duration {
        match edge {
            Edge::Start => self.times.kept.start,
            Edge::End => self.times.kept.end,
        }
    }

    fn focus_of(&self, edge: Edge) -> &FocusHandle {
        &self.edges[usize::from(edge == Edge::End)]
    }

    /// As far as an edge can go: the other one is in the way.
    fn limited(&self, edge: Edge, at: Duration) -> Duration {
        let Times { length, kept, .. } = &self.times;
        match edge {
            Edge::Start => at.min(kept.end.saturating_sub(MIN_LENGTH)),
            Edge::End => at.max(kept.start + MIN_LENGTH).min(*length),
        }
    }

    fn trim(&self, edge: Edge, at: Duration, is_held: bool, cx: &mut Context<Self>) {
        if self.is_fixed {
            return;
        }
        let at = self.limited(edge, at);
        cx.emit(TimelineEvent::Trim { edge, at, is_held });
    }

    fn take(&mut self, grab: Grab, x: Pixels, cx: &mut Context<Self>) {
        if self.is_fixed && grab != Grab::Time {
            return;
        }
        self.resting = None;
        let area = self.area.get();
        let middle = match grab {
            Grab::Time => x,
            Grab::Edge(edge) => area.left() + area.size.width * self.span.share(self.edge(edge)),
            Grab::Bar(bar, end) => {
                let Some(bar) = self.bars.get(bar) else {
                    return;
                };
                let at = match end {
                    End::Last => bar.time.end,
                    End::First | End::Both => bar.time.start,
                };
                area.left() + area.size.width * self.span.share(at)
            }
        };
        let marks = self.marks.iter().map(|(at, _)| *at);
        let others = [Duration::ZERO, self.times.now, self.times.length];
        let mut snaps: Vec<Duration> = marks.chain(others).collect();
        if let Grab::Bar(own, _) = grab {
            snaps.extend([self.times.kept.start, self.times.kept.end]);
            let bars = self.bars.iter().enumerate();
            let others = bars.filter(|(bar, _)| *bar != own);
            snaps.extend(others.flat_map(|(_, bar)| [bar.time.start, bar.time.end]));
        }
        self.held = Some(Held {
            grab,
            off: x - middle,
            snaps,
            pressed: x,
            has_moved: false,
        });
        if grab == Grab::Time {
            self.drag(x, true, 0.0, cx);
        }
        cx.notify();
    }

    /// Follows the pointer. `reach` is how far an edge jumps, in pixels.
    fn drag(&mut self, x: Pixels, is_held: bool, reach: f32, cx: &mut Context<Self>) {
        let Some(held) = &mut self.held else { return };
        let is_bar = matches!(held.grab, Grab::Bar(..));
        if is_bar && !held.has_moved && (x - held.pressed).abs() < px(SHAKE) {
            return;
        }
        held.has_moved = true;
        let area = self.area.get();
        let width = area.size.width.max(px(1.0));
        let at = self.span.at((x - held.off - area.left()) / width);
        let reach = f64::from(reach / f32::from(width)) * self.span.across;
        let reach = Duration::from_secs_f64(reach.max(0.0));
        match held.grab {
            Grab::Time => cx.emit(TimelineEvent::Seek { at, is_held }),
            Grab::Bar(index, end) => {
                let Some(bar) = self.bars.get(index) else {
                    return;
                };
                let mut to = snapped(at, &held.snaps, reach);
                if end == End::Both && to == at {
                    // Its end can be what jumps.
                    let long = bar.time.end.saturating_sub(bar.time.start);
                    to = snapped(at + long, &held.snaps, reach).saturating_sub(long);
                }
                let time = moved_bar(&bar.time, end, to, self.rate, self.times.length);
                if time != bar.time {
                    cx.emit(TimelineEvent::Bar {
                        bar: index,
                        from: time.start,
                        to: time.end,
                        is_held,
                    });
                }
            }
            Grab::Edge(edge) => {
                let at = snapped(at, &held.snaps, reach);
                let at = to_picture(at, self.rate, self.times.length);
                if self.limited(edge, at) != self.edge(edge) {
                    self.trim(edge, at, is_held, cx);
                }
            }
        }
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if self.held.take().is_some() {
            cx.emit(TimelineEvent::Released);
            cx.notify();
        }
    }

    fn on_edge_key(&mut self, edge: Edge, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let (at, length) = (self.edge(edge), self.times.length);
        let is = |key: &BuiltinKey| key.pressed(&event.keystroke);
        let second = Duration::from_secs(1);
        let to = if is(&all::EDGE_BACK) {
            stepped(at, -1, self.rate, length)
        } else if is(&all::EDGE_FORWARD) {
            stepped(at, 1, self.rate, length)
        } else if is(&all::EDGE_FAR_BACK) {
            to_picture(at.saturating_sub(second), self.rate, length)
        } else if is(&all::EDGE_FAR_FORWARD) {
            to_picture(at + second, self.rate, length)
        } else if is(&all::EDGE_TO_START) {
            Duration::ZERO
        } else if is(&all::EDGE_TO_END) {
            length
        } else {
            return;
        };
        cx.stop_propagation();
        self.trim(edge, to, event.is_held, cx);
        if event.is_held {
            self.release_soon(cx);
        }
        self.span.reveal(to);
    }

    fn release_soon(&mut self, cx: &mut Context<Self>) {
        self.resting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            // Fails when it is gone, and so is who listens.
            let _ = this.update(cx, |_, cx| cx.emit(TimelineEvent::Released));
        }));
    }

    /// Lets Ctrl and the wheel move an edge by a picture. Everywhere else on the timeline they
    /// [zoom](Self::on_wheel).
    fn turning(&self, edge: Edge, cx: &Context<Self>) -> Option<AnyElement> {
        let (rate, length) = (self.rate, self.times.length);
        let share = self.span.share(self.edge(edge));
        if self.is_fixed || !is_in_view(share) {
            return None;
        }
        let (shown, turned) = (cx.weak_entity(), cx.weak_entity());
        let layer = Turning::new(
            cx.entity_id(),
            edge as usize,
            move |cx| {
                let at = (shown.upgrade()).map(|this| this.read(cx).edge(edge));
                at.map_or(0.0, |at| picture_at(at, rate, length) as f64)
            },
            0.0..=picture_at(length, rate, length) as f64,
            1.0,
            move |index, _, cx| {
                // Fails when it is gone.
                let _ = turned.update(cx, |this, cx| {
                    let to = picture_start(index.round() as u64, rate, length);
                    let to = this.limited(edge, to);
                    // An edit has only milliseconds. The tenths of Shift may not reach the next picture yet.
                    let index = |at| picture_at(at, rate, length);
                    if index(to) != index(this.edge(edge)) {
                        this.trim(edge, to, true, cx);
                        this.span.reveal(to);
                    }
                    this.release_soon(cx);
                });
            },
        )
        .grain(1.0)
        // Seen closely, a picture is wider than the edge.
        .kept()
        .layer();
        Some(Self::place(share, GRIP).child(layer).into_any_element())
    }

    /// The box of an edge, this wide.
    fn place(share: f32, width: f32) -> Div {
        div()
            .absolute()
            .left(relative(share))
            .ml(u(-width / 2.0))
            .w(u(width))
            .top(u(RULER))
            .bottom_0()
    }

    fn on_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(40.0));
        let area = self.area.get();
        let width = area.size.width.max(px(1.0));
        if event.modifiers.secondary(cx) {
            let around = self.span.at((event.position.x - area.left()) / width);
            let by = (f64::from(f32::from(delta.y)) / 160.0).clamp(-1.0, 1.0);
            self.zoom_by(ZOOM.powf(by), around, cx);
        } else if self.span.is_whole() {
            // The page may want it.
            return;
        } else {
            let along = match delta.x.abs() > delta.y.abs() {
                true => delta.x,
                false => delta.y,
            };
            let by = f64::from(along / width) * self.span.across;
            self.span.move_to(self.span.from - by);
            cx.notify();
        }
        cx.stop_propagation();
    }

    // Drawing

    /// The pictures side by side in this place, each with where it goes.
    fn strip(&mut self, place: Bounds<Pixels>) -> Vec<(Bounds<Pixels>, Arc<RenderImage>)> {
        let Some(pictures) = self.pictures.clone() else {
            return Vec::new();
        };
        let Some(first) = pictures.pictures.first() else {
            return Vec::new();
        };
        let shape = first.width() as f32 / first.height().max(1) as f32;
        let width = (place.size.height * shape).max(px(4.0));
        let count = (place.size.width / width).ceil().max(0.0) as usize;
        let last = pictures.pictures.len() - 1;
        let mut used = HashMap::new();
        let mut cells = Vec::with_capacity(count);
        for index in 0..count {
            let left = place.left() + width * index as f32;
            let middle = (left - place.left() + width / 2.0) / place.size.width;
            let at = self.span.at(middle.min(1.0)).as_micros();
            let number = at.checked_div(pictures.every.as_micros()).unwrap_or(0);
            let number = usize::try_from(number).unwrap_or(last).min(last);
            let known = used.get(&number).or(self.drawn.get(&number)).cloned();
            let picture = known.or_else(|| to_render(&pictures, number));
            if let Some(picture) = picture {
                used.insert(number, picture.clone());
                let size = size(width, place.size.height);
                cells.push((Bounds::new(point(left, place.top()), size), picture));
            }
        }
        // The window lets go of those that nobody has any more.
        self.drawn = used;
        cells
    }

    fn render_edge(
        &self,
        edge: Edge,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tokens = cx.tokens();
        let at = self.edge(edge);
        let share = self.span.share(at);
        let is_held = (self.held.as_ref()).is_some_and(|held| held.grab == Grab::Edge(edge));
        // One that has the keyboard or the pointer stays, or it would lose them, and with them all keys of the
        // player. Nobody sees it, and it takes no clicks.
        let is_seen = is_held || is_in_view(share);
        if !is_seen && !self.focus_of(edge).is_focused(window) {
            return None;
        }
        let (share, grip) = match is_seen {
            true => (share, GRIP),
            false => (share.clamp(0.0, 1.0), 0.0),
        };
        let (accent, hovered, ring) = (tokens.accent, tokens.accent_hover, tokens.text);
        let timeline = cx.weak_entity();
        let act = |change: fn(f64, Option<&ActionData>) -> f64| {
            let timeline = timeline.clone();
            move |data: Option<&ActionData>, _: &mut Window, cx: &mut App| {
                // Fails when it is gone.
                let _ = timeline.update(cx, |this, cx| {
                    let to = change(this.edge(edge).as_secs_f64(), data).max(0.0);
                    let to = Duration::from_secs_f64(to.min(this.span.length));
                    let to = to_picture(to, this.rate, this.times.length);
                    this.trim(edge, to, false, cx);
                });
            }
        };
        let title = SharedString::from(format!(
            "{}: drag, or use the arrow keys (Shift for one second)",
            edge.title()
        ));
        let element = Self::place(share, grip)
            .id(edge.id())
            .role(Role::Slider)
            .aria_label(edge.title())
            .aria_value(format!("{:.2} seconds", at.as_secs_f64()))
            .aria_numeric_value(at.as_secs_f64())
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(self.span.length)
            .on_a11y_action(AccessibleAction::Increment, act(|now, _| now + 1.0))
            .on_a11y_action(AccessibleAction::Decrement, act(|now, _| now - 1.0))
            .on_a11y_action(
                AccessibleAction::SetValue,
                act(|now, data| match data {
                    Some(ActionData::NumericValue(wanted)) if wanted.is_finite() => *wanted,
                    _ => now,
                }),
            )
            .test_support()
            .track_focus(self.focus_of(edge))
            .group(edge.id())
            .when(!is_seen, |this| this.opacity(0.0))
            .when(is_seen && self.is_fixed, |this| this.opacity(DISABLED))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius::SMALL))
            .border_1()
            .border_color(ring.opacity(0.0))
            .when(is_held, |this| this.border_color(accent.opacity(0.5)))
            .focus_visible(|style| style.border_color(ring))
            .cursor(match self.is_fixed {
                true => CursorStyle::Arrow,
                false => CursorStyle::ResizeLeftRight,
            })
            .steady_tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // Or the time would be taken as well.
                    cx.stop_propagation();
                    this.focus_of(edge).clone().focus(window, cx);
                    this.take(Grab::Edge(edge), event.position.x, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event, _, cx| this.on_edge_key(edge, event, cx)))
            .child(
                div()
                    .h_full()
                    .w(u(4.0))
                    .rounded_full()
                    .bg(accent)
                    .group_hover(edge.id(), move |style| style.bg(hovered)),
            );
        Some(element.into_any_element())
    }

    fn render_bars(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tokens = cx.tokens().clone();
        let above = RULER + if self.has_pictures { STRIP } else { 0.0 };
        let timeline = cx.weak_entity();
        let bars = self.bars.iter().zip(rows(&self.bars)).enumerate();
        let seen = bars.filter_map(|(index, (bar, row))| {
            let (from, to) = (
                self.span.share(bar.time.start),
                self.span.share(bar.time.end),
            );
            // The ends out of view are cut off.
            let (left, right) = (from.max(0.0), to.min(1.0));
            (left < right).then(|| {
                let title = bar.title.clone();
                let said = SharedString::from(format!(
                    "{title}, {} to {}",
                    clock(bar.time.start),
                    clock(bar.time.end)
                ));
                let (ground, ink) = match bar.is_selected {
                    true => (tokens.accent, tokens.on_accent),
                    false => (tokens.selected, tokens.text),
                };
                let ring = tokens.accent;
                let grab = |end: End| {
                    cx.listener(move |this: &mut Self, event: &MouseDownEvent, _, cx| {
                        // Or the time would be taken as well.
                        cx.stop_propagation();
                        cx.emit(TimelineEvent::Pick { bar: index });
                        this.take(Grab::Bar(index, end), event.position.x, cx);
                    })
                };
                let cursor = match self.is_fixed {
                    true => CursorStyle::Arrow,
                    false => CursorStyle::ResizeLeftRight,
                };
                let end = |id: &'static str, which: End| {
                    div()
                        .id((id, index))
                        .test_support()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        // Of a short one a third is left to hold all of it.
                        .w(u(BAR_END))
                        .max_w(relative(1.0 / 3.0))
                        .cursor(cursor)
                        .on_mouse_down(MouseButton::Left, grab(which))
                };
                let menu = self.bar_menu.clone();
                let picked = timeline.clone();
                div()
                    .id(("timeline-bar", index))
                    .role(Role::Button)
                    .aria_label(said.clone())
                    .aria_selected(bar.is_selected)
                    .test_support()
                    .absolute()
                    .left(relative(left))
                    .w(relative(right - left))
                    .min_w(px(4.0))
                    .top(u(above + BARS * row as f32 + (BARS - BAR_HEIGHT) / 2.0))
                    .h(u(BAR_HEIGHT))
                    .rounded(px(radius::SMALL))
                    .border_1()
                    .border_color(if bar.is_selected {
                        ring
                    } else {
                        tokens.outline
                    })
                    .bg(ground)
                    .hover(move |style| style.border_color(ring))
                    .overflow_hidden()
                    .cursor(match self.is_fixed {
                        true => CursorStyle::Arrow,
                        false => CursorStyle::OpenHand,
                    })
                    .child(
                        div()
                            .px(u(BAR_END))
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(BAR_HEIGHT - 2.0))
                            .text_color(ink)
                            .child(title),
                    )
                    .steady_tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, grab(End::Both))
                    .children((from >= 0.0).then(|| end("bar-start", End::First).left_0()))
                    .children((to <= 1.0).then(|| end("bar-end", End::Last).right_0()))
                    .entry_menu(
                        bar.is_selected.then_some(&self.bar_mark),
                        move |_, cx| {
                            // Fails when it is gone.
                            let _ = picked.update(cx, |_, cx| {
                                cx.emit(TimelineEvent::Pick { bar: index });
                            });
                        },
                        move |popup, _, cx| match &menu {
                            Some(menu) => menu(index, popup, cx),
                            None => popup,
                        },
                    )
                    .into_any_element()
            })
        });
        seen.collect()
    }

    fn render_marks(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let color = cx.tokens().text_secondary;
        let marks = self.marks.iter().enumerate();
        let seen = marks.filter(|(_, (at, _))| (0.0..=1.0).contains(&self.span.share(*at)));
        let shown = seen.map(|(index, (at, title))| {
            let title = SharedString::from(format!("{title}, {}", clock(*at)));
            div()
                .id(("timeline-mark", index))
                .role(Role::Image)
                .aria_label(title.clone())
                .test_support()
                .absolute()
                .left(relative(self.span.share(*at)))
                .ml(u(-3.0))
                .top(u(RULER - 8.0))
                .w(u(6.0))
                .h(u(8.0))
                .flex()
                .justify_center()
                .child(div().w(px(2.0)).h_full().bg(color))
                .steady_tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                .into_any_element()
        });
        shown.collect()
    }

    fn render_numbers(&self, window: &Window, cx: &Context<Self>) -> Vec<AnyElement> {
        let width = self.area.get().size.width / to_px(u(APART), window);
        // A guess for the first time; it is drawn again as soon as the width is known.
        let room = if width > 0.0 { width as usize } else { 8 };
        let times = self.span.numbers(room);
        let shown = times.iter().filter_map(|at| {
            let share = self.span.share(*at);
            // It would not fit any more.
            (share < 1.0 - 0.6 / room.max(1) as f32 || share <= 0.0).then(|| {
                div()
                    .absolute()
                    .left(relative(share))
                    .top_0()
                    .h(u(12.0))
                    .pl(u(3.0))
                    .border_l_1()
                    .border_color(cx.tokens().separator)
                    .whitespace_nowrap()
                    .text_size(u(text::SMALL))
                    .line_height(u(12.0))
                    .text_color(cx.tokens().text_secondary)
                    .child(number(*at, &times))
                    .into_any_element()
            })
        });
        shown.collect()
    }

    /// What is not kept lies below a veil.
    fn render_veils(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let veil = cx.tokens().panel.opacity(0.72);
        let share = |at| self.span.share(at).clamp(0.0, 1.0);
        let (start, end) = (share(self.times.kept.start), share(self.times.kept.end));
        let all = [(0.0, start), (end, 1.0)].into_iter();
        let shown = all.filter(|(from, to)| to > from).map(|(from, to)| {
            div()
                .absolute()
                .left(relative(from))
                .w(relative(to - from))
                .top(u(RULER))
                .bottom_0()
                .bg(veil)
                .into_any_element()
        });
        shown.collect()
    }

    fn render_now(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let share = self.span.share(self.times.now);
        (0.0..=1.0).contains(&share).then(|| {
            let color = cx.tokens().text;
            div()
                .absolute()
                .left(relative(share))
                .ml(u(-4.0))
                .w(u(8.0))
                .top(u(RULER - 8.0))
                .bottom_0()
                .flex()
                .flex_col()
                .items_center()
                .child(div().flex_none().size(u(8.0)).rounded_full().bg(color))
                .child(div().flex_1().w(px(2.0)).bg(color))
                .into_any_element()
        })
    }
}

fn to_render(pictures: &KeyPictures, number: usize) -> Option<Arc<RenderImage>> {
    picture::to_picture(pictures.pictures.get(number)?)
}

/// What is drawn below everything else: the pictures and the sounds.
struct Painted {
    cells: Vec<(Bounds<Pixels>, Arc<RenderImage>)>,
    strip: Bounds<Pixels>,
}

fn paint_sounds(
    sounds: &[Sound],
    span: Span,
    top: Pixels,
    row: Pixels,
    area: Bounds<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let (bar, gap) = BAR;
    let count = (f32::from(area.size.width) / (bar + gap)).floor().max(1.0) as usize;
    for (index, sound) in sounds.iter().enumerate() {
        let middle = top + row * (index as f32 + 0.5);
        let Some(waveform) = &sound.waveform else {
            // It is there, and nobody knows what it looks like.
            let line = Bounds::new(
                point(area.left(), middle - px(1.0)),
                size(area.size.width, px(2.0)),
            );
            window.paint_quad(fill(line, color.opacity(0.4)));
            continue;
        };
        let scale = (f32::from(row) / 2.0 - 2.0).max(1.0) / waveform.max_level().max(0.05);
        for column in 0..count {
            let time = |column: usize| span.at(column as f32 / count as f32);
            let (from, to) = (time(column), time(column + 1));
            if to <= sound.from {
                continue;
            }
            let own = |at: Duration| at.saturating_sub(sound.from);
            let peak = waveform.between(own(from), own(to));
            let (up, down) = (
                px((peak.max * scale).max(0.5)),
                px((-peak.min * scale).max(0.5)),
            );
            let left = area.left() + px(column as f32 * (bar + gap));
            let place = Bounds::new(point(left, middle - up), size(px(bar), up + down));
            window.paint_quad(fill(place, color));
        }
    }
}

impl Render for Timeline {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let (ground, sound_color) = (tokens.raised, tokens.text_secondary);
        let timeline = cx.entity();
        let known = self.area.clone();
        let unit = to_px(u(1.0), window);
        let has_strip = self.has_pictures;
        let (sounds, span) = (self.sounds.clone(), self.span);
        let (bars_height, sound_height) = (self.bars_height(), self.sound_height());
        let is_held = self.held.is_some();
        let measured = timeline.clone();
        let painted = canvas(
            move |area, window, cx| {
                if known.replace(area).size.width != area.size.width {
                    // The numbers depend on it.
                    let timeline = measured.downgrade();
                    window.defer(cx, move |_, cx| {
                        // Fails when it is gone.
                        let _ = timeline.update(cx, |_, cx| cx.notify());
                    });
                }
                let height = if has_strip { unit * STRIP } else { px(0.0) };
                let top = area.top() + unit * RULER;
                let strip = Bounds::new(point(area.left(), top), size(area.size.width, height));
                let cells = measured.update(cx, |this, _| this.strip(strip));
                Painted { cells, strip }
            },
            move |area, painted: Painted, window, _| {
                let Painted { cells, strip } = painted;
                for (place, picture) in cells {
                    let none = Corners::default();
                    if let Err(error) = window.paint_image(strip, place, none, picture, 0, false) {
                        log::debug!("a small picture was not drawn: {error}");
                    }
                }
                let row = unit * sound_height;
                paint_sounds(
                    &sounds,
                    span,
                    strip.bottom() + unit * bars_height,
                    row,
                    area,
                    sound_color,
                    window,
                );
                if is_held {
                    follow(&timeline, window);
                }
            },
        );
        let names = self.sounds.iter().enumerate().map(|(index, sound)| {
            let above = RULER + if has_strip { STRIP } else { 0.0 } + bars_height;
            let top = above + sound_height * index as f32;
            div()
                .id(("timeline-sound", index))
                .role(Role::Image)
                .aria_label(sound.title.clone())
                .test_support()
                .absolute()
                .top(u(top))
                .left_0()
                .size_full()
                .h(u(sound_height))
        });
        let names: Vec<_> = names.collect();
        let now = self.times.now.as_secs_f64();
        let weak = cx.weak_entity();
        let act = |to: fn(f64, Option<&ActionData>) -> f64| {
            let timeline = weak.clone();
            move |data: Option<&ActionData>, _: &mut Window, cx: &mut App| {
                // Fails when it is gone.
                let _ = timeline.update(cx, |this, cx| {
                    let to = to(this.times.now.as_secs_f64(), data);
                    let at = Duration::from_secs_f64(to.clamp(0.0, this.span.length));
                    cx.emit(TimelineEvent::Seek { at, is_held: false });
                });
            }
        };
        div()
            .id("timeline")
            .role(Role::Slider)
            .aria_label("Time")
            .aria_value(clock(self.times.now))
            .aria_numeric_value(now)
            .aria_min_numeric_value(self.times.kept.start.as_secs_f64())
            .aria_max_numeric_value(self.times.kept.end.as_secs_f64())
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
            .w_full()
            .h(u(self.height()))
            .flex_none()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.take(Grab::Time, event.position.x, cx);
                }),
            )
            .on_scroll(cx.listener(|this, event, _, cx| this.on_wheel(event, cx)))
            .child(
                div()
                    .relative()
                    .h_full()
                    .mx(u(INSET))
                    .child(
                        div()
                            .absolute()
                            .top(u(RULER))
                            .bottom_0()
                            .w_full()
                            .bg(ground),
                    )
                    .child(painted.absolute().inset_0())
                    // The end lies on the start where they meet, so it is the first to have the wheel.
                    .children(
                        [Edge::End, Edge::Start]
                            .into_iter()
                            .filter_map(|edge| self.turning(edge, cx)),
                    )
                    .children(names)
                    .children(self.render_numbers(window, cx))
                    .children(self.render_bars(cx))
                    .children(self.render_veils(cx))
                    .children(self.render_marks(cx))
                    .children(self.render_now(cx))
                    .children(
                        Edge::ALL
                            .map(|edge| self.render_edge(edge, window, cx))
                            .into_iter()
                            .flatten(),
                    ),
            )
    }
}

/// Lets the pointer drag what it holds, wherever it goes in the window.
fn follow(timeline: &Entity<Timeline>, window: &mut Window) {
    let dragged = timeline.downgrade();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            let reach = match event.modifiers.alt {
                true => 0.0,
                false => f32::from(to_px(u(REACH), window)),
            };
            // Fails when it is gone.
            let _ = dragged.update(cx, |this, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.drag(event.position.x, true, reach, cx);
                } else {
                    // It was let go of where nobody saw it.
                    this.let_go(cx);
                }
            });
        }
    });
    let dropped = timeline.downgrade();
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

    const SECOND: Duration = Duration::from_secs(1);
    const FPS: Option<FrameRate> = Some(FrameRate::FPS_60);

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    #[test]
    fn zooming_keeps_the_time_below_the_pointer() {
        let mut span = Span::whole(100 * SECOND);
        assert!(span.is_whole());
        assert_eq!(span.share(25 * SECOND), 0.25);
        span.zoom(4.0, 25 * SECOND);
        assert!((span.share(25 * SECOND) - 0.25).abs() < 1e-6);
        assert!((span.across - 25.0).abs() < 1e-9);
        assert_eq!(span.at(-9.0), Duration::ZERO, "nothing is before it");
        // It never leaves what there is.
        span.move_to(1e9);
        assert_eq!(span.at(1.0), 100 * SECOND);
        span.move_to(-5.0);
        assert_eq!(span.at(0.0), Duration::ZERO);
        span.reveal(60 * SECOND);
        assert!((0.0..0.2).contains(&span.share(60 * SECOND)));
        let before = span;
        span.reveal(62 * SECOND);
        assert_eq!(span, before, "it is seen already");
        span.zoom(1e-9, SECOND);
        assert!(span.is_whole());
        span.zoom(1e9, SECOND);
        assert_eq!(span.across, CLOSEST);
        // Something shorter than the closest look.
        let mut short = Span::whole(ms(200));
        short.zoom(9.0, ms(100));
        assert!(short.is_whole());
        assert!(Span::whole(Duration::ZERO).share(SECOND).is_finite());
    }

    #[test]
    fn numbers_are_those_that_people_count_in() {
        let written = |span: Span, room| -> Vec<String> {
            let all = span.numbers(room);
            all.iter().map(|at| number(*at, &all)).collect()
        };
        let span = Span::whole(10 * SECOND);
        assert_eq!(
            written(span, 6),
            ["0:00", "0:02", "0:04", "0:06", "0:08", "0:10"]
        );
        assert_eq!(written(Span::whole(3 * 3600 * SECOND), 4)[1], "1:00:00");
        let close = Span {
            length: 10.0,
            from: 1.05,
            across: 0.5,
        };
        assert_eq!(
            written(close, 5),
            ["0:01.1", "0:01.2", "0:01.3", "0:01.4", "0:01.5"]
        );
        assert!(Span::whole(400 * 3600 * SECOND).numbers(8).len() <= 9);
    }

    #[test]
    fn times_are_those_of_pictures() {
        let length = ms(10_003);
        assert_eq!(
            to_picture(ms(1010), FPS, length),
            FrameRate::FPS_60.time_of(61)
        );
        assert_eq!(to_picture(ms(9_999), FPS, length), length);
        assert_eq!(to_picture(20 * SECOND, FPS, length), length);
        assert_eq!(to_picture(Duration::ZERO, FPS, length), Duration::ZERO);
        assert_eq!(to_picture(ms(1013), None, length), ms(1010));

        // An edit has only the milliseconds of 1016.7 ms.
        assert_eq!(
            stepped(ms(1016), 1, FPS, length),
            FrameRate::FPS_60.time_of(62)
        );
        assert_eq!(stepped(ms(1016), -1, FPS, length), SECOND);
        assert_eq!(stepped(Duration::ZERO, -1, FPS, length), Duration::ZERO);
        // The last picture begins at ten seconds.
        assert_eq!(stepped(length, -1, FPS, length), 10 * SECOND);
        assert_eq!(
            stepped(length, -2, FPS, length),
            FrameRate::FPS_60.time_of(599)
        );
        assert_eq!(stepped(length, 1, FPS, length), length);
        assert_eq!(
            stepped(10 * SECOND, -1, FPS, 10 * SECOND),
            FrameRate::FPS_60.time_of(599)
        );
        assert_eq!(stepped(SECOND, 1, None, length), ms(1010));
    }

    #[test]
    fn the_end_comes_after_the_last_picture() {
        // The last one begins at ten seconds, and here the end does.
        let long = ms(10_003);
        for (length, count) in [(long, 601), (10 * SECOND, 600)] {
            assert_eq!(picture_at(length, FPS, length), count);
            assert_eq!(picture_start(count, FPS, length), length);
            let last = picture_start(count - 1, FPS, length);
            assert!(last < length && picture_at(last, FPS, length) == count - 1);
        }
        assert_eq!(picture_at(long, None, long), 1001);
        assert_eq!(picture_at(Duration::ZERO, FPS, Duration::ZERO), 0);
        assert_eq!(picture_start(u64::from(u32::MAX) + 9, None, long), long);
    }

    #[test]
    fn bars_at_the_same_time_are_below_each_other() {
        let bar = |from: u64, to: u64| Bar {
            title: "".into(),
            time: ms(from)..ms(to),
            is_selected: false,
        };
        let found = |all: &[(u64, u64)]| {
            let bars: Vec<Bar> = all.iter().map(|(from, to)| bar(*from, *to)).collect();
            rows(&bars)
        };
        assert_eq!(found(&[]), Vec::<usize>::new());
        assert_eq!(found(&[(0, 5), (5, 9), (12, 15)]), [0, 0, 0]);
        // Whatever their order in the list is.
        assert_eq!(found(&[(4, 9), (0, 5), (5, 8)]), [1, 0, 0]);
        assert_eq!(
            found(&[(0, 9), (1, 9), (2, 9), (3, 9), (4, 9)]),
            [0, 1, 2, 2, 2]
        );
    }

    #[test]
    fn a_bar_stays_in_the_time_and_keeps_its_length() {
        let length = 10 * SECOND;
        let bar = 2 * SECOND..4 * SECOND;
        let to = |end, at| moved_bar(&bar, end, at, FPS, length);
        assert_eq!(to(End::Both, 5 * SECOND), 5 * SECOND..7 * SECOND);
        assert_eq!(to(End::Both, 9 * SECOND), 8 * SECOND..length);
        assert_eq!(to(End::Both, Duration::ZERO), Duration::ZERO..2 * SECOND);
        assert_eq!(to(End::First, SECOND), SECOND..4 * SECOND);
        assert_eq!(to(End::First, 9 * SECOND), ms(3900)..4 * SECOND);
        assert_eq!(to(End::Last, 20 * SECOND), 2 * SECOND..length);
        assert_eq!(to(End::Last, SECOND), 2 * SECOND..ms(2100));
        // Its ends are where pictures begin.
        let start = to(End::First, ms(1010)).start;
        assert_eq!(start, FrameRate::FPS_60.time_of(61));
    }

    #[test]
    fn an_edge_jumps_to_what_is_near() {
        let to = [Duration::ZERO, 2 * SECOND, ms(2300)];
        assert_eq!(snapped(ms(2100), &to, ms(150)), 2 * SECOND);
        assert_eq!(snapped(ms(2200), &to, ms(150)), ms(2300));
        assert_eq!(snapped(ms(1500), &to, ms(150)), ms(1500));
        assert_eq!(snapped(2 * SECOND + ms(1), &to, Duration::ZERO), ms(2001));
    }
}
