//! The bytes of a signature. All numbers are little-endian.

use super::peaks::Peak;
use super::spectrogram::PADDING;

/// What every signature begins with.
const MAGIC: u32 = 0xCAFE_2580;
/// Two version numbers.
const VERSION: u32 = 0x9411_9C00;
/// The code of 16 000 Hz, where the format has it.
const RATE: u32 = 3 << 27;
/// The marks of the two fixed blocks, and of the first band.
const SOUND: u32 = 0x007C_0000;
const PEAKS: u32 = 0x4000_0000;
const FIRST_BAND: u32 = 0x6003_0040;
/// The length of what comes before the block of peaks.
const HEADER: usize = 48;
/// The place of the checksum's first byte, and of the first it covers.
const CHECKSUM: usize = 4;
const CHECKED: usize = 8;
/// Stands for a longer step in time than a byte holds. The frame follows in full.
const FAR: u8 = 0xFF;

/// Writes the peaks of a sound of `samples` samples, which was padded with silence.
pub fn encode(bands: &[Vec<Peak>; 4], samples: u32) -> Vec<u8> {
    let mut blocks = Vec::new();
    for (mark, band) in (FIRST_BAND..).zip(bands) {
        if band.is_empty() {
            continue;
        }
        let peaks = encode_band(band);
        push(&mut blocks, mark);
        // Without the filling.
        push(&mut blocks, length(peaks.len()));
        blocks.extend(peaks);
        blocks.resize(blocks.len().next_multiple_of(4), 0);
    }
    // The block of peaks begins with its mark and this length, which counts both.
    let rest = length(blocks.len() + 8);
    let mut bytes = Vec::with_capacity(HEADER + 8 + blocks.len());
    for number in [
        MAGIC,
        0, // the checksum, below
        rest,
        VERSION,
        0,
        0,
        0,
        RATE,
        0,
        0,
        samples.saturating_add(length(2 * PADDING)),
        SOUND,
        PEAKS,
        rest,
    ] {
        push(&mut bytes, number);
    }
    bytes.extend(blocks);
    let checksum = crc32fast::hash(&bytes[CHECKED..]);
    bytes[CHECKSUM..CHECKED].copy_from_slice(&checksum.to_le_bytes());
    bytes
}

fn encode_band(band: &[Peak]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(5 * band.len());
    let mut last = 0;
    for peak in band {
        let step = match u8::try_from(peak.frame - last) {
            Ok(step) if step != FAR => step,
            _ => {
                bytes.push(FAR);
                push(&mut bytes, peak.frame);
                0
            }
        };
        bytes.push(step);
        bytes.extend(peak.level.to_le_bytes());
        bytes.extend(peak.bin.to_le_bytes());
        last = peak.frame;
    }
    bytes
}

fn push(bytes: &mut Vec<u8>, number: u32) {
    bytes.extend(number.to_le_bytes());
}

/// A signature is a few kilobytes long, so its lengths always fit.
fn length(bytes: usize) -> u32 {
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What is in a signature.
    pub struct Decoded {
        pub samples: u32,
        pub bands: [Vec<Peak>; 4],
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    fn u16_at(bytes: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
    }

    /// Reads a signature, and fails on anything that is not as described. The numbers are written
    /// out here once more, and not taken from the encoder.
    pub fn decode(bytes: &[u8]) -> Decoded {
        assert_eq!(bytes.len() % 4, 0);
        assert_eq!(u32_at(bytes, 0), 0xCAFE2580);
        assert_eq!(u32_at(bytes, 4), crc32fast::hash(&bytes[8..]));
        assert_eq!(u32_at(bytes, 8) as usize, bytes.len() - 48);
        assert_eq!(u32_at(bytes, 12), 0x94119C00);
        for zero in [16, 20, 24, 32, 36] {
            assert_eq!(u32_at(bytes, zero), 0);
        }
        assert_eq!(u32_at(bytes, 28), 0x18000000);
        assert_eq!(u32_at(bytes, 44), 0x007C0000);
        assert_eq!(u32_at(bytes, 48), 0x40000000);
        assert_eq!(u32_at(bytes, 52) as usize, bytes.len() - 48);
        let mut bands: [Vec<Peak>; 4] = Default::default();
        let mut at = 56;
        let mut lowest = 0;
        while at < bytes.len() {
            let band = (u32_at(bytes, at) - 0x60030040) as usize;
            assert!(band >= lowest, "in order, and each once");
            lowest = band + 1;
            let end = at + 8 + u32_at(bytes, at + 4) as usize;
            at += 8;
            let mut frame = 0;
            while at < end {
                if bytes[at] == 0xFF {
                    frame = u32_at(bytes, at + 1);
                    at += 5;
                    assert_eq!(bytes[at], 0);
                }
                frame += u32::from(bytes[at]);
                bands[band].push(Peak {
                    frame,
                    level: u16_at(bytes, at + 1),
                    bin: u16_at(bytes, at + 3),
                });
                at += 5;
            }
            assert_eq!(at, end);
            assert!(!bands[band].is_empty());
            while !at.is_multiple_of(4) {
                assert_eq!(bytes[at], 0);
                at += 1;
            }
        }
        Decoded {
            samples: u32_at(bytes, 40),
            bands,
        }
    }

    fn peak(frame: u32, level: u16, bin: u16) -> Peak {
        Peak { frame, level, bin }
    }

    #[test]
    fn the_checksum_is_the_common_one() {
        assert_eq!(crc32fast::hash(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn the_bytes_are_as_described() {
        let bands = [
            vec![],
            vec![peak(45, 0x1234, 0x2000), peak(300, 0xFFFF, 0x2001)],
            vec![],
            vec![peak(300, 1, 0xB000)],
        ];
        let bytes = encode(&bands, 80_000);
        #[rustfmt::skip]
        let expected = [
            0x41, 0x00, 0x03, 0x60, 15, 0, 0, 0,
            45, 0x34, 0x12, 0x00, 0x20,
            0xFF, 0x2C, 0x01, 0, 0,
            0, 0xFF, 0xFF, 0x01, 0x20,
            0,
            0x43, 0x00, 0x03, 0x60, 10, 0, 0, 0,
            0xFF, 0x2C, 0x01, 0, 0,
            0, 0x01, 0x00, 0x00, 0xB0,
            0, 0,
        ];
        assert_eq!(bytes[56..], expected);
        let read = decode(&bytes);
        assert_eq!(read.samples, 83_840);
        assert_eq!(read.bands, bands);
    }

    #[test]
    fn long_steps_are_read_back() {
        for (step, length) in [
            (0, 10),
            (1, 10),
            (254, 10),
            (255, 15),
            (256, 15),
            (70_000, 15),
        ] {
            let band = vec![peak(50, 20_000, 2500), peak(50 + step, 30_000, 4000)];
            let bytes = encode(&[band.clone(), vec![], vec![], vec![]], 0);
            assert_eq!(u32_at(&bytes, 60), length, "{step}");
            assert_eq!(decode(&bytes).bands[0], band);
        }
    }

    #[test]
    fn a_signature_without_peaks_is_only_a_header() {
        let bytes = encode(&Default::default(), 16_000);
        assert_eq!(bytes.len(), 56);
        assert!(decode(&bytes).bands.iter().all(Vec::is_empty));
    }
}
