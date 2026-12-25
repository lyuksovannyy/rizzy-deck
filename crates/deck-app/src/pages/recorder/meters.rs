//! How loud a source of sound is right now.

use crate::services::Media;
use deck_core::flume::RecvTimeoutError;
use deck_core::media::SourceId;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The level at the left end of a meter.
const FLOOR_DB: f32 = -60.0;
/// How fast a meter falls, for every time it is read.
const DECAY: f32 = 0.8;

#[derive(Default)]
struct Shared {
    /// The highest sample since the last reading, as its bits.
    peak: AtomicU32,
    ended: AtomicBool,
    error: Mutex<Option<String>>,
}

/// Listens to a source on a thread of its own until it is dropped.
pub struct Meter {
    shared: Arc<Shared>,
    shown: f32,
}

impl Meter {
    pub fn new(media: &Media, id: &SourceId) -> Self {
        let shared = Arc::<Shared>::default();
        let (media, id, thread) = (media.clone(), id.clone(), shared.clone());
        let spawned = std::thread::Builder::new()
            .name("recorder meter".into())
            .spawn(move || listen(&media, &id, &thread));
        if let Err(error) = spawned {
            log::error!("no thread for a meter: {error}");
        }
        Self { shared, shown: 0.0 }
    }

    /// Takes the newest level. Returns whether the meter looks different then.
    pub fn update(&mut self) -> bool {
        let peak = f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed));
        let falling = self.shown * DECAY;
        let level = if peak > falling { peak } else { falling };
        let level = if level < 1e-4 { 0.0 } else { level };
        let changed = (level - self.shown).abs() > 1e-4;
        self.shown = level;
        changed
    }

    /// The level with a volume applied, from 0 to 1 on a scale of decibels.
    pub fn level(&self, gain: f32) -> f32 {
        scale(self.shown * gain)
    }

    /// Why nothing can be heard.
    pub fn error(&self) -> Option<String> {
        let error = self.shared.error.lock();
        error.unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::Relaxed);
    }
}

fn scale(peak: f32) -> f32 {
    if peak <= 0.0 {
        return 0.0;
    }
    (1.0 - 20.0 * peak.log10() / FLOOR_DB).clamp(0.0, 1.0)
}

fn listen(media: &Media, id: &SourceId, shared: &Shared) {
    const RETRY: Duration = Duration::from_secs(2);
    const TICK: Duration = Duration::from_millis(100);
    let ended = || shared.ended.load(Ordering::Relaxed);
    let report = |error: Option<String>| {
        *shared.error.lock().unwrap_or_else(PoisonError::into_inner) = error;
    };
    while !ended() {
        match media.open_audio(id) {
            Ok(stream) => {
                report(None);
                loop {
                    match stream.items().recv_timeout(TICK) {
                        Ok(chunk) => {
                            let samples = chunk.samples().iter();
                            let peak = samples.fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
                            // Bits of positive numbers are in the order of the numbers.
                            shared.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    if ended() {
                        return;
                    }
                }
            }
            Err(error) => report(Some(error.to_string())),
        }
        let mut waited = Duration::ZERO;
        while waited < RETRY && !ended() {
            std::thread::sleep(TICK);
            waited += TICK;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_is_in_decibels() {
        assert_eq!(scale(0.0), 0.0);
        assert_eq!(scale(1.0), 1.0);
        assert_eq!(scale(4.0), 1.0);
        assert!((scale(0.001) - 0.0).abs() < 1e-5);
        assert!((scale(10.0_f32.powf(-1.5)) - 0.5).abs() < 1e-5);
    }
}
