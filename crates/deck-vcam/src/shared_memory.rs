//! The layouts of memory shared with another process on Windows. No Windows calls in here, so that
//! the tests run everywhere.
//!
//! [`ObsQueue`] is the protocol of the OBS Virtual Camera, from OBS's `shared-memory-queue.c`.
//! [`FrameChannel`] is our own, to the media source in the `media_source` module.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};

/// The writing side of OBS's queue: a header and three NV12 frames, of which readers take the newest
/// complete one.
pub(crate) struct ObsQueue {
    base: *mut u8,
    offsets: [usize; 3],
    frame_len: usize,
    count: u32,
}

/// Bytes before each frame. The first eight hold its time in nanoseconds.
const OBS_FRAME_HEADER: usize = 32;

impl ObsQueue {
    const STATE_STARTING: u32 = 1;
    const STATE_READY: u32 = 2;
    const STATE_STOPPING: u32 = 3;

    const WRITE_INDEX: usize = 0;
    const READ_INDEX: usize = 4;
    const STATE: usize = 8;
    const OFFSETS: usize = 12;
    const WIDTH: usize = 28;
    const HEIGHT: usize = 32;
    const INTERVAL: usize = 40;
    /// 80 bytes, rounded up to the alignment of the frames.
    const HEADER: usize = 96;

    fn layout(width: u32, height: u32) -> ([usize; 3], usize) {
        let frame = (frame_len(width, height) + OBS_FRAME_HEADER).next_multiple_of(32);
        let offsets = [0, 1, 2].map(|index| Self::HEADER + index * frame);
        (offsets, Self::HEADER + 3 * frame)
    }

    /// How much memory the queue takes.
    pub fn size(width: u32, height: u32) -> usize {
        Self::layout(width, height).1
    }

    /// Lays out the queue in fresh memory. `interval` is the time between frames in units of 100 ns.
    ///
    /// # Safety
    ///
    /// `base` must be aligned to 8 bytes and valid for reading and writing [`Self::size`] bytes as
    /// long as the queue is used.
    pub unsafe fn new(base: *mut u8, width: u32, height: u32, interval: u64) -> Self {
        let (offsets, _) = Self::layout(width, height);
        let queue = Self {
            base,
            offsets,
            frame_len: frame_len(width, height),
            count: 0,
        };
        queue.word(Self::WRITE_INDEX).store(0, Ordering::Relaxed);
        queue.word(Self::READ_INDEX).store(0, Ordering::Relaxed);
        for (index, offset) in offsets.iter().enumerate() {
            queue
                .word(Self::OFFSETS + index * 4)
                .store(*offset as u32, Ordering::Relaxed);
        }
        queue.word(Self::WIDTH).store(width, Ordering::Relaxed);
        queue.word(Self::HEIGHT).store(height, Ordering::Relaxed);
        queue
            .double_word(Self::INTERVAL)
            .store(interval, Ordering::Relaxed);
        queue
            .word(Self::STATE)
            .store(Self::STATE_STARTING, Ordering::Release);
        queue
    }

    fn word(&self, offset: usize) -> &AtomicU32 {
        // SAFETY: `new` was promised valid memory, and all offsets are inside it and aligned.
        unsafe { AtomicU32::from_ptr(self.base.add(offset).cast()) }
    }

    fn double_word(&self, offset: usize) -> &AtomicU64 {
        // SAFETY: as in `word`.
        unsafe { AtomicU64::from_ptr(self.base.add(offset).cast()) }
    }

    /// Publishes an NV12 frame without padding.
    pub fn write(&mut self, frame: &[u8], nanos: u64) {
        let len = frame.len().min(self.frame_len);
        self.count = self.count.wrapping_add(1);
        self.word(Self::WRITE_INDEX)
            .store(self.count, Ordering::Release);
        let slot = self.offsets[self.count as usize % 3];
        self.double_word(slot).store(nanos, Ordering::Relaxed);
        // SAFETY: the slot has `frame_len` bytes after its header. Readers may look at it only
        // when they are more than a frame late; the protocol accepts a torn picture then.
        unsafe {
            let target = self.base.add(slot + OBS_FRAME_HEADER);
            std::ptr::copy_nonoverlapping(frame.as_ptr(), target, len);
        }
        self.word(Self::READ_INDEX)
            .store(self.count, Ordering::Release);
        self.word(Self::STATE)
            .store(Self::STATE_READY, Ordering::Release);
    }

    /// Tells readers to go back to their placeholder.
    pub fn stop(&self) {
        self.word(Self::STATE)
            .store(Self::STATE_STOPPING, Ordering::Release);
    }
}

fn frame_len(width: u32, height: u32) -> usize {
    width as usize * height as usize / 2 * 3
}

