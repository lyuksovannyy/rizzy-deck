//! The soundboard as the app sees it: a library, a player, and what presses do.

use crate::bundle::{ExportedBoard, ImportedBoard, export_board, prepare_board};
use crate::commands::Bindings;
use crate::decode::DecodeError;
use crate::library::{ImportMode, Library, LibraryError};
use crate::model::{Board, BoardId, PlayMode, Sound, SoundId, Target};
use crate::player::{PlayError, PlayRequest, Player, VoiceId};
use crate::settings::SoundboardSettings;
use crate::waveform::Waveform;
use deck_core::prelude::{Bus, Paths, Shortcut};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Why a soundboard operation failed.
#[derive(Debug, thiserror::Error)]
pub enum SoundboardError {
    /// The library could not do it.
    #[error(transparent)]
    Library(#[from] LibraryError),
    /// The sound did not start.
    #[error(transparent)]
    Play(#[from] PlayError),
    /// The player's threads could not be started.
    #[error("cannot start the soundboard: {0}")]
    Start(std::io::Error),
}

/// News about the library. What plays is in [`PlayerEvent`](crate::PlayerEvent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundboardEvent {
    /// Boards, sounds or shortcuts changed: read them again, and register the shortcuts again.
    LibraryChanged,
    /// Another board was opened.
    BoardOpened(BoardId),
    /// New settings were applied: register the shortcuts again.
    SettingsChanged,
}

/// What is held down.
#[derive(Default)]
struct Input {
    /// When a sound's press, or its last repeat, arrived.
    pressed: HashMap<SoundId, Instant>,
    /// The voice each held sound started.
    held: HashMap<SoundId, VoiceId>,
    /// Which sound a shortcut pressed, so that its release finds the same one after an edit.
    shortcuts: HashMap<Shortcut, SoundId>,
}

pub(crate) struct Inner {
    pub(crate) player: Player,
    library: Mutex<Library>,
    settings: Mutex<SoundboardSettings>,
    input: Mutex<Input>,
    events: Bus<SoundboardEvent>,
    pub(crate) bindings: Bindings,
}

/// The whole soundboard. Clones share it.
///
/// Methods may be called from any thread except an audio callback. Those that read whole files say so.
#[derive(Clone)]
pub struct Soundboard {
    pub(crate) inner: Arc<Inner>,
}

/// Key repeat sends presses closer together than this: Windows waits up to a second before the first
/// repeat. A later press without a release means that the release was lost, and counts as a new one.
const REPEAT_WINDOW: Duration = Duration::from_millis(1_100);

/// The parts of a sound that matter to the player.
struct Playable {
    file: PathBuf,
    volume: f32,
}

fn playables(library: &Library) -> HashMap<SoundId, Playable> {
    library
        .sounds()
        .map(|(_, sound)| {
            let playable = Playable {
                file: library.file_path(sound),
                volume: sound.volume,
            };
            (sound.id.clone(), playable)
        })
        .collect()
}

impl Soundboard {
    /// Opens the library, starts a player at the mixer's rate, and loads short sounds in the
    /// background. Nothing is heard until [`Player::renderer`] is given to an audio callback.
    ///
    /// Copies left by an interrupted import are deleted, so open a library only once at a time.
    pub fn open(
        paths: &Paths,
        settings: SoundboardSettings,
        sample_rate: u32,
    ) -> Result<Self, SoundboardError> {
        let mut library = Library::open(paths)?;
        // Nothing can be importing yet. Without its file the library may just be misplaced, and then
        // the copies are all that is left of it.
        if library.path().is_file() {
            match library.remove_orphans() {
                Ok(0) => {}
                Ok(count) => log::info!("deleted {count} sound files left by interrupted imports"),
                Err(error) => log::warn!("cannot delete unused sound files: {error}"),
            }
        }
        let player =
            Player::new(settings.player_config(sample_rate)).map_err(SoundboardError::Start)?;
        Ok(Self::new(library, player, settings))
    }

