//! How much a dynamics effect turns the sound down right now. An entity of its own, like the level
//! meters.

use super::level::TRACK_OPACITY;
use crate::theme::{ActiveTokens as _, u};
use deck_dsp::{EffectKind, Telemetry};
use gpui_kit::*;

/// The reduction that fills the bar, in decibels.
const FULL: f32 = 24.0;
/// The gain that fills the bar of an automatic leveler, in decibels.
const FULL_GAIN: f32 = 18.0;
/// Changes that are too small to see.
const VISIBLE: f32 = 0.1;

/// Whether an effect has something to show here.
pub const fn has_reading(kind: EffectKind) -> bool {
    matches!(
        kind,
        EffectKind::Compressor
            | EffectKind::Limiter
            | EffectKind::Gate
            | EffectKind::Expander
            | EffectKind::DeEsser
            | EffectKind::MultibandCompressor
            | EffectKind::AutoGain
            | EffectKind::NoiseSuppression
    )
}

/// The bars that show a reading, each from one share of the length to another.
fn bars(kind: EffectKind, reading: &Telemetry) -> Vec<(f32, f32)> {
    let down = |db: f32| (1.0 - (db / FULL).clamp(0.0, 1.0), 1.0);
    match kind {
        EffectKind::MultibandCompressor => reading.band_reduction_db.map(down).to_vec(),
        EffectKind::AutoGain => {
            let end = 0.5 + (reading.gain_db / FULL_GAIN).clamp(-1.0, 1.0) * 0.5;
            vec![(end.min(0.5), end.max(0.5))]
        }
        EffectKind::NoiseSuppression => vec![(0.0, reading.voice_probability.clamp(0.0, 1.0))],
        _ => vec![down(reading.gain_reduction_db)],
    }
}

/// What the bar says, in words.
pub fn legend(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::MultibandCompressor => "Gain reduction by band",
        EffectKind::AutoGain => "Gain",
        EffectKind::NoiseSuppression => "Speech detected",
        _ => "Gain reduction",
    }
}

/// The bar.
pub struct Reduction {
    kind: EffectKind,
    reading: Telemetry,
}

impl Reduction {
    /// A bar at rest.
    pub fn new(kind: EffectKind) -> Self {
        Self {
            kind,
            reading: Telemetry::default(),
        }
    }

    /// Shows another kind of effect.
    pub fn set_kind(&mut self, kind: EffectKind, cx: &mut Context<Self>) {
        if self.kind != kind {
            self.kind = kind;
            self.reading = Telemetry::default();
            cx.notify();
        }
    }

    /// The next reading.
    pub fn follow(&mut self, reading: Telemetry, cx: &mut Context<Self>) {
        let old = bars(self.kind, &self.reading);
        let new = bars(self.kind, &reading);
        let moved = old.iter().zip(&new).any(|(old, new)| {
            let far = |a: f32, b: f32| (a - b).abs() * FULL > VISIBLE;
            far(old.0, new.0) || far(old.1, new.1)
        });
        if moved {
            self.reading = reading;
            cx.notify();
        }
    }
}

impl Render for Reduction {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let (track, lit) = (tokens.control_off.opacity(TRACK_OPACITY), tokens.accent);
        let bars = bars(self.kind, &self.reading);
        let height = 4.0 * bars.len() as f32 + 2.0 * (bars.len() as f32 - 1.0);
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let count = bars.len() as f32;
                let gap = px(2.0);
                let thick = (bounds.size.height - gap * (count - 1.0)) / count;
                for (index, (from, to)) in bars.iter().enumerate() {
                    let top = bounds.top() + (thick + gap) * index as f32;
                    let part = |from: f32, to: f32| {
                        Bounds::from_corners(
                            point(bounds.left() + bounds.size.width * from, top),
                            point(bounds.left() + bounds.size.width * to, top + thick),
                        )
                    };
                    window.paint_quad(fill(part(0.0, 1.0), track).corner_radii(thick / 2.0));
                    if to - from > 0.004 {
                        window.paint_quad(fill(part(*from, *to), lit).corner_radii(thick / 2.0));
                    }
                }
            },
        )
        .w_full()
        .h(u(height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn reductions_grow_from_the_loud_end() {
        let reading = Telemetry {
            gain_reduction_db: 6.0,
            band_reduction_db: [0.0, 12.0, 24.0, 40.0],
            gain_db: -9.0,
            voice_probability: 0.4,
        };
        assert_eq!(bars(EffectKind::Compressor, &reading), [(0.75, 1.0)]);
        assert_eq!(
            bars(EffectKind::MultibandCompressor, &reading),
            [(1.0, 1.0), (0.5, 1.0), (0.0, 1.0), (0.0, 1.0)]
        );
        assert_eq!(bars(EffectKind::AutoGain, &reading), [(0.25, 0.5)]);
        assert_eq!(bars(EffectKind::NoiseSuppression, &reading), [(0.0, 0.4)]);
    }

    #[test]
    fn dynamics_have_a_reading() {
        for kind in EffectKind::ALL {
            if kind.category() == deck_dsp::EffectCategory::Dynamics {
                assert!(has_reading(*kind), "{kind:?}");
            }
        }
    }
}
