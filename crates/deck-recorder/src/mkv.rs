//! The few bits of Matroska needed to talk to ffmpeg.
//!
//! Matroska goes in both directions: raw pictures and sound go to ffmpeg's standard input as one
//! Matroska stream ([`feed_header`], [`feed_block`]), and for the replay buffer ffmpeg's encoded
//! output comes back as another ([`Demuxer`]), which [`ClusterWriter`] turns into files.

use crate::pacing::FrameRate;
use std::io::{self, Read, Seek, Write};
use std::time::Duration;

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const CLUSTER: u32 = 0x1F43_B675;
const TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const REFERENCE: u32 = 0xFB;

/// Longest element read into memory; anything larger is damaged.
const MAX_ELEMENT: u64 = 256 << 20;
const UNKNOWN_SIZE: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

fn put_id(out: &mut Vec<u8>, id: u32) {
    let bytes = id.to_be_bytes();
    let skip = bytes.iter().take_while(|b| **b == 0).count();
    out.extend_from_slice(&bytes[skip..]);
}

fn put_size(out: &mut Vec<u8>, size: u64) {
    out.extend_from_slice(&(size | 1 << 56).to_be_bytes());
}

fn put(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    put_id(out, id);
    put_size(out, body.len() as u64);
    out.extend_from_slice(body);
}

fn put_uint(out: &mut Vec<u8>, id: u32, value: u64) {
    put(out, id, &value.to_be_bytes());
}

/// The start of a file up to where the track list goes.
fn file_start(nanos_per_tick: u64) -> Vec<u8> {
    let mut ebml = Vec::new();
    for (id, value) in [(0x4286, 1), (0x42F7, 1), (0x42F2, 4), (0x42F3, 8)] {
        put_uint(&mut ebml, id, value);
    }
    put(&mut ebml, 0x4282, b"matroska");
    put_uint(&mut ebml, 0x4287, 4);
    put_uint(&mut ebml, 0x4285, 2);
    let mut info = Vec::new();
    put_uint(&mut info, TIMESTAMP_SCALE, nanos_per_tick);
    put(&mut info, 0x4D80, b"rizzy-deck");
    put(&mut info, 0x5741, b"rizzy-deck");

    let mut out = Vec::new();
    put(&mut out, EBML, &ebml);
    put_id(&mut out, SEGMENT);
    // Clusters follow until the stream ends.
    out.extend_from_slice(&UNKNOWN_SIZE);
    put(&mut out, INFO, &info);
    out
}

/// The video of a raw stream: NV12 without padding, so both sides are even.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawVideo {
    pub width: u32,
    pub height: u32,
    pub rate: FrameRate,
}

/// The start of a raw stream: track 1 is the video, if there is one, and the tracks after it are
/// 48 kHz stereo sound as 32-bit floats. Times are in microseconds.
pub(crate) fn feed_header(video: Option<RawVideo>, audio_tracks: usize) -> Vec<u8> {
    let mut tracks = Vec::new();
    let mut add = |kind: u64, codec: &[u8], number: u64, more: &dyn Fn(&mut Vec<u8>)| {
        let mut entry = Vec::new();
        put_uint(&mut entry, 0xD7, number);
        put_uint(&mut entry, 0x73C5, number);
        put_uint(&mut entry, 0x83, kind);
        put_uint(&mut entry, 0x9C, 0);
        put(&mut entry, 0x86, codec);
        more(&mut entry);
        put(&mut tracks, TRACK_ENTRY, &entry);
    };
    let mut number = 1;
    if let Some(RawVideo {
        width,
        height,
        rate,
    }) = video
    {
        add(1, b"V_UNCOMPRESSED", number, &|entry| {
            // BT.709, limited range, chroma at the left and halfway between two rows.
            let mut color = Vec::new();
            for (id, value) in [
                (0x55B1, 1),
                (0x55B9, 1),
                (0x55BA, 1),
                (0x55BB, 1),
                (0x55B7, 1),
                (0x55B8, 2),
            ] {
                put_uint(&mut color, id, value);
            }
            let mut video = Vec::new();
            put_uint(&mut video, 0xB0, width.into());
            put_uint(&mut video, 0xBA, height.into());
            put(&mut video, 0x2EB524, b"NV12");
            put(&mut video, 0x55B0, &color);
            put_uint(entry, 0x23E383, rate.interval().as_nanos() as u64);
            put(entry, 0xE0, &video);
        });
        number += 1;
    }
    for _ in 0..audio_tracks {
        add(2, b"A_PCM/FLOAT/IEEE", number, &|entry| {
            let mut audio = Vec::new();
            put(&mut audio, 0xB5, &48_000f64.to_be_bytes());
            put_uint(&mut audio, 0x9F, 2);
            put_uint(&mut audio, 0x6264, 32);
            put(entry, 0xE1, &audio);
        });
        number += 1;
    }
    let mut out = file_start(1000);
    put(&mut out, TRACKS, &tracks);
    out
}

