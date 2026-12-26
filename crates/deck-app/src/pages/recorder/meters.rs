//! How loud a source of sound is right now.

use super::text::{decibels, to_db};
use crate::services::Media;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::ROW_INSET;
use crate::ui::SteadyTooltip as _;
use deck_core::flume::RecvTimeoutError;
use deck_core::media::SourceId;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The level at the left end of a meter.
const FLOOR_DB: f32 = -60.0;
/// How fast a meter falls, for every time it is read.
const DECAY: f32 = 0.8;
/// How often a meter moves.
const PACE: Duration = Duration::from_millis(60);
/// The width of what stands at the right end of a track, in design pixels.
pub const VALUE: f32 = 56.0;

#[derive(Default)]
struct Shared {
    /// The highest sample since the last reading, as its bits.
    peak: AtomicU32,
    ended: AtomicBool,
    error: Mutex<Option<String>>,
}

/// Listens to a source on a thread of its own until it is dropped.
pub struct Meter {
    shared: Arc<Shared>,
    shown: f32,
}

impl Meter {
    pub fn new(media: &Media, id: &SourceId) -> Self {
        let shared = Arc::<Shared>::default();
        let (media, id, thread) = (media.clone(), id.clone(), shared.clone());
        let spawned = std::thread::Builder::new()
            .name("recorder meter".into())
            .spawn(move || listen(&media, &id, &thread));
        if let Err(error) = spawned {
            log::error!("no thread for a meter: {error}");
        }
        Self { shared, shown: 0.0 }
    }

    /// Takes the newest level. Returns whether the meter looks different then.
    pub fn update(&mut self) -> bool {
        let peak = f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed));
        let falling = self.shown * DECAY;
        let level = if peak > falling { peak } else { falling };
        let level = if level < 1e-4 { 0.0 } else { level };
        let changed = (level - self.shown).abs() > 1e-4;
        self.shown = level;
        changed
    }

    /// The level with a volume applied, from 0 to 1 on a scale of decibels.
    pub fn level(&self, gain: f32) -> f32 {
        scale(self.shown * gain)
    }

    /// Why nothing can be heard.
    pub fn error(&self) -> Option<String> {
        let error = self.shared.error.lock();
        error.unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::Relaxed);
    }
}

/// A [`Meter`] on the screen. It redraws itself and nothing else.
pub struct MeterView {
    meter: Meter,
    name: SharedString,
    gain: f32,
    /// Only the level itself, for a row with a name.
    is_small: bool,
    error: Option<String>,
    _ticks: Task<()>,
}

impl MeterView {
    pub fn new(
        media: &Media,
        id: &SourceId,
        name: SharedString,
        gain: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        let ticks = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PACE).await;
                let ticked = this.update(cx, |this: &mut Self, cx| {
                    let error = this.meter.error();
                    if this.meter.update() || error != this.error {
                        this.error = error;
                        cx.notify();
                    }
                });
                if ticked.is_err() {
                    break;
                }
            }
        });
        Self {
            meter: Meter::new(media, id),
            name,
            gain,
            is_small: false,
            error: None,
            _ticks: ticks,
        }
    }

    /// Shows only the level itself.
    pub fn small(mut self) -> Self {
        self.is_small = true;
        self
    }

    pub fn set_gain(&mut self, gain: f32, cx: &mut Context<Self>) {
        if self.gain != gain {
            self.gain = gain;
            cx.notify();
        }
    }
}

impl Render for MeterView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let level = self.meter.level(self.gain);
        let is_silent = level <= 0.0;
        let spoken = if is_silent {
            "No signal".to_owned()
        } else {
            decibels(self.meter.shown * self.gain)
        };
        let small = || div().text_size(u(text::SMALL)).line_height(u(16.0));
        let bar = div()
            .id("meter")
            .role(Role::Meter)
            .aria_label(format!("Level of {}", self.name))
            .aria_min_numeric_value(f64::from(FLOOR_DB))
            .aria_max_numeric_value(0.0)
            .aria_numeric_value(f64::from(to_db(self.meter.shown * self.gain).min(0.0)))
            .aria_value(spoken)
            .test_support()
            .h(u(4.0))
            .flex_1()
            .min_w_0()
            .rounded_full()
            .overflow_hidden()
            .bg(tokens.separator)
            .child(
                div()
                    .h_full()
                    .w(relative(level))
                    .rounded_full()
                    .bg(if level > 0.97 {
                        tokens.danger
                    } else {
                        tokens.text_secondary
                    }),
            );
        if self.is_small {
            let error = self.error.clone();
            return div()
                .id("small-meter")
                .w_full()
                .h(u(16.0))
                .flex()
                .items_center()
                .child(bar)
                .when_some(error, |this, error| {
                    this.steady_tooltip(move |window, cx| {
                        Tooltip::new(error.clone()).build(window, cx)
                    })
                })
                .into_any_element();
        }
        div()
            .w_full()
            .px(u(ROW_INSET))
            .flex()
            .flex_col()
            .child(
                div()
                    // With or without the words at its end.
                    .h(u(16.0))
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(bar)
                    .child(
                        small()
                            .w(u(VALUE))
                            .flex_none()
                            .text_right()
                            .text_color(tokens.text_secondary)
                            .when(is_silent && self.error.is_none(), |this| {
                                this.child("No signal")
                            }),
                    ),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| small().text_color(tokens.danger).child(error)),
            )
            .into_any_element()
    }
}

fn scale(peak: f32) -> f32 {
    if peak <= 0.0 {
        return 0.0;
    }
    (1.0 - 20.0 * peak.log10() / FLOOR_DB).clamp(0.0, 1.0)
}

fn listen(media: &Media, id: &SourceId, shared: &Shared) {
    const RETRY: Duration = Duration::from_secs(2);
    const TICK: Duration = Duration::from_millis(100);
    let ended = || shared.ended.load(Ordering::Relaxed);
    let report = |error: Option<String>| {
        *shared.error.lock().unwrap_or_else(PoisonError::into_inner) = error;
    };
    while !ended() {
        match media.open_audio(id) {
            Ok(stream) => {
                report(None);
                loop {
                    match stream.items().recv_timeout(TICK) {
                        Ok(chunk) => {
                            let samples = chunk.samples().iter();
                            let peak = samples.fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
                            // Bits of positive numbers are in the order of the numbers.
                            shared.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    if ended() {
                        return;
                    }
                }
            }
            Err(error) => report(Some(error.to_string())),
        }
        let mut waited = Duration::ZERO;
        while waited < RETRY && !ended() {
            std::thread::sleep(TICK);
            waited += TICK;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn the_scale_is_in_decibels() {
        assert_eq!(scale(0.0), 0.0);
        assert_eq!(scale(1.0), 1.0);
        assert_eq!(scale(4.0), 1.0);
        assert!((scale(0.001) - 0.0).abs() < 1e-5);
        assert!((scale(10.0_f32.powf(-1.5)) - 0.5).abs() < 1e-5);
    }
}
