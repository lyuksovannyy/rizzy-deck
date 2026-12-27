//! The picture above the effects: the spectrum of what leaves the chain, and the curve of an
//! equalizer in front of it, whose bands can be dragged.

use super::values;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::EntryMenu as _;
use crate::ui::wheel::Turning;
use deck_dsp::{BandShape, EqBand, ParametricEqParams};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{PopupMenu, ShowContextMenu};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

/// The frequencies at both ends.
const HZ: (f32, f32) = (20.0, 20_000.0);
/// The gain at the top and, below zero, at the bottom.
const GAIN: f32 = 24.0;
/// The level of the spectrum at the bottom and at the top, in decibels.
const LEVELS: (f32, f32) = (-90.0, -6.0);
/// The size of a band's handle, in design pixels.
const HANDLE: f32 = 14.0;
/// How far an arrow key moves a band: a share of the width, and decibels.
const STEP: (f32, f32) = (0.01, 0.5);
/// Points of the curve.
const POINTS: usize = 160;

/// What the user does with the bands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GraphEvent {
    /// A band was chosen.
    Select(usize),
    /// A band was moved.
    Move {
        /// Which one.
        band: usize,
        /// Its new frequency.
        hz: f32,
        /// Its new gain, without meaning for bands that have none.
        db: f32,
    },
    /// A band was made wider or narrower.
    Width {
        /// Which one.
        band: usize,
        /// Its new Q.
        q: f32,
    },
    /// The user wants a band here.
    Add {
        /// Its frequency.
        hz: f32,
        /// Its gain.
        db: f32,
    },
    /// A band is to go.
    Remove(usize),
}

/// Where a frequency is, from 0 to 1.
fn x_of(hz: f32) -> f32 {
    ((hz / HZ.0).ln() / (HZ.1 / HZ.0).ln()).clamp(0.0, 1.0)
}

/// The frequency at a place from 0 to 1.
fn hz_at(x: f32) -> f32 {
    HZ.0 * (HZ.1 / HZ.0).powf(x.clamp(0.0, 1.0))
}

/// Where a gain is, from 0 at the top to 1 at the bottom.
fn y_of(db: f32) -> f32 {
    ((GAIN - db) / (2.0 * GAIN)).clamp(0.0, 1.0)
}

fn db_at(y: f32) -> f32 {
    GAIN - y.clamp(0.0, 1.0) * 2.0 * GAIN
}

/// Whether the shape of a band has a gain.
pub const fn has_gain(shape: BandShape) -> bool {
    matches!(
        shape,
        BandShape::Peaking | BandShape::LowShelf | BandShape::HighShelf
    )
}

/// The equalizer in the picture.
#[derive(Debug, Clone, PartialEq)]
pub struct EqCurve {
    /// Its settings.
    pub params: ParametricEqParams,
    /// Which band is chosen.
    pub selected: Option<usize>,
    /// Whether it changes the sound.
    pub active: bool,
    /// The rate it works at.
    pub sample_rate: u32,
}

type BandMenu = Rc<dyn Fn(PopupMenu, &App) -> PopupMenu>;

/// The view.
pub struct Graph {
    /// Where the bins of the spectrum are, from 0 to 1.
    places: Vec<f32>,
    /// Their levels in decibels.
    levels: Vec<f32>,
    eq: Option<EqCurve>,
    /// The gain of the curve at evenly spread places.
    curve: Vec<f32>,
    /// The band that is dragged.
    held: Option<usize>,
    bounds: Bounds<Pixels>,
    /// Adds what can be done with the chosen band to a menu.
    band_menu: BandMenu,
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl EventEmitter<GraphEvent> for Graph {}

impl Graph {
    /// An empty picture. `band_menu` adds what can be done with the chosen band to a menu.
    pub fn new(band_menu: impl Fn(PopupMenu, &App) -> PopupMenu + 'static) -> Self {
        Self {
            places: Vec::new(),
            levels: Vec::new(),
            eq: None,
            curve: Vec::new(),
            held: None,
            bounds: Bounds::default(),
            band_menu: Rc::new(band_menu),
            renders: 0,
        }
    }