/// Writes one frame or run of samples of a raw stream. Every one is a cluster of its own, as the
/// times within a cluster reach no further than 32 ms at this precision.
pub(crate) fn feed_block(
    out: &mut impl Write,
    track: u8,
    at: Duration,
    data: &[u8],
) -> io::Result<()> {
    let mut head = Vec::with_capacity(48);
    put_id(&mut head, CLUSTER);
    // The timestamp element takes 17 bytes, and the block 13 besides its data.
    put_size(&mut head, data.len() as u64 + 17 + 13);
    put_uint(&mut head, TIMESTAMP, at.as_micros() as u64);
    put_id(&mut head, SIMPLE_BLOCK);
    put_size(&mut head, data.len() as u64 + 4);
    head.extend_from_slice(&[0x80 | track, 0, 0, 0x80]);
    out.write_all(&head)?;
    out.write_all(data)
}

/// One encoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Packet {
    pub track: u8,
    /// When it is shown or heard, in milliseconds.
    pub at_ms: u64,
    pub key: bool,
    pub data: Vec<u8>,
}

/// What [`Demuxer`] finds.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Item {
    /// The whole track list, ready to be copied into another file.
    Tracks(Vec<u8>),
    Packet(Packet),
}

/// Reads a Matroska stream with millisecond times, also while it is being written.
pub(crate) struct Demuxer<R> {
    input: R,
    cluster_ms: u64,
}

impl<R: Read> Demuxer<R> {
    pub fn new(input: R) -> Self {
        Self {
            input,
            cluster_ms: 0,
        }
    }

    /// `Ok(None)` at a clean end; an error if the data stops inside an element.
    pub fn next(&mut self) -> io::Result<Option<Item>> {
        loop {
            let Some(id) = self.id()? else {
                return Ok(None);
            };
            let size = self.size()?;
            if matches!(id, SEGMENT | CLUSTER) {
                // Their children are read as if they were on the same level.
                continue;
            }
            let body = self.body(size)?;
            match id {
                TRACKS => {
                    let mut whole = Vec::with_capacity(body.len() + 12);
                    put(&mut whole, TRACKS, &body);
                    return Ok(Some(Item::Tracks(whole)));
                }
                TIMESTAMP => {
                    self.cluster_ms = body.iter().fold(0, |acc, b| acc << 8 | u64::from(*b));
                }
                SIMPLE_BLOCK if body.len() > 4 => {
                    let key = body[3] & 0x80 != 0;
                    return Ok(Some(self.packet(&body, key)));
                }
                BLOCK_GROUP => {
                    if let Some(block) = child(&body, BLOCK)
                        && block.len() > 4
                    {
                        let key = child(&body, REFERENCE).is_none();
                        return Ok(Some(self.packet(block, key)));
                    }
                }
                _ => {}
            }
        }
    }

    fn packet(&self, block: &[u8], key: bool) -> Item {
        let relative = i64::from(i16::from_be_bytes([block[1], block[2]]));
        Item::Packet(Packet {
            // Numbers above 126 take more bytes; there are never that many tracks here.
            track: block[0] & 0x7F,
            at_ms: self.cluster_ms.saturating_add_signed(relative),
            key,
            data: block[4..].to_vec(),
        })
    }

