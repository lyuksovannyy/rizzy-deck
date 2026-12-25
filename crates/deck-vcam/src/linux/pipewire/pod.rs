//! The few SPA PODs (PipeWire's binary parameter format) a video source needs: written by hand
//! because PipeWire's own builder exists only as inline functions in C headers.
//!
//! A POD is a size and a type, both 32 bits, then the body, padded to 8 bytes.

const TYPE_ID: u32 = 3;
const TYPE_INT: u32 = 4;
const TYPE_RECTANGLE: u32 = 10;
const TYPE_FRACTION: u32 = 11;
const TYPE_OBJECT: u32 = 15;
const TYPE_CHOICE: u32 = 19;

const CHOICE_NONE: u32 = 0;
const CHOICE_RANGE: u32 = 1;
const CHOICE_FLAGS: u32 = 4;

pub const OBJECT_FORMAT: u32 = 0x4_0003;
pub const OBJECT_PARAM_BUFFERS: u32 = 0x4_0004;
pub const OBJECT_PARAM_META: u32 = 0x4_0005;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    Id(u32),
    Int(i32),
    /// A default, a lowest and a highest value.
    IntRange(i32, i32, i32),
    /// Any of the bits.
    IntFlags(i32),
    Rectangle(u32, u32),
    Fraction(u32, u32),
}

/// Writes an object POD. The words are 64 bits wide because PODs must be aligned to 8 bytes.
pub fn object(kind: u32, id: u32, properties: &[(u32, Value)]) -> Vec<u64> {
    let mut words = vec![0, TYPE_OBJECT, kind, id];
    for (key, value) in properties {
        words.extend([*key, 0]);
        match *value {
            Value::Id(id) => words.extend([4, TYPE_ID, id, 0]),
            Value::Int(value) => words.extend([4, TYPE_INT, value as u32, 0]),
            Value::Rectangle(width, height) => words.extend([8, TYPE_RECTANGLE, width, height]),
            Value::Fraction(numerator, denominator) => {
                words.extend([8, TYPE_FRACTION, numerator, denominator]);
            }
            Value::IntRange(default, low, high) => {
                let choice = [16 + 12, TYPE_CHOICE, CHOICE_RANGE, 0, 4, TYPE_INT];
                words.extend(choice);
                words.extend([default as u32, low as u32, high as u32, 0]);
            }
            Value::IntFlags(flags) => {
                let choice = [16 + 4, TYPE_CHOICE, CHOICE_FLAGS, 0, 4, TYPE_INT];
                words.extend(choice);
                words.extend([flags as u32, 0]);
            }
        }
    }
    words[0] = (words.len() as u32 - 2) * 4;
    words
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[low, high]| {
            let mut bytes = [0; 8];
            bytes[..4].copy_from_slice(&low.to_ne_bytes());
            bytes[4..].copy_from_slice(&high.to_ne_bytes());
            u64::from_ne_bytes(bytes)
        })
        .collect()
}

/// The property `key` of an object POD, if it is an id. A choice without alternatives counts as its
/// value. `None` for anything malformed.
pub fn id_property(pod: &[u8], key: u32) -> Option<u32> {
    let word = |at: usize| -> Option<u32> {
        let bytes = pod.get(at..at.checked_add(4)?)?;
        Some(u32::from_ne_bytes(bytes.try_into().ok()?))
    };
    if word(4)? != TYPE_OBJECT {
        return None;
    }
    let end = (word(0)? as usize).checked_add(8)?.min(pod.len());
    let mut at = 16;
    while at + 16 <= end {
        let (size, kind) = (word(at + 8)? as usize, word(at + 12)?);
        if word(at)? == key {
            return match kind {
                TYPE_ID => word(at + 16),
                TYPE_CHOICE if word(at + 16)? == CHOICE_NONE && word(at + 28)? == TYPE_ID => {
                    word(at + 32)
                }
                _ => None,
            };
        }
        at = at
            .checked_add(16)?
            .checked_add(size.checked_next_multiple_of(8)?)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(pod: &[u64]) -> Vec<u8> {
        pod.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    #[test]
    fn objects_have_the_layout_of_the_c_builder() {
        let pod = object(
            OBJECT_PARAM_BUFFERS,
            5,
            &[(1, Value::IntRange(4, 2, 16)), (2, Value::Int(-1))],
        );
        let words: Vec<u32> = bytes(&pod)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_ne_bytes(*word))
            .collect();
        let expected = [
            &[80, 15, 0x4_0004, 5][..],
            &[1, 0, 28, 19, 1, 0, 4, 4, 4, 2, 16, 0],
            &[2, 0, 4, 4, u32::MAX, 0],
        ]
        .concat();
        assert_eq!(words, expected);
    }

    #[test]
    fn ids_are_found_again() {
        let pod = bytes(&object(
            OBJECT_FORMAT,
            4,
            &[
                (3, Value::Rectangle(640, 480)),
                (9, Value::IntFlags(6)),
                (7, Value::Id(23)),
            ],
        ));
        assert_eq!(id_property(&pod, 7), Some(23));
        assert_eq!(id_property(&pod, 3), None);
        assert_eq!(id_property(&pod, 8), None);
        for len in 0..pod.len() - 8 {
            assert_eq!(id_property(&pod[..len], 7), None, "{len}");
        }
    }
}
