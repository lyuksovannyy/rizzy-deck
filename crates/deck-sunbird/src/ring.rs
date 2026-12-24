//! A ring buffer in shared memory, for one stream of media.
//!
//! One writer (the plugin) and one reader (the app). The writer never waits: when every slot is
//! taken it throws the new item away and counts it, so whatever the app does, Discord does not
//! notice. Since the writer never touches a slot the reader has not handed back, items are never
//! torn.
//!
//! # Layout
//!
//! All numbers are in the machine's byte order; both sides run on the same machine.
//!
//! | Offset | What |
//! | --- | --- |
//! | 0 | magic `u32`, layout version `u32`, slot count `u32`, payload bytes per slot `u32` |
//! | 64 | `head: AtomicU64`, items ever written |
//! | 128 | `tail: AtomicU64`, items ever read |
//! | 192 | `dropped: AtomicU64`, items thrown away |
//! | 256 | the slots, each a 64-byte [`ItemHeader`] and the payload, rounded up to 64 bytes |
//!
//! Item `n` lives in slot `n % slots`. The writer publishes an item with a release store of
//! `head`, the reader hands it back with a release store of `tail`.
//!
//! Neither side trusts what the other can write: each keeps its own position to itself, takes the
//! shape from the control channel and not from the memory, and checks every length. A broken
//! peer can produce garbage in the picture, but not an access outside the memory.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use crate::{
    protocol::{HandleRef, RingLayout},
    sys::{Handles, SharedMemory},
};

const MAGIC: u32 = u32::from_le_bytes(*b"RzDr");
const VERSION: u32 = 1;
const HEAD: usize = 64;
const TAIL: usize = 128;
const DROPPED: usize = 192;
const SLOTS: usize = 256;
const ITEM_HEADER: usize = size_of::<ItemHeader>();

/// Largest payload of a slot: a picture of 8192x8192 with 4 bytes per pixel.
pub const MAX_SLOT_SIZE: u32 = 256 << 20;
/// Most slots a ring can have.
pub const MAX_SLOTS: u32 = 1024;

/// How the payload of an item is to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Packed 4:2:0 planes Y, U, V; the chroma planes are `ceil(width / 2)` by
    /// `ceil(height / 2)`. BT.709 with limited range. What Discord's media engine decodes to.
    I420 {
        /// Width of the picture in pixels.
        width: u32,
        /// Height of the picture in pixels.
        height: u32,
    },
    /// Interleaved signed 16-bit samples.
    PcmI16 {
        /// Samples per second and channel.
        rate: u32,
        /// Number of channels.
        channels: u32,
    },
    /// Interleaved 32-bit floating point samples.
    PcmF32 {
        /// Samples per second and channel.
        rate: u32,
        /// Number of channels.
        channels: u32,
    },
}

impl Format {
    /// Bytes of a picture, or of one frame of samples. `None` for an impossible format.
    pub fn unit(self) -> Option<usize> {
        let bytes = match self {
            Self::I420 { width, height } => {
                let luma = u128::from(width) * u128::from(height);
                let chroma = u128::from(width.div_ceil(2)) * u128::from(height.div_ceil(2));
                luma + 2 * chroma
            }
            Self::PcmI16 { rate, channels } => u128::from(channels) * 2 * u128::from(rate != 0),
            Self::PcmF32 { rate, channels } => u128::from(channels) * 4 * u128::from(rate != 0),
        };
        (1..=u128::from(MAX_SLOT_SIZE))
            .contains(&bytes)
            .then_some(bytes as usize)
    }

    fn to_raw(self) -> [u32; 3] {
        match self {
            Self::I420 { width, height } => [1, width, height],
            Self::PcmI16 { rate, channels } => [2, rate, channels],
            Self::PcmF32 { rate, channels } => [3, rate, channels],
        }
    }

    fn from_raw([tag, a, b]: [u32; 3]) -> Option<Self> {
        Some(match tag {
            1 => Self::I420 {
                width: a,
                height: b,
            },
            2 => Self::PcmI16 {
                rate: a,
                channels: b,
            },
            3 => Self::PcmF32 {
                rate: a,
                channels: b,
            },
            _ => return None,
        })
    }
}

/// In front of the payload of each slot.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct ItemHeader {
    /// Capture time by [`crate::clock`].
    ts_ns: u64,
    len: u32,
    format: [u32; 3],
}

/// An item as the reader gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// How to read `data`.
    pub format: Format,
    /// When it was captured, by [`crate::clock`].
    pub ts_ns: u64,
    /// The payload.
    pub data: Vec<u8>,
}

