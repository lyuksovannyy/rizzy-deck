//! The points of a spectrogram that are louder than everything around them.

use super::SAMPLE_RATE;
use super::spectrogram::{Spectrogram, WINDOW};
use std::ops::Range;

/// The least power of a peak.
const FLOOR: f64 = 1.0 / (512.0 * 512.0);
/// The bins a peak may be in: 250 to 5500 Hz.
const BINS: Range<usize> = 32..704;
/// A peak is louder than everything this many frames and bins around it: long and narrow, and short
/// and wide.
const AROUND: [(usize, usize); 2] = [(45, 1), (3, 10)];
/// There are as many frames before the first peak and behind the last one.
const MARGIN: usize = 45;
/// The lower ends of the four bands in Hz, and the upper end of the last one.
const BAND_ENDS: [f64; 5] = [250.0, 520.0, 1450.0, 3500.0, 5500.0];

/// A peak, in the numbers that are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peak {
    pub frame: u32,
    /// How loud it is, on a logarithmic scale: 2048 is a factor of two in amplitude.
    pub level: u16,
    /// Its frequency in 64ths of a bin.
    pub bin: u16,
}

/// Finds the peaks of each band, in the order of time.
pub fn find(sound: &Spectrogram) -> [Vec<Peak>; 4] {
    let mut bands: [Vec<(f32, Peak)>; 4] = Default::default();
    for frame in MARGIN..sound.frames().saturating_sub(MARGIN) {
        for bin in BINS {
            if is_peak(sound, frame, bin)
                && let Some((band, peak)) = measure(sound, frame, bin)
            {
                bands[band].push((sound.power(frame, bin), peak));
            }
        }
    }
    let most = 12 + sound.frames() / 12;
    bands.map(|mut band| {
        band.sort_by(|(a, _), (b, _)| b.total_cmp(a));
        band.truncate(most);
        band.sort_by_key(|(_, peak)| (peak.frame, peak.bin));
        band.into_iter().map(|(_, peak)| peak).collect()
    })
}

fn is_peak(sound: &Spectrogram, frame: usize, bin: usize) -> bool {
    let power = sound.power(frame, bin);
    f64::from(power) >= FLOOR
        && AROUND.iter().all(|(frames, bins)| {
            (frame - frames..=frame + frames).all(|f| {
                (bin - bins..=bin + bins)
                    .all(|b| (f, b) == (frame, bin) || power > sound.power(f, b))
            })
        })
}

/// The band of a peak and its numbers. `None` if its exact frequency is outside of all bands.
fn measure(sound: &Spectrogram, frame: usize, bin: usize) -> Option<(usize, Peak)> {
    let [left, center, right] = [bin - 1, bin, bin + 1].map(|b| level(sound.power(frame, b)));
    // The top of the parabola through the three. The one in the middle is above the others.
    let shift = (left - right) / (2.0 * (left - 2.0 * center + right));
    let exact = bin as f64 + shift.clamp(-0.5, 0.5);
    let hz = exact * f64::from(SAMPLE_RATE) / WINDOW as f64;
    let band = BAND_ENDS.windows(2).position(|b| b[0] <= hz && hz < b[1])?;
    let peak = Peak {
        frame: u32::try_from(frame).ok()?,
        level: center.round().clamp(1.0, 65_535.0) as u16,
        bin: (64.0 * exact).round() as u16,
    };
    Some((band, peak))
}

