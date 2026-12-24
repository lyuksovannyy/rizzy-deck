//! A parametric equalizer with up to 32 bands, and graphic-equalizer presets for it.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::params::clamp_number;
use crate::util::biquad::{Biquad, Coeffs, Shape};
use crate::util::db_to_gain;
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use serde::{Deserialize, Serialize};

/// Most bands one equalizer can have.
pub const MAX_BANDS: usize = 32;

choice_enum! {
    /// Type of one [`EqBand`].
    BandShape {
        /// Bell.
        Peaking = "Bell",
        /// Low shelf.
        LowShelf = "Low shelf",
        /// High shelf.
        HighShelf = "High shelf",
        /// 12 dB/octave low-pass.
        LowPass = "Low-pass",
        /// 12 dB/octave high-pass.
        HighPass = "High-pass",
        /// Band-pass.
        BandPass = "Band-pass",
        /// Notch.
        Notch = "Notch",
        /// Phase shift only.
        AllPass = "All-pass",
    }
}

/// One band of a [`ParametricEq`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqBand {
    /// Whether the band is active. Default on.
    pub enabled: bool,
    /// Band type. Default bell.
    pub shape: BandShape,
    /// Center or corner frequency, 10 to 22000 Hz, default 1000 Hz.
    pub freq_hz: f32,
    /// Gain of bells and shelves, -30 to 30 dB, default 0 dB.
    pub gain_db: f32,
    /// Bandwidth, 0.1 to 30, default 1.
    pub q: f32,
}

impl Default for EqBand {
    fn default() -> Self {
        Self::bell(1000.0, 0.0, 1.0)
    }
}

impl EqBand {
    /// A band of any type.
    pub const fn new(shape: BandShape, freq_hz: f32, gain_db: f32, q: f32) -> Self {
        Self {
            enabled: true,
            shape,
            freq_hz,
            gain_db,
            q,
        }
    }

    /// A bell.
    pub const fn bell(freq_hz: f32, gain_db: f32, q: f32) -> Self {
        Self::new(BandShape::Peaking, freq_hz, gain_db, q)
    }

    /// A high-pass with a flat passband.
    pub const fn high_pass(freq_hz: f32) -> Self {
        Self::new(BandShape::HighPass, freq_hz, 0.0, 0.707)
    }

    /// A low shelf.
    pub const fn low_shelf(freq_hz: f32, gain_db: f32) -> Self {
        Self::new(BandShape::LowShelf, freq_hz, gain_db, 0.707)
    }

    /// A high shelf.
    pub const fn high_shelf(freq_hz: f32, gain_db: f32) -> Self {
        Self::new(BandShape::HighShelf, freq_hz, gain_db, 0.707)
    }

    fn clamped(self) -> Self {
        Self {
            freq_hz: clamp_number(self.freq_hz, 1000.0, 10.0, 22_000.0),
            gain_db: clamp_number(self.gain_db, 0.0, -30.0, 30.0),
            q: clamp_number(self.q, 1.0, 0.1, 30.0),
            ..self
        }
    }

    fn design(&self, sample_rate: f32) -> Coeffs {
        let shape = match self.shape {
            BandShape::Peaking => Shape::Peaking,
            BandShape::LowShelf => Shape::LowShelf,
            BandShape::HighShelf => Shape::HighShelf,
            BandShape::LowPass => Shape::LowPass,
            BandShape::HighPass => Shape::HighPass,
            BandShape::BandPass => Shape::BandPass,
            BandShape::Notch => Shape::Notch,
            BandShape::AllPass => Shape::AllPass,
        };
        let has_gain = matches!(
            self.shape,
            BandShape::Peaking | BandShape::LowShelf | BandShape::HighShelf
        );
        if !self.enabled || (has_gain && self.gain_db == 0.0) {
            return Coeffs::IDENTITY;
        }
        Coeffs::design(
            shape,
            f64::from(sample_rate),
            f64::from(self.freq_hz),
            f64::from(self.q),
            f64::from(self.gain_db),
        )
    }
}

