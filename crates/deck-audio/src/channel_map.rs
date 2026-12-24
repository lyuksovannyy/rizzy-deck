//! Turning one channel layout into another.

/// The most channels a device frame may have.
pub(crate) const MAX_DEVICE_CHANNELS: usize = 64;

/// A gain matrix from the channels of one layout to those of another.
///
/// Layouts are in the order PulseAudio, WASAPI and Core Audio share: front left and right, center,
/// LFE, rear, side. Mono goes to both front sides, surround is folded down to stereo with the center
/// and rear at -3 dB and scaled so that it cannot clip, and channels without a counterpart stay
/// silent. Layouts of more than eight channels are those of audio interfaces, of which the first
/// channels are taken.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelMap {
    from: usize,
    to: usize,
    /// `to` rows of `from` gains.
    gains: Vec<f32>,
}

impl ChannelMap {
    /// The map from `from` to `to` channels; zero counts as one.
    pub fn new(from: u16, to: u16) -> Self {
        let (from, to) = (usize::from(from).max(1), usize::from(to).max(1));
        let mut gains = vec![0.0; from * to];
        match (from, to) {
            (1, _) => (0..to.min(2)).for_each(|out| gains[out] = 1.0),
            (_, 1) => {
                let stereo = Self::new(from as u16, 2);
                for (input, gain) in gains.iter_mut().enumerate() {
                    *gain = (stereo.gains[input] + stereo.gains[from + input]) / 2.0;
                }
            }
            (3..=8, 2) => {
                let half = std::f32::consts::FRAC_1_SQRT_2;
                // Left and right gain of every channel from the third on.
                let rest: &[(f32, f32)] = match from {
                    3 => &[(half, half)],
                    4 => &[(half, 0.0), (0.0, half)],
                    5 => &[(half, half), (half, 0.0), (0.0, half)],
                    6 => &[(half, half), (0.0, 0.0), (half, 0.0), (0.0, half)],
                    7 => &[
                        (half, half),
                        (0.0, 0.0),
                        (half, 0.0),
                        (0.0, half),
                        (0.5, 0.5),
                    ],
                    _ => &[
                        (half, half),
                        (0.0, 0.0),
                        (half, 0.0),
                        (0.0, half),
                        (half, 0.0),
                        (0.0, half),
                    ],
                };
                gains[0] = 1.0;
                gains[from + 1] = 1.0;
                for (i, (left, right)) in rest.iter().enumerate() {
                    gains[2 + i] = *left;
                    gains[from + 2 + i] = *right;
                }
                for row in gains.chunks_exact_mut(from) {
                    let sum: f32 = row.iter().sum();
                    row.iter_mut().for_each(|gain| *gain /= sum);
                }
            }
            _ => (0..from.min(to)).for_each(|i| gains[i * from + i] = 1.0),
        }
        Self { from, to, gains }
    }

    /// Whether every channel goes to itself unchanged.
    pub fn is_identity(&self) -> bool {
        self.from == self.to
    }

    /// Maps one frame. The slices have the lengths given to [`Self::new`].
    pub fn apply(&self, input: &[f32], output: &mut [f32]) {
        for (row, out) in self.gains.chunks_exact(self.from).zip(output) {
            *out = row.iter().zip(input).map(|(gain, s)| gain * s).sum();
        }
    }

    /// The channel count on the output side.
    pub fn output_channels(&self) -> usize {
        self.to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(input: &[f32], to: u16) -> Vec<f32> {
        let map = ChannelMap::new(input.len() as u16, to);
        let mut out = vec![9.0; usize::from(to)];
        map.apply(input, &mut out);
        out
    }

    #[test]
    fn simple_layouts() {
        assert_eq!(map(&[0.5], 2), [0.5, 0.5]);
        assert_eq!(map(&[0.5, 0.1], 1), [0.3]);
        assert_eq!(map(&[0.5, 0.1], 2), [0.5, 0.1]);
        assert_eq!(map(&[0.5], 1), [0.5]);
        assert_eq!(map(&[0.5, 0.1], 6), [0.5, 0.1, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(map(&[0.5], 4), [0.5, 0.5, 0.0, 0.0]);
        assert!(ChannelMap::new(2, 2).is_identity());
    }

    #[test]
    fn surround_folds_down_without_clipping_and_keeps_sides_apart() {
        for channels in 3..=8 {
            let out = map(&vec![1.0; channels], 2);
            assert!(
                out.iter().all(|s| (s - 1.0).abs() < 1e-6),
                "{channels}: {out:?}"
            );
        }
        let rear_left = map(&[0.0, 0.0, 0.0, 0.0, 1.0, 0.0], 2);
        assert!(rear_left[0] > 0.2 && rear_left[1] == 0.0);
        let lfe = map(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], 2);
        assert_eq!(lfe, [0.0, 0.0]);
    }

    #[test]
    fn interfaces_with_many_inputs_use_the_first_two() {
        let mut input = vec![1.0; 18];
        input[0] = 0.25;
        input[1] = 0.5;
        assert_eq!(map(&input, 2), [0.25, 0.5]);
        assert_eq!(map(&input, 1), [0.375]);
    }
}