    /// Puts a soundboard together from its parts.
    pub fn new(library: Library, player: Player, settings: SoundboardSettings) -> Self {
        // The open board first, in case there is not enough room for all.
        let current = library.current_board();
        let others = library.boards().iter().filter(|b| b.id != current.id);
        for sound in std::iter::once(current)
            .chain(others)
            .flat_map(|b| &b.sounds)
        {
            preload(&player, sound, library.file_path(sound));
        }
        let soundboard = Self {
            inner: Arc::new(Inner {
                player,
                library: Mutex::new(library),
                settings: Mutex::new(settings.clone()),
                input: Mutex::default(),
                events: Bus::new(),
                bindings: Bindings::default(),
            }),
        };
        soundboard.apply_settings(&settings);
        soundboard
    }

    /// The player, for renderers, events, and control of single voices.
    pub fn player(&self) -> &Player {
        &self.inner.player
    }

    /// Receives every [`SoundboardEvent`] from now on.
    pub fn subscribe(&self) -> flume::Receiver<SoundboardEvent> {
        self.inner.events.subscribe()
    }

    /// The settings in effect.
    pub fn settings(&self) -> SoundboardSettings {
        self.inner.settings.lock().clone()
    }

    /// Uses new settings, for example after a
    /// [`SettingsChange`](deck_core::settings::SettingsChange) of this section.
    pub fn apply_settings(&self, settings: &SoundboardSettings) {
        let player = &self.inner.player;
        player.set_master_volume(settings.volume as f32);
        player.set_output_volume(Target::Monitor, settings.monitor_volume as f32);
        player.set_output_volume(Target::Microphone, settings.microphone_volume as f32);
        player.set_max_voices(settings.max_voices as usize);
        *self.inner.settings.lock() = settings.clone();
        self.inner.events.publish(SoundboardEvent::SettingsChanged);
    }

    /// Reads the library. Do not use the soundboard inside `read`: it waits for the library.
    pub fn library<T>(&self, read: impl FnOnce(&Library) -> T) -> T {
        read(&self.inner.library.lock())
    }

    /// A copy of every board.
    pub fn boards(&self) -> Vec<Board> {
        self.library(|library| library.boards().to_vec())
    }

    /// Changes the library, then brings everything else in line with it: sounds that were deleted
    /// stop, new volumes are heard, new files are loaded, and the commands are registered again.
    ///
    /// Do not use the soundboard inside `change`: it waits for the library. Every edit writes the
    /// library file, so while a slider moves, use [`Player::set_sound_volume`] and save at the end.
    pub fn edit_library<T>(
        &self,
        change: impl FnOnce(&mut Library) -> Result<T, LibraryError>,
    ) -> Result<T, LibraryError> {
        let inner = &self.inner;
        let mut library = inner.library.lock();
        let before = playables(&library);
        let board = library.current_board().id.clone();
        // Even a failed change can have done something before it failed.
        let result = change(&mut library);
        let after = playables(&library);
        let opened = library.current_board().id.clone();
        let player = &inner.player;
        for (_, sound) in library.sounds() {
            let known = before.get(&sound.id);
            if known.is_none_or(|old| old.file != after[&sound.id].file) {
                preload(player, sound, after[&sound.id].file.clone());
            }
            if known.is_some_and(|old| old.volume != sound.volume) {
                player.set_sound_volume(&sound.id, sound.volume);
            }
        }
        drop(library);
        let files: HashSet<_> = after.values().map(|playable| &playable.file).collect();
        for (id, old) in &before {
            if !after.contains_key(id) {
                player.stop_sound(id);
            }
            if !files.contains(&old.file) {
                player.forget(&old.file);
            }
        }
        self.sync_commands();
        inner.events.publish(SoundboardEvent::LibraryChanged);
        if opened != board {
            inner.events.publish(SoundboardEvent::BoardOpened(opened));
        }
        result
    }

    /// Imports files at the end of a board, with the mode and outputs new sounds get by the settings.
    ///
    /// Reads every file, so call it from a worker thread; the library stays usable meanwhile.
    /// The results are in the order of the files.
    pub fn import_files<P: AsRef<Path>>(
        &self,
        board: &BoardId,
        files: impl IntoIterator<Item = P>,
    ) -> Vec<Result<SoundId, LibraryError>> {
        let settings = self.settings();
        self.import_files_as(board, files, settings.import_mode)
    }