fn level(power: f32) -> f64 {
    // A silent neighbor has no logarithm.
    let power = f64::from(power).max(1e-12);
    18_432.0 * (1.0 - power.ln() / FLOOR.ln())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fingerprint::spectrogram::{HOP, PADDING};
    use crate::fingerprint::tests::{melody, peaks_of};
    use std::f64::consts::TAU;

    /// Tones of the amplitude 1 that swell and fade so slowly that a frame hardly notices, each loudest in
    /// the middle of its frame.
    pub fn tones(tones: &[(usize, f64)]) -> Vec<f32> {
        let last = tones.iter().map(|(frame, _)| *frame).max().unwrap();
        let mut sound = vec![0.0; (last + 200) * HOP];
        for (frame, hz) in tones {
            let middle = (frame * HOP + WINDOW / 2 - PADDING) as f64;
            for (n, x) in sound.iter_mut().enumerate() {
                let swell = (-0.5 * ((n as f64 - middle) / 12_000.0).powi(2)).exp();
                let phase = TAU * hz * n as f64 / f64::from(SAMPLE_RATE);
                *x += (swell * phase.sin()) as f32;
            }
        }
        sound
    }

    fn scaled(sound: &[f32], factor: f32) -> Vec<f32> {
        sound.iter().map(|x| x * factor).collect()
    }

    #[test]
    fn a_tone_is_one_peak_where_it_should_be() {
        let bands = peaks_of(&tones(&[(300, 1000.0)]));
        assert_eq!(bands.each_ref().map(Vec::len), [0, 1, 0, 0]);
        let peak = bands[1][0];
        assert_eq!((peak.frame, peak.bin), (300, 128 * 64));
        assert!(peak.level.abs_diff(37_888) <= 2, "{}", peak.level);
    }

    #[test]
    fn a_tone_between_two_bins_is_placed_between_them() {
        let bands = peaks_of(&tones(&[(300, 1000.0 + 0.3 * 7.8125)]));
        let bin = f64::from(bands[1][0].bin) / 64.0;
        // The parabola is not quite the shape of the window.
        assert!((bin - 128.3).abs() < 0.03, "{bin}");
    }

    #[test]
    fn half_the_amplitude_is_2048_less() {
        let loud = peaks_of(&tones(&[(300, 1000.0)]))[1][0];
        let quiet = peaks_of(&scaled(&tones(&[(300, 1000.0)]), 0.5))[1][0];
        assert_eq!((quiet.frame, quiet.bin), (loud.frame, loud.bin));
        assert_eq!(loud.level - quiet.level, 2048);
    }

    #[test]
    fn quieter_music_has_only_peaks_that_the_loud_has() {
        let loud = melody(SAMPLE_RATE, 6.0);
        let quiet = peaks_of(&scaled(&loud, 1.0 / 64.0));
        let loud = peaks_of(&loud);
        for (loud, quiet) in loud.iter().zip(&quiet) {
            assert!(!quiet.is_empty() && quiet.len() <= loud.len());
            for peak in quiet {
                let level = peak.level + 6 * 2048;
                assert!(loud.contains(&Peak { level, ..*peak }));
            }
        }
    }

    #[test]
    fn every_tone_is_in_its_band_and_the_rest_is_dropped() {
        let bands = peaks_of(&tones(&[
            (100, 200.0),
            (150, 300.0),
            (200, 1000.0),
            (250, 2000.0),
            (300, 4000.0),
            (350, 6000.0),
        ]));
        let places = bands.map(|band| {
            band.iter()
                .map(|p| (p.frame, p.bin / 64))
                .collect::<Vec<_>>()
        });
        assert_eq!(
            places,
            [
                vec![(150, 38)],
                vec![(200, 128)],
                vec![(250, 256)],
                vec![(300, 512)]
            ]
        );
    }

    /// Silence with single points in it.
    fn points(frames: usize, points: &[(usize, usize, f32)]) -> Spectrogram {
        let mut power = vec![vec![0.0; WINDOW / 2 + 1]; frames];
        for (frame, bin, value) in points {
            power[*frame][*bin] = *value;
        }
        Spectrogram::from_frames(&power)
    }

    /// The frames and whole bins of the peaks of all bands.
    fn found(sound: &Spectrogram) -> Vec<(u32, u16)> {
        let bands = find(sound);
        let peaks = bands.iter().flatten();
        peaks.map(|p| (p.frame, p.bin / 64)).collect()
    }

    #[test]
    fn a_band_begins_with_its_lower_end() {
        // The bins 32, 448 and 704 are 250, 3500 and 5500 Hz.
        for (bin, band) in [
            (31, None),
            (32, Some(0)),
            (66, Some(0)),
            (67, Some(1)),
            (185, Some(1)),
            (186, Some(2)),
            (447, Some(2)),
            (448, Some(3)),
            (703, Some(3)),
            (704, None),
        ] {
            let bands = find(&points(100, &[(50, bin, 1.0)]));
            assert_eq!(bands.iter().position(|b| !b.is_empty()), band, "{bin}");
        }
    }

    #[test]
    fn a_louder_or_equal_neighbor_hides_a_peak() {
        let (frame, bin) = (100, 300);
        for (f, b, is_hidden) in [
            (55, 300, true),
            (145, 301, true),
            (54, 300, false),
            (146, 300, false),
            (104, 302, false),
            (103, 302, true),
            (97, 290, true),
            (103, 310, true),
            (96, 290, false),
            (100, 311, false),
        ] {
            for power in [1.0, 2.0] {
                let sound = points(200, &[(frame, bin, 1.0), (f, b, power)]);
                let is_there = found(&sound).contains(&(100, 300));
                assert_eq!(is_there, !is_hidden, "{f} {b} {power}");
            }
        }
    }

    #[test]
    fn peaks_have_a_least_power_and_a_margin() {
        let floor = FLOOR as f32;
        let sound = points(
            200,
            &[
                (44, 100, 1.0),
                (45, 200, 1.0),
                (154, 300, 1.0),
                (155, 400, 1.0),
                (100, 500, floor),
                (100, 600, floor * 0.999),
            ],
        );
        assert_eq!(found(&sound), [(45, 200), (154, 300), (100, 500)]);
        // The least power has the level 0, which is not allowed.
        assert_eq!(find(&sound)[3][0].level, 1);
        for frames in [1, 89, 90] {
            assert!(found(&points(frames, &[(0, 100, 1.0)])).is_empty());
        }
    }

    #[test]
    fn the_strongest_peaks_of_a_band_stay() {
        // 100 frames leave 12 + 8 in each band.
        let many: Vec<_> = (0..23)
            .map(|i| (50, 187 + 11 * i, 1.0 + ((i * 7) % 23) as f32))
            .collect();
        let kept = found(&points(100, &many));
        let mut expected: Vec<_> = many.iter().filter(|p| p.2 > 3.0).collect();
        expected.sort_by_key(|p| p.1);
        let expected: Vec<_> = expected.iter().map(|p| (50, p.1 as u16)).collect();
        assert_eq!(kept, expected);
        assert_eq!(kept.len(), 20);
    }

    #[test]
    fn noise_stays_within_the_limit() {
        let mut state = 1u32;
        let noise: Vec<f32> = (0..192_000)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1 << 23) as f32 - 1.0
            })
            .collect();
        for band in peaks_of(&noise) {
            assert!((1..=138).contains(&band.len()), "{}", band.len());
            assert!(band.is_sorted_by_key(|p| p.frame));
            assert!(band.iter().all(|p| (45..1515 - 45).contains(&p.frame)));
        }
    }

    #[test]
    fn far_too_loud_is_still_a_number() {
        let bands = peaks_of(&scaled(&tones(&[(300, 1000.0)]), 1e9));
        assert!(bands[1].iter().any(|p| p.level == 65_535));
    }
}