params! {
    /// Settings of [`ParametricEq`].
    ParametricEqParams {
        /// Volume after the equalizer.
        output_db: num(0.0, -30.0, 30.0, "dB", Linear) "Output";
        @extra {
            /// Up to [`MAX_BANDS`] bands; more are ignored, and band values out of range are
            /// clamped when they are used. Default empty.
            bands: Vec<EqBand> = Vec::new();
        }
    }
}

/// Center frequencies of the ten-band graphic equalizer.
pub const GRAPHIC_FREQUENCIES: [f32; 10] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16_000.0,
];

choice_enum! {
    /// Ready-made ten-band curves.
    GraphicPreset {
        /// No change.
        Flat = "Flat",
        /// More low end.
        BassBoost = "Bass Boost",
        /// Less low end.
        BassCut = "Bass Cut",
        /// More high end.
        TrebleBoost = "Treble Boost",
        /// Less high end.
        TrebleCut = "Treble Cut",
        /// Brings speech forward.
        Vocal = "Vocal",
        /// Raised lows and highs.
        Rock = "Rock",
        /// Forward mids.
        Pop = "Pop",
        /// Gentle warmth and air.
        Jazz = "Jazz",
        /// Smooth and open.
        Classical = "Classical",
        /// Strong bass and top.
        Electronic = "Electronic",
        /// Heavy lows with clear voices.
        HipHop = "Hip-Hop",
        /// Balanced for quiet listening.
        Loudness = "Loudness",
        /// Footsteps and position cues.
        Gaming = "Gaming",
        /// Fuller sound on small speakers.
        SmallSpeakers = "Small Speakers",
    }
}