/// Why a ring cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum RingError {
    /// The system refused.
    #[error("shared memory: {0}")]
    Memory(#[from] std::io::Error),
    /// The shape is impossible.
    #[error("a ring cannot have {} slots of {} bytes", .0.slots, .0.slot_size)]
    Layout(RingLayout),
    /// The other side wrote something impossible.
    #[error("the ring is damaged: {0}")]
    Damaged(&'static str),
}

/// What became of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Push {
    /// The reader will get it.
    Written,
    /// The reader is too slow; thrown away.
    Full,
    /// The producer had nothing to offer after all.
    Nothing,
    /// Larger than a slot. It takes a new ring.
    TooLarge,
}

struct Shared {
    memory: Arc<SharedMemory>,
    slots: u64,
    slot_size: usize,
    stride: usize,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ring")
            .field("slots", &self.slots)
            .field("slot_size", &self.slot_size)
            .finish_non_exhaustive()
    }
}

/// Distance between slots and size of the whole memory.
fn measure(layout: RingLayout) -> Result<(usize, usize), RingError> {
    if !(1..=MAX_SLOTS).contains(&layout.slots) || !(1..=MAX_SLOT_SIZE).contains(&layout.slot_size)
    {
        return Err(RingError::Layout(layout));
    }
    let stride = (ITEM_HEADER + layout.slot_size as usize).next_multiple_of(64);
    stride
        .checked_mul(layout.slots as usize)
        .and_then(|len| len.checked_add(SLOTS))
        .map(|len| (stride, len))
        .ok_or(RingError::Layout(layout))
}

impl Shared {
    fn new(memory: SharedMemory, layout: RingLayout) -> Result<Self, RingError> {
        let (stride, len) = measure(layout)?;
        if memory.len() < len {
            return Err(RingError::Layout(layout));
        }
        Ok(Self {
            memory: Arc::new(memory),
            slots: layout.slots.into(),
            slot_size: layout.slot_size as usize,
            stride,
        })
    }

    fn counter(&self, offset: usize) -> &AtomicU64 {
        // SAFETY: the mapping starts at a page boundary and is longer than SLOTS, so this is an
        // aligned u64 inside it. It is only ever accessed atomically, by both processes.
        unsafe { AtomicU64::from_ptr(self.memory.as_ptr().add(offset).cast()) }
    }

    /// The fields at the start, which only describe the ring to a debugger or a stranger.
    fn describe(&self) -> [u32; 4] {
        [MAGIC, VERSION, self.slots as u32, self.slot_size as u32]
    }

    fn slot(&self, n: u64) -> *mut u8 {
        let index = (n % self.slots) as usize;
        // SAFETY: `measure` made room for `slots` slots behind the header.
        unsafe { self.memory.as_ptr().add(SLOTS + index * self.stride) }
    }
}

/// The plugin's side of a ring.
#[derive(Debug)]
pub struct RingWriter {
    shared: Shared,
    head: u64,
}

impl RingWriter {
    /// A new, empty ring.
    pub fn create(layout: RingLayout) -> Result<Self, RingError> {
        let (_, len) = measure(layout)?;
        let shared = Shared::new(SharedMemory::create(len)?, layout)?;
        // SAFETY: the first bytes of a page-aligned mapping nobody else has yet.
        unsafe {
            shared
                .memory
                .as_ptr()
                .cast::<[u32; 4]>()
                .write(shared.describe())
        };
        Ok(Self { shared, head: 0 })
    }

    /// Its shape.
    pub fn layout(&self) -> RingLayout {
        RingLayout {
            slots: self.shared.slots as u32,
            slot_size: self.shared.slot_size as u32,
        }
    }

    /// Items thrown away so far.
    pub fn dropped(&self) -> u64 {
        self.shared.counter(DROPPED).load(Ordering::Relaxed)
    }

    /// The memory, to tell the reader about it.
    pub(crate) fn memory(&self) -> Arc<SharedMemory> {
        self.shared.memory.clone()
    }

    /// Whether there is room for an item.
    pub fn has_room(&self) -> bool {
        // Whatever the reader wrote there: only fewer than `slots` items in between count as
        // room, so an impossible value means a full ring.
        let tail = self.shared.counter(TAIL).load(Ordering::Acquire);
        self.head.wrapping_sub(tail) < self.shared.slots
    }