/// Frames from the program to its camera source in the Windows camera service.
///
/// The source makes it when a program starts to use the camera, and says which size it wants. That
/// also tells the writer that somebody is watching. Then the writer fills three slots in turn. Each
/// has the number of its frame, which is zero while it is written, so the reader notices when the
/// writer has overtaken it.
///
/// Neither side trusts the numbers it finds for more than what to show: all sizes are checked
/// against the capacity of a slot.
pub(crate) struct FrameChannel {
    base: *mut u8,
}

impl FrameChannel {
    const MAGIC: u32 = u32::from_le_bytes(*b"RDVC");
    const VERSION: u32 = 1;
    /// An NV12 frame of 3840x2160.
    const CAPACITY: usize = 3840 * 2160 / 2 * 3;
    const HEADER: usize = 256;
    const SLOT_HEADER: usize = 64;
    const SLOT: usize = Self::SLOT_HEADER + Self::CAPACITY;
    /// How much memory it takes. Pages that are never touched stay out of RAM.
    pub const SIZE: usize = Self::HEADER + 3 * Self::SLOT;

    // Word numbers in the header.
    const MAGIC_AT: usize = 0;
    const VERSION_AT: usize = 1;
    const WIDTH_AT: usize = 2;
    const HEIGHT_AT: usize = 3;
    const FPS_AT: usize = 4;
    const READS_AT: usize = 5;
    const LATEST_AT: usize = 6;

    /// # Safety
    ///
    /// `base` must be aligned to 64 bytes and valid for reading and writing [`Self::SIZE`] bytes as
    /// long as the channel is used. The memory may be shared with other processes.
    pub unsafe fn new(base: *mut u8) -> Self {
        Self { base }
    }

    /// Whether a camera of this size fits.
    pub fn fits(width: u32, height: u32) -> bool {
        let sides = 2..=8192;
        sides.contains(&width)
            && sides.contains(&height)
            && width.is_multiple_of(2)
            && height.is_multiple_of(2)
            && frame_len(width, height) <= Self::CAPACITY
    }

    fn header(&self, word: usize) -> &AtomicU32 {
        // SAFETY: `new` was promised valid and aligned memory, and the header has 64 words.
        unsafe { AtomicU32::from_ptr(self.base.cast::<u32>().add(word)) }
    }

    /// The number, width and height of the frame in the slot of `number`, and where its data is.
    fn slot(&self, number: u32) -> ([&AtomicU32; 3], *mut u8) {
        // SAFETY: as in `header`; there are three slots.
        unsafe {
            let slot = self
                .base
                .add(Self::HEADER + number as usize % 3 * Self::SLOT);
            let words = [0, 1, 2].map(|word| AtomicU32::from_ptr(slot.cast::<u32>().add(word)));
            (words, slot.add(Self::SLOT_HEADER))
        }
    }

    /// Reader: asks for frames of this size, which must [fit](Self::fits).
    #[cfg(any(feature = "camera-source", test))]
    pub fn request(&self, width: u32, height: u32, fps: u32) {
        self.header(Self::MAGIC_AT).store(0, Ordering::Release);
        self.header(Self::VERSION_AT)
            .store(Self::VERSION, Ordering::Relaxed);
        self.header(Self::WIDTH_AT).store(width, Ordering::Relaxed);
        self.header(Self::HEIGHT_AT)
            .store(height, Ordering::Relaxed);
        self.header(Self::FPS_AT).store(fps, Ordering::Relaxed);
        self.header(Self::MAGIC_AT)
            .store(Self::MAGIC, Ordering::Release);
    }

    /// Writer: the width, height and rate the reader asked for, if it has.
    pub fn requested(&self) -> Option<(u32, u32, u32)> {
        if self.header(Self::MAGIC_AT).load(Ordering::Acquire) != Self::MAGIC
            || self.header(Self::VERSION_AT).load(Ordering::Relaxed) != Self::VERSION
        {
            return None;
        }
        let [width, height, fps] = [Self::WIDTH_AT, Self::HEIGHT_AT, Self::FPS_AT]
            .map(|word| self.header(word).load(Ordering::Relaxed));
        (Self::fits(width, height) && (1..=240).contains(&fps)).then_some((width, height, fps))
    }

    /// Writer: how many times the reader has looked for a frame. It stands still when nobody
    /// watches.
    pub fn reads(&self) -> u32 {
        self.header(Self::READS_AT).load(Ordering::Relaxed)
    }

    /// Reader: the number of the newest frame, zero if there is none.
    #[cfg(any(feature = "camera-source", test))]
    pub fn latest(&self) -> u32 {
        self.header(Self::LATEST_AT).load(Ordering::Acquire)
    }