    fn id(&mut self) -> io::Result<Option<u32>> {
        let mut first = [0u8];
        loop {
            match self.input.read(&mut first) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let extra = first[0].leading_zeros() as usize;
        if extra > 3 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut rest = [0u8; 3];
        self.input.read_exact(&mut rest[..extra])?;
        let id = rest[..extra]
            .iter()
            .fold(u32::from(first[0]), |acc, b| acc << 8 | u32::from(*b));
        Ok(Some(id))
    }

    fn size(&mut self) -> io::Result<u64> {
        let mut first = [0u8];
        self.input.read_exact(&mut first)?;
        let extra = first[0].leading_zeros() as usize;
        if extra > 7 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut rest = [0u8; 7];
        self.input.read_exact(&mut rest[..extra])?;
        let head = u64::from(first[0]) & ((1u64 << (7 - extra)) - 1);
        Ok(rest[..extra]
            .iter()
            .fold(head, |acc, b| acc << 8 | u64::from(*b)))
    }

    fn body(&mut self, size: u64) -> io::Result<Vec<u8>> {
        if size > MAX_ELEMENT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut body = vec![0u8; size as usize];
        self.input.read_exact(&mut body)?;
        Ok(body)
    }
}

fn child(body: &[u8], want: u32) -> Option<&[u8]> {
    let mut demuxer = Demuxer::new(body);
    while let Ok(Some(id)) = demuxer.id() {
        let size = usize::try_from(demuxer.size().ok()?).ok()?;
        let data = demuxer.input.get(..size)?;
        if id == want {
            return Some(data);
        }
        demuxer.input = &demuxer.input[size..];
    }
    None
}

/// How many frames of a track are in a file, which may stop anywhere. Reads only their headers.
pub(crate) fn count_frames(file: impl Read + Seek, track: u8) -> io::Result<u64> {
    let mut demuxer = Demuxer::new(file);
    let mut count = 0;
    let end = demuxer.input.seek(io::SeekFrom::End(0))?;
    demuxer.input.rewind()?;
    loop {
        // An unfinished element at the end is no frame.
        let Ok(Some(id)) = demuxer.id() else {
            return Ok(count);
        };
        let Ok(size) = demuxer.size() else {
            return Ok(count);
        };
        if matches!(id, SEGMENT | CLUSTER) {
            continue;
        }
        if demuxer.input.stream_position()?.saturating_add(size) > end {
            return Ok(count);
        }
        match id {
            SIMPLE_BLOCK if size > 4 => {
                let mut number = [0u8];
                demuxer.input.read_exact(&mut number)?;
                count += u64::from(number[0] & 0x7F == track);
                demuxer.input.seek_relative(size as i64 - 1)?;
            }
            BLOCK_GROUP => {
                let body = demuxer.body(size)?;
                let number = child(&body, BLOCK).and_then(|block| block.first());
                count += u64::from(number.is_some_and(|number| number & 0x7F == track));
            }
            _ => demuxer.input.seek_relative(size as i64)?,
        }
    }
}

/// Writes packets into a file, which can be played however much of it was written.
pub(crate) struct ClusterWriter<W> {
    out: W,
    start_ms: u64,
    cluster: Vec<u8>,
}

impl<W: Write> ClusterWriter<W> {
    /// `tracks` is what [`Item::Tracks`] gave.
    pub fn new(mut out: W, tracks: &[u8]) -> io::Result<Self> {
        out.write_all(&file_start(1_000_000))?;
        out.write_all(tracks)?;
        Ok(Self {
            out,
            start_ms: 0,
            cluster: Vec::new(),
        })
    }