    /// Writes an item of `len` bytes, which `fill` puts right into the shared memory. `fill`
    /// finds old data there and returns `false` to call the item off.
    pub fn push(
        &mut self,
        format: Format,
        ts_ns: u64,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> bool,
    ) -> Push {
        if len > self.shared.slot_size {
            return Push::TooLarge;
        }
        if !self.has_room() {
            let dropped = self.shared.counter(DROPPED);
            // The reader can write here, too, so this may be any number.
            let count = dropped.load(Ordering::Relaxed).wrapping_add(1);
            dropped.store(count, Ordering::Relaxed);
            return Push::Full;
        }
        let slot = self.shared.slot(self.head);
        // SAFETY: the slot lies inside the mapping, is aligned to 64 bytes and has room for the
        // header and `slot_size` bytes. It is free, so a correct reader does not look at it
        // until `head` moves; every byte of it was initialized when the memory was created.
        let filled = unsafe {
            slot.cast::<ItemHeader>().write(ItemHeader {
                ts_ns,
                len: len as u32,
                format: format.to_raw(),
            });
            fill(std::slice::from_raw_parts_mut(slot.add(ITEM_HEADER), len))
        };
        if !filled {
            return Push::Nothing;
        }
        self.head = self.head.wrapping_add(1);
        self.shared
            .counter(HEAD)
            .store(self.head, Ordering::Release);
        Push::Written
    }
}

/// The app's side of a ring.
#[derive(Debug)]
pub struct RingReader {
    shared: Shared,
    tail: u64,
}

impl RingReader {
    #[cfg_attr(not(any(feature = "receiver", test)), allow(dead_code))]
    pub(crate) fn open(
        name: &HandleRef,
        handles: &mut Handles,
        layout: RingLayout,
    ) -> Result<Self, RingError> {
        let (_, len) = measure(layout)?;
        let shared = Shared::new(SharedMemory::open(name, handles, len)?, layout)?;
        // SAFETY: the first bytes of a page-aligned mapping.
        let found: [u32; 4] = unsafe { shared.memory.as_ptr().cast::<[u32; 4]>().read_volatile() };
        if found != shared.describe() {
            return Err(RingError::Damaged("its description does not match"));
        }
        let tail = shared.counter(TAIL).load(Ordering::Acquire);
        Ok(Self { shared, tail })
    }

    /// Items the writer had to throw away so far.
    pub fn dropped(&self) -> u64 {
        self.shared.counter(DROPPED).load(Ordering::Relaxed)
    }

