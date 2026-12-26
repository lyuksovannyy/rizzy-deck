//! Playing recordings: what reads their files, and where their sound goes.
//!
//! A [`Player`] belongs to whoever shows its pictures, not to this service. What it plays never goes through
//! the mixer of the user, where it would be seen, saved and recorded: it has a sound output of its own.
//!
//! To be written (package 2): that output. Until then [`PlaybackSystem::system`] plays without sound.

use super::state::{ServiceError, ServiceId, lock};
use super::{Services, sentence};
use deck_core::settings::{Section, SettingDescriptor};
use deck_recorder::takes::{
    Arrangement, FfmpegMedia, LayoutMode, Media, OnPictures, Player, SOUND_RATE, SoundMaker,
    SoundOut, Take,
};
use deck_recorder::{Ffmpeg, RecorderError, RecorderSettings};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Gives what reads the files. It may look for ffmpeg, which takes a moment, and is asked again for every
/// recording, as the user may have installed it meanwhile.
pub type MediaMaker = Arc<dyn Fn() -> Result<Arc<dyn Media>, RecorderError> + Send + Sync>;

/// What playing needs from the system.
#[derive(Clone)]
pub struct PlaybackSystem {
    /// Reads the files.
    pub media: MediaMaker,
    /// Opens the sound output.
    pub sound: SoundMaker,
}

impl PlaybackSystem {
    /// ffmpeg, as the settings of the recorder say.
    pub fn system(services: &Services) -> Self {
        let settings = services.settings.clone();
        // The one that was found, and the path in the settings with which it was.
        let found: Mutex<Option<(Option<PathBuf>, Ffmpeg)>> = Mutex::default();
        let media = move || {
            let settings: RecorderSettings = settings.get();
            let wanted = settings.ffmpeg().map(ToOwned::to_owned);
            let mut found = lock(&found);
            let known = found.as_ref();
            let known = known.filter(|(path, ffmpeg)| *path == wanted && ffmpeg.path().exists());
            let ffmpeg = match known {
                Some((_, ffmpeg)) => ffmpeg.clone(),
                None => {
                    let ffmpeg = Ffmpeg::locate(wanted.as_deref())?;
                    *found = Some((wanted, ffmpeg.clone()));
                    ffmpeg
                }
            };
            let media: Arc<dyn Media> = Arc::new(FfmpegMedia::new(ffmpeg));
            Ok(media)
        };
        Self {
            media: Arc::new(media),
            sound: Arc::new(|| Box::new(SilentOutput::new("Playing without sound."))),
        }
    }
}

/// Why a recording cannot be played.
#[derive(Debug, thiserror::Error)]
pub enum PlaybackError {
    /// Playing is not a part of this run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// Something is missing. [`RecorderError::FfmpegMissing`] and [`RecorderError::FfmpegTooOld`] say how to
    /// get it.
    #[error(transparent)]
    Recorder(#[from] RecorderError),
}

/// Plays recordings. Clones share it; any thread may use it.
#[derive(Clone, Default)]
pub struct Playback(Arc<Mutex<Option<PlaybackSystem>>>);

impl Playback {
    pub(super) fn set(&self, system: PlaybackSystem) {
        *lock(&self.0) = Some(system);
    }

    fn system(&self) -> Result<PlaybackSystem, ServiceError> {
        lock(&self.0)
            .clone()
            .ok_or(ServiceError::Off(ServiceId::Recorder))
    }

    /// What reads the files of recordings: for [`Take::measure`], for previews and for saving. It looks for
    /// ffmpeg, so it is not for the main thread.
    pub fn media(&self) -> Result<Arc<dyn Media>, PlaybackError> {
        // Not while the lock is held: looking for it takes a moment.
        let system = self.system()?;
        Ok((system.media)()?)
    }

    /// Opens a player with the files of `media` and the sound output of this system. It does not block.
    pub fn open(
        &self,
        media: Arc<dyn Media>,
        take: Arc<Take>,
        on_pictures: OnPictures,
    ) -> Result<Player, PlaybackError> {
        let system = self.system()?;
        Ok(Player::open(media, take, system.sound, on_pictures)?)
    }
}

/// How recordings are watched, unless a recording has something else. The section "playback" of the settings
/// file. The settings screen does not have it: it is chosen in the player.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackSettings {
    /// The layout.
    pub layout: LayoutMode,
    /// The custom layout for recordings without one of their own. Its [inputs](deck_recorder::takes::Placed)
    /// are [ranks](deck_recorder::takes::ranks): 0 is the biggest video.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom: Option<Arrangement>,
    /// The volume of the player, from 0 to 1.
    pub volume: f32,
    /// Whether the player is silent, with the volume kept.
    pub is_muted: bool,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            layout: LayoutMode::default(),
            custom: None,
            volume: 1.0,
            is_muted: false,
        }
    }
}

