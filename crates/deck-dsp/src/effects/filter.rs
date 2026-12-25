//! A single filter of selectable type and slope.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::biquad::{Biquad, Coeffs, Shape, butterworth_q};

choice_enum! {
    /// Type of a [`Filter`].
    FilterKind {
        /// Removes what is above the frequency.
        LowPass = "Low-pass",
        /// Removes what is below the frequency.
        HighPass = "High-pass",
        /// Keeps the range around the frequency.
        BandPass = "Band-pass",
        /// Removes the range around the frequency.
        Notch = "Notch",
        /// Raises or lowers everything below the frequency.
        LowShelf = "Low shelf",
        /// Raises or lowers everything above the frequency.
        HighShelf = "High shelf",
        /// Raises or lowers the range around the frequency.
        Peaking = "Peaking",
    }
}

choice_enum! {
    /// Steepness of a [`Filter`].
    ///
    /// Low-pass and high-pass filters are Butterworth cascades of this slope. The other types use
    /// one biquad per 12 dB/octave (6 and 12 are the same for them); shelves and bells divide
    /// their gain between the biquads.
    FilterSlope {
        /// 6 dB per octave.
        Db6 = "6 dB/oct",
        /// 12 dB per octave.
        Db12 = "12 dB/oct",
        /// 24 dB per octave.
        Db24 = "24 dB/oct",
        /// 36 dB per octave.
        Db36 = "36 dB/oct",
        /// 48 dB per octave.
        Db48 = "48 dB/oct",
    }
}

params! {
    /// Settings of [`Filter`].
    FilterParams {
        /// Filter type.
        kind: choice(FilterKind, LowPass) "Type";
        /// Corner or center frequency.
        freq_hz: num(1000.0, 10.0, 22000.0, "Hz", Log) "Frequency";
        /// Resonance or bandwidth. 0.707 is maximally flat for low-pass and high-pass.
        q: num(0.707, 0.1, 20.0, "", Log) "Q";
        /// Gain of shelves and bells.
        gain_db: num(0.0, -30.0, 30.0, "dB", Linear) "Gain";
        /// Steepness.
        slope: choice(FilterSlope, Db12) "Slope";
    }
}

/// Most biquads one slope needs.
const SECTIONS: usize = 4;

/// The biquads that make up the filter; unused ones pass the signal.
pub(crate) fn design(p: &FilterParams, sample_rate: f32) -> [Coeffs; SECTIONS] {
    let count = match p.slope {
        FilterSlope::Db6 | FilterSlope::Db12 => 1,
        FilterSlope::Db24 => 2,
        FilterSlope::Db36 => 3,
        FilterSlope::Db48 => 4,
    };
    let first_order = p.slope == FilterSlope::Db6;
    let shape = match p.kind {
        FilterKind::LowPass if first_order => Shape::LowPass1,
        FilterKind::HighPass if first_order => Shape::HighPass1,
        FilterKind::LowPass => Shape::LowPass,
        FilterKind::HighPass => Shape::HighPass,
        FilterKind::BandPass => Shape::BandPass,
        FilterKind::Notch => Shape::Notch,
        FilterKind::LowShelf => Shape::LowShelf,
        FilterKind::HighShelf => Shape::HighShelf,
        FilterKind::Peaking => Shape::Peaking,
    };
    let q = f64::from(p.q);
    std::array::from_fn(|i| {
        if i >= count {
            return Coeffs::IDENTITY;
        }
        let q = match shape {
            // The section with the highest Q carries the resonance.
            Shape::LowPass | Shape::HighPass if i + 1 == count => {
                butterworth_q(count, i) * q / std::f64::consts::FRAC_1_SQRT_2
            }
            Shape::LowPass | Shape::HighPass => butterworth_q(count, i),
            _ => q,
        };
        Coeffs::design(
            shape,
            f64::from(sample_rate),
            f64::from(p.freq_hz),
            q,
            f64::from(p.gain_db) / count as f64,
        )
    })
}

impl FilterParams {
    /// Response at `freq` in dB, for drawing the curve.
    pub fn response_db(&self, sample_rate: u32, freq: f32) -> f32 {
        let total: f64 = design(self, sample_rate as f32)
            .iter()
            .map(|c| c.magnitude(f64::from(sample_rate), f64::from(freq)))
            .product();
        20.0 * (total.max(1e-10).log10() as f32)
    }
}

/// Low-pass, high-pass, band-pass, notch, shelf or bell with 6 to 48 dB per octave.
#[derive(Debug)]
pub struct Filter {
    params: FilterParams,
    sample_rate: f32,
    sections: [Biquad; SECTIONS],
}

impl Filter {
    /// Creates the effect.
    pub fn new(params: FilterParams) -> Self {
        Self {
            params,
            sample_rate: 0.0,
            sections: std::array::from_fn(|_| Biquad::new()),
        }
    }

    fn retune(&mut self) {
        for (s, c) in self
            .sections
            .iter_mut()
            .zip(design(&self.params, self.sample_rate))
        {
            s.set(c);
        }
    }
}

impl Effect for Filter {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        for s in &mut self.sections {
            s.prepare(self.sample_rate, channels);
        }
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        for s in &mut self.sections {
            s.process(interleaved);
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.sections.iter_mut().for_each(Biquad::reset);
    }

    fn update(&mut self, config: &EffectConfig) {
        self.params = params_or_return!(config, Filter).clone();
        self.retune();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{gain_at, sine};

    #[test]
    fn measured_response_matches_the_design() {
        for kind in FilterKind::ALL {
            for slope in FilterSlope::ALL {
                let p = FilterParams {
                    kind: *kind,
                    slope: *slope,
                    freq_hz: 2000.0,
                    q: 1.2,
                    gain_db: 9.0,
                };
                let mut fx = Filter::new(p.clone());
                fx.prepare(48_000, 2, 480);
                for f in [500.0, 1500.0, 3000.0, 9000.0] {
                    let expected = p.response_db(48_000, f);
                    if expected < -70.0 {
                        continue;
                    }
                    let got = gain_at(&mut fx, f);
                    assert!(
                        (got - expected).abs() < 0.05,
                        "{kind:?} {slope:?} {f}: {got} {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn slopes_fall_by_their_number() {
        for (slope, expected) in FilterSlope::ALL.iter().zip([6.0, 12.0, 24.0, 36.0, 48.0]) {
            let p = FilterParams {
                slope: *slope,
                freq_hz: 200.0,
                ..Default::default()
            };
            let fall = p.response_db(48_000, 800.0) - p.response_db(48_000, 1600.0);
            assert!((fall - expected).abs() < 0.6, "{slope:?} {fall}");
            assert!((p.response_db(48_000, 200.0) + 3.01).abs() < 0.02);
        }
    }

    #[test]
    fn retuning_does_not_click() {
        let mut fx = Filter::new(FilterParams::default());
        fx.prepare(48_000, 1, 480);
        let mut s = sine(300.0, 48_000, 9600);
        let (a, b) = s.split_at_mut(4800);
        fx.process(a);
        fx.update(
            &FilterParams {
                freq_hz: 5000.0,
                ..Default::default()
            }
            .into(),
        );
        fx.process(b);
        assert!(s.windows(2).all(|w| (w[1] - w[0]).abs() < 0.06));
    }
}
