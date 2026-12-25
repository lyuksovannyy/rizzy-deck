//! The files the media engine dumps into, while they are being written.
//!
//! Another reader, the Discord Call Recorder, may give back the memory of what it has read by
//! punching holes. A hole reads as zeros, so everything is checked for them.

use std::{
    fs::File,
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, OpenOptionsExt},
    },
    path::Path,
};

use super::sound::SampleClock;

/// Separates the number of a video file that was continued in a new one.
pub const RETIRED: char = '~';
/// Marks our own descriptors. The recorder replaces the engine's when it is unloaded, and tells
/// them apart by this flag.
pub const OURS: i32 = libc::O_NOATIME;

/// What the name of a dumped file says:
/// `<voice|stream>-<connection>-user-<id>.wav` or `...-video-<ssrc>.y4m`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MediaName {
    /// Received on the connection of a Go Live stream and not on that of the call.
    pub stream: bool,
    pub connection: String,
    pub user: String,
    pub video: bool,
}

impl MediaName {
    /// `None` for anything else, and for video files that are continued in another one.
    pub fn parse(name: &str) -> Option<Self> {
        let (stem, video) = match name.rsplit_once('.')? {
            (stem, "wav") => (stem, false),
            (stem, "y4m") => (stem, true),
            _ => return None,
        };
        let (stream, rest) = match stem.split_once('-')? {
            ("voice", rest) => (false, rest),
            ("stream", rest) => (true, rest),
            _ => return None,
        };
        let (connection, rest) = rest.split_once("-user-")?;
        let user = rest.split('-').next()?;
        let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if stem.contains(RETIRED) || !is_number(user) || video != rest.contains("-video-") {
            return None;
        }
        Some(Self {
            stream,
            connection: connection.to_owned(),
            user: user.to_owned(),
            video,
        })
    }
}

/// `punching` needs a file of ours.
pub fn open(path: &Path, punching: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(punching);
    options.custom_flags(OURS | libc::O_NOFOLLOW).open(path)
}

fn seek(file: &File, offset: u64, whence: i32) -> Option<u64> {
    // SAFETY: only moves the position of our own descriptor, which nothing uses.
    let at = unsafe { libc::lseek(file.as_raw_fd(), offset as libc::off_t, whence) };
    u64::try_from(at).ok()
}

/// Whether nothing of `from..to` was given back.
fn is_whole(file: &File, from: u64, to: u64) -> bool {
    // The end of the file counts as a hole.
    seek(file, from, libc::SEEK_HOLE).is_some_and(|hole| hole >= to)
}

const PAGE: u64 = 4096;

/// Gives the memory of the whole pages in `from..to` back; the file keeps its length. Returns
/// where to go on.
pub fn punch(file: &File, from: u64, to: u64) -> u64 {
    let to = to / PAGE * PAGE;
    if to <= from {
        return from;
    }
    // SAFETY: changes a file of ours that nobody has mapped.
    unsafe {
        libc::fallocate(
            file.as_raw_fd(),
            libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
            from as libc::off_t,
            (to - from) as libc::off_t,
        )
    };
    to
}

/// A growing WAV file with 16-bit samples.
#[derive(Debug)]
pub struct Wav {
    pub file: File,
    pub rate: u32,
    pub channels: u32,
    offset: u64,
    clock: SampleClock,
    last: Vec<u8>,
}

const WAV_HEADER: usize = 44;
/// Largest piece handed out: 85 ms of 48 kHz mono.
const PIECE: usize = 8 << 10;