    pub fn write(&mut self, track: u8, at_ms: u64, key: bool, data: &[u8]) -> io::Result<()> {
        // Players find their way by clusters, so make a new one now and then.
        const LONGEST_MS: i64 = 5000;
        let relative = at_ms as i64 - self.start_ms as i64;
        if !self.cluster.is_empty() && !(-LONGEST_MS..LONGEST_MS).contains(&relative) {
            self.flush()?;
        }
        if self.cluster.is_empty() {
            self.start_ms = at_ms;
            put_uint(&mut self.cluster, TIMESTAMP, at_ms);
        }
        let relative = (at_ms as i64 - self.start_ms as i64) as i16;
        put_id(&mut self.cluster, SIMPLE_BLOCK);
        put_size(&mut self.cluster, data.len() as u64 + 4);
        self.cluster.push(0x80 | track);
        self.cluster.extend_from_slice(&relative.to_be_bytes());
        self.cluster.push(if key { 0x80 } else { 0 });
        self.cluster.extend_from_slice(data);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut head = Vec::with_capacity(12);
        put_id(&mut head, CLUSTER);
        put_size(&mut head, self.cluster.len() as u64);
        self.out.write_all(&head)?;
        self.out.write_all(&self.cluster)?;
        self.cluster.clear();
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<W> {
        if !self.cluster.is_empty() {
            self.flush()?;
        }
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(data: &[u8]) -> Vec<Item> {
        let mut demuxer = Demuxer::new(data);
        std::iter::from_fn(|| demuxer.next().unwrap()).collect()
    }

    #[test]
    fn packets_round_trip() {
        let mut tracks = Vec::new();
        put(&mut tracks, TRACKS, b"\xAE\x81\x00");
        let mut writer = ClusterWriter::new(Vec::new(), &tracks).unwrap();
        // Frames that are shown in another order than they are stored in, and a long gap.
        let packets = [
            (1, 1000, true, b"key".to_vec()),
            (1, 1066, false, b"later".to_vec()),
            (1, 1033, false, b"between".to_vec()),
            (2, 990, true, b"sound".to_vec()),
            (2, 90_000, true, b"end".to_vec()),
        ];
        for (track, at, key, data) in &packets {
            writer.write(*track, *at, *key, data).unwrap();
        }
        let file = writer.finish().unwrap();
        let mut items = read_all(&file).into_iter();
        assert_eq!(items.next(), Some(Item::Tracks(tracks)));
        let got: Vec<_> = items
            .map(|item| match item {
                Item::Packet(p) => (p.track, p.at_ms, p.key, p.data),
                Item::Tracks(_) => panic!("only one track list"),
            })
            .collect();
        assert_eq!(got, packets);
    }

    #[test]
    fn frames_of_a_file_that_stops_anywhere_are_counted() {
        let mut tracks = Vec::new();
        put(&mut tracks, TRACKS, b"\xAE\x81\x00");
        let mut writer = ClusterWriter::new(Vec::new(), &tracks).unwrap();
        for n in 0..5 {
            writer.write(1, n * 33, n == 0, &[7; 100]).unwrap();
            writer.write(2, n * 33, true, &[7; 10]).unwrap();
        }
        let file = writer.finish().unwrap();
        let count = |file: &[u8], track| count_frames(io::Cursor::new(file), track).unwrap();
        assert_eq!(
            (count(&file, 1), count(&file, 2), count(&file, 3)),
            (5, 5, 0)
        );
        // The last picture is not all there.
        assert_eq!(count(&file[..file.len() - 40], 1), 4);
        assert_eq!(count(&file[..5], 1), 0);
        assert_eq!(count(&[], 1), 0);
    }

    #[test]
    fn feed_blocks_have_the_right_size() {
        let mut out = feed_header(
            Some(RawVideo {
                width: 4,
                height: 2,
                rate: FrameRate::FPS_30,
            }),
            2,
        );
        feed_block(&mut out, 1, Duration::from_micros(77), &[9; 12]).unwrap();
        feed_block(&mut out, 3, Duration::from_secs(9), &[1; 8]).unwrap();
        let items = read_all(&out);
        assert!(matches!(&items[0], Item::Tracks(t) if t.windows(4).any(|w| w == b"NV12")));
        assert!(
            matches!(&items[1], Item::Packet(p) if (p.track, p.at_ms, p.data.len()) == (1, 77, 12))
        );
        assert!(matches!(&items[2], Item::Packet(p) if (p.track, p.at_ms) == (3, 9_000_000)));
    }

    #[test]
    fn damaged_input_ends_without_panicking() {
        let mut writer = ClusterWriter::new(Vec::new(), &[]).unwrap();
        writer.write(1, 0, true, &[7; 300]).unwrap();
        let whole = writer.finish().unwrap();
        for cut in 0..whole.len() {
            let mut demuxer = Demuxer::new(&whole[..cut]);
            while let Ok(Some(_)) = demuxer.next() {}
        }
        assert!(Demuxer::new(&[0u8; 64][..]).next().is_err());
    }
}