    /// The next item, if there is one. After an error the ring is of no use any more.
    pub fn pop(&mut self) -> Result<Option<Item>, RingError> {
        let head = self.shared.counter(HEAD).load(Ordering::Acquire);
        let waiting = head.wrapping_sub(self.tail);
        if waiting == 0 {
            return Ok(None);
        }
        if waiting > self.shared.slots {
            return Err(RingError::Damaged("impossible position"));
        }
        let slot = self.shared.slot(self.tail);
        // SAFETY: the slot lies inside the mapping and is aligned to 64 bytes. The writer
        // published it and leaves it alone until `tail` moves. The header has no invalid bit
        // patterns, and is copied so that later changes by a broken writer do not matter.
        let header = unsafe { slot.cast::<ItemHeader>().read_volatile() };
        let len = header.len as usize;
        let format = Format::from_raw(header.format);
        if len > self.shared.slot_size {
            return Err(RingError::Damaged("an item is longer than its slot"));
        }
        let mut data = Vec::with_capacity(len);
        // SAFETY: as above, and `len` was checked against the slot. A raw copy, because a broken
        // writer could change the bytes meanwhile, which a slice would not allow.
        unsafe {
            std::ptr::copy_nonoverlapping(slot.add(ITEM_HEADER), data.as_mut_ptr(), len);
            data.set_len(len);
        }
        self.tail = self.tail.wrapping_add(1);
        self.shared
            .counter(TAIL)
            .store(self.tail, Ordering::Release);
        let format = format.ok_or(RingError::Damaged("unknown format"))?;
        Ok(Some(Item {
            format,
            ts_ns: header.ts_ns,
            data,
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn pair(slots: u32, slot_size: u32) -> (RingWriter, RingReader) {
        let layout = RingLayout { slots, slot_size };
        let writer = RingWriter::create(layout).unwrap();
        let memory = writer.memory();
        let (name, handle) = memory.handle();
        let mut handles = Handles::new();
        #[cfg(unix)]
        handles.extend(handle.map(|h| h.try_clone_to_owned().unwrap()));
        #[cfg(windows)]
        let _ = handle;
        let reader = RingReader::open(&name, &mut handles, layout).unwrap();
        (writer, reader)
    }

    const PCM: Format = Format::PcmI16 {
        rate: 48_000,
        channels: 1,
    };

    fn put(writer: &mut RingWriter, ts: u64, data: &[u8]) -> Push {
        writer.push(PCM, ts, data.len(), |slot| {
            slot.copy_from_slice(data);
            true
        })
    }

    #[test]
    fn items_come_out_as_they_went_in() {
        let (mut writer, mut reader) = pair(3, 100);
        assert_eq!(reader.pop().unwrap(), None);
        for round in 0..10u64 {
            for i in 0..3 {
                let data = vec![(round * 3 + i) as u8; (i as usize) * 50];
                assert_eq!(put(&mut writer, round * 3 + i, &data), Push::Written);
            }
            assert_eq!(put(&mut writer, 99, &[1]), Push::Full);
            for i in 0..3 {
                let item = reader.pop().unwrap().unwrap();
                assert_eq!((item.format, item.ts_ns), (PCM, round * 3 + i));
                assert_eq!(item.data, vec![(round * 3 + i) as u8; (i as usize) * 50]);
            }
            assert_eq!(reader.pop().unwrap(), None);
        }
        assert_eq!((writer.dropped(), reader.dropped()), (10, 10));
        assert_eq!(put(&mut writer, 0, &[0; 101]), Push::TooLarge);
        assert_eq!(writer.push(PCM, 0, 4, |_| false), Push::Nothing);
        assert_eq!(reader.pop().unwrap(), None);
    }

    #[test]
    fn concurrent_writer_and_reader_never_see_torn_items() {
        const ITEMS: u64 = 200_000;
        let (mut writer, mut reader) = pair(4, 4_096);
        let payload = |n: u64| (n as u8, 1 + (n as usize * 37) % 4_096);
        let finished = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let done = &finished;
            scope.spawn(move || {
                for n in 0..ITEMS {
                    let (byte, len) = payload(n);
                    writer.push(PCM, n, len, |slot| {
                        slot.fill(byte);
                        true
                    });
                    if n % 64 == 0 {
                        std::thread::yield_now();
                    }
                }
                done.store(true, Ordering::Release);
            });
            let (mut last, mut got) = (None, 0u64);
            loop {
                let over = finished.load(Ordering::Acquire);
                match reader.pop().unwrap() {
                    Some(item) => {
                        assert!(last.is_none_or(|last| item.ts_ns > last), "out of order");
                        let (byte, len) = payload(item.ts_ns);
                        assert_eq!(item.data.len(), len);
                        assert!(item.data.iter().all(|b| *b == byte), "torn");
                        last = Some(item.ts_ns);
                        got += 1;
                    }
                    None if over => break,
                    None => std::hint::spin_loop(),
                }
            }
            assert!(got > 0);
            assert_eq!(got + reader.dropped(), ITEMS, "every loss is counted");
        });
    }

    #[test]
    fn a_broken_peer_is_noticed() {
        let (mut writer, mut reader) = pair(2, 64);
        put(&mut writer, 1, &[1; 8]);
        // The reader claims to be ahead of the writer.
        writer.shared.counter(TAIL).store(50, Ordering::Relaxed);
        writer
            .shared
            .counter(DROPPED)
            .store(u64::MAX, Ordering::Relaxed);
        assert_eq!(put(&mut writer, 2, &[1]), Push::Full);
        assert!(reader.pop().unwrap().is_some());
        writer.shared.counter(HEAD).store(90, Ordering::Relaxed);
        assert!(matches!(reader.pop(), Err(RingError::Damaged(_))));

        let (mut writer, mut reader) = pair(2, 64);
        put(&mut writer, 1, &[1; 8]);
        // SAFETY: the length field of the first slot, which nobody else uses right now.
        unsafe { writer.shared.slot(0).add(8).cast::<u32>().write(65) };
        assert!(matches!(reader.pop(), Err(RingError::Damaged(_))));
    }

    #[test]
    fn impossible_shapes_are_refused() {
        for (slots, slot_size) in [(0, 10), (10, 0), (1025, 10), (1, MAX_SLOT_SIZE + 1)] {
            let layout = RingLayout { slots, slot_size };
            assert!(matches!(
                RingWriter::create(layout),
                Err(RingError::Layout(_))
            ));
        }
        let i420 = |width, height| Format::I420 { width, height }.unit();
        assert_eq!(i420(1920, 1082), Some(1920 * 1082 * 3 / 2));
        assert_eq!(i420(3, 3), Some(9 + 8));
        assert_eq!(i420(0, 5), None);
        assert_eq!(i420(u32::MAX, u32::MAX), None);
        assert_eq!(
            Format::PcmF32 {
                rate: 1,
                channels: 2
            }
            .unit(),
            Some(8)
        );
        assert_eq!(
            Format::PcmI16 {
                rate: 0,
                channels: 2
            }
            .unit(),
            None
        );
    }
}