    /// Shows an equalizer, or none.
    pub fn set_eq(&mut self, eq: Option<EqCurve>, cx: &mut Context<Self>) {
        if self.eq == eq {
            return;
        }
        self.curve = eq.as_ref().map_or_else(Vec::new, |eq| {
            (0..=POINTS)
                .map(|point| {
                    let hz = hz_at(point as f32 / POINTS as f32);
                    eq.params.response_db(eq.sample_rate, hz)
                })
                .collect()
        });
        self.eq = eq;
        cx.notify();
    }

    /// The next spectrum. `frequency` tells where a bin is.
    pub fn follow(
        &mut self,
        levels: &[f32],
        frequency: impl Fn(usize) -> f32,
        cx: &mut Context<Self>,
    ) {
        if self.places.len() != levels.len() {
            self.places = (0..levels.len()).map(|bin| x_of(frequency(bin))).collect();
            self.levels = vec![LEVELS.0; levels.len()];
        }
        let mut changed = false;
        for (old, new) in self.levels.iter_mut().zip(levels) {
            let new = new.clamp(LEVELS.0, LEVELS.1);
            // A quarter of a decibel is less than a pixel.
            changed |= (new - *old).abs() > 0.25;
            *old = new;
        }
        if changed {
            cx.notify();
        }
    }

    fn band(&self, index: usize) -> Option<EqBand> {
        self.eq.as_ref()?.params.bands.get(index).copied()
    }

    /// The frequency and the gain at a point of the window.
    fn at(&self, point: Point<Pixels>) -> (f32, f32) {
        let size = self.bounds.size;
        let x = (point.x - self.bounds.left()) / size.width.max(px(1.0));
        let y = (point.y - self.bounds.top()) / size.height.max(px(1.0));
        (hz_at(x), db_at(y))
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(band) = self.held else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.held = None;
            return;
        }
        let (hz, db) = self.at(event.position);
        // Close to zero it stays there.
        let db = if db.abs() < 0.4 { 0.0 } else { db };
        cx.emit(GraphEvent::Move { band, hz, db });
    }

    fn on_band_key(&mut self, index: usize, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let Some(band) = self.band(index) else { return };
        let speed = if modifiers.shift { 0.2 } else { 1.0 };
        let moved = |dx: f32, dy: f32| GraphEvent::Move {
            band: index,
            hz: hz_at(x_of(band.freq_hz) + dx * speed),
            db: band.gain_db + dy * speed,
        };
        let event = match event.keystroke.key.as_str() {
            "left" => moved(-STEP.0, 0.0),
            "right" => moved(STEP.0, 0.0),
            "up" => moved(0.0, STEP.1),
            "down" => moved(0.0, -STEP.1),
            "delete" | "backspace" => GraphEvent::Remove(index),
            _ => return,
        };
        cx.stop_propagation();
        cx.emit(event);
    }

    /// A box for the handle of a band.
    fn place(band: EqBand) -> Div {
        let db = if has_gain(band.shape) {
            band.gain_db
        } else {
            0.0
        };
        div()
            .absolute()
            .left(relative(x_of(band.freq_hz)))
            .top(relative(y_of(db)))
            .ml(u(-HANDLE / 2.0))
            .mt(u(-HANDLE / 2.0))
            .size(u(HANDLE))
    }

    /// Lets Ctrl and the wheel change the gain of a band. One without a gain takes the wheel all the same.
    fn turning(index: usize, band: EqBand, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (shown, turned) = (cx.weak_entity(), cx.weak_entity());
        let layer = Turning::new(
            cx.entity_id(),
            index,
            move |cx| {
                let band = (shown.upgrade()).and_then(|graph| graph.read(cx).band(index));
                let band = band.filter(|band| has_gain(band.shape));
                band.map_or(0.0, |band| band.gain_db.into())
            },
            f64::from(-GAIN)..=f64::from(GAIN),
            1.0,
            move |db, _, cx| {
                // Fails when the picture is gone.
                let _ = turned.update(cx, |this, cx| {
                    let band = this.band(index).filter(|band| has_gain(band.shape));
                    if let Some(EqBand { freq_hz: hz, .. }) = band {
                        cx.emit(GraphEvent::Move {
                            band: index,
                            hz,
                            db: db as f32,
                        });
                    }
                });
            },
        )
        .layer();
        Self::place(band).child(layer)
    }