    /// Like [`Self::import_files`], with the choice between copying and linking made by the caller.
    pub fn import_files_as<P: AsRef<Path>>(
        &self,
        board: &BoardId,
        files: impl IntoIterator<Item = P>,
        mode: ImportMode,
    ) -> Vec<Result<SoundId, LibraryError>> {
        let importer = self.library(Library::importer);
        let settings = self.settings();
        files
            .into_iter()
            .map(|file| {
                if self.library(|library| library.board(board).is_none()) {
                    return Err(LibraryError::NoBoard(board.clone()));
                }
                let mut sound = importer.prepare(file, mode)?;
                sound.mode = settings.default_mode;
                sound.targets = settings.default_targets;
                self.edit_library(|library| library.add_sound(board, None, sound))
            })
            .collect()
    }

    /// Imports an exported board. Reads every sound, so call it from a worker thread.
    pub fn import_board(&self, folder: impl AsRef<Path>) -> Result<ImportedBoard, LibraryError> {
        let importer = self.library(Library::importer);
        let (board, skipped) = prepare_board(&importer, folder)?;
        let board = self.edit_library(|library| library.add_imported_board(board))?;
        Ok(ImportedBoard { board, skipped })
    }

    /// Exports a board as a folder under `parent`. Copies every sound, so call it from a worker
    /// thread.
    pub fn export_board(
        &self,
        board: &BoardId,
        parent: impl AsRef<Path>,
    ) -> Result<ExportedBoard, LibraryError> {
        let (importer, board) = self.library(|library| {
            let found = library.board(board).cloned();
            found
                .map(|found| (library.importer(), found))
                .ok_or_else(|| LibraryError::NoBoard(board.clone()))
        })?;
        export_board(&importer, &board, parent)
    }

    /// The overview of a sound. May read the whole file, so call it from a worker thread.
    pub fn waveform(&self, sound: &SoundId) -> Result<Waveform, LibraryError> {
        let (importer, file) = self.library(|library| {
            let found = library.sound(sound).map(|s| s.file.clone());
            found
                .map(|file| (library.importer(), file))
                .ok_or_else(|| LibraryError::NoSound(sound.clone()))
        })?;
        importer
            .waveform(&file)
            .map_err(|error: DecodeError| error.into())
    }

    /// Opens a board.
    pub fn open_board(&self, board: &BoardId) -> Result<(), LibraryError> {
        self.edit_library(|library| library.set_current_board(board))
    }

    /// Opens the board `steps` after the open one, wrapping around.
    pub fn step_board(&self, steps: isize) -> Result<BoardId, LibraryError> {
        self.edit_library(|library| library.step_board(steps))
    }

    /// A sound's button or shortcut went down. Returns the voice this started, if any.
    ///
    /// Presses repeated by the keyboard are ignored, so pass every one on, and every release.
    pub fn press(&self, sound: &SoundId) -> Result<Option<VoiceId>, SoundboardError> {
        self.press_at(sound, Instant::now())
    }

    fn press_at(&self, id: &SoundId, now: Instant) -> Result<Option<VoiceId>, SoundboardError> {
        let mut input = self.inner.input.lock();
        if let Some(last) = input.pressed.insert(id.clone(), now)
            && now.saturating_duration_since(last) < REPEAT_WINDOW
        {
            return Ok(None);
        }
        let (request, mode) = match self.request(id) {
            Ok(found) => found,
            Err(error) => {
                input.pressed.remove(id);
                return Err(error);
            }
        };
        if mode == PlayMode::Hold {
            // Its release was lost, or it was started by a click.
            self.inner.player.stop_sound(id);
        }
        let voice = self.start(&request, mode)?;
        if let (PlayMode::Hold, Some(voice)) = (mode, voice) {
            input.held.insert(id.clone(), voice);
        }
        Ok(voice)
    }

