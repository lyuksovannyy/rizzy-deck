//! Playing recordings: what reads their files, and where their sound goes.
//!
//! A [`Player`] belongs to whoever shows its pictures, not to this service. What it plays never goes through
//! the mixer of the user, where it would be seen, saved and recorded: it has a sound output of its own.
//!
//! - [`Playback::load`] has everything of a recording that a player needs, and says why there is nothing to
//!   play: ffmpeg is missing, the files are gone, or they are still being written.
//! - [`Playback::load_file`] does the same for a single file that is no recording.
//! - [`Playback::open`] plays it.
//! - [`Playback::still`] reads a picture in a format that needs ffmpeg.
//! - [`Playback::preview`] makes the small moving pictures of the list, a few at a time.
//! - [`Playback::save`] writes an edited recording, as one of the [`Exports`].

pub(super) mod clips;
mod output;
mod previews;
mod reading;
mod views;

pub use clips::{ClipEnd, ClipJob, ClipTo, SavingClip};
pub use output::{EngineOutput, SilentOutput};
pub use previews::PreviewTask;

use super::state::{ServiceError, ServiceId, lock};
use super::{ExportId, ExportWork, Exports, Notifier, Recorder, Services};
use deck_core::flume::Sender;
use deck_core::paths::Paths;
use deck_core::settings::{Section, SettingDescriptor, SettingsStore};
use deck_recorder::takes::{
    About, Arrangement, Edit, EditsFile, FfmpegMedia, FfmpegWriter, FileSettings, FileWriter, Halt,
    LayoutMode, Media, OnPictures, Part, Player, SOUND_RATE, SaveEnd, SaveJob, SaveNews,
    SaveProgress, SaveTo, SoundAsk, SoundInput, SoundMaker, Still, StillError, Take, TakeKind,
    TakeStore, TakeView, VERSIONS_FOLDER, save,
};
use deck_recorder::{EncoderCatalog, Ffmpeg, Manifest, RecorderError, RecorderSettings};
use deck_soundboard::Waveform;
use previews::Previews;
use reading::Reading;
use serde::{Deserialize, Serialize};
use std::hash::{DefaultHasher, Hash, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use views::{Kept, Views};

/// Gives what reads the files. It may look for ffmpeg, which takes a moment, and is asked again for every
/// recording, as the user may have installed it meanwhile.
pub type MediaMaker = Arc<dyn Fn() -> Result<Arc<dyn Media>, RecorderError> + Send + Sync>;

/// Gives what writes files, likewise.
pub type WriterMaker = Arc<dyn Fn() -> Result<Arc<dyn FileWriter>, RecorderError> + Send + Sync>;

/// Reads a picture whose pixels may take so many bytes.
pub type StillMaker = Arc<dyn Fn(&Path, u64, &Halt) -> Result<Still, StillError> + Send + Sync>;

/// How long files may take to be closed before others take their places.
const CLOSE_LIMIT: Duration = Duration::from_secs(10);

/// What playing and saving need from the system.
#[derive(Clone)]
pub struct PlaybackSystem {
    /// Reads the files.
    pub media: MediaMaker,
    /// Writes others.
    pub writer: WriterMaker,
    /// Opens the sound output.
    pub sound: SoundMaker,
    /// Reads pictures in the formats that need ffmpeg.
    pub still: StillMaker,
}

impl PlaybackSystem {
    /// ffmpeg, as the settings of the recorder say.
    pub fn system(services: &Services) -> Self {
        let settings = services.settings.clone();
        // The one that was found, and the path in the settings with which it was.
        let found: Mutex<Option<(Option<PathBuf>, FfmpegMedia, FfmpegWriter)>> = Mutex::default();
        let find = move || {
            let settings: RecorderSettings = settings.get();
            let wanted = settings.ffmpeg().map(ToOwned::to_owned);
            let mut found = lock(&found);
            let known = found.as_ref();
            let known =
                known.filter(|(path, media, _)| *path == wanted && media.ffmpeg().path().exists());
            // The same ones every time, as they remember what they know about files and encoders.
            Ok::<_, RecorderError>(match known {
                Some((_, media, writer)) => (media.clone(), writer.clone()),
                None => {
                    let ffmpeg = Ffmpeg::locate(wanted.as_deref())?;
                    let media = FfmpegMedia::new(ffmpeg.clone());
                    let writer = FfmpegWriter::new(EncoderCatalog::new(ffmpeg));
                    *found = Some((wanted, media.clone(), writer.clone()));
                    (media, writer)
                }
            })
        };
        let find = Arc::new(find);
        let (finds, stills) = (find.clone(), find.clone());
        let media = move || find().map(|(media, _)| Arc::new(media) as Arc<dyn Media>);
        let writer = move || finds().map(|(_, writer)| Arc::new(writer) as Arc<dyn FileWriter>);
        let still = move |file: &Path, most: u64, halt: &Halt| {
            let (media, _) = stills()?;
            deck_recorder::takes::still(media.ffmpeg(), file, most, halt)
        };
        let audio = services.audio.clone();
        let device: output::ChooseDevice = Arc::new(move |devices| audio.output_beside(devices));
        Self {
            media: Arc::new(media),
            writer: Arc::new(writer),
            sound: Arc::new(move || {
                let backend = Box::new(deck_audio::SystemBackend::new());
                output::open(backend, device.clone())
            }),
            still: Arc::new(still),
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
    /// The recorder has not finished with its files.
    #[error("This recording is still being written.")]
    StillWritten,
}

/// Why a picture cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum StillFailed {
    /// Reading is not a part of this run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// ffmpeg is missing or cannot read it.
    #[error(transparent)]
    Still(#[from] StillError),
}

/// A recording, or a single file, that can be played.
pub struct Loaded {
    /// What reads its files.
    pub media: Arc<dyn Media>,
    /// Its videos and sounds, [measured](Take::measure).
    pub take: Take,
    /// The ids of videos and sounds that cannot be read, and why.
    pub unreadable: Vec<(String, RecorderError)>,
    /// What a single file says about itself. Nothing for a recording.
    pub about: About,
}

/// Plays recordings. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Playback(Arc<Inner>);

struct Inner {
    system: Mutex<Option<PlaybackSystem>>,
    recorder: Recorder,
    settings: SettingsStore,
    exports: Exports,
    previews: Previews,
    views: Views,
    reading: Reading,
    /// Where the pictures of sounds are kept.
    waveforms: PathBuf,
}

/// A name for something in the cache.
fn hash_of(what: &impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The largest video whose sound is drawn. All of it has to be read for that, as the sound lies between the pictures.
const LARGEST_DRAWN: u64 = 2 << 30;

/// The name of the picture of a sound: another one once the file is another. `stream` is its place in a video.
fn waveform_name(file: &Path, stream: Option<usize>) -> Option<String> {
    let data = file.metadata().ok()?;
    let what = (file, data.len(), data.modified().ok());
    let name = match stream {
        Some(stream) => hash_of(&(what, stream)),
        None => hash_of(&what),
    };
    Some(format!("{name}.json"))
}

impl Playback {
    pub(super) fn new(
        paths: &Paths,
        settings: &SettingsStore,
        recorder: &Recorder,
        exports: &Exports,
        notify: &Notifier,
    ) -> Self {
        Self(Arc::new(Inner {
            system: Mutex::default(),
            recorder: recorder.clone(),
            settings: settings.clone(),
            exports: exports.clone(),
            previews: Previews::new(paths.cache_dir.join("recording-previews")),
            views: Views::new(notify),
            reading: Reading::default(),
            waveforms: paths.cache_dir.join("recording-waveforms"),
        }))
    }

    pub(super) fn set(&self, system: PlaybackSystem) {
        *lock(&self.0.system) = Some(system);
    }

    /// The application quits: nothing is heard any more, and no file is opened. It does not wait.
    pub(super) fn end(&self) {
        self.0.reading.end();
    }

    /// Waits, after [`Self::end`], until what was changed is written, and every file, sound output and ffmpeg
    /// is closed.
    pub(super) fn finish(&self, limit: Duration) {
        let until = Instant::now() + limit;
        self.finish_views(None, limit);
        if !self.0.reading.wait(until) {
            log::warn!("a recording was still being read when the application quit");
        }
    }

    fn system(&self) -> Result<PlaybackSystem, ServiceError> {
        lock(&self.0.system)
            .clone()
            .ok_or(ServiceError::Off(ServiceId::Recorder))
    }

    /// Whether the recorder still writes to this folder. A recording that a crash cut off is not written any
    /// more, although its manifest says that it is not complete.
    pub fn is_written(&self, folder: &Path) -> bool {
        let Ok(recorder) = self.0.recorder.handle() else {
            return false;
        };
        let state = recorder.state();
        let mut finishing = state.finishing_folders.iter();
        state.folder.as_deref() == Some(folder) || finishing.any(|other| other == folder)
    }

    /// Everything that is needed to play a recording, or a version of one. It may start ffmpeg to look into
    /// the files, so it is not for the main thread. `halt` ends that, with [`RecorderError::Closed`].
    pub fn load(
        &self,
        folder: &Path,
        manifest: &Manifest,
        halt: &Halt,
    ) -> Result<Loaded, PlaybackError> {
        if self.is_written(folder) {
            return Err(PlaybackError::StillWritten);
        }
        // Dropped last, when the files are closed.
        let _reads = self
            .0
            .reading
            .begin(folder, halt)
            .ok_or(RecorderError::Closed)?;
        let media = self.media()?;
        let mut take = Take::load(folder, manifest)?;
        let unreadable = take.measure(&*media, halt);
        if halt.is_set() {
            return Err(RecorderError::Closed.into());
        }
        Ok(Loaded {
            media,
            take,
            unreadable,
            about: About::default(),
        })
    }

    /// The same for a single file that is no recording, such as a film.
    pub fn load_file(&self, file: &Path, halt: &Halt) -> Result<Loaded, PlaybackError> {
        // Dropped last, when the file is closed.
        let _reads = self
            .0
            .reading
            .begin(file, halt)
            .ok_or(RecorderError::Closed)?;
        let media = self.media()?;
        let probe = media.probe(file, halt)?;
        Ok(Loaded {
            media,
            take: Take::of_file(file, &probe)?,
            unreadable: Vec::new(),
            about: probe.about,
        })
    }

    /// Reads a picture in a format that needs ffmpeg. `most` is how many bytes its pixels may take. Not for the main
    /// thread. `halt` ends it, with [`RecorderError::Closed`].
    pub fn still(&self, file: &Path, most: u64, halt: &Halt) -> Result<Still, StillFailed> {
        let closed = || StillError::from(RecorderError::Closed);
        // Dropped last, when the file is closed.
        let _reads = (self.0.reading).begin(file, halt).ok_or_else(closed)?;
        let system = self.system()?;
        Ok((system.still)(file, most, halt)?)
    }

    /// The moving preview of a recording, as soon as it is there: at once if it was made before. Two are made
    /// at a time, those that were asked for last first. Nothing blocks. Dropping the task gives it up.
    pub fn preview(&self, folder: &Path, manifest: &Manifest) -> PreviewTask {
        self.0.previews.ask(self, folder, manifest)
    }

    /// Gives up the preview that is made of this recording, and returns when its files are closed. Not for the
    /// main thread.
    pub fn stop_preview(&self, folder: &Path) {
        self.0.previews.stop(folder);
    }

    /// Deletes the pictures that are kept of a recording, after it was deleted. Not for the main thread.
    pub fn forget_preview(&self, folder: &Path) -> Result<(), RecorderError> {
        let waveforms = self.waveforms_of(folder);
        if let Err(error) = std::fs::remove_dir_all(&waveforms)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("{} is not deleted: {error}", waveforms.display());
        }
        self.0.previews.forget(folder)
    }

    /// Writes how a recording is watched, soon and without blocking. Why that does not work goes to `refused`,
    /// or to the user if nobody is there any more.
    pub fn keep_view(&self, store: TakeStore, view: TakeView, refused: Sender<RecorderError>) {
        self.0.views.keep(store, Kept::View(view), refused);
    }

    /// The same for the changes the user is making, before they are saved as a version. [`Self::save`] waits for
    /// it. Nothing is written if the recording was replaced since `store` was opened. `base` is the version that is
    /// changed, or the recording, if that is another one than before.
    pub fn keep_draft(
        &self,
        store: TakeStore,
        draft: Edit,
        base: Option<Option<u32>>,
        refused: Sender<RecorderError>,
    ) {
        self.0.views.keep(store, Kept::Draft(draft, base), refused);
    }

    /// The picture of a sound of this recording, which is made once and kept in the cache. Reading an hour takes
    /// some seconds, so it is not for the main thread. `None` if the file cannot be read, or once `halt` is set.
    pub fn waveform(&self, folder: &Path, file: &Path, halt: &Halt) -> Option<Waveform> {
        // Dropped last, when the file is closed.
        let _reads = self.0.reading.begin(folder, halt)?;
        let cache = self.waveforms_of(folder).join(waveform_name(file, None)?);
        let goes_on = || !halt.is_set();
        Waveform::load_or_compute_while(file, cache, &goes_on)
            .inspect_err(|error| log::info!("no picture of {}: {error}", file.display()))
            .ok()?
    }

    /// The same for a sound in the file of a video, in a recording of this length. `None` also for a file so large that
    /// the disk would be busy for too long.
    pub fn waveform_in_video(
        &self,
        folder: &Path,
        part: &Part,
        length: Duration,
        halt: &Halt,
    ) -> Option<Waveform> {
        /// A tenth of a second.
        const BLOCK: usize = SOUND_RATE as usize / 10;
        // Dropped last, when the file is closed.
        let _reads = self.0.reading.begin(folder, halt)?;
        let cache = waveform_name(&part.file, Some(part.stream))?;
        let cache = self.waveforms_of(folder).join(cache);
        let mut left = length.saturating_sub(part.file_start).as_millis() / 100;
        let mut stream = None;
        Waveform::load_or_collect(cache, SOUND_RATE, &mut |block| {
            if halt.is_set() {
                return None;
            }
            if left == 0 {
                return Some(());
            }
            left -= 1;
            if stream.is_none() {
                if part.file.metadata().ok()?.len() > LARGEST_DRAWN {
                    return None;
                }
                let sound = SoundInput {
                    file: part.file.clone(),
                    stream: part.stream,
                    file_start: part.file_start,
                    origin: part.origin,
                };
                let ask = SoundAsk {
                    at: part.file_start,
                    sounds: vec![sound],
                };
                let opened = self.media().ok()?.sounds(&ask).ok()?;
                halt.watch(opened.stopper());
                stream = Some(opened);
            }
            block.resize(2 * BLOCK, 0.0);
            let read = stream.as_mut()?.read(block);
            read.inspect_err(|error| {
                log::info!(
                    "no picture of the sound in {}: {error}",
                    part.file.display()
                );
            })
            .ok()
        })
    }

    fn waveforms_of(&self, folder: &Path) -> PathBuf {
        self.0.waveforms.join(hash_of(&folder))
    }

    /// Writes nothing more for this recording, which is about to be deleted. Not for the main thread.
    pub fn drop_view(&self, folder: &Path) {
        self.0.views.drop_for(folder);
    }

    /// Waits until everything of [`Self::keep_view`] is written for this recording, or for all. False if it is
    /// not within `limit`.
    pub fn finish_views(&self, folder: Option<&Path>, limit: Duration) -> bool {
        self.0.views.finish(folder, limit)
    }

    /// What reads the files of recordings: for [`Take::measure`], for previews and for saving. It looks for
    /// ffmpeg, so it is not for the main thread.
    pub fn media(&self) -> Result<Arc<dyn Media>, PlaybackError> {
        // Not while the lock is held: looking for it takes a moment.
        let system = self.system()?;
        Ok((system.media)()?)
    }

    /// Closes all files of a recording and its versions that are read here, by players as well, which end for good. The
    /// same for a single file.
    /// Not for the main thread. False if one is still open after ten seconds.
    pub fn close_files(&self, folder: &Path) -> bool {
        let is_closed = (self.0.reading).close(folder, Instant::now() + CLOSE_LIMIT);
        if !is_closed {
            log::warn!("files in {} are still open", folder.display());
        }
        is_closed
    }

    /// Saves an edited recording in the background, with the formats and qualities that are set for recording.
    /// `title` says what it is, for the user. See [`Exports`] for how it goes on.
    ///
    /// Before the new files of a [`SaveTo::InPlace`] take their places, all that has files of the recording open
    /// is ended ([`Self::close_files`]). So open the recording again when the save is over, however it ended:
    /// its [`TakeStore`], its manifest and its player.
    pub fn save(&self, title: impl Into<String>, job: SaveJob) -> ExportId {
        let folder = job.store.folder().to_owned();
        let settings: RecorderSettings = self.0.settings.get();
        let settings = FileSettings::from(&settings);
        let is_in_place = matches!(job.to, SaveTo::InPlace { version: None });
        // It is in the queue that this has, so it must not keep it.
        let this = Arc::downgrade(&self.0);
        let work: ExportWork =
            Arc::new(move |halt: &Halt, progress: &mut dyn FnMut(SaveProgress)| {
                let this = Self(this.upgrade().ok_or(RecorderError::Closed)?);
                let folder = job.store.folder();
                // A version becomes what is edited only if the draft on the disk is what it was made of.
                this.finish_views(Some(folder), CLOSE_LIMIT);
                if this.is_written(folder) {
                    return Err(PlaybackError::StillWritten);
                }
                let system = this.system()?;
                let (media, writer) = ((system.media)()?, (system.writer)()?);
                let mut news = |news| match news {
                    SaveNews::Progress(now) => progress(now),
                    SaveNews::Replacing => {
                        let changed = match job.to {
                            SaveTo::InPlace {
                                version: Some(number),
                            } => folder.join(VERSIONS_FOLDER).join(format!("v{number}")),
                            _ => folder.to_owned(),
                        };
                        this.close_files(&changed);
                    }
                };
                let end = save(&*media, &*writer, &settings, &job, halt, &mut news)?;
                if is_in_place && matches!(end, SaveEnd::Saved(_)) {
                    // To try them again would be about files that are gone.
                    this.0.exports.forget_failed(folder);
                }
                Ok(end)
            });
        match is_in_place {
            true => self.0.exports.add_in_place(title, folder, work),
            false => self.0.exports.add(title, folder, work),
        }
    }

    /// Deletes a version for good, after closing its files. Returns the edits of the recording as they are then.
    /// Not for the main thread.
    pub fn delete_version(
        &self,
        store: &TakeStore,
        number: u32,
    ) -> Result<Option<EditsFile>, PlaybackError> {
        let versions = store.folder().join(VERSIONS_FOLDER);
        self.close_files(&versions.join(format!("v{number}")));
        Ok(store.delete_version(number)?)
    }

    /// Opens a player with the files of `media` and the sound output of this system. It does not block. When
    /// the application quits, the player ends by itself.
    pub fn open(
        &self,
        media: Arc<dyn Media>,
        take: Arc<Take>,
        on_pictures: OnPictures,
    ) -> Result<Player, PlaybackError> {
        let system = self.system()?;
        // One that plays a single file has nothing to do with the others beside it.
        let part = match take.kind {
            TakeKind::File => {
                let parts = take.tiles.first().map(|tile| &tile.parts);
                let parts = parts.or(take.sounds.first().map(|sound| &sound.parts));
                parts.and_then(|parts| parts.first())
            }
            _ => None,
        };
        let folder = part.map_or(&take.folder, |part| &part.file).clone();
        let player = Player::open(media, take, system.sound, on_pictures)?;
        if !self
            .0
            .reading
            .add(&folder, player.stopper(), player.ended())
        {
            return Err(RecorderError::Closed.into());
        }
        Ok(player)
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
    /// The folder that something was last saved in with "Save as".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_folder: Option<PathBuf>,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            layout: LayoutMode::default(),
            custom: None,
            volume: 1.0,
            is_muted: false,
            save_folder: None,
        }
    }
}

impl Section for PlaybackSettings {
    const NAME: &'static str = "playback";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ExportState;
    use crate::services::headless::Headless;
    use deck_recorder::takes::Edit;
    use deck_recorder::takes::fake::{FakeFile, take};
    use deck_recorder::takes::{Placed, StageRect, StageSize};

    /// A recording of 65 seconds whose program is a file with nonsense.
    pub(super) fn write_recording(folder: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("program.mkv"), [0; 100]).unwrap();
        let manifest = r#"{"kind": "recording", "call_type": "server", "date": "2026-12-24",
            "created_unix_ms": 0, "duration_ms": 65000, "full_audio": null, "tracks": [],
            "program": {"file": "program.mkv", "audio_streams": ["Mix"], "width": 1920,
                        "height": 1080}}"#;
        std::fs::write(folder.join(deck_recorder::MANIFEST_FILE), manifest).unwrap();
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
            save_folder: Some("/films".into()),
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
        let probe = media.probe(Path::new("/a.mkv"), &Halt::default()).unwrap();
        assert_eq!(probe.picture.unwrap().width, 64);
        let player = playback.open(media, Arc::new(take(&[], 1)), Box::new(|_| {}));
        let player = player.unwrap();
        player.play();
        let end = Instant::now() + Duration::from_secs(30);
        while app.speaker.advance(Duration::from_millis(10)).is_zero() {
            assert!(Instant::now() < end, "nothing plays");
            std::thread::sleep(Duration::from_millis(1));
        }
        player.close();
    }

    #[test]
    fn quitting_ends_all_that_reads_recordings() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.media.set_others(FakeFile {
            sounds: 1,
            ..FakeFile::video(64, 48)
        });
        let playback = &app.services.playback;
        let media = playback.media().unwrap();
        let open = || playback.open(media.clone(), Arc::new(take(&[], 1)), Box::new(|_| {}));
        let player = open().unwrap();
        player.play();
        let end = Instant::now() + Duration::from_secs(30);
        while app.speaker.waiting() == 0 {
            assert!(Instant::now() < end, "nothing plays");
            std::thread::sleep(Duration::from_millis(1));
        }
        // A preview that would take minutes.
        app.media.set_others(FakeFile {
            delay: Duration::from_secs(600),
            ..FakeFile::video(1920, 1080)
        });
        let before = app.media.open_streams();
        let recording = folder.path().join("take");
        write_recording(&recording);
        let manifest = Manifest::load(&recording).unwrap();
        let _preview = playback.preview(&recording, &manifest);
        while app.media.open_streams() <= before {
            assert!(Instant::now() < end, "no preview is made");
            std::thread::sleep(Duration::from_millis(1));
        }

        // The recorder may take a minute to complete its files.
        let (speaker, media_now) = (app.speaker.clone(), app.media.clone());
        let (tell, told) = deck_core::flume::bounded(1);
        let recorder = move || {
            let end = Instant::now() + Duration::from_secs(30);
            while speaker.is_open() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = tell.send(speaker.is_open());
        };
        let limit = Duration::from_secs(60);
        let lifecycle = &app.services.lifecycle;
        lifecycle.on_stop(ServiceId::Recorder, limit, recorder);
        app.services.shutdown();
        assert_eq!(told.recv(), Ok(false), "it is silent before that");
        assert_eq!(media_now.open_streams(), 0);
        assert!(player.ended().is_disconnected());

        // Nothing begins any more.
        let is_closed = |error| matches!(error, PlaybackError::Recorder(RecorderError::Closed));
        assert!(is_closed(open().unwrap_err()));
        let load = playback.load(&recording, &manifest, &Halt::default());
        assert!(is_closed(load.err().unwrap()));
        let late = playback.preview(&recording, &manifest).result();
        assert!(late.recv_timeout(Duration::from_secs(30)).is_err());
        assert_eq!(media_now.open_streams(), 0);
    }

    #[test]
    fn a_recording_is_loaded_unless_it_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let take = folder.path().join("take");
        write_recording(&take);
        let manifest = Manifest::load(&take).unwrap();
        app.media.set_others(FakeFile::video(1920, 1080));
        let playback = &app.services.playback;
        let loaded = playback.load(&take, &manifest, &Halt::default()).unwrap();
        assert_eq!((loaded.take.tiles.len(), loaded.unreadable.len()), (1, 0));
        assert!(!playback.is_written(&take));
        std::fs::remove_file(take.join("program.mkv")).unwrap();
        let gone = playback.load(&take, &manifest, &Halt::default()).err();
        let gone = gone.unwrap();
        assert!(matches!(
            gone,
            PlaybackError::Recorder(RecorderError::NothingToPlay)
        ));
    }

    /// A recording with this trim, to be saved.
    fn job(folder: &Path, end_ms: u64, to: SaveTo) -> SaveJob {
        let manifest = Manifest::load(folder).unwrap();
        SaveJob {
            store: TakeStore::open(folder, false).store,
            copied: None,
            take: Arc::new(Take::load(folder, &manifest).unwrap()),
            edit: Arc::new(Edit {
                end_ms: Some(end_ms),
                ..Edit::default()
            }),
            to,
        }
    }

    fn over(app: &Headless, id: ExportId) -> ExportState {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let export = app.services.exports.get(id).unwrap();
            if export.state.is_over() {
                return export.state;
            }
            assert!(Instant::now() < end, "it takes too long: {export:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn an_edited_recording_is_saved_in_the_background() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let recording = folder.path().join("take");
        write_recording(&recording);
        app.media.set_others(FakeFile {
            sounds: 1,
            end: Duration::from_secs(65),
            ..FakeFile::video(1920, 1080)
        });
        let playback = &app.services.playback;
        let id = playback.save("Version 2", job(&recording, 9000, SaveTo::NewVersion));
        let state = over(&app, id);
        assert!(matches!(&state, ExportState::Saved(saved) if saved.version == Some(2)));

        // A version is loaded and played like the recording.
        let opened = TakeStore::open(&recording, false);
        let (place, manifest) = opened.store.version(&opened.edits.versions[0]).unwrap();
        let play = |folder: &Path, manifest: &Manifest| {
            let loaded = playback.load(folder, manifest, &Halt::default()).unwrap();
            let take = Arc::new(loaded.take);
            assert!(take.length <= Duration::from_secs(65));
            playback.open(loaded.media, take, Box::new(|_| {})).unwrap()
        };
        let version = play(&place, &manifest);
        let original = play(&recording, &Manifest::load(&recording).unwrap());

        // One that fails can be tried again until the recording itself is another one.
        app.writer.fail_at(app.writer.asked().len() + 1);
        let failed = playback.save("Version 3", job(&recording, 5000, SaveTo::NewVersion));
        assert!(matches!(over(&app, failed), ExportState::Failed(_)));
        app.writer.repair();

        // Only what is replaced is closed.
        let to = SaveTo::InPlace { version: Some(2) };
        let id = playback.save("Version 2", job(&recording, 8000, to));
        assert!(matches!(over(&app, id), ExportState::Saved(_)));
        assert!(version.ended().is_disconnected() && !original.ended().is_disconnected());
        assert!(app.services.exports.get(failed).is_some());
        let to = SaveTo::InPlace { version: None };
        let id = playback.save("The recording", job(&recording, 7000, to));
        assert!(matches!(over(&app, id), ExportState::Saved(_)));
        assert!(original.ended().is_disconnected());
        assert!(app.services.exports.get(failed).is_none());
        assert_eq!(Manifest::load(&recording).unwrap().duration_ms, 7000);

        let store = TakeStore::open(&recording, false).store;
        let edits = playback.delete_version(&store, 2).unwrap().unwrap();
        assert!(edits.versions.is_empty() && !recording.join(VERSIONS_FOLDER).exists());
    }

    #[test]
    fn quitting_leaves_nothing_of_what_is_being_saved() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let recording = folder.path().join("take");
        write_recording(&recording);
        app.media.set_others(FakeFile {
            end: Duration::from_secs(65),
            ..FakeFile::video(1920, 1080)
        });
        app.writer.take_time(Duration::from_secs(600));
        let services = &app.services;
        let to = SaveTo::InPlace { version: None };
        let id = services.playback.save("It", job(&recording, 9000, to));
        let end = Instant::now() + Duration::from_secs(30);
        while app.writer.asked().is_empty() {
            assert!(Instant::now() < end, "nothing is saved");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(services.exports.is_saving(&recording) && services.exports.is_busy());
        services.shutdown();
        assert!(matches!(over(&app, id), ExportState::Cancelled));
        let left = std::fs::read_dir(&recording).unwrap();
        let mut left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["manifest.json", "program.mkv"]);
        assert_eq!(
            std::fs::read(recording.join("program.mkv")).unwrap(),
            [0; 100]
        );
    }

    #[test]
    fn a_missing_ffmpeg_says_how_to_get_it() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::prepare(folder.path()).unwrap();
        let settings = &app.services.settings;
        let nowhere = |recorder: &mut RecorderSettings| recorder.ffmpeg_path = "/nowhere".into();
        settings.update(nowhere).unwrap();
        let system = PlaybackSystem::system(&app.services);
        for missing in [(system.media)().map(drop), (system.writer)().map(drop)] {
            assert!(matches!(missing, Err(RecorderError::FfmpegMissing { .. })));
        }
    }
}