impl GraphicPreset {
    /// Gain in dB at each of [`GRAPHIC_FREQUENCIES`].
    pub fn gains(self) -> [f32; 10] {
        match self {
            Self::Flat => [0.0; 10],
            Self::BassBoost => [6.0, 5.5, 4.5, 2.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
            Self::BassCut => [-8.0, -6.0, -4.0, -2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            Self::TrebleBoost => [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 2.0, 4.0, 5.5, 6.0],
            Self::TrebleCut => [0.0, 0.0, 0.0, 0.0, 0.0, -0.5, -2.0, -4.0, -6.0, -8.0],
            Self::Vocal => [-4.0, -3.0, -1.0, 1.0, 2.5, 3.5, 3.5, 2.5, 0.5, -1.0],
            Self::Rock => [5.0, 4.0, 2.5, 0.0, -1.0, -0.5, 1.0, 2.5, 4.0, 4.5],
            Self::Pop => [-1.5, -0.5, 1.0, 2.5, 3.5, 3.0, 1.5, 0.0, -0.5, -1.0],
            Self::Jazz => [3.0, 2.5, 1.0, 1.5, -1.0, -1.0, 0.0, 1.0, 2.5, 3.0],
            Self::Classical => [3.5, 3.0, 2.0, 1.0, -0.5, -0.5, 0.0, 1.5, 2.5, 3.0],
            Self::Electronic => [5.5, 5.0, 2.0, 0.0, -1.5, 1.0, 0.5, 1.5, 4.0, 5.0],
            Self::HipHop => [6.0, 5.0, 2.0, 2.5, -1.0, -1.0, 1.0, -0.5, 1.5, 2.5],
            Self::Loudness => [6.0, 4.5, 1.5, 0.0, -1.0, 0.0, -0.5, 1.0, 4.0, 5.0],
            Self::Gaming => [-3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 4.0, 5.0, 3.0, 1.0],
            Self::SmallSpeakers => [-6.0, 2.0, 5.0, 4.0, 1.5, 0.0, 0.0, 1.0, 2.0, 2.0],
        }
    }

    /// The equalizer settings of this curve.
    pub fn params(self) -> ParametricEqParams {
        ParametricEqParams::graphic(&self.gains())
    }
}

impl ParametricEqParams {
    /// A ten-band graphic equalizer: one octave-wide bell at each of [`GRAPHIC_FREQUENCIES`].
    pub fn graphic(gains_db: &[f32; 10]) -> Self {
        Self {
            bands: GRAPHIC_FREQUENCIES
                .iter()
                .zip(gains_db)
                .map(|(f, g)| EqBand::bell(*f, *g, 1.41))
                .collect(),
            ..Self::default()
        }
    }

    /// Response of all bands at `freq` in dB, for drawing the curve.
    pub fn response_db(&self, sample_rate: u32, freq: f32) -> f32 {
        let total: f64 = self
            .bands
            .iter()
            .take(MAX_BANDS)
            .map(|b| {
                b.clamped()
                    .design(sample_rate as f32)
                    .magnitude(f64::from(sample_rate), f64::from(freq))
            })
            .product();
        20.0 * (total.max(1e-10).log10() as f32) + self.output_db
    }
}

/// Up to 32 RBJ biquads in series. Changing, adding or removing a band glides over 20 ms.
#[derive(Debug)]
pub struct ParametricEq {
    bands: [EqBand; MAX_BANDS],
    count: usize,
    sections: Vec<Biquad>,
    output: Smoothed,
    sample_rate: f32,
    channels: usize,
}

impl ParametricEq {
    /// Creates the effect.
    pub fn new(params: ParametricEqParams) -> Self {
        let mut eq = Self {
            bands: [EqBand::default(); MAX_BANDS],
            count: 0,
            sections: (0..MAX_BANDS).map(|_| Biquad::new()).collect(),
            output: Smoothed::new(db_to_gain(params.output_db)),
            sample_rate: 0.0,
            channels: 0,
        };
        eq.copy_bands(&params);
        eq
    }

    fn copy_bands(&mut self, params: &ParametricEqParams) {
        self.count = params.bands.len().min(MAX_BANDS);
        for (slot, band) in self.bands.iter_mut().zip(&params.bands) {
            *slot = band.clamped();
        }
    }

    fn retune(&mut self) {
        for (i, section) in self.sections.iter_mut().enumerate() {
            section.set(if i < self.count {
                self.bands[i].design(self.sample_rate)
            } else {
                Coeffs::IDENTITY
            });
        }
    }
}

impl Effect for ParametricEq {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.output.prepare(self.sample_rate, SMOOTH_MS);
        for s in &mut self.sections {
            s.prepare(self.sample_rate, channels);
        }
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        for s in &mut self.sections {
            s.process(interleaved);
        }
        if self.output.is_moving() || self.output.value() != 1.0 {
            for frame in interleaved.chunks_exact_mut(self.channels) {
                let g = self.output.next();
                frame.iter_mut().for_each(|x| *x *= g);
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.sections.iter_mut().for_each(Biquad::reset);
        self.output.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, ParametricEq);
        self.output.set(db_to_gain(p.output_db));
        self.copy_bands(p);
        self.retune();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::gain_at;

    #[test]
    fn thirty_two_bands_match_their_combined_curve() {
        let p = ParametricEqParams {
            output_db: -2.0,
            bands: (0..40)
                .map(|i| {
                    EqBand::bell(
                        40.0 * 1.2f32.powi(i),
                        if i % 2 == 0 { 4.0 } else { -3.0 },
                        2.0,
                    )
                })
                .collect(),
        };
        let mut eq = ParametricEq::new(p.clone());
        eq.prepare(48_000, 2, 480);
        for f in [60.0, 400.0, 2500.0, 9000.0] {
            let (got, expected) = (gain_at(&mut eq, f), p.response_db(48_000, f));
            assert!((got - expected).abs() < 0.05, "{f}: {got} vs {expected}");
        }
    }

    #[test]
    fn graphic_presets_come_close_to_their_sliders() {
        for preset in GraphicPreset::ALL {
            let p = preset.params();
            for (f, g) in GRAPHIC_FREQUENCIES.iter().zip(preset.gains()) {
                let got = p.response_db(48_000, *f);
                assert!((got - g).abs() < 4.0, "{preset:?} at {f}: {got} vs {g}");
            }
        }
    }

    #[test]
    fn removed_bands_stop_working() {
        let mut eq = ParametricEq::new(GraphicPreset::BassBoost.params());
        eq.prepare(48_000, 2, 480);
        assert!(gain_at(&mut eq, 60.0) > 4.0);
        eq.update(&ParametricEqParams::default().into());
        assert!(gain_at(&mut eq, 60.0).abs() < 0.01);
    }
}