impl Wav {
    /// `Ok(None)` while the header is not complete. Starts at the end: older sound is late.
    pub fn new(file: File) -> io::Result<Option<Self>> {
        let len = file.metadata()?.len();
        if len < WAV_HEADER as u64 {
            return Ok(None);
        }
        let mut header = [0; WAV_HEADER];
        file.read_exact_at(&mut header, 0)?;
        let number = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| header[at + i]));
        let (channels, bits) = (number(20) >> 16, number(32) >> 16);
        let is_pcm = header.starts_with(b"RIFF")
            && &header[8..16] == b"WAVEfmt "
            && number(20) & 0xFFFF == 1
            && &header[36..40] == b"data";
        let rate = number(24);
        if !is_pcm || bits != 16 || !(1..=8).contains(&channels) || !(1..=384_000).contains(&rate) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not 16-bit PCM"));
        }
        let mut wav = Self {
            file,
            rate,
            channels,
            offset: WAV_HEADER as u64,
            clock: SampleClock::default(),
            last: vec![0; channels as usize * 2],
        };
        wav.offset = wav.whole(len);
        Ok(Some(wav))
    }

    fn frame(&self) -> u64 {
        u64::from(self.channels) * 2
    }

    /// Largest offset up to `len` that ends a sample.
    fn whole(&self, len: u64) -> u64 {
        let start = WAV_HEADER as u64;
        start + len.saturating_sub(start) / self.frame() * self.frame()
    }

    /// Hands out everything new with its time stamp. What is more than a second late is left out.
    pub fn read(&mut self, now_ns: u64, mut take: impl FnMut(u64, &[u8])) -> io::Result<()> {
        let end = self.whole(self.file.metadata()?.len());
        let second = u64::from(self.rate) * self.frame();
        if end < self.offset {
            // Not something the engine does, but then there is nothing to go on with.
            self.offset = end;
            self.clock.reset();
        }
        if end - self.offset > second {
            self.offset = end - second / 10 / self.frame() * self.frame();
            self.clock.reset();
        }
        let mut buffer = [0; PIECE];
        while self.offset < end {
            let room = PIECE as u64 / self.frame() * self.frame();
            let len = (end - self.offset).min(room) as usize;
            let piece = &mut buffer[..len];
            self.file.read_exact_at(piece, self.offset)?;
            self.mend(piece);
            let after = end - self.offset - len as u64;
            let arrived = now_ns.saturating_sub(after * 1_000_000_000 / second);
            let frame = self.frame() as usize;
            let frames = len / frame;
            take(self.clock.stamp(arrived, frames, self.rate), piece);
            self.last.copy_from_slice(&piece[len - frame..]);
            self.offset += len as u64;
        }
        Ok(())
    }

    /// Bridges samples that the recorder gave back before they were read here: a few of them
    /// every now and then, which would crackle.
    fn mend(&self, piece: &mut [u8]) {
        let end = self.offset + piece.len() as u64;
        let data = seek(&self.file, self.offset, libc::SEEK_DATA).unwrap_or(end);
        let frame = self.frame() as usize;
        let lost = (data.min(end) - self.offset) as usize / frame * frame;
        // Samples that were read just before they were given back are fine.
        if lost == 0 || piece[..lost].iter().any(|b| *b != 0) {
            return;
        }
        let sample =
            |bytes: &[u8], at: usize| f32::from(i16::from_le_bytes([bytes[at], bytes[at + 1]]));
        let steps = lost / frame;
        for channel in (0..frame).step_by(2) {
            let from = sample(&self.last, channel);
            let to = if lost < piece.len() {
                sample(piece, lost + channel)
            } else {
                0.0
            };
            for i in 0..steps {
                let part = (i + 1) as f32 / (steps + 1) as f32;
                let value = (from + (to - from) * part) as i16;
                let at = i * frame + channel;
                piece[at..at + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
    }
}

/// A growing file of raw pictures.
#[derive(Debug)]
pub struct Y4m {
    pub file: File,
    pub width: u32,
    pub height: u32,
    header: u64,
    /// Bytes of a picture.
    pub size: usize,
    /// Number of the next picture to hand out. `None` starts at the newest.
    next: Option<u64>,
    last_ts: u64,
    /// Up to where memory was given back.
    released: u64,
}

const FRAME: &[u8] = b"FRAME\n";
/// Pictures handed out at once if several arrived; older ones are left out.
const BURST: u64 = 3;
/// Time between pictures that arrived at once.
const SPACING: u64 = 1_000_000_000 / 60;

/// Width, height and length of the header, `Ok(None)` while it is not complete.
fn y4m_header(start: &[u8]) -> io::Result<Option<(u32, u32, usize)>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "not 4:2:0 YUV4MPEG2");
    let Some(end) = start.iter().position(|b| *b == b'\n') else {
        return if start.len() < 128 {
            Ok(None)
        } else {
            Err(bad())
        };
    };
    let line = std::str::from_utf8(&start[..end]).map_err(|_| bad())?;
    let mut fields = line.split(' ');
    if fields.next() != Some("YUV4MPEG2") {
        return Err(bad());
    }
    let (mut width, mut height) = (0, 0);
    for field in fields {
        if let Some(w) = field.strip_prefix('W') {
            width = w.parse().map_err(|_| bad())?;
        } else if let Some(h) = field.strip_prefix('H') {
            height = h.parse().map_err(|_| bad())?;
        } else if let Some(c) = field.strip_prefix('C')
            // `420p10` and the like have more than one byte per sample.
            && !matches!(c, "420" | "420jpeg" | "420mpeg2" | "420paldv")
        {
            return Err(bad());
        }
    }
    Ok(Some((width, height, end + 1)))
}