    /// Writer: publishes an NV12 frame without padding. Anything of another length is ignored.
    pub fn write(&self, width: u32, height: u32, frame: &[u8]) {
        if !Self::fits(width, height) || frame.len() != frame_len(width, height) {
            return;
        }
        let latest = self.header(Self::LATEST_AT);
        // Zero means that there is none.
        let number = latest.load(Ordering::Relaxed).wrapping_add(1).max(1);
        let ([slot_number, slot_width, slot_height], data) = self.slot(number);
        slot_number.store(0, Ordering::Relaxed);
        fence(Ordering::SeqCst);
        slot_width.store(width, Ordering::Relaxed);
        slot_height.store(height, Ordering::Relaxed);
        // SAFETY: a slot holds `CAPACITY` bytes, which `fits` compared. A reader may copy from it at
        // the same time; it finds out from the number and drops what it got.
        unsafe { std::ptr::copy_nonoverlapping(frame.as_ptr(), data, frame.len()) };
        slot_number.store(number, Ordering::Release);
        latest.store(number, Ordering::Release);
    }

    /// Reader: copies the newest frame, if there is one of this size. `out` keeps what it had
    /// otherwise, or has parts of a frame if the writer was too fast three times in a row.
    #[cfg(any(feature = "camera-source", test))]
    pub fn read(&self, width: u32, height: u32, out: &mut Vec<u8>) -> bool {
        self.header(Self::READS_AT).fetch_add(1, Ordering::Relaxed);
        if !Self::fits(width, height) {
            return false;
        }
        for _ in 0..3 {
            let latest = self.latest();
            let ([slot_number, slot_width, slot_height], data) = self.slot(latest);
            if latest == 0 {
                return false;
            }
            if slot_number.load(Ordering::Acquire) != latest {
                continue;
            }
            if slot_width.load(Ordering::Relaxed) != width
                || slot_height.load(Ordering::Relaxed) != height
            {
                return false;
            }
            let len = frame_len(width, height);
            out.resize(len, 0);
            // SAFETY: a slot holds `CAPACITY` bytes, which `fits` compared. If the writer changes it
            // at the same time, the number tells below.
            unsafe { std::ptr::copy_nonoverlapping(data, out.as_mut_ptr(), len) };
            fence(Ordering::SeqCst);
            if slot_number.load(Ordering::Relaxed) == latest {
                return true;
            }
        }
        false
    }
}

/// Tells from [`FrameChannel::reads`] whether somebody watches.
///
/// That the memory exists is not enough: the reader keeps it while a program has paused the camera.
#[derive(Debug, Default)]
pub(crate) struct ReadWatch {
    /// The last count, and since when it has been that. Kept while there is no memory, to notice
    /// that nothing has happened when it is opened again.
    last: Option<(u32, Instant)>,
    watched: bool,
}

impl ReadWatch {
    /// Without a read for this long, nobody watches.
    pub const PAUSED_AFTER: Duration = Duration::from_secs(1);

    /// Takes the count and returns whether somebody watches. When memory is seen for the first time
    /// somebody does, because a program has just started the camera.
    pub fn update(&mut self, reads: u32, now: Instant) -> bool {
        match self.last {
            Some((last, since)) if last == reads => {
                self.watched &= now.saturating_duration_since(since) <= Self::PAUSED_AFTER;
            }
            _ => {
                self.last = Some((reads, now));
                self.watched = true;
            }
        }
        self.watched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paused_reader_does_not_count_again_until_it_reads() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut watch = ReadWatch::default();
        assert!(watch.update(0, at(0)));
        assert!(watch.update(1, at(33)));
        assert!(watch.update(1, at(1000)));
        // Paused. The memory is still there, and is looked at again and again.
        for millis in (1100..5000).step_by(100) {
            assert!(!watch.update(1, at(millis)), "{millis}");
        }
        assert!(watch.update(2, at(5000)));
        assert!(watch.update(2, at(5900)));
        assert!(!watch.update(2, at(6100)));
        // New memory begins at zero.
        assert!(watch.update(0, at(7000)));
    }

    /// Zeroed memory with the alignment of a page, more or less.
    struct Memory(Vec<u128>, usize);

    impl Memory {
        fn new(len: usize) -> Self {
            let memory = vec![0; len / 16 + 8];
            let skip = memory.as_ptr().align_offset(64);
            Self(memory, skip)
        }

        fn base(&mut self) -> *mut u8 {
            self.0[self.1..].as_mut_ptr().cast()
        }

        fn word(&self, offset: usize) -> u32 {
            let at = &self.0[self.1 + offset / 16..][..1];
            // Little endian, like every Windows.
            (at[0] >> (offset % 16 * 8)) as u32
        }
    }

