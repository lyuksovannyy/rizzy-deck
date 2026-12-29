//! The rolling buffer behind instant replay.
//!
//! It holds encoded packets, cut into segments that begin with a key frame. Dropping the oldest
//! segment and copying some into a file need no decoding, so a replay is saved without a gap while
//! the encoder goes on.

use crate::encoder::KEY_INTERVAL;
use crate::mkv::{ClusterWriter, Item, Packet};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SEGMENT_MS: u64 = KEY_INTERVAL as u64 * 1000;
/// Key frames may come this much before the multiple of the interval, because of rounded times.
const SLACK_MS: u64 = 5;

/// How far back a buffer reaches. Clones share it, so that it can change while the buffer runs.
#[derive(Debug, Clone)]
pub(crate) struct Keep(Arc<AtomicU64>);

impl From<Duration> for Keep {
    fn from(length: Duration) -> Self {
        Self(Arc::new(AtomicU64::new(length.as_millis() as u64)))
    }
}

impl Keep {
    pub fn length(&self) -> Duration {
        Duration::from_millis(self.ms())
    }

    pub fn set(&self, length: Duration) {
        self.0.store(length.as_millis() as u64, Ordering::Relaxed);
    }

    fn ms(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Where segments are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Storage {
    Memory,
    /// Files in this folder, which is removed with the buffer.
    Folder(PathBuf),
}

/// What one buffer takes of the memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    /// How much time it covers.
    pub span_ms: u64,
    pub bytes: u64,
    /// For a buffer whose source was removed: the shortest length of the replay, in milliseconds, with
    /// which it still has to stay. It stays whole until then.
    pub stays_from_ms: Option<u64>,
}

impl Held {
    /// How many of its bytes stay if replays are this long.
    fn bytes_with(&self, length_ms: u64) -> u64 {
        // A segment to spare, and the one that is still being filled.
        let needed = length_ms + 2 * SEGMENT_MS;
        match self.stays_from_ms {
            Some(from) if length_ms < from => 0,
            None if needed < self.span_ms => {
                (u128::from(self.bytes) * u128::from(needed) / u128::from(self.span_ms)) as u64
            }
            _ => self.bytes,
        }
    }
}

/// How long replays can be with these buffers, if they are to be shorter than `length`: together they
/// take more than `limit` bytes, and will not get back below it by themselves. A little shorter than
/// would just fit, as pictures differ.
pub(crate) fn length_that_fits(held: &[Held], length: Duration, limit: u64) -> Option<Duration> {
    const SHORTEST_MS: u64 = 5000;
    let total = |bytes: &dyn Fn(&Held) -> u64| held.iter().map(bytes).sum::<u64>();
    if total(&|held| held.bytes) <= limit {
        return None;
    }
    let wanted = limit / 5 * 4;
    let fits = |length_ms| total(&|held| held.bytes_with(length_ms)) <= wanted;
    let length_ms = length.as_millis() as u64;
    if length_ms <= SHORTEST_MS || fits(length_ms) {
        return None;
    }
    // The longer they are, the more stays.
    let (mut short, mut long) = (SHORTEST_MS, length_ms);
    while long - short > 1 {
        let middle = short + (long - short) / 2;
        match fits(middle) {
            true => short = middle,
            false => long = middle,
        }
    }
    Some(Duration::from_millis(short))
}

struct Entry {
    track: u8,
    at_ms: u64,
    key: bool,
    range: Range<usize>,
}

enum Data {
    Memory(Vec<u8>),
    File(PathBuf, u64),
}

impl Drop for Data {
    fn drop(&mut self) {
        if let Self::File(path, _) = self {
            let _ = fs::remove_file(path);
        }
    }
}

/// Packets from one key frame up to the next.
struct Segment {
    start_ms: u64,
    entries: Vec<Entry>,
    data: Data,
}

impl Segment {
    /// Whether it has sound from this time on. That is so for a segment before it if the encoder kept
    /// its pictures back for long.
    fn has_sound_from(&self, at_ms: u64, has_video: bool) -> bool {
        let is_sound = |entry: &Entry| !(has_video && entry.track == 1);
        let mut entries = self.entries.iter().rev();
        entries.any(|entry| is_sound(entry) && entry.at_ms >= at_ms)
    }

