//! What a camera writes into a picture: the time, the settings, and often the place.
//!
//! A block is never changed where it is. It is read as a whole and [written anew](Exif::write) from the parts that are
//! wanted, so nothing that was taken out can still be found in the file. A block that is damaged is not read at all.
//!
//! Left out in any case are the small preview, which would show what a crop has cut off, and the notes that camera
//! makers write in secret forms of their own: some of them have a preview or the place as well, and they break when
//! they are moved.

use std::collections::BTreeMap;

/// The most that the entries of a block may have together, in bytes. Entries may lead to the same place, so a small
/// block could claim any amount.
const MOST: usize = 1 << 20;
/// The size of an entry in a list.
const ENTRY: usize = 12;

const ORIENTATION: u16 = 0x0112;
const DETAILS: u16 = 0x8769;
const PLACE: u16 = 0x8825;
const COMPATIBLE: u16 = 0xa005;
const MAKER_NOTE: u16 = 0x927c;
/// Width and height, in the first list and in the details.
const SIZES: [(u16, u16); 2] = [(0x0100, 0x0101), (0xa002, 0xa003)];

/// What leads to pixels or to other blocks, and what is about those, in the first list.
const NOT_KEPT: &[u16] = &[
    0x0102, 0x0103, 0x0106, 0x0111, 0x0115, 0x0116, 0x0117, 0x011c, 0x0142, 0x0143, 0x0144, 0x0145,
    // Other pictures: smaller copies and previews.
    0x014a, 0x0201, 0x0202, 0x0207, 0x0208, 0x0209,
    // XMP, IPTC and what Photoshop adds, which may have a preview; a color profile, which is a part of its own.
    0x02bc, 0x83bb, 0x8649, 0x8773,
];
/// From here on there are the private lists of raw formats, with previews, and padding.
const PRIVATE: u16 = 0xc000;
/// Padding.
const PADDING: u16 = 0xea1c;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    Big,
    Little,
}

impl Order {
    fn short(self, bytes: &[u8]) -> Option<u16> {
        let bytes = bytes.get(..2)?.try_into().ok()?;
        Some(match self {
            Self::Big => u16::from_be_bytes(bytes),
            Self::Little => u16::from_le_bytes(bytes),
        })
    }

    fn long(self, bytes: &[u8]) -> Option<u32> {
        let bytes = bytes.get(..4)?.try_into().ok()?;
        Some(match self {
            Self::Big => u32::from_be_bytes(bytes),
            Self::Little => u32::from_le_bytes(bytes),
        })
    }

    fn of_short(self, value: u16) -> [u8; 2] {
        match self {
            Self::Big => value.to_be_bytes(),
            Self::Little => value.to_le_bytes(),
        }
    }

    fn of_long(self, value: u32) -> [u8; 4] {
        match self {
            Self::Big => value.to_be_bytes(),
            Self::Little => value.to_le_bytes(),
        }
    }
}

/// An entry without its tag.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Value {
    /// The number of its type.
    form: u16,
    count: u32,
    /// In the order of the block.
    bytes: Vec<u8>,
}

/// Entries by their tags, in the order in which they have to be written.
type List = BTreeMap<u16, Value>;

/// What a camera wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exif {
    order: Order,
    first: List,
    details: List,
    place: List,
    compatible: List,
    had_maker_note: bool,
}

