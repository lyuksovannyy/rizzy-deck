//! The signature of a sound, in the form that Shazam takes.
//!
//! The sound becomes a picture: time to the right, frequency upwards, loudness as brightness
//! (`spectrogram`). Only the bright dots that stand alone are kept (`peaks`), as they survive noise, a
//! bad speaker and compression. Their pattern identifies the song, and cannot be turned back into the
//! sound. `encode` writes it down.
//!
//! What this was written from is in `data/NOTICE.txt`. It follows a description of the method, and was
//! never compared with a signature of Shazam's own.

mod encode;
mod peaks;
mod spectrogram;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::fmt;

/// The rate that signatures are made at.
pub(crate) const SAMPLE_RATE: u32 = 16_000;

/// The signature of a sound: all that leaves the computer of it.
///
/// `Debug` says nothing about it, as it tells which song was heard.
#[derive(Clone, PartialEq, Eq)]
pub struct Signature {
    bytes: Vec<u8>,
    milliseconds: u32,
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signature").finish_non_exhaustive()
    }
}

impl Signature {
    /// Makes the signature of one channel at [`SAMPLE_RATE`]. `None` if it has no peaks.
    pub(crate) fn of(sound: &[f32]) -> Option<Self> {
        let bands = peaks::find(&spectrogram::Spectrogram::of(sound));
        if bands.iter().all(Vec::is_empty) {
            return None;
        }
        let samples = u32::try_from(sound.len()).ok()?;
        Some(Self {
            bytes: encode::encode(&bands, samples),
            milliseconds: samples / (SAMPLE_RATE / 1000),
        })
    }

    /// The signature as an address with the data in it, which is how it is sent.
    pub fn uri(&self) -> String {
        let data = STANDARD.encode(&self.bytes);
        format!("data:audio/vnd.shazam.sig;base64,{data}")
    }

    /// The length of the sound in milliseconds, which is sent with it.
    pub fn milliseconds(&self) -> u32 {
        self.milliseconds
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub use peaks::Peak;
    use std::f64::consts::TAU;

    /// The peaks of a sound at [`SAMPLE_RATE`].
    pub fn peaks_of(sound: &[f32]) -> [Vec<Peak>; 4] {
        peaks::find(&spectrogram::Spectrogram::of(sound))
    }

    /// Notes of random pitch, length and loudness that swell and fade, always the same ones.
    pub fn melody(rate: u32, seconds: f64) -> Vec<f32> {
        let mut state = 7u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state >> 8) / f64::from(1 << 24)
        };
        let notes: Vec<_> = (0..(seconds * 20.0) as usize)
            .map(|_| {
                let at = random() * seconds;
                let pitch = 280.0 * (5000.0f64 / 280.0).powf(random());
                let width = 0.03 + 0.05 * random();
                (at, pitch, width, 0.02 + 0.1 * random())
            })
            .collect();
        (0..(seconds * f64::from(rate)) as usize)
            .map(|n| {
                let t = n as f64 / f64::from(rate);
                let sum: f64 = notes
                    .iter()
                    .map(|(at, pitch, width, loudness)| {
                        let swell = (-0.5 * ((t - at) / width).powi(2)).exp();
                        loudness * swell * (TAU * pitch * t).sin()
                    })
                    .sum();
                sum as f32
            })
            .collect()
    }

    #[test]
    fn a_sound_becomes_an_address() {
        let sound = melody(SAMPLE_RATE, 12.0);
        let signature = Signature::of(&sound).unwrap();
        assert_eq!(signature.milliseconds(), 12_000);
        let uri = signature.uri();
        let data = uri
            .strip_prefix("data:audio/vnd.shazam.sig;base64,")
            .unwrap();
        let bytes = STANDARD.decode(data).unwrap();
        assert!(bytes.len() <= 2856, "{}", bytes.len());
        let read = encode::tests::decode(&bytes);
        assert_eq!(read.samples, 192_000 + 3840);
        assert_eq!(read.bands, peaks_of(&sound));
        assert_eq!(format!("{signature:?}"), "Signature { .. }");
    }

    #[test]
    fn the_signature_of_the_same_sound_does_not_change() {
        // Made by this code, to notice an accidental change. It proves nothing about Shazam.
        let tones = [(150, 300.0), (200, 1000.0), (250, 2000.0), (300, 4000.0)];
        let sound = peaks::tests::tones(&tones);
        let expected = concat!(
            "data:audio/vnd.shazam.sig;base64,",
            "gCX+yni+BUJMAAAAAJwRlAAAAAAAAAAAAAAAAAAAABgAAAAAAAAAAAAJAQAAAHwAAAAAQEwAAABAAANg",
            "BQAAAJbLkpoJAAAAQQADYAUAAADI/5MAIAAAAEIAA2AFAAAA+v+TAEAAAABDAANgCgAAAP8sAQAAAP+T",
            "AIAAAA==",
        );
        assert_eq!(Signature::of(&sound).unwrap().uri(), expected);
    }

    #[test]
    fn nothing_that_stands_out_has_no_signature() {
        assert_eq!(Signature::of(&[]), None);
        assert_eq!(Signature::of(&[0.0; 80_000]), None);
    }
}