    fn len(&self) -> u64 {
        match &self.data {
            Data::Memory(data) => data.len() as u64,
            Data::File(_, len) => *len,
        }
    }
}

#[derive(Default)]
struct Open {
    start_ms: u64,
    entries: Vec<Entry>,
    data: Vec<u8>,
}

#[derive(Default)]
struct State {
    tracks: Option<Arc<Vec<u8>>>,
    segments: VecDeque<Arc<Segment>>,
    open: Open,
    /// The latest time of any packet.
    end_ms: u64,
    /// The latest time of any picture.
    pictures_end_ms: u64,
}

/// The last seconds of one track.
pub(crate) struct Ring {
    keep: Keep,
    has_video: bool,
    storage: Storage,
    state: Mutex<State>,
}

/// A copy of some segments, ready to be written.
pub(crate) struct Snapshot {
    tracks: Arc<Vec<u8>>,
    segments: Vec<Arc<Segment>>,
    has_video: bool,
    cutoff_ms: u64,
    end_ms: u64,
}

impl Ring {
    pub fn new(keep: impl Into<Keep>, has_video: bool, storage: Storage) -> io::Result<Self> {
        if let Storage::Folder(folder) = &storage {
            fs::create_dir_all(folder)?;
        }
        Ok(Self {
            keep: keep.into(),
            has_video,
            storage,
            state: Mutex::default(),
        })
    }

    /// Takes the next thing out of the encoder.
    pub fn push(&self, item: Item) {
        let mut state = self.state.lock();
        let packet = match item {
            Item::Tracks(tracks) => {
                // Another encoder: its packets cannot be in one file with the older ones.
                let end_ms = state.end_ms;
                *state = State {
                    tracks: Some(Arc::new(tracks)),
                    end_ms,
                    pictures_end_ms: state.pictures_end_ms,
                    ..State::default()
                };
                return;
            }
            Item::Packet(packet) => packet,
        };
        let Packet {
            track,
            at_ms,
            key,
            data,
        } = packet;
        let begins = if self.has_video {
            track == 1 && key
        } else {
            (at_ms + SLACK_MS) / SEGMENT_MS > (state.open.start_ms + SLACK_MS) / SEGMENT_MS
        };
        if begins {
            self.close_segment(&mut state);
        }
        if state.open.entries.is_empty() {
            if self.has_video && track == 1 && !begins {
                // It cannot be shown without a key frame before. Sound can come first: encoders keep
                // pictures back for longer.
                return;
            }
            state.open.start_ms = at_ms;
        }
        let from = state.open.data.len();
        state.open.data.extend_from_slice(&data);
        let range = from..from + data.len();
        state.open.entries.push(Entry {
            track,
            at_ms,
            key,
            range,
        });
        state.end_ms = state.end_ms.max(at_ms);
        if self.has_video && track == 1 {
            state.pictures_end_ms = state.pictures_end_ms.max(at_ms);
        }
    }

    fn close_segment(&self, state: &mut State) {
        let Open {
            start_ms,
            entries,
            data,
        } = std::mem::take(&mut state.open);
        if entries.is_empty() {
            return;
        }
        let data = self.store(data);
        state.segments.push_back(Arc::new(Segment {
            start_ms,
            entries,
            data,
        }));
        // The second segment has to reach far enough back for the first to be useless, with a
        // whole segment to spare as replays begin at a multiple of the interval.
        let Some(needed) = state.end_ms.checked_sub(self.keep.ms() + SEGMENT_MS) else {
            return;
        };
        while state.segments.get(1).is_some_and(|s| s.start_ms <= needed)
            && !state.segments[0].has_sound_from(needed, self.has_video)
        {
            state.segments.pop_front();
        }
    }