    #[test]
    fn the_obs_header_is_that_of_the_c_structure() {
        let (width, height) = (1280, 720);
        let frame = 1280 * 720 * 3 / 2;
        let size = ObsQueue::size(width, height);
        assert_eq!(size, 96 + 3 * (frame + 32));
        let mut memory = Memory::new(size);
        // SAFETY: the memory is large enough and outlives the queue.
        let mut queue = unsafe { ObsQueue::new(memory.base(), width, height, 333_333) };
        let header: Vec<u32> = (0..12).map(|word| memory.word(word * 4)).collect();
        // write, read, state, three offsets, type, width, height, padding, interval.
        let offsets = [96, 96 + frame + 32, 96 + 2 * (frame + 32)].map(|offset| offset as u32);
        assert_eq!(header[..3], [0, 0, 1]);
        assert_eq!(header[3..6], offsets);
        assert_eq!(header[6..], [0, 1280, 720, 0, 333_333, 0]);

        let mut picture = vec![50; frame];
        picture[0] = 1;
        picture[frame - 1] = 2;
        queue.write(&picture, 77);
        assert_eq!([0, 4, 8].map(|offset| memory.word(offset)), [1, 1, 2]);
        // The first frame goes into the second slot, as in OBS.
        let slot = offsets[1] as usize;
        assert_eq!(memory.word(slot), 77);
        assert_eq!(memory.word(slot + 32), 0x3232_3201);
        assert_eq!(memory.word(slot + 32 + frame - 4), 0x0232_3232);
        assert_eq!(memory.word(offsets[2] as usize + 32), 0);
        queue.stop();
        assert_eq!(memory.word(8), 3);
    }

    #[test]
    fn obs_frames_are_aligned_for_every_size() {
        for (width, height) in [(2, 2), (640, 360), (854, 480), (1366, 768)] {
            let (offsets, size) = ObsQueue::layout(width, height);
            for offset in offsets {
                assert_eq!(offset % 32, 0);
            }
            assert!(size >= offsets[2] + 32 + frame_len(width, height));
        }
    }

    #[test]
    fn the_channel_carries_the_newest_frame() {
        let mut memory = Memory::new(FrameChannel::SIZE);
        // SAFETY: the memory is large enough and outlives the channel.
        let channel = unsafe { FrameChannel::new(memory.base()) };
        let mut out = vec![9];
        assert_eq!(channel.requested(), None);
        assert!(!channel.read(4, 2, &mut out));
        channel.request(4, 2, 30);
        assert_eq!(channel.requested(), Some((4, 2, 30)));
        for value in 1..=10 {
            channel.write(4, 2, &[value; 12]);
            channel.write(4, 2, &[99; 11]);
            assert!(channel.read(4, 2, &mut out));
            assert_eq!(out, [value; 12]);
        }
        // The reader changed its mind, and the writer has not noticed yet.
        channel.request(8, 2, 60);
        assert!(!channel.read(8, 2, &mut out));
        assert_eq!(out, [10; 12]);
        assert_eq!(channel.reads(), 12);
    }

    #[test]
    fn sizes_from_the_other_side_are_checked() {
        let mut memory = Memory::new(FrameChannel::SIZE);
        // SAFETY: the memory is large enough and outlives the channel.
        let channel = unsafe { FrameChannel::new(memory.base()) };
        for (width, height, fps) in [(8192, 8192, 30), (3, 2, 30), (0, 0, 30), (4, 2, 0)] {
            channel.request(width, height, fps);
            assert_eq!(channel.requested(), None, "{width}x{height}");
        }
        assert!(FrameChannel::fits(3840, 2160));
        assert!(!FrameChannel::fits(3842, 2160));
        assert!(!FrameChannel::fits(u32::MAX - 1, u32::MAX - 1));
    }

    #[test]
    fn a_fast_writer_never_shows_torn_frames() {
        const LEN: usize = 64 * 64 / 2 * 3;
        struct Shared(FrameChannel);
        // SAFETY: all shared state is atomic or guarded by the slot numbers.
        unsafe impl Sync for Shared {}
        impl Shared {
            fn channel(&self) -> &FrameChannel {
                &self.0
            }
        }
        let mut memory = Memory::new(FrameChannel::SIZE);
        // SAFETY: the memory is large enough and outlives the threads.
        let shared = Shared(unsafe { FrameChannel::new(memory.base()) });
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for number in 0..20_000u32 {
                    shared.channel().write(64, 64, &[number as u8; LEN]);
                }
            });
            let mut out = Vec::new();
            while !writer.is_finished() {
                if shared.channel().read(64, 64, &mut out) {
                    assert!(out.iter().all(|value| *value == out[0]));
                }
            }
        });
    }
}