impl Y4m {
    /// `Ok(None)` while the header is not complete.
    pub fn new(file: File) -> io::Result<Option<Self>> {
        let mut start = [0; 128];
        let len = file.read_at(&mut start, 0)?;
        let Some((width, height, header)) = y4m_header(&start[..len])? else {
            return Ok(None);
        };
        let format = deck_sunbird::ring::Format::I420 { width, height };
        let size = format
            .unit()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "impossible size"))?;
        Ok(Some(Self {
            file,
            width,
            height,
            header: header as u64,
            size,
            next: None,
            last_ts: 0,
            // The first page has the header.
            released: PAGE,
        }))
    }

    fn stride(&self) -> u64 {
        (FRAME.len() + self.size) as u64
    }

    /// Gives back the memory of everything before the newest picture. Needs a file that was
    /// opened for punching.
    pub fn release(&mut self) -> io::Result<()> {
        let len = self.file.metadata()?.len();
        let count = len.saturating_sub(self.header) / self.stride();
        let newest = self.header + count.saturating_sub(1) * self.stride();
        self.released = punch(&self.file, self.released, newest);
        Ok(())
    }

    /// Forget where reading was; go on with the newest picture then.
    pub fn pause(&mut self) {
        self.next = None;
    }

    /// Offers every new picture as its time stamp and a function that reads it into a buffer of
    /// [`Y4m::size`] bytes, which returns whether that worked.
    pub fn read(
        &mut self,
        now_ns: u64,
        mut take: impl FnMut(u64, &dyn Fn(&mut [u8]) -> bool),
    ) -> io::Result<()> {
        let len = self.file.metadata()?.len();
        let count = len.saturating_sub(self.header) / self.stride();
        let next = self.next.unwrap_or(count.saturating_sub(1));
        let first = next.max(count.saturating_sub(BURST));
        for n in first..count {
            let start = self.header + n * self.stride();
            let arrived = now_ns.saturating_sub((count - 1 - n) * SPACING);
            let ts = arrived.max(self.last_ts + 1);
            take(ts, &|buffer| {
                let mut marker = [0; FRAME.len()];
                self.file.read_exact_at(&mut marker, start).is_ok()
                    && marker == FRAME
                    && self
                        .file
                        .read_exact_at(buffer, start + FRAME.len() as u64)
                        .is_ok()
                    // Afterwards, as the memory may be given back while it is read.
                    && is_whole(&self.file, start, start + self.stride())
            });
            self.last_ts = ts;
        }
        self.next = Some(count);
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use super::*;

    pub fn wav_header(rate: u32, channels: u16) -> Vec<u8> {
        let mut header = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        header.extend(16u32.to_le_bytes());
        header.extend(1u16.to_le_bytes());
        header.extend(channels.to_le_bytes());
        header.extend(rate.to_le_bytes());
        header.extend((rate * u32::from(channels) * 2).to_le_bytes());
        header.extend((channels * 2).to_le_bytes());
        header.extend(16u16.to_le_bytes());
        header.extend(b"data\0\0\0\0");
        header
    }

    /// In memory, as the real ones are; not every file system has holes.
    pub fn folder() -> tempfile::TempDir {
        tempfile::tempdir_in("/dev/shm").unwrap()
    }

    #[test]
    fn names_say_what_a_file_is() {
        let id = "200000000000000001";
        let parse = |name: String| MediaName::parse(&name).map(|n| (n.stream, n.video, n.user));
        let user = || id.to_owned();
        assert_eq!(
            parse(format!("voice-1-user-{id}.wav")),
            Some((false, false, user()))
        );
        assert_eq!(
            parse(format!("voice-1-user-{id}-2.wav")),
            Some((false, false, user()))
        );
        assert_eq!(
            parse(format!("stream-12-user-{id}-video-1_77.y4m")),
            Some((true, true, user()))
        );
        for other in [
            format!("stream-12-user-{id}-video-77~3.y4m"),
            format!("stream-12-user-{id}.y4m"),
            format!("other-12-user-{id}.wav"),
            "voice-1-user-x.wav".into(),
            "lock".into(),
        ] {
            assert_eq!(parse(other), None);
        }
        let name = MediaName::parse(&format!("stream-1-2-user-{id}.wav")).unwrap();
        assert_eq!(name.connection, "1-2");
    }

    #[test]
    fn sound_is_read_while_it_grows() {
        let dir = folder();
        let path = dir.path().join("a.wav");
        let mut engine = File::create(&path).unwrap();
        engine.write_all(&wav_header(48_000, 1)[..20]).unwrap();
        assert!(Wav::new(open(&path, false).unwrap()).unwrap().is_none());
        engine.write_all(&wav_header(48_000, 1)[20..]).unwrap();
        engine.write_all(&[9; 960]).unwrap();
        let mut wav = Wav::new(open(&path, false).unwrap()).unwrap().unwrap();
        assert_eq!((wav.rate, wav.channels), (48_000, 1));
        let read = |wav: &mut Wav, now| {
            let mut got: Vec<u8> = Vec::new();
            wav.read(now, |_, piece| got.extend(piece)).unwrap();
            got
        };
        assert!(read(&mut wav, 0).is_empty(), "what was there is old");
        let samples: Vec<u8> = (0..30_001u32).map(|i| (i % 250) as u8 + 1).collect();
        engine.write_all(&samples).unwrap();
        assert!(
            read(&mut wav, 1 << 40) == samples[..30_000],
            "whole samples"
        );
        engine.write_all(&[7; 200_001]).unwrap();
        let late = read(&mut wav, 1 << 40);
        assert_eq!(late.len(), 9_600, "only the last tenth of a second");

        std::fs::write(&path, b"RIFF0000WAVEfmt 0000000000000000000000000000000").unwrap();
        assert!(Wav::new(open(&path, false).unwrap()).is_err());
    }

    #[test]
    fn a_small_hole_in_sound_is_bridged() {
        let dir = folder();
        let path = dir.path().join("a.wav");
        let mut engine = File::create(&path).unwrap();
        engine.write_all(&wav_header(48_000, 1)).unwrap();
        let mut wav = Wav::new(open(&path, false).unwrap()).unwrap().unwrap();
        let level = 1000i16.to_le_bytes();
        let mut write = |bytes: usize| engine.write_all(&level.repeat(bytes / 2)).unwrap();
        write(4096 - 44 - 96);
        wav.read(0, |_, _| {}).unwrap();
        write(960);
        punch(&open(&path, true).unwrap(), 0, 4096);
        wav.read(0, |_, piece| {
            let samples = piece.as_chunks::<2>().0;
            assert_eq!(samples.len(), 480);
            for s in samples {
                assert!((998..=1000).contains(&i16::from_le_bytes(*s)));
            }
        })
        .unwrap();
        // Silence that the engine wrote stays.
        engine.write_all(&[0; 960]).unwrap();
        wav.read(0, |_, piece| assert!(piece.iter().all(|b| *b == 0)))
            .unwrap();
    }

    #[test]
    fn pictures_are_read_whole_or_not_at_all() {
        let dir = folder();
        let path = dir.path().join("a.y4m");
        let mut engine = File::create(&path).unwrap();
        engine
            .write_all(b"YUV4MPEG2 W63 H33 F30:1 Ip A1:1 C420jpeg\n")
            .unwrap();
        let mut video = Y4m::new(open(&path, false).unwrap()).unwrap().unwrap();
        assert_eq!((video.width, video.height), (63, 33));
        assert_eq!(video.size, 63 * 33 + 2 * 32 * 17);
        let size = video.size;
        let mut write = |n: u8| {
            engine.write_all(FRAME).unwrap();
            engine.write_all(&vec![n; size]).unwrap();
        };
        let mut read = |now| {
            let mut got = Vec::new();
            let mut stamps = Vec::new();
            video
                .read(now, |ts, fill| {
                    let mut picture = vec![0; size];
                    stamps.push(ts);
                    got.push(fill(&mut picture).then(|| picture[0]));
                    assert!(picture.windows(2).all(|p| p[0] == p[1]));
                })
                .unwrap();
            assert!(stamps.is_sorted_by(|a, b| a < b));
            got
        };
        for n in 1..=5 {
            write(n);
        }
        assert_eq!(read(1_000_000_000), [Some(5)], "starts with the newest");
        assert_eq!(read(1_000_000_000), []);
        for n in 6..=10 {
            write(n);
        }
        assert_eq!(read(1_000_000_001), [Some(8), Some(9), Some(10)]);
        let mut other = Y4m::new(open(&path, true).unwrap()).unwrap().unwrap();
        other.release().unwrap();
        let used = std::os::unix::fs::MetadataExt::blocks(&other.file.metadata().unwrap()) * 512;
        assert!(used <= size as u64 + 3 * PAGE, "{used}");
        other
            .read(1, |_, fill| {
                assert!(fill(&mut vec![0; size]), "the newest stays")
            })
            .unwrap();
        write(11);
        let len = std::fs::metadata(&path).unwrap().len();
        punch(&open(&path, true).unwrap(), 0, len);
        assert_eq!(read(2_000_000_000), [None]);
    }

    #[test]
    fn unknown_video_is_refused() {
        assert!(y4m_header(b"YUV4MPEG2 W4").unwrap().is_none());
        assert!(y4m_header(b"YUV4MPEG2 W4 H4 C420p10\n").is_err());
        assert!(y4m_header(b"RIFF\n").is_err());
        assert!(y4m_header(&[b'x'; 128]).is_err());
        assert_eq!(
            y4m_header(b"YUV4MPEG2 H2 W4\nFRAME").unwrap(),
            Some((4, 2, 16))
        );
    }
}