    fn render_band(
        &self,
        index: usize,
        band: EqBand,
        eq: &EqCurve,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let selected = eq.selected == Some(index);
        let color = match (band.enabled && eq.active, selected) {
            (false, _) => tokens.text_tertiary,
            (true, true) => tokens.accent,
            (true, false) => tokens.text_secondary,
        };
        let db = if has_gain(band.shape) {
            band.gain_db
        } else {
            0.0
        };
        let label = format!(
            "Band {}: {}, {}, {}",
            index + 1,
            band.shape.label(),
            values::format(band.freq_hz, "Hz"),
            values::format(db, "dB"),
        );
        Self::place(band)
            .id(("band", index))
            .role(Role::Slider)
            .aria_label(label)
            .aria_numeric_value(f64::from(db))
            .test_support()
            .tab_index(0)
            .rounded_full()
            .border_2()
            .border_color(color)
            .bg(match selected {
                true => color,
                false => tokens.panel,
            })
            .cursor(CursorStyle::PointingHand)
            .hover(|style| style.border_color(tokens.text))
            .focus_visible(|style| style.border_color(tokens.text))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        // Back to no gain at the same frequency.
                        this.held = None;
                        let hz = band.freq_hz;
                        cx.emit(GraphEvent::Move {
                            band: index,
                            hz,
                            db: 0.0,
                        });
                        return;
                    }
                    this.held = Some(index);
                    cx.emit(GraphEvent::Select(index));
                }),
            )
            .on_scroll(cx.listener(move |_, event: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let lines = event.delta.pixel_delta(px(20.0)).y / px(20.0);
                let q = (band.q * 1.1f32.powf(lines)).clamp(0.1, 30.0);
                cx.emit(GraphEvent::Width { band: index, q });
            }))
            .on_key_down(cx.listener(move |this, event, _, cx| {
                this.on_band_key(index, event, cx);
            }))
            // Its menu is about the band that is chosen, also with the keyboard.
            .capture_action(cx.listener(move |_, _: &ShowContextMenu, _, cx| {
                cx.emit(GraphEvent::Select(index));
            }))
            .entry_menu_of(
                cx.weak_entity(),
                None,
                move |_, _, cx| cx.emit(GraphEvent::Select(index)),
                |this, menu, _, cx| {
                    let add = this.read(cx).band_menu.clone();
                    add(menu, cx)
                },
            )
    }
}

/// A line through these places, each from 0 to 1.
fn line(
    bounds: Bounds<Pixels>,
    points: impl Iterator<Item = (f32, f32)>,
    path: &mut PathBuilder,
    mut started: bool,
) {
    for (x, y) in points {
        let at = point(
            bounds.left() + bounds.size.width * x,
            bounds.top() + bounds.size.height * y,
        );
        match started {
            true => path.line_to(at),
            false => path.move_to(at),
        }
        started = true;
    }
}