impl Section for PlaybackSettings {
    const NAME: &'static str = "playback";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

/// How many frames a [`SilentOutput`] holds: 200 ms.
const HOLDS: u64 = SOUND_RATE as u64 / 5;

/// A sound output that only keeps time, for a computer without a device.
#[derive(Debug)]
pub struct SilentOutput {
    problem: String,
    pushed: u64,
    /// What was heard up to a moment. Since then time has passed.
    heard: (u64, Instant),
}

impl SilentOutput {
    /// `problem` says, for the user, why there is no sound.
    pub fn new(problem: &str) -> Self {
        Self {
            problem: sentence(problem),
            pushed: 0,
            heard: (0, Instant::now()),
        }
    }

    fn heard_at(&self, now: Instant) -> u64 {
        let (heard, since) = self.heard;
        let passed = now.saturating_duration_since(since);
        let passed = passed.as_nanos() * u128::from(SOUND_RATE) / Duration::from_secs(1).as_nanos();
        let passed = u64::try_from(passed).unwrap_or(u64::MAX);
        heard.saturating_add(passed).min(self.pushed)
    }

    fn push_at(&mut self, frames: u64, now: Instant) -> u64 {
        let heard = self.heard_at(now);
        // Time in which there was nothing to play is not caught up on. Otherwise the start stays, so that
        // rounding does not add up.
        if heard == self.pushed {
            self.heard = (heard, now);
        }
        let taken = frames.min(HOLDS.saturating_sub(self.pushed - heard));
        self.pushed += taken;
        taken
    }
}

impl SoundOut for SilentOutput {
    fn free(&self) -> usize {
        let waiting = self.pushed - self.heard_at(Instant::now());
        HOLDS.saturating_sub(waiting) as usize
    }

    fn push(&mut self, stereo: &[f32]) -> usize {
        self.push_at((stereo.len() / 2) as u64, Instant::now()) as usize
    }

    fn heard(&self) -> u64 {
        self.heard_at(Instant::now())
    }

    fn restart(&mut self) {
        self.pushed = 0;
        self.heard = (0, Instant::now());
    }

    fn problem(&self) -> Option<String> {
        Some(self.problem.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;
    use deck_core::settings::SettingsStore;
    use deck_recorder::takes::fake::{FakeFile, take};
    use deck_recorder::takes::{Placed, StageRect, StageSize};
    use std::path::Path;

    #[test]
    fn without_a_device_time_goes_on_as_far_as_there_is_sound() {
        let mut out = SilentOutput::new("no sound output found");
        assert_eq!(out.problem().unwrap(), "No sound output found.");
        let start = out.heard.1;
        let after = |ms| start + Duration::from_millis(ms);
        assert_eq!(out.push_at(20_000, start), HOLDS);
        assert_eq!(out.push_at(20_000, after(100)), 4800);
        assert_eq!(out.heard_at(after(150)), 7200);
        assert_eq!(out.heard_at(after(5000)), 14_400);
        // What comes after a gap is heard from then on.
        assert_eq!(out.push_at(480, after(5000)), 480);
        assert_eq!(out.heard_at(after(5005)), 14_640);
        out.restart();
        assert_eq!(out.heard(), 0);
    }

    #[test]
    fn the_layout_is_kept_in_the_settings() {
        let store = SettingsStore::in_memory();
        store.register::<PlaybackSettings>();
        assert_eq!(store.get::<PlaybackSettings>(), PlaybackSettings::default());
        let custom = Arrangement {
            stage: StageSize::new(1200.0, 700.0),
            places: vec![Placed {
                input: 0,
                rect: StageRect::new(0.0, 10.5, 600.0, 350.0),
            }],
        };
        let changed = PlaybackSettings {
            layout: LayoutMode::Custom,
            custom: Some(custom),
            volume: 0.5,
            is_muted: true,
        };
        store.set(&changed).unwrap();
        assert_eq!(store.get::<PlaybackSettings>(), changed);
    }

    #[test]
    fn tests_play_files_that_are_not_there() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let playback = app.services.playback.clone();
        let off = playback.media().map(drop).unwrap_err();
        assert!(matches!(off, PlaybackError::Service(ServiceError::Off(_))));

        let backends = app.backends();
        app.run(backends).unwrap();
        app.media.add("/a.mkv", FakeFile::video(64, 48));
        let media = playback.media().unwrap();
        let probe = media.probe(Path::new("/a.mkv")).unwrap();
        assert_eq!(probe.picture.unwrap().width, 64);
        // Until there is a player, it says so.
        let opened = playback.open(media, Arc::new(take(&[], 1)), Box::new(|_| {}));
        assert!(matches!(
            opened,
            Err(PlaybackError::Recorder(RecorderError::NotYet(_)))
        ));
    }

    #[test]
    fn a_missing_ffmpeg_says_how_to_get_it() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::prepare(folder.path()).unwrap();
        let settings = &app.services.settings;
        let nowhere = |recorder: &mut RecorderSettings| recorder.ffmpeg_path = "/nowhere".into();
        settings.update(nowhere).unwrap();
        let system = PlaybackSystem::system(&app.services);
        let missing = (system.media)().map(drop);
        assert!(matches!(missing, Err(RecorderError::FfmpegMissing { .. })));
    }
}