    /// A sound's button or shortcut went up. Returns whether that stopped a held sound.
    pub fn release(&self, sound: &SoundId) -> bool {
        let mut input = self.inner.input.lock();
        input.pressed.remove(sound);
        let held = input.held.remove(sound);
        held.is_some_and(|voice| self.inner.player.stop(voice))
    }

    /// Plays a sound from something that cannot be held, such as a click or a command. Its mode
    /// applies, and a sound that plays while held is started and stopped in turn.
    pub fn trigger(&self, sound: &SoundId) -> Result<Option<VoiceId>, SoundboardError> {
        // Held so that two triggers of a toggle at once cannot both start it.
        let _input = self.inner.input.lock();
        let (request, mode) = self.request(sound)?;
        let mode = match mode {
            PlayMode::Hold => PlayMode::Toggle,
            other => other,
        };
        self.start(&request, mode)
    }

    fn request(&self, id: &SoundId) -> Result<(PlayRequest, PlayMode), SoundboardError> {
        self.library(|library| {
            let sound = library
                .sound(id)
                .ok_or_else(|| LibraryError::NoSound(id.clone()))?;
            let request = PlayRequest::from_sound(sound, library.file_path(sound));
            Ok((request, sound.mode))
        })
    }

    fn start(
        &self,
        request: &PlayRequest,
        mode: PlayMode,
    ) -> Result<Option<VoiceId>, SoundboardError> {
        let player = &self.inner.player;
        let id = &request.sound;
        match mode {
            PlayMode::Overlap | PlayMode::Hold => {}
            PlayMode::Restart => {
                player.stop_sound(id);
            }
            PlayMode::Toggle => {
                if player.stop_sound(id) > 0 {
                    return Ok(None);
                }
            }
        }
        if self.inner.settings.lock().exclusive {
            player.stop_all();
        }
        Ok(Some(player.play(request)?))
    }

    /// Stops everything.
    pub fn stop_all(&self) -> usize {
        self.inner.input.lock().held.clear();
        self.inner.player.stop_all()
    }

    /// The global shortcuts of sounds to register now, without duplicates. Ask again after every
    /// [`SoundboardEvent`]. Everything else is a [command](crate::commands), which can have a shortcut
    /// as well.
    pub fn shortcuts(&self) -> Vec<(Shortcut, SoundId)> {
        let settings = self.settings();
        if !settings.shortcuts {
            return Vec::new();
        }
        let mut shortcuts: Vec<_> = self.library(|library| {
            let current = &library.current_board().id;
            library
                .sounds()
                .filter(|(board, _)| !settings.current_board_only || board.id == *current)
                .filter_map(|(_, sound)| Some((sound.shortcut?, sound.id.clone())))
                .collect()
        });
        let mut seen = HashSet::new();
        shortcuts.retain(|(shortcut, _)| seen.insert(*shortcut));
        shortcuts
    }

    /// Handles a global shortcut going down or up. Returns whether it belongs to the soundboard.
    pub fn handle_shortcut(
        &self,
        shortcut: Shortcut,
        pressed: bool,
    ) -> Result<bool, SoundboardError> {
        if !pressed {
            let sound = self.inner.input.lock().shortcuts.remove(&shortcut);
            return Ok(match sound {
                Some(sound) => {
                    self.release(&sound);
                    true
                }
                None => self.shortcuts().iter().any(|(known, _)| *known == shortcut),
            });
        }
        let sound = self
            .shortcuts()
            .into_iter()
            .find_map(|(known, sound)| (known == shortcut).then_some(sound));
        let Some(sound) = sound else {
            return Ok(false);
        };
        let mut input = self.inner.input.lock();
        input.shortcuts.insert(shortcut, sound.clone());
        drop(input);
        self.press(&sound)?;
        Ok(true)
    }
}

impl std::fmt::Debug for Soundboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Soundboard")
            .field("player", &self.inner.player)
            .finish_non_exhaustive()
    }
}

