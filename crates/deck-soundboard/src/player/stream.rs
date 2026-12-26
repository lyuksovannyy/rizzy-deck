//! Long sounds: a thread per playing target decodes ahead of the renderer through a lock-free ring.

use super::voice::{Control, Envelope, VoiceShared};
use crate::decode::{DecodeError, SoundReader, guard};
use crate::resample::STEREO;
use rtrb::{Consumer, Producer, RingBuffer};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// Everything a decoder thread needs.
pub(super) struct StreamJob {
    pub(super) file: PathBuf,
    pub(super) sample_rate: u32,
    pub(super) start: Duration,
    pub(super) end: Option<Duration>,
    pub(super) envelope: Envelope,
    pub(super) voice: Arc<VoiceShared>,
    /// Frames the ring holds.
    pub(super) buffer: usize,
}

/// The renderer's end of a stream.
pub(super) struct StreamSource {
    ring: Consumer<f32>,
    ended: Arc<AtomicBool>,
    /// Frames to collect before playing, at the start and after running dry.
    prebuffer: usize,
    primed: bool,
}

/// What a source could deliver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Read {
    pub(super) frames: usize,
    /// There is no more after these.
    pub(super) ended: bool,
    /// The decoder is late: the missing frames come after a pause.
    pub(super) underrun: bool,
}

impl StreamSource {
    /// Fills `out` with as much as is ready. Real-time safe.
    pub(super) fn read(&mut self, out: &mut [f32]) -> Read {
        // Read before the ring, so that everything pushed before the end is seen.
        let ended = self.ended.load(Ordering::Acquire);
        let ready = self.ring.slots() / STEREO;
        if !self.primed {
            if ready < self.prebuffer && !ended {
                return Read {
                    frames: 0,
                    ended: false,
                    underrun: false,
                };
            }
            self.primed = true;
        }
        let want = out.len() / STEREO;
        let frames = want.min(ready);
        // Whole frames, so a side can never slip to the other one.
        let (_, _) = self.ring.pop_partial_slice(&mut out[..frames * STEREO]);
        let dry = frames < want;
        if dry && !ended {
            self.primed = false;
        }
        Read {
            frames,
            ended: ended && ready <= want,
            underrun: dry && !ended,
        }
    }
}

/// Tells the renderer that nothing more will come, however the thread ends.
struct EndMark(Arc<AtomicBool>);

impl Drop for EndMark {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Starts decoding.
pub(super) fn spawn(job: StreamJob) -> std::io::Result<StreamSource> {
    let buffer = job.buffer.max(1_024);
    let (tx, ring) = RingBuffer::new(buffer * STEREO);
    let ended = Arc::new(AtomicBool::new(false));
    let mark = EndMark(ended.clone());
    // A tenth of a second at most: the delay of a long sound that is not in memory.
    let prebuffer = (buffer / 4).min(job.sample_rate as usize / 10);
    thread::Builder::new()
        .name("soundboard-stream".into())
        .spawn(move || {
            let _mark = mark;
            let result = guard(&job.file, || decode(&job, tx));
            if let Err(error) = result {
                log::warn!("a sound stopped: {error}");
                *job.voice.error.lock() = Some(error.to_string());
            }
        })?;
    Ok(StreamSource {
        ring,
        ended,
        prebuffer,
        primed: false,
    })
}

fn decode(job: &StreamJob, mut tx: Producer<f32>) -> Result<(), DecodeError> {
    let mut reader = SoundReader::open_range(&job.file, job.sample_rate, job.start, job.end)?;
    // The last frames are held back until the end is known, because their gain depends on it.
    let tail = job.envelope.tail() as usize * STEREO;
    let mut held: Vec<f32> = Vec::new();
    for pass in 0.. {
        let mut position = 0u64;
        while let Some(block) = reader.next_block()? {
            held.extend_from_slice(block);
            let Some(ready) = held.len().checked_sub(tail).filter(|&n| n > 0) else {
                continue;
            };
            job.envelope.apply(&mut held[..ready], position, None, pass);
            if !push(&mut tx, &held[..ready], job) {
                return Ok(());
            }
            position += (ready / STEREO) as u64;
            held.drain(..ready);
        }
        let length = position + (held.len() / STEREO) as u64;
        if length == 0 {
            return Err(DecodeError::Empty(job.file.clone()));
        }
        job.voice.length.store(length, Ordering::Relaxed);
        job.envelope.apply(&mut held, position, Some(length), pass);
        if !push(&mut tx, &held, job) || !job.envelope.looped {
            return Ok(());
        }
        held.clear();
        reader.rewind()?;
    }
    Ok(())
}

/// Waits for room as needed. Returns `false` once nobody listens any more.
fn push(tx: &mut Producer<f32>, mut samples: &[f32], job: &StreamJob) -> bool {
    let quarter = Duration::from_secs_f64(job.buffer as f64 / f64::from(job.sample_rate) / 4.0);
    let nap = quarter.min(Duration::from_millis(50));
    loop {
        if tx.is_abandoned() || job.voice.control() == Control::Kill {
            return false;
        }
        samples = tx.push_partial_slice(samples).1;
        if samples.is_empty() {
            return true;
        }
        thread::sleep(nap);
    }
}