/// The size of one value of a type.
fn size_of(form: u16) -> Option<usize> {
    Some(match form {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

struct Reader<'a> {
    block: &'a [u8],
    order: Order,
    /// How much the entries may still have.
    room: usize,
}

impl Reader<'_> {
    fn list(&mut self, at: u32) -> Option<List> {
        let rest = self.block.get(at as usize..)?;
        let count = usize::from(self.order.short(rest)?);
        let entries = rest.get(2..2 + count * ENTRY)?;
        let mut list = List::new();
        for entry in entries.as_chunks::<ENTRY>().0 {
            let tag = self.order.short(entry)?;
            let form = self.order.short(&entry[2..])?;
            let count = self.order.long(&entry[4..])?;
            let length = size_of(form)?.checked_mul(count as usize)?;
            let bytes = if length <= 4 {
                &entry[8..8 + length]
            } else {
                let start = self.order.long(&entry[8..])? as usize;
                self.block.get(start..start.checked_add(length)?)?
            };
            self.room = self.room.checked_sub(length + ENTRY)?;
            let bytes = bytes.to_vec();
            list.entry(tag).or_insert(Value { form, count, bytes });
        }
        Some(list)
    }

    /// The list to which an entry leads, which is taken out. Without the entry there is nothing in it.
    fn below(&mut self, list: &mut List, tag: u16) -> Option<List> {
        match list.remove(&tag) {
            Some(value) => {
                let at = self.order.long(&value.bytes)?;
                self.list(at)
            }
            None => Some(List::new()),
        }
    }
}

impl Exif {
    /// Reads a block. `None` if it is damaged.
    pub fn read(block: &[u8]) -> Option<Self> {
        // Some programs leave the mark of JPEG in.
        let block = block.strip_prefix(b"Exif\0\0").unwrap_or(block);
        let order = match block.get(..4)? {
            [b'M', b'M', 0, 42] => Order::Big,
            [b'I', b'I', 42, 0] => Order::Little,
            _ => return None,
        };
        let mut reader = Reader {
            block,
            order,
            room: MOST,
        };
        let start = order.long(&block[4..])?;
        let mut first = reader.list(start)?;
        let mut details = reader.below(&mut first, DETAILS)?;
        let place = reader.below(&mut first, PLACE)?;
        let compatible = reader.below(&mut details, COMPATIBLE)?;
        first.retain(|tag, _| !NOT_KEPT.contains(tag) && *tag < PRIVATE);
        let had_maker_note = details.remove(&MAKER_NOTE).is_some();
        details.remove(&PADDING);
        Some(Self {
            order,
            first,
            details,
            place,
            compatible,
            had_maker_note,
        })
    }

    /// Whether it says where the picture was taken.
    pub fn has_location(&self) -> bool {
        // The first one is only the version of the form.
        self.place.keys().any(|tag| *tag != 0)
    }

    /// Whether there is something that a person would miss: more than what the format needs to say about its pixels.
    pub fn says_something(&self) -> bool {
        // Description, maker, camera, program, time, artist and rights.
        const WORDS: [u16; 7] = [0x010e, 0x010f, 0x0110, 0x0131, 0x0132, 0x013b, 0x8298];
        let has_words = WORDS.iter().any(|tag| self.first.contains_key(tag));
        has_words || !self.details.is_empty() || self.has_location()
    }

    /// Whether there were notes in a form of the camera maker, which are left out.
    pub fn had_maker_note(&self) -> bool {
        self.had_maker_note
    }

    /// Forgets where the picture was taken.
    pub fn remove_location(&mut self) {
        self.place.clear();
    }

    /// Notes that the pixels are upright now, and how many there are.
    pub fn set_size(&mut self, (width, height): (u32, u32)) {
        let order = self.order;
        if let Some(value) = self.first.get_mut(&ORIENTATION) {
            *value = Value {
                form: 3,
                count: 1,
                bytes: order.of_short(1).to_vec(),
            };
        }
        for (list, (across, down)) in [&mut self.first, &mut self.details].into_iter().zip(SIZES) {
            for (tag, side) in [(across, width), (down, height)] {
                if let Some(value) = list.get_mut(&tag) {
                    *value = Value {
                        form: 4,
                        count: 1,
                        bytes: order.of_long(side).to_vec(),
                    };
                }
            }
        }
    }

    /// A new block, without the mark of JPEG. `None` if there is nothing left to say.
    pub fn write(&self) -> Option<Vec<u8>> {
        let lists = [&self.first, &self.details, &self.place, &self.compatible];
        if lists.iter().all(|list| list.is_empty()) {
            return None;
        }
        let mut block = match self.order {
            Order::Big => b"MM\0\x2a".to_vec(),
            Order::Little => b"II\x2a\0".to_vec(),
        };
        block.extend(self.order.of_long(8));
        let details = (!self.details.is_empty() || !self.compatible.is_empty()).then_some(DETAILS);
        let place = (!self.place.is_empty()).then_some(PLACE);
        let below = self.write_list(&mut block, &self.first, &[details, place]);
        for (tag, at) in below {
            let start = block.len() as u32;
            block[at..at + 4].copy_from_slice(&self.order.of_long(start));
            if tag == PLACE {
                self.write_list(&mut block, &self.place, &[]);
                continue;
            }
            let compatible = (!self.compatible.is_empty()).then_some(COMPATIBLE);
            for (_, at) in self.write_list(&mut block, &self.details, &[compatible]) {
                let start = block.len() as u32;
                block[at..at + 4].copy_from_slice(&self.order.of_long(start));
                self.write_list(&mut block, &self.compatible, &[]);
            }
        }
        Some(block)
    }

    /// Writes a list at the end, with an entry for each list below it, and returns where the places of those have to
    /// be written.
    fn write_list(
        &self,
        block: &mut Vec<u8>,
        list: &List,
        below: &[Option<u16>],
    ) -> Vec<(u16, usize)> {
        let order = self.order;
        let mut all = list.clone();
        for tag in below.iter().flatten() {
            let place = Value {
                form: 4,
                count: 1,
                bytes: vec![0; 4],
            };
            all.insert(*tag, place);
        }
        let mut places = Vec::new();
        block.extend(order.of_short(all.len() as u16));
        // Behind the entries is where the next list is, and there is none.
        let mut end = block.len() + all.len() * ENTRY + 4;
        let mut rest = Vec::new();
        for (tag, value) in &all {
            block.extend(order.of_short(*tag));
            block.extend(order.of_short(value.form));
            block.extend(order.of_long(value.count));
            if below.contains(&Some(*tag)) {
                places.push((*tag, block.len()));
            }
            if value.bytes.len() <= 4 {
                let mut inside = [0; 4];
                inside[..value.bytes.len()].copy_from_slice(&value.bytes);
                block.extend(inside);
            } else {
                block.extend(order.of_long(end as u32));
                rest.extend(&value.bytes);
                // Everything begins at an even place.
                rest.resize(rest.len().next_multiple_of(2), 0);
                end += value.bytes.len().next_multiple_of(2);
            }
        }
        block.extend([0; 4]);
        block.extend(rest);
        places
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A text in the entry for the place, to look for it in a file.
    pub const WHERE: &[u8] = b"by the lake";
    /// The first bytes of the preview.
    pub const PREVIEW: &[u8] = b"\xff\xd8the preview";
    pub const CAMERA: &[u8] = b"Made-up camera";

    /// What a camera might write, with this orientation: its name, the size, a note of its maker, the place and a
    /// preview.
    pub fn block(is_big: bool, orientation: u16) -> Vec<u8> {
        let order = if is_big { Order::Big } else { Order::Little };
        let value = |form: u16, bytes: Vec<u8>| Value {
            form,
            count: (bytes.len() / size_of(form).unwrap()) as u32,
            bytes,
        };
        let number = |number: u32| value(4, order.of_long(number).to_vec());
        let exif = Exif {
            order,
            first: List::from([
                (0x0100, number(4000)),
                (0x0110, value(2, CAMERA.to_vec())),
                (ORIENTATION, value(3, order.of_short(orientation).to_vec())),
                (0x0201, number(8)),
            ]),
            details: List::from([
                (0x9003, value(2, b"2026:12:24 18:00:00\0".to_vec())),
                (MAKER_NOTE, value(7, [b"secret ", PREVIEW].concat())),
                (0xa002, number(4000)),
                (0xa003, number(3000)),
            ]),
            place: List::from([
                (0, value(1, vec![2, 3, 0, 0])),
                (2, value(5, vec![1; 24])),
                (28, value(7, WHERE.to_vec())),
            ]),
            compatible: List::from([(1, value(2, b"R98\0".to_vec()))]),
            had_maker_note: false,
        };
        let mut block = exif.write().unwrap();
        // The second list is about the preview, and the first one leads to it.
        let second = block.len() as u32;
        let next = 8 + 2 + 6 * ENTRY;
        block[next..next + 4].copy_from_slice(&order.of_long(second));
        block.extend(order.of_short(0));
        block.extend(order.of_long(0));
        block.extend(PREVIEW);
        block
    }

    fn has(block: &[u8], part: &[u8]) -> bool {
        block.windows(part.len()).any(|it| it == part)
    }

    #[test]
    fn the_place_goes_only_if_it_has_to_and_the_preview_always() {
        for is_big in [true, false] {
            let block = block(is_big, 6);
            assert!(has(&block, WHERE) && has(&block, PREVIEW) && has(&block, CAMERA));
            let mut exif = Exif::read(&[b"Exif\0\0", &block[..]].concat()).unwrap();
            assert!(exif.has_location() && exif.had_maker_note());
            exif.set_size((640, 480));
            let kept = exif.write().unwrap();
            assert!(has(&kept, WHERE) && has(&kept, CAMERA) && has(&kept, b"R98"));
            assert!(has(&kept, b"2026:12:24") && !has(&kept, b"the preview"));
            exif.remove_location();
            let bare = exif.write().unwrap();
            assert!(!has(&bare, WHERE) && has(&bare, CAMERA));

            let again = Exif::read(&bare).unwrap();
            assert_eq!(
                again,
                Exif {
                    had_maker_note: false,
                    ..exif
                }
            );
            assert!(!again.has_location());
            let order = again.order;
            assert_eq!(order.short(&again.first[&ORIENTATION].bytes), Some(1));
            assert_eq!(order.long(&again.details[&0xa002].bytes), Some(640));
            assert_eq!(order.long(&again.first[&0x0100].bytes), Some(640));
            assert!(!again.first.contains_key(&0x0201));
            // It says the same to others.
            let orientation = image::metadata::Orientation::from_exif_chunk(&bare);
            assert_eq!(
                orientation,
                Some(image::metadata::Orientation::NoTransforms)
            );
        }
    }

    #[test]
    fn nothing_that_somebody_makes_up_does_harm() {
        for is_big in [true, false] {
            let block = block(is_big, 1);
            for length in 0..block.len() {
                if let Some(exif) = Exif::read(&block[..length]) {
                    exif.write();
                }
            }
            for at in 0..block.len() {
                for value in [0, 1, 0x7f, 0xff] {
                    let mut block = block.clone();
                    block[at] = value;
                    if let Some(mut exif) = Exif::read(&block) {
                        exif.set_size((1, 1));
                        let new = exif.write();
                        assert!(new.is_none_or(|new| Exif::read(&new).is_some()));
                    }
                }
            }
        }
        // A list that is its own list, and one that claims far more than there is.
        assert!(
            Exif::read(b"II\x2a\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x08\0\0\0").is_some()
        );
        let mut greedy = b"II\x2a\0\x08\0\0\0\xff\xff".to_vec();
        for tag in 0..u16::MAX {
            greedy.extend(tag.to_le_bytes());
            greedy.extend(b"\x01\0\0\0\x02\0\0\0\0\0");
        }
        assert!(Exif::read(&greedy).is_none());
        for bad in [
            &b""[..],
            b"II",
            b"XX\x2a\0\x08\0\0\0",
            b"MM\0\x2a\xff\xff\xff\xff",
        ] {
            assert!(Exif::read(bad).is_none());
        }
    }
}