    fn store(&self, data: Vec<u8>) -> Data {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let Storage::Folder(folder) = &self.storage else {
            return Data::Memory(data);
        };
        let name = format!("{}.segment", COUNT.fetch_add(1, Ordering::Relaxed));
        let path = folder.join(name);
        match fs::write(&path, &data) {
            Ok(()) => Data::File(path, data.len() as u64),
            Err(error) => {
                let _ = fs::remove_file(&path);
                log::warn!("keeping a replay segment in memory: {error}");
                Data::Memory(data)
            }
        }
    }

    /// The time of the latest packet, in milliseconds of the session.
    pub fn end_ms(&self) -> u64 {
        self.state.lock().end_ms
    }

    /// The time of the latest picture, in milliseconds of the session.
    pub fn pictures_end_ms(&self) -> u64 {
        self.state.lock().pictures_end_ms
    }

    /// The time of the first packet, in milliseconds of the session.
    pub fn start_ms(&self) -> Option<u64> {
        let state = self.state.lock();
        let first = state.segments.front().map(|segment| segment.start_ms);
        first.or_else(|| (!state.open.entries.is_empty()).then_some(state.open.start_ms))
    }

    /// How much is in it, and its size in bytes.
    pub fn buffered(&self) -> (Duration, u64) {
        let state = self.state.lock();
        let first = state.segments.front().map(|segment| segment.start_ms);
        let start = first.unwrap_or(state.open.start_ms);
        let held = match state.open.entries.is_empty() && first.is_none() {
            true => 0,
            false => state.end_ms.saturating_sub(start).min(self.keep.ms()),
        };
        let bytes: u64 = state.segments.iter().map(|segment| segment.len()).sum();
        let bytes = bytes + state.open.data.len() as u64;
        (Duration::from_millis(held), bytes)
    }

    /// All that is in it, also what is older than it has to keep.
    pub fn held(&self) -> Held {
        let start_ms = self.start_ms();
        let end_ms = self.end_ms();
        Held {
            span_ms: start_ms.map_or(0, |start| end_ms.saturating_sub(start)),
            bytes: self.buffered().1,
            stays_from_ms: None,
        }
    }

    /// The last key frame time at or before a time.
    pub const fn key_ms(at_ms: u64) -> u64 {
        at_ms / SEGMENT_MS * SEGMENT_MS
    }

    /// Where a replay of the last `length` up to `end_ms` begins: at a time where every track of the
    /// session has a key frame.
    pub fn cutoff_ms(end_ms: u64, length: Duration) -> u64 {
        Self::key_ms(end_ms.saturating_sub(length.as_millis() as u64))
    }

    /// Everything from `cutoff_ms` to `end_ms`; `None` if there is nothing.
    pub fn snapshot(&self, cutoff_ms: u64, end_ms: u64) -> Option<Snapshot> {
        let state = self.state.lock();
        let open = Segment {
            start_ms: state.open.start_ms,
            entries: (state.open.entries.iter())
                .map(|entry| Entry {
                    range: entry.range.clone(),
                    ..*entry
                })
                .collect(),
            data: Data::Memory(state.open.data.clone()),
        };
        let segments: Vec<_> = state
            .segments
            .iter()
            .cloned()
            .chain((!open.entries.is_empty()).then(|| Arc::new(open)))
            .filter(|segment| {
                segment.start_ms <= end_ms
                    && (segment.start_ms + SLACK_MS >= cutoff_ms
                        || segment.has_sound_from(cutoff_ms, self.has_video))
            })
            .collect();
        (!segments.is_empty()).then_some(Snapshot {
            tracks: state.tracks.clone()?,
            segments,
            has_video: self.has_video,
            cutoff_ms,
            end_ms,
        })
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        *self.state.lock() = State::default();
        if let Storage::Folder(folder) = &self.storage {
            // Fails while a snapshot still uses it; the folder is emptied at the next start.
            let _ = fs::remove_dir(folder);
        }
    }
}

impl Snapshot {
    /// Writes a Matroska file whose time zero is the cutoff.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        self.write_to(File::create(path)?)?.sync_all()
    }