impl Render for Graph {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let tokens = cx.tokens();
        let grid = tokens.separator;
        let shade = tokens.text_tertiary.opacity(0.16);
        let zero = tokens.outline;
        let eq_color = match self.eq.as_ref().is_some_and(|eq| eq.active) {
            true => tokens.accent,
            false => tokens.text_tertiary,
        };
        let spectrum: Vec<(f32, f32)> = self
            .places
            .iter()
            .zip(&self.levels)
            .map(|(x, level)| (*x, (LEVELS.1 - level) / (LEVELS.1 - LEVELS.0)))
            .collect();
        let curve: Vec<(f32, f32)> = (self.curve.iter().enumerate())
            .map(|(point, db)| (point as f32 / POINTS as f32, y_of(*db)))
            .collect();
        let view = cx.entity();
        let picture = canvas(
            {
                let view = view.clone();
                move |bounds, _, cx| view.update(cx, |this, _| this.bounds = bounds)
            },
            move |bounds, (), window, _| {
                for hz in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
                    let x = bounds.left() + bounds.size.width * x_of(hz);
                    let line =
                        Bounds::new(point(x, bounds.top()), size(px(1.0), bounds.size.height));
                    window.paint_quad(fill(line, grid));
                }
                if spectrum.iter().any(|(_, y)| *y < 1.0) {
                    let mut path = PathBuilder::fill();
                    path.move_to(bounds.bottom_left());
                    // Below the first band it is as loud as in it.
                    let first = spectrum.first().map(|(_, y)| (0.0, *y));
                    line(bounds, first.into_iter(), &mut path, true);
                    line(bounds, spectrum.iter().copied(), &mut path, true);
                    path.line_to(bounds.bottom_right());
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, shade);
                    }
                }
                if !curve.is_empty() {
                    let y = bounds.top() + bounds.size.height * 0.5;
                    let middle =
                        Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.0)));
                    window.paint_quad(fill(middle, zero));
                    let mut path = PathBuilder::stroke(px(2.0));
                    line(bounds, curve.iter().copied(), &mut path, false);
                    if let Ok(path) = path.build() {
                        window.paint_path(path, eq_color);
                    }
                }
                let moved = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && moved.read(cx).held.is_some() {
                        moved.update(cx, |this, cx| this.drag(event, cx));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && view.read(cx).held.is_some() {
                        view.update(cx, |this, _| this.held = None);
                    }
                });
            },
        );
        let label = |x: f32, text: &'static str| {
            div()
                .absolute()
                .bottom_0()
                .left(relative(x))
                .pl(u(4.0))
                .child(text)
        };
        let bands = self.eq.clone();
        let has_eq = bands.is_some();
        div()
            .id("graph")
            .role(Role::Image)
            .aria_label(match has_eq {
                true => "Equalizer curve in front of the spectrum",
                false => "Spectrum",
            })
            .test_support()
            .relative()
            .size_full()
            .overflow_hidden()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(tokens.text_tertiary)
            .child(picture.absolute().size_full())
            .child(label(x_of(100.0), "100"))
            .child(label(x_of(1000.0), "1k"))
            .child(label(x_of(10_000.0), "10k"))
            .when(has_eq, |this| {
                let scale = |db: f32, text: &'static str| {
                    div()
                        .absolute()
                        .left(u(4.0))
                        .top(relative(y_of(db)))
                        .child(text)
                };
                this.child(scale(12.0, "+12"))
                    .child(scale(-12.0, "-12"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if event.click_count == 2 {
                                let (hz, db) = this.at(event.position);
                                cx.emit(GraphEvent::Add { hz, db });
                            }
                        }),
                    )
            })
            .children(bands.iter().flat_map(|eq| {
                (eq.params.bands.iter().enumerate())
                    .map(|(index, band)| self.render_band(index, *band, eq, cx))
                    .collect::<Vec<_>>()
            }))
            // The last band is on top of the others.
            .children(bands.iter().flat_map(|eq| {
                (eq.params.bands.iter().enumerate().rev())
                    .map(|(index, band)| Self::turning(index, *band, cx))
                    .collect::<Vec<_>>()
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn places_and_values_agree() {
        for hz in [20.0, 100.0, 1000.0, 20_000.0] {
            assert!((hz_at(x_of(hz)) - hz).abs() < hz * 1e-3, "{hz}");
        }
        for db in [-24.0, -3.0, 0.0, 24.0] {
            assert!((db_at(y_of(db)) - db).abs() < 1e-3, "{db}");
        }
        assert_eq!(x_of(10.0), 0.0);
        assert_eq!(y_of(0.0), 0.5);
    }
}
