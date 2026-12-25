//! Finds when somebody speaks, with the rules of the author's call recorder.

use super::Stereo;
use crate::timeline::SAMPLE_RATE;

const WINDOW_MS: u64 = 20;
const WINDOW: usize = (SAMPLE_RATE as u64 * WINDOW_MS / 1000) as usize;
/// Shortest pause that ends a stretch of speech.
const PAUSE_MS: u64 = 700;
/// Shorter noises than this, apart from any other sound, are clicks.
const MIN_SOUND_MS: u64 = 60;
const CLICK_GAP_MS: u64 = 100;

/// The volume of a track in windows of 20 ms: 180 kB for an hour.
#[derive(Debug, Clone, Default)]
pub(crate) struct SpeechLog {
    levels: Vec<i8>,
    sum: f64,
    count: usize,
}

impl SpeechLog {
    /// Adds the sound that begins at this sample of the recording. What is left out is silent.
    pub fn push(&mut self, at: u64, samples: &[Stereo]) {
        let window = (at / WINDOW as u64) as usize;
        if window > self.levels.len() {
            self.levels.resize(window, -100);
            (self.sum, self.count) = (0.0, 0);
        }
        for [left, right] in samples {
            let mono = f64::from((left + right) / 2.0);
            self.sum += mono * mono;
            self.count += 1;
            if self.count == WINDOW {
                let level = 10.0 * (self.sum / WINDOW as f64).log10();
                self.levels.push(level.max(-100.0).round() as i8);
                (self.sum, self.count) = (0.0, 0);
            }
        }
    }

    /// The stretches of speech as start and end in milliseconds.
    pub fn speech(&self) -> Vec<(u64, u64)> {
        find_speech(&self.levels)
    }
}

/// Steady background level in dBFS: a low percentile, so that speech does not raise it. Digital
/// silence is left out; `None` if there is too little sound to tell.
fn noise_floor(levels: &[i8]) -> Option<i8> {
    let mut heard: Vec<i8> = levels
        .iter()
        .copied()
        .filter(|level| *level > -70)
        .collect();
    if heard.len() < 25 {
        return None;
    }
    let index = heard.len() / 10;
    Some(*heard.select_nth_unstable(index).1)
}

fn find_speech(levels: &[i8]) -> Vec<(u64, u64)> {
    const SECOND: usize = 1000 / WINDOW_MS as usize;
    let overall = noise_floor(levels);
    // Start, end, and how much within is loud.
    let mut sounds: Vec<(u64, u64, u64)> = Vec::new();
    for (second, block) in levels.chunks(SECOND).enumerate() {
        let first = second * SECOND;
        let near = first.saturating_sub(5 * SECOND)..levels.len().min(first + 6 * SECOND);
        // The upper bound keeps steady loud sound, such as music, from passing for noise.
        let threshold = noise_floor(&levels[near])
            .or(overall)
            .map_or(-50, |floor| floor.saturating_add(9).clamp(-55, -40));
        for (i, level) in block.iter().enumerate() {
            if *level < threshold {
                continue;
            }
            let start = (first + i) as u64 * WINDOW_MS;
            let end = start + WINDOW_MS;
            match sounds.last_mut() {
                Some(sound) if start - sound.1 < CLICK_GAP_MS => {
                    sound.1 = end;
                    sound.2 += WINDOW_MS;
                }
                _ => sounds.push((start, end, WINDOW_MS)),
            }
        }
    }
    // Clicks go first, or that of a push-to-talk key would begin the speech after it.
    let mut speech: Vec<(u64, u64)> = Vec::new();
    for (start, end, loud) in sounds {
        if loud < MIN_SOUND_MS {
            continue;
        }
        match speech.last_mut() {
            Some(last) if start - last.1 < PAUSE_MS => last.1 = end,
            _ => speech.push((start, end)),
        }
    }
    speech
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(ms: usize, volume: f32) -> Vec<Stereo> {
        (0..ms * 48)
            .map(|i| [(i as f32 * 0.1).sin() * volume; 2])
            .collect()
    }

    #[test]
    fn finds_speech_between_pauses_and_ignores_clicks() {
        let mut log = SpeechLog::default();
        let at = |ms: u64| ms * 48;
        log.push(at(1000), &tone(500, 0.3));
        log.push(at(1500), &tone(300, 0.0));
        log.push(at(1800), &tone(400, 0.3));
        // Nothing arrives for a while, then a click, then more speech.
        log.push(at(4000), &tone(20, 0.3));
        log.push(at(4020), &tone(980, 0.0));
        log.push(at(6000), &tone(1000, 0.3));
        assert_eq!(log.speech(), [(1000, 2200), (6000, 7000)]);
        assert!(SpeechLog::default().speech().is_empty());
    }

    #[test]
    fn hiss_is_not_speech() {
        let mut log = SpeechLog::default();
        log.push(0, &tone(3000, 0.006));
        log.push(3000 * 48, &tone(1000, 0.3));
        log.push(4000 * 48, &tone(3000, 0.006));
        assert_eq!(log.speech(), [(3000, 4000)]);
    }
}