/// Loads a sound ahead if it is known to be short.
fn preload(player: &Player, sound: &Sound, file: PathBuf) {
    let limit = player.config().memory_limit;
    if sound.info.duration.is_none_or(|length| length <= limit) {
        player.preload(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{PlayerConfig, PlayerEvent, Renderer};
    use crate::testing::constant_wav;
    use deck_core::prelude::{Key, Modifiers};

    pub(crate) struct Fixture {
        pub(crate) soundboard: Soundboard,
        pub(crate) monitor: Renderer,
        pub(crate) sound: SoundId,
        pub(crate) board: BoardId,
        pub(crate) dir: tempfile::TempDir,
    }

    impl Fixture {
        pub(crate) fn new(mode: PlayMode) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let settings = SoundboardSettings::default();
            let library = Library::open(&Paths::with_root(dir.path())).unwrap();
            // Most tests do not render all the time, and must not depend on how fast they are.
            let player = Player::new(PlayerConfig {
                stall_timeout: None,
                ..settings.player_config(48_000)
            });
            let soundboard = Soundboard::new(library, player.unwrap(), settings);
            let monitor = soundboard.player().renderer(Target::Monitor);
            let board = soundboard.library(|l| l.current_board().id.clone());
            let file = constant_wav(dir.path(), "a.wav", 0.5, 48_000);
            let sound = soundboard.import_files(&board, [file]).remove(0).unwrap();
            let path = soundboard.library(|l| l.file_path(l.sound(&sound).unwrap()));
            assert!(soundboard.player().load(path).unwrap());
            soundboard
                .edit_library(|l| l.update_sound(&sound, |s| s.mode = mode))
                .unwrap();
            Self {
                soundboard,
                monitor,
                sound,
                board,
                dir,
            }
        }

        fn playing(&self) -> usize {
            self.soundboard.player().voices().len()
        }

        /// Plays 20 ms and returns the last sample: 0.5 per full voice.
        fn level(&mut self) -> f32 {
            let mut out = [0.0; 960 * 2];
            self.monitor.render(&mut out, 2, 48_000);
            out[out.len() - 1]
        }
    }

    #[test]
    fn overlap_adds_voices() {
        let mut f = Fixture::new(PlayMode::Overlap);
        for _ in 0..3 {
            assert!(f.soundboard.press(&f.sound).unwrap().is_some());
            assert!(!f.soundboard.release(&f.sound));
        }
        assert_eq!(f.playing(), 3);
        assert!((f.level() - 1.5).abs() < 1e-3);
    }

    #[test]
    fn restart_keeps_one_voice() {
        let mut f = Fixture::new(PlayMode::Restart);
        let first = f.soundboard.trigger(&f.sound).unwrap().unwrap();
        f.level();
        let second = f.soundboard.trigger(&f.sound).unwrap().unwrap();
        assert_ne!(first, second);
        assert_eq!(f.playing(), 1);
        f.level();
        assert!((f.level() - 0.5).abs() < 1e-3);
    }

    #[test]
    fn toggle_starts_and_stops() {
        let mut f = Fixture::new(PlayMode::Toggle);
        assert!(f.soundboard.trigger(&f.sound).unwrap().is_some());
        f.level();
        assert!(f.soundboard.trigger(&f.sound).unwrap().is_none());
        assert_eq!(f.playing(), 0);
        f.level();
        assert_eq!(f.level(), 0.0);
        assert!(f.soundboard.trigger(&f.sound).unwrap().is_some());
    }

    #[test]
    fn hold_plays_until_released() {
        let mut f = Fixture::new(PlayMode::Hold);
        f.soundboard.press(&f.sound).unwrap();
        assert!((f.level() - 0.5).abs() < 1e-3);
        assert!(f.soundboard.release(&f.sound));
        f.level();
        assert_eq!(f.level(), 0.0);
        assert!(!f.soundboard.release(&f.sound));
        // A click cannot be held, so it toggles.
        assert!(f.soundboard.trigger(&f.sound).unwrap().is_some());
        assert!(f.soundboard.trigger(&f.sound).unwrap().is_none());
    }

    #[test]
    fn key_repeat_is_ignored_but_a_lost_release_is_not() {
        let f = Fixture::new(PlayMode::Overlap);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(f.soundboard.press_at(&f.sound, at(0)).unwrap().is_some());
        for ms in [500, 530, 560, 1_200] {
            assert!(f.soundboard.press_at(&f.sound, at(ms)).unwrap().is_none());
        }
        assert!(
            f.soundboard
                .press_at(&f.sound, at(2_500))
                .unwrap()
                .is_some()
        );
        f.soundboard.release(&f.sound);
        assert!(
            f.soundboard
                .press_at(&f.sound, at(2_510))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn shortcuts_follow_sounds_boards_and_settings() {
        let f = Fixture::new(PlayMode::Hold);
        let shortcut = Shortcut::new(Modifiers::CTRL, Key::F1);
        let mut settings = SoundboardSettings::default();
        f.soundboard
            .edit_library(|l| {
                l.add_board("Second")?;
                l.update_sound(&f.sound, |s| s.shortcut = Some(shortcut))
            })
            .unwrap();
        assert_eq!(f.soundboard.shortcuts(), [(shortcut, f.sound.clone())]);
        assert!(f.soundboard.handle_shortcut(shortcut, true).unwrap());
        assert_eq!(f.playing(), 1);
        // The release still finds the sound after its shortcut was taken away.
        f.soundboard
            .edit_library(|l| l.update_sound(&f.sound, |s| s.shortcut = None))
            .unwrap();
        assert!(f.soundboard.handle_shortcut(shortcut, false).unwrap());
        assert_eq!(f.playing(), 0);
        assert!(!f.soundboard.handle_shortcut(shortcut, true).unwrap());

        f.soundboard
            .edit_library(|l| l.update_sound(&f.sound, |s| s.shortcut = Some(shortcut)))
            .unwrap();
        settings.current_board_only = true;
        f.soundboard.apply_settings(&settings);
        f.soundboard.step_board(1).unwrap();
        assert_ne!(
            f.soundboard.library(|l| l.current_board().id.clone()),
            f.board
        );
        assert!(!f.soundboard.handle_shortcut(shortcut, true).unwrap());
        settings.current_board_only = false;
        settings.shortcuts = false;
        f.soundboard.apply_settings(&settings);
        assert_eq!(f.soundboard.shortcuts(), []);
    }

    #[test]
    fn exclusive_sounds_stop_each_other() {
        let f = Fixture::new(PlayMode::Overlap);
        f.soundboard.apply_settings(&SoundboardSettings {
            exclusive: true,
            ..Default::default()
        });
        f.soundboard.trigger(&f.sound).unwrap();
        f.soundboard.trigger(&f.sound).unwrap();
        assert_eq!(f.playing(), 1);
    }

    #[test]
    fn edits_reach_playing_voices() {
        let mut f = Fixture::new(PlayMode::Overlap);
        let events = f.soundboard.subscribe();
        f.soundboard.trigger(&f.sound).unwrap();
        f.level();
        f.soundboard
            .edit_library(|l| l.update_sound(&f.sound, |s| s.volume = 0.5))
            .unwrap();
        for _ in 0..5 {
            f.level();
        }
        assert!((f.level() - 0.25).abs() < 1e-3);
        f.soundboard
            .edit_library(|l| l.remove_sound(&f.sound))
            .unwrap();
        assert_eq!(f.playing(), 0);
        assert_eq!(f.soundboard.player().cached_bytes(), 0);
        assert!(matches!(
            f.soundboard.trigger(&f.sound),
            Err(SoundboardError::Library(LibraryError::NoSound(_)))
        ));
        assert_eq!(events.drain().count(), 2);
    }

    #[test]
    fn a_toggle_is_not_held_up_by_an_output_that_is_not_running() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::open(&Paths::with_root(dir.path())).unwrap();
        let player = Player::new(PlayerConfig {
            stall_timeout: Some(Duration::from_millis(200)),
            ..PlayerConfig::default()
        });
        let settings = SoundboardSettings {
            default_mode: PlayMode::Toggle,
            ..Default::default()
        };
        let soundboard = Soundboard::new(library, player.unwrap(), settings);
        let board = soundboard.library(|l| l.current_board().id.clone());
        let file = constant_wav(dir.path(), "a.wav", 0.5, 4_800);
        let sound = soundboard.import_files(&board, [file]).remove(0).unwrap();
        let path = soundboard.library(|l| l.file_path(l.sound(&sound).unwrap()));
        assert!(soundboard.player().load(path).unwrap());
        let mut monitor = soundboard.player().renderer(Target::Monitor);
        let _microphone = soundboard.player().renderer(Target::Microphone);
        std::thread::sleep(Duration::from_millis(300));
        let mut out = vec![0.0; 9_600 * 2];
        for _ in 0..3 {
            monitor.render(&mut out[..2], 2, 48_000);
            assert!(soundboard.trigger(&sound).unwrap().is_some());
            monitor.render(&mut out, 2, 48_000);
            assert!(!soundboard.player().is_playing(&sound));
        }
    }

    #[test]
    fn a_failed_import_leaves_no_copy() {
        let f = Fixture::new(PlayMode::Overlap);
        let path = f.soundboard.library(|l| l.path().to_owned());
        let files = path.with_file_name("files");
        let count = || std::fs::read_dir(&files).unwrap().count();
        assert_eq!(count(), 1);
        let other = constant_wav(f.dir.path(), "b.wav", 0.25, 480);
        let nowhere = BoardId::random();
        let results = f.soundboard.import_files(&nowhere, [&other]);
        assert!(matches!(results[..], [Err(LibraryError::NoBoard(_))]));
        assert_eq!(count(), 1);

        // What a crash during an import leaves is cleaned up at the next start.
        let importer = f.soundboard.library(Library::importer);
        importer.prepare(&other, ImportMode::Copy).unwrap();
        assert_eq!(count(), 2);
        let open = || {
            let paths = Paths::with_root(f.dir.path());
            Soundboard::open(&paths, SoundboardSettings::default(), 48_000).unwrap()
        };
        let soundboard = open();
        assert_eq!(count(), 1);
        assert!(soundboard.library(|l| l.sound(&f.sound).is_some()));
        drop(soundboard);
        // Unless the library file is missing, which would make every copy an orphan.
        std::fs::remove_file(&path).unwrap();
        open();
        assert_eq!(count(), 1);
    }

    #[test]
    fn a_long_sound_reports_progress_from_the_start() {
        let f = Fixture::new(PlayMode::Overlap);
        let file = constant_wav(f.dir.path(), "long.wav", 0.5, 48_000 * 40);
        let sound = f
            .soundboard
            .import_files(&f.board, [file])
            .remove(0)
            .unwrap();
        f.soundboard
            .edit_library(|l| l.update_sound(&sound, |s| s.trim_start = Duration::from_secs(10)))
            .unwrap();
        let events = f.soundboard.player().subscribe();
        f.soundboard.trigger(&sound).unwrap();
        let length = Some(Duration::from_secs(30));
        assert_eq!(f.soundboard.player().voices()[0].duration, length);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let PlayerEvent::Progress(info) = events.recv_deadline(deadline).unwrap() {
                assert_eq!((info.duration, info.progress()), (length, Some(0.0)));
                break;
            }
        }
    }

    #[test]
    fn new_sounds_get_the_default_mode_and_output() {
        let f = Fixture::new(PlayMode::Overlap);
        f.soundboard.apply_settings(&SoundboardSettings {
            default_mode: PlayMode::Toggle,
            default_targets: crate::Targets::Monitor,
            import_mode: ImportMode::Link,
            ..Default::default()
        });
        let good = constant_wav(f.dir.path(), "b.wav", 0.5, 480);
        let bad = f.dir.path().join("missing.wav");
        let results = f.soundboard.import_files(&f.board, [bad, good.clone()]);
        assert!(results[0].is_err());
        let id = results[1].as_ref().unwrap();
        f.soundboard.library(|l| {
            let sound = l.sound(id).unwrap();
            assert_eq!(sound.mode, PlayMode::Toggle);
            assert_eq!(sound.targets, crate::Targets::Monitor);
            assert_eq!(l.file_path(sound), good);
        });
        assert_eq!(f.soundboard.waveform(id).unwrap().frames, 480);
    }
}