    /// Writes the same into anything else.
    pub fn write_to<W: Write>(&self, out: W) -> io::Result<W> {
        let mut out = ClusterWriter::new(BufWriter::new(out), &self.tracks)?;
        // Pictures are in the order in which they are decoded. Later ones stay only if one that is
        // needed follows them, as it may depend on them.
        let mut pictures = 0;
        let needed = (self.entries())
            .filter(|entry| self.is_picture(entry))
            .enumerate()
            .filter(|(_, entry)| entry.at_ms <= self.end_ms)
            .last()
            .map_or(0, |(index, _)| index + 1);
        for segment in &self.segments {
            let read;
            let data: &[u8] = match &segment.data {
                Data::Memory(data) => data,
                Data::File(path, _) => {
                    read = fs::read(path)?;
                    &read
                }
            };
            let is_before = segment.start_ms + SLACK_MS < self.cutoff_ms;
            for entry in &segment.entries {
                // Sound that belongs to the frames before the first key frame, or after the end.
                let is_picture = self.is_picture(entry);
                pictures += usize::from(is_picture);
                let early = match is_before {
                    true => is_picture || entry.at_ms < self.cutoff_ms,
                    false => entry.at_ms + SLACK_MS < self.cutoff_ms,
                };
                let late = match is_picture {
                    true => pictures > needed,
                    false => entry.at_ms > self.end_ms,
                };
                if early || late {
                    continue;
                }
                let packet = data
                    .get(entry.range.clone())
                    .ok_or(io::ErrorKind::UnexpectedEof)?;
                let at = entry.at_ms.saturating_sub(self.cutoff_ms);
                out.write(entry.track, at, entry.key, packet)?;
            }
        }
        out.finish()?.into_inner().map_err(io::Error::from)
    }

    fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.segments.iter().flat_map(|segment| &segment.entries)
    }

    fn is_picture(&self, entry: &Entry) -> bool {
        self.has_video && entry.track == 1
    }

    /// When its first packet comes, in milliseconds after the cutoff.
    pub fn first_ms(&self) -> u64 {
        self.entries()
            .map(|entry| entry.at_ms)
            .find(|at_ms| at_ms + SLACK_MS >= self.cutoff_ms)
            .map_or(0, |at_ms| at_ms.saturating_sub(self.cutoff_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mkv::Demuxer;

    fn fill(ring: &Ring, seconds: u64) {
        ring.push(Item::Tracks(Vec::new()));
        for n in 0..seconds * 30 {
            let at_ms = n * 1000 / 30;
            let push = |track, key| {
                ring.push(Item::Packet(Packet {
                    track,
                    at_ms,
                    key,
                    data: vec![n as u8; 10],
                }));
            };
            push(1, n % 60 == 0);
            push(2, true);
        }
    }

    fn read(path: &Path) -> Vec<Packet> {
        let mut demuxer = Demuxer::new(File::open(path).unwrap());
        std::iter::from_fn(|| demuxer.next().unwrap())
            .filter_map(|item| match item {
                Item::Packet(packet) => Some(packet),
                Item::Tracks(_) => None,
            })
            .collect()
    }

    #[test]
    fn keeps_and_saves_the_last_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("ring");
        for storage in [Storage::Memory, Storage::Folder(folder.clone())] {
            let ring = Ring::new(Duration::from_secs(10), true, storage).unwrap();
            fill(&ring, 61);
            let (held, bytes) = ring.buffered();
            assert_eq!(held, Duration::from_secs(10));
            assert!((10 * 600..=15 * 600).contains(&bytes), "{bytes}");

            let end = ring.end_ms();
            let cutoff = Ring::cutoff_ms(end, Duration::from_secs(10));
            assert_eq!(cutoff, 50_000);
            let snapshot = ring.snapshot(cutoff, end).unwrap();
            // It stays complete while the ring goes on.
            fill(&ring, 5);
            let path = dir.path().join("out.mkv");
            snapshot.write(&path).unwrap();
            let packets = read(&path);
            assert_eq!(
                (packets[0].track, packets[0].at_ms, packets[0].key),
                (1, 0, true)
            );
            let video = packets.iter().filter(|p| p.track == 1);
            assert_eq!(video.count(), 11 * 30, "no frame is missing or twice");
            assert_eq!(packets.iter().map(|p| p.at_ms).max(), Some(end - cutoff));
        }
        assert!(!folder.exists());
    }

    #[test]
    fn a_running_ring_can_reach_further_back() {
        let keep = Keep::from(Duration::from_secs(4));
        let ring = Ring::new(keep.clone(), true, Storage::Memory).unwrap();
        fill(&ring, 20);
        assert!(ring.buffered().0 <= Duration::from_secs(4));
        let start = ring.start_ms().unwrap();
        keep.set(Duration::from_secs(60));
        let packet = |second: u64| {
            Item::Packet(Packet {
                track: 1,
                at_ms: second * 1000,
                key: true,
                data: vec![1; 10],
            })
        };
        (20..40)
            .step_by(2)
            .for_each(|second| ring.push(packet(second)));
        assert_eq!(ring.start_ms(), Some(start), "nothing was dropped");
        keep.set(Duration::from_secs(4));
        ring.push(packet(40));
        assert!(ring.start_ms().unwrap() > 30_000);
    }

    const fn held(seconds: u64, bytes: u64) -> Held {
        Held {
            span_ms: seconds * 1000,
            bytes,
            stays_from_ms: None,
        }
    }

    /// The length in seconds that replays of ten minutes get with a limit of 8000 bytes.
    fn fitting(held: &[Held]) -> Option<u64> {
        let length = length_that_fits(held, Duration::from_secs(600), 8000);
        length.map(|length| length.as_secs())
    }

    #[test]
    fn buffers_are_shortened_to_what_the_memory_takes() {
        assert_eq!(fitting(&[]), None);
        assert_eq!(fitting(&[held(600, 8000)]), None);
        assert_eq!(fitting(&[held(600, 16_000)]), Some(236));
        assert_eq!(fitting(&[held(300, 6000), held(300, 6000)]), Some(156));
        assert_eq!(fitting(&[held(600, 1 << 50)]), Some(5), "not to nothing");
        assert_eq!(fitting(&[held(0, 9000)]), Some(5));
        let short = Duration::from_secs(4);
        assert_eq!(length_that_fits(&[held(600, 9000)], short, 8000), None);
    }

    #[test]
    fn a_source_that_has_just_joined_does_not_cost_the_whole_buffer() {
        let program = held(600, 8100);
        let alone = fitting(&[program]).unwrap();
        let joined = fitting(&[program, held(10, 100)]).unwrap();
        assert!((450..=480).contains(&alone), "{alone}");
        assert!((alone - 10..=alone).contains(&joined), "{joined}");
        assert_eq!(fitting(&[program, held(0, 0)]), Some(alone));
    }

    #[test]
    fn what_goes_by_itself_is_not_shortened_again() {
        // The old segments go only when the next one is complete.
        let program = held(600, 16_000);
        let length = length_that_fits(&[program], Duration::from_secs(600), 8000).unwrap();
        assert_eq!(length_that_fits(&[program], length, 8000), None);

        // A removed source stays as a whole until no replay reaches back to it.
        let removed = |from: u64| Held {
            stays_from_ms: Some(from * 1000),
            ..held(600, 5000)
        };
        let fitting = |removed| fitting(&[held(600, 6000), removed]);
        assert_eq!(fitting(removed(400)), Some(399));
        assert_eq!(
            fitting(removed(50)),
            Some(136),
            "shortening the other is enough"
        );
        assert_eq!(fitting(removed(601)), None, "it goes now");
    }

    #[test]
    fn a_ring_tells_what_it_takes() {
        let ring = Ring::new(Duration::from_secs(10), true, Storage::Memory).unwrap();
        assert_eq!(ring.held(), held(0, 0));
        fill(&ring, 61);
        let Held { span_ms, bytes, .. } = ring.held();
        assert!((10_000..=15_000).contains(&span_ms), "{span_ms}");
        assert_eq!(bytes, ring.buffered().1);
    }

    #[test]
    fn a_young_ring_gives_what_it_has() {
        let ring = Ring::new(Duration::from_secs(30), true, Storage::Memory).unwrap();
        assert!(ring.snapshot(0, 100).is_none());
        assert_eq!(ring.buffered(), (Duration::ZERO, 0));
        fill(&ring, 3);
        assert!(ring.snapshot(0, 3000).is_some());
    }

    #[test]
    fn sound_may_come_out_of_the_encoder_before_its_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let ring = Ring::new(Duration::from_secs(30), true, Storage::Memory).unwrap();
        ring.push(Item::Tracks(Vec::new()));
        let push = |track, at_ms, key| {
            ring.push(Item::Packet(Packet {
                track,
                at_ms,
                key,
                data: vec![1],
            }));
        };
        push(1, 0, false);
        for n in 0..100 {
            push(2, n * 40, true);
        }
        push(1, 0, true);
        push(2, 4000, true);
        push(1, 40, false);
        push(1, 5000, true);
        push(1, 6000, true);
        let path = dir.path().join("out.mkv");
        ring.snapshot(0, 7000).unwrap().write(&path).unwrap();
        let packets = read(&path);
        let count = |track| packets.iter().filter(|p| p.track == track).count();
        assert_eq!((count(1), count(2)), (4, 101));

        // Also when a replay begins in the middle of it.
        push(1, 32_500, true);
        push(1, 33_000, true);
        let cutoff = Ring::cutoff_ms(33_000, Duration::from_secs(30));
        assert_eq!(cutoff, 2000);
        let snapshot = ring.snapshot(cutoff, 33_000).unwrap();
        snapshot.write(&path).unwrap();
        let packets = read(&path);
        let count = |track| packets.iter().filter(|p| p.track == track).count();
        assert_eq!((count(1), count(2)), (4, 51));
    }

    #[test]
    fn a_replay_ends_when_it_was_asked_for() {
        let ring = Ring::new(Duration::from_secs(30), true, Storage::Memory).unwrap();
        ring.push(Item::Tracks(Vec::new()));
        // The encoder goes on while the replay is put together. 1066 depends on 1100, which comes
        // first.
        let times = [0, 1000, 1033, 1100, 1066, 1133, 1166, 1200];
        for at_ms in times {
            for track in [1, 2] {
                ring.push(Item::Packet(Packet {
                    track,
                    at_ms,
                    key: at_ms == 0,
                    data: vec![1],
                }));
            }
        }
        let written = ring.snapshot(0, 1070).unwrap();
        let written = written.write_to(Vec::new()).unwrap();
        let mut demuxer = Demuxer::new(&written[..]);
        let mut found = [Vec::new(), Vec::new()];
        while let Some(item) = demuxer.next().unwrap() {
            if let Item::Packet(packet) = item {
                found[usize::from(packet.track) - 1].push(packet.at_ms);
            }
        }
        assert_eq!(found[0], [0, 1000, 1033, 1100, 1066]);
        assert_eq!(found[1], [0, 1000, 1033, 1066]);
    }

    #[test]
    fn sound_alone_is_cut_at_the_same_times() {
        let ring = Ring::new(Duration::from_secs(4), false, Storage::Memory).unwrap();
        ring.push(Item::Tracks(Vec::new()));
        for n in 0..1000u64 {
            ring.push(Item::Packet(Packet {
                track: 1,
                at_ms: n * 20,
                key: true,
                data: vec![1],
            }));
        }
        let state = ring.state.lock();
        assert!(state.segments.iter().all(|s| s.start_ms % 2000 == 0));
        assert!(state.segments.len() <= 4);
    }
}
