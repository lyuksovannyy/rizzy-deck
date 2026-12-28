//! Songs: recognizing what plays, the answer to the question whether that is allowed, the history, and the
//! music providers in the settings.
//!
//! [`Songs`] has one recognition at a time and says what it is doing ([`Songs::state`]). Whoever shows that
//! hears of changes through [`Songs::subscribe`]. The window is in [`crate::songs`], and the shell decides
//! whether a result is shown there or as a notification.
//!
//! What was recognized belongs to the user alone. It is in no log, no error and no `Debug`, and the threads
//! that handle a song are in [`PRIVATE_THREADS`].
//!
//! | Rule | Where |
//! |---|---|
//! | Nothing is recorded or sent without a yes to [the question](deck_songs::service::QUESTION) | [`deck_songs::Recognizer::start`], and here |
//! | A no holds until the user wants to recognize a song in the window or changes the setting | [`Songs::recognize`] |
//! | How often Shazam is asked | [`deck_songs::limits`] |
//! | A song that leaves the history takes its cover along, whether it was deleted or there were too many | `Songs::publish` |
//! | A cover that waits for its turn is not asked for once the yes is taken back or its song is gone | [`covers`] |
//! | Only the history and the covers of its songs are on the disk, and neither if it is switched off | [`Songs::start`], [`covers`] |

mod covers;

#[cfg(feature = "shazam")]
pub(crate) use covers::Http;
pub use covers::{Cover, CoverSize, FetchPicture};

use super::state::{Slot, lock};
use super::{Audio, Diagnostic, Diagnostics, Finder, Lifecycle, Request, STOP_LIMIT, ServiceError};
use super::{ServiceId, spawn};
use covers::Covers;
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandError, CommandRegistry, Invocation, category};
use deck_core::flume::{self, Receiver, Sender};
use deck_core::media::{SourceInfo, SourceKind};
use deck_core::paths::Paths;
use deck_core::settings::{Section as _, SettingsError, SettingsStore};
use deck_core::text::sentence;
use deck_palette::open::OpenError;
use deck_palette::{Action, PerformError};
use deck_songs::service::QUESTION_VERSION;
use deck_songs::settings::described;
use deck_songs::{
    Clock, EntryId, Event, History, HistoryEntry, Limits, Outcome, Recognition, RecognitionService,
    RecognizeError, Recognizer, RemovedEntry, ServiceError as NoAnswer, Signature, Song,
    SongSettings, Sound, SoundError, Stage, WHAT_I_HEAR, session::MOST,
};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Opens the window and recognizes a song. Takes `{"source": "mixer:mix:monitor"}` to listen to something
/// else than the settings say.
pub const RECOGNIZE: &str = "songs.recognize";
/// Recognizes a song and tells it in a notification. Takes the same.
pub const RECOGNIZE_QUIETLY: &str = "songs.recognize_quietly";
/// Ends the recognition.
pub const STOP_LISTENING: &str = "songs.cancel";

/// The id of [`SongSettings::accepted`].
pub(crate) const ACCEPTED: &str = "songs.accepted";
/// The id of [`SongSettings::source`].
pub(crate) const SOURCE: &str = "songs.source";
/// The id of [`SongSettings::providers`].
pub(crate) const PROVIDERS: &str = "songs.providers";
/// The id of [`SongSettings::default_provider`].
pub(crate) const DEFAULT_PROVIDER: &str = "songs.default_provider";

const NEWS_THREAD: &str = "songs-news";
/// The threads here that handle a song. What a panic says on them stays out of the log.
pub(crate) const PRIVATE_THREADS: [&str; 2] = [NEWS_THREAD, covers::COVER_THREAD];

/// The settings that mean nothing in a build that cannot recognize songs. They are not shown there.
const FOR_RECOGNIZING: [&str; 4] = ["accepted", "source", "keep_history", "history_limit"];

/// How long the recognition before may take to end. It has to let go of its source.
const PATIENCE: Duration = Duration::from_secs(10);
/// The key of the diagnostic about the interface of the service.
const REFUSED: &str = "refused";
/// The key of the diagnostic about the history.
const NOT_SAVED: &str = "history";

/// Registers the section with the providers there are.
pub(super) fn register(store: &SettingsStore) {
    for listed in store.get::<SongSettings>().listed() {
        if let Some(problem) = listed.problem {
            let id = listed.provider.id;
            log::warn!("the music provider {id:?} is left out: {problem}");
        }
    }
    offer(store);
}

/// Offers the providers that are on as the default one.
fn offer(store: &SettingsStore) {
    let songs: SongSettings = store.get();
    // The control lists what there is to listen to. This is for whoever only wants to read the setting.
    let chosen = (songs.source != WHAT_I_HEAR).then(|| {
        let name = name_of(&songs.source, &[]);
        (songs.source.clone(), name)
    });
    let mut settings = described(&songs, chosen.as_slice());
    if !cfg!(feature = "shazam") {
        settings.retain(|setting| !FOR_RECOGNIZING.contains(&setting.key.as_str()));
    }
    store.register_with::<SongSettings>(settings);
}

/// Changes the section, and with it what can be chosen in the settings. Every change of the providers goes
/// through here.
pub(crate) fn change<T>(
    store: &SettingsStore,
    change: impl FnOnce(&mut SongSettings) -> T,
) -> Result<T, SettingsError> {
    let mut result = None;
    store.update::<SongSettings>(|settings| result = Some(change(settings)))?;
    // Whoever hears of the change on the main thread, such as the settings page, does so after this.
    offer(store);
    // `update` has called the closure if it was successful.
    Ok(result.expect("the change was made"))
}

/// Opens an address of a provider in the browser that the user chose. It may take a second, so call it on
/// a background thread. The reason of an error does not name the address, which has a song in it.
pub(crate) fn open(finder: &Finder, url: String) -> Result<(), String> {
    let action = Action::OpenUrl {
        url,
        browser: None,
        private: false,
    };
    let opened = finder.engine().perform(&action);
    opened.map(drop).map_err(|error| {
        sentence(&match error {
            PerformError::Open(OpenError::Refused { reason, .. }) => reason,
            PerformError::Open(OpenError::BadUrl(_)) => "it is not a valid address".to_owned(),
            other => other.to_string(),
        })
    })
}

/// What a source is called. `known` has those that are there.
pub(crate) fn name_of(source: &str, known: &[SourceInfo]) -> String {
    if source == WHAT_I_HEAR {
        return "What I hear".to_owned();
    }
    let mut known = known.iter();
    if let Some(info) = known.find(|info| info.id.as_str() == source) {
        return info.name.clone();
    }
    match Audio::app_of(source) {
        Some(app) => app.to_owned(),
        None => "The chosen source".to_owned(),
    }
}

/// Opens a source by its id.
pub type Listen = Arc<dyn Fn(&str) -> Result<Box<dyn Sound>, SoundError> + Send + Sync>;

/// What songs are recognized with.
#[derive(Clone)]
pub struct SongBackend {
    /// Who is asked.
    pub service: Arc<dyn RecognitionService>,
    /// Where the covers come from.
    pub pictures: Arc<dyn FetchPicture>,
    /// Opens the sources. Without it, [`Audio::open_listener`] does.
    pub listen: Option<Listen>,
    /// The time, which only tests replace.
    pub clock: Option<Arc<dyn Clock>>,
}

impl SongBackend {
    /// Shazam, and the sound of this system.
    #[cfg(feature = "shazam")]
    pub(crate) fn system() -> Self {
        Self {
            service: Arc::new(deck_songs::Shazam::new()),
            pictures: Arc::new(Http::new()),
            listen: None,
            clock: None,
        }
    }
}

/// A wish to recognize a song.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SongJob {
    /// What to listen to, in place of what the settings say.
    pub source: Option<String>,
    /// Without a window, unless there is something to ask.
    pub is_quiet: bool,
}

/// What became of a [`SongJob`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Began {
    /// There is something to see: a question, or a recognition.
    Show,
    /// It works without a window.
    Quietly,
    /// Nothing happens, because the user said no.
    Declined,
}

/// What is going on. `Debug` says nothing about a song.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum SongState {
    /// Nothing.
    #[default]
    Idle,
    /// The user has to say first whether songs may be recognized.
    Question,
    /// A recognition runs.
    Running(Stage),
    /// The song.
    Found(Arc<Song>),
    /// Shazam does not know it.
    NotFound,
    /// There is no answer.
    Failed {
        /// Why.
        error: RecognizeError,
        /// Whether [`Songs::try_again`] can send the same fingerprint once more.
        can_try_again: bool,
    },
}

/// Something is new.
#[derive(Debug, Clone, PartialEq)]
pub enum SongNews {
    /// [`Songs::state`] is another one, or nobody shows it any longer.
    Changed,
    /// The recognition with this [number](Songs::turn) came to this end. It is not told of one that was
    /// cancelled.
    Ended(u64, SongState),
    /// A cover was loaded, or is missing.
    Cover,
    /// [`Songs::history`] is another one.
    History,
}

struct Running {
    recognizer: Recognizer,
    history: Mutex<History>,
    covers: Covers,
    listen: Listen,
}

#[derive(Default)]
struct Current {
    state: SongState,
    /// What is or was listened to.
    source: String,
    /// Counts the questions, the recognitions and their ends by the user. What comes from an earlier one is
    /// dropped.
    run: u64,
    /// Dropping it ends it.
    recognition: Option<Recognition>,
    /// What was sent, while it can be sent again.
    again: Option<Signature>,
    /// What to do after a yes.
    wish: Option<SongJob>,
}

struct Inner {
    slot: Slot<Arc<Running>>,
    current: Mutex<Current>,
    /// The bits of an `f32`, in dBFS.
    level: AtomicU32,
    /// The bits of an `f32`, from 0 to 1.
    heard: AtomicU32,
    /// What there was to listen to the last time somebody asked.
    known: Mutex<Vec<SourceInfo>>,
    /// The entries of the history, for whoever must not wait for the disk.
    entries: Mutex<Arc<[HistoryEntry]>>,
    news: Bus<SongNews>,
    /// Whether there is a file of a history that cannot be used, so that nothing is saved.
    is_only_in_memory: AtomicBool,
    /// Apart from the news, which must not get lost among them.
    levels: Bus<()>,
    settings: SettingsStore,
    audio: Audio,
    diagnostics: Diagnostics,
}

/// Recognizes songs. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Songs(Arc<Inner>);

impl Songs {
    pub(super) fn new(
        settings: &SettingsStore,
        audio: &Audio,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            slot: Slot::new(ServiceId::Songs, states.clone()),
            current: Mutex::default(),
            level: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            heard: AtomicU32::new(0.0_f32.to_bits()),
            known: Mutex::default(),
            entries: Mutex::default(),
            news: Bus::new(),
            is_only_in_memory: AtomicBool::new(false),
            levels: Bus::with_capacity(8),
            settings: settings.clone(),
            audio: audio.clone(),
            diagnostics: diagnostics.clone(),
        }))
    }

    /// Reads the history and the limits, and registers the commands. Nothing listens yet.
    pub(super) fn start(
        &self,
        backend: SongBackend,
        paths: &Paths,
        commands: &CommandRegistry,
        requests: &Sender<Request>,
        lifecycle: &Lifecycle,
    ) {
        let inner = &self.0;
        inner.slot.starting();
        let folder = paths.data_dir.join("songs");
        let settings = self.settings();
        let opened = History::open(&folder, settings.keep_history, settings.history_limit);
        if let Some(aside) = &opened.set_aside {
            let lost = "The history of songs starts empty";
            let problem = Diagnostic::set_aside(ServiceId::Songs, aside, lost);
            inner.diagnostics.report(problem);
        }
        let is_unusable = opened.error.is_some();
        (inner.is_only_in_memory).store(is_unusable, Ordering::Relaxed);
        self.note_saved(opened.error.map_or(Ok(()), Err));
        let (limits, set_aside) = Limits::open(&folder);
        if let Some(aside) = &set_aside {
            let lost = "Rizzy Deck does not know how often it asked Shazam in the last hour";
            let problem = Diagnostic::set_aside(ServiceId::Songs, aside, lost);
            inner.diagnostics.report(problem);
        }

        let news = inner.news.clone();
        let answers = inner.settings.clone();
        let covers = Covers::new(
            backend.pictures,
            folder.join("covers"),
            // A history that cannot be saved would leave them behind.
            settings.keep_history && !is_unusable,
            move || (answers.get::<SongSettings>()).is_accepted(QUESTION_VERSION),
            move || {
                news.publish(SongNews::Cover);
            },
        );
        let covers = match covers {
            Ok(covers) => covers,
            Err(error) => {
                let error = ServiceError::unavailable(ServiceId::Songs, error);
                inner.diagnostics.report_failure(&error);
                return inner.slot.failed(error);
            }
        };
        self.publish(&covers, &opened.history);
        match settings.keep_history {
            // Those of a history that is only not readable now stay.
            true if is_unusable => {}
            true => covers.tidy(),
            false => covers.keep(false),
        }
        let recognizer = match backend.clock {
            Some(clock) => Recognizer::with_clock(backend.service, limits, clock),
            None => Recognizer::new(backend.service, limits),
        };
        let audio = inner.audio.clone();
        let running = Arc::new(Running {
            recognizer: recognizer.clone(),
            history: Mutex::new(opened.history),
            covers,
            listen: (backend.listen).unwrap_or_else(|| Arc::new(move |id| audio.open_listener(id))),
        });

        let changes = inner.settings.subscribe();
        let (stop, stopped) = flume::bounded::<()>(0);
        let (this, of) = (self.clone(), running.clone());
        let follower = std::thread::Builder::new()
            .name("songs-settings".into())
            .spawn(move || this.follow_settings(&of, settings, &changes, &stopped));
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Songs, STOP_LIMIT, move || {
            drop(this.0.slot.stop());
            this.cancel();
            drop(stop);
            if let Ok(follower) = follower
                && follower.join().is_err()
            {
                log::error!("the thread that follows the settings of songs panicked");
            }
            // The source is closed by then.
            wait_for(&recognizer);
        });
        // If it was stopped meanwhile, the step above is carried out as well.
        if inner.slot.ready(running) {
            register_commands(self, commands, requests);
        }
    }

    /// Whether it runs.
    pub fn check(&self) -> Result<(), ServiceError> {
        self.0.slot.get().map(drop)
    }

    fn settings(&self) -> SongSettings {
        self.0.settings.get()
    }

    /// Whether the user has said yes to the question as it is now.
    pub fn is_allowed(&self) -> bool {
        self.settings().is_accepted(QUESTION_VERSION)
    }

    /// What is going on.
    pub fn state(&self) -> SongState {
        lock(&self.0.current).state.clone()
    }

    /// The number of what is going on, for [`Self::leave`].
    pub fn turn(&self) -> u64 {
        lock(&self.0.current).run
    }

    /// Whether a recognition runs.
    pub fn is_running(&self) -> bool {
        matches!(lock(&self.0.current).state, SongState::Running(_))
    }

    /// The id of what is listened to, or was last.
    pub fn source(&self) -> String {
        lock(&self.0.current).source.clone()
    }

    /// How loud it is, in dBFS.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.0.level.load(Ordering::Relaxed))
    }

    /// How much of the sound that a recognition takes at most was heard, from 0 to 1. It is 0 where nothing is
    /// listened to, as after [`Self::try_again`]. [`Self::levels`] tells of its changes, too.
    pub fn heard(&self) -> f32 {
        f32::from_bits(self.0.heard.load(Ordering::Relaxed))
    }

    /// Hears of every change of [`Self::state`].
    pub fn subscribe(&self) -> Receiver<SongNews> {
        self.0.news.subscribe()
    }

    /// A message for each change of [`Self::level`], many times a second.
    pub fn levels(&self) -> Receiver<()> {
        self.0.levels.subscribe()
    }

    /// The cover of a song, which begins to load if it is not known. [`Cover::Missing`] without the user's
    /// yes.
    pub fn cover(&self, song: &Song, size: CoverSize) -> Cover {
        match self.0.slot.get() {
            Ok(running) if self.is_allowed() => running.covers.get(song, size),
            _ => Cover::Missing,
        }
    }

    /// The songs that were recognized, the newest first.
    pub fn history(&self) -> Arc<[HistoryEntry]> {
        lock(&self.0.entries).clone()
    }

    /// Whether the history is kept. If not, only the last song is in it, until the application quits.
    pub fn keeps_history(&self) -> bool {
        self.settings().keep_history
    }

    /// Deletes an entry of the history, and its cover if no other song has that. `None` if it was gone. It
    /// waits for the disk, so not on the main thread, like the two below.
    pub fn remove(&self, id: EntryId) -> Option<RemovedEntry> {
        let running = self.0.slot.get().ok()?;
        let mut history = lock(&running.history);
        let (removed, saved) = history.remove(id);
        self.publish(&running.covers, &history);
        drop(history);
        self.note_saved(saved);
        removed
    }

    /// Puts an entry back.
    pub fn restore(&self, removed: RemovedEntry) {
        let Ok(running) = self.0.slot.get() else {
            return;
        };
        let mut history = lock(&running.history);
        let saved = history.restore(removed);
        self.publish(&running.covers, &history);
        drop(history);
        self.note_saved(saved);
    }

    /// Forgets every song for good, with the covers and with the result that is still shown.
    pub fn clear_history(&self) -> Result<(), String> {
        let running = self.0.slot.get().map_err(|error| error.to_string())?;
        let mut history = lock(&running.history);
        let cleared = history.clear();
        self.publish(&running.covers, &history);
        running.covers.clear();
        drop(history);
        if matches!(self.state(), SongState::Found(_)) {
            self.cancel();
        }
        // It has nothing to save, so what could not be saved before does not matter any more.
        self.note_saved(Ok(()));
        cleared.map_err(|error| sentence(&error.to_string()))
    }

    /// Lets everybody see the history as it is now, first of all the covers: those of the songs that are gone go
    /// as well.
    fn publish(&self, covers: &Covers, history: &History) {
        covers.follow(history.entries().iter().map(|entry| &entry.song));
        *lock(&self.0.entries) = history.entries().into();
        self.0.news.publish(SongNews::History);
    }

    /// What there is to listen to besides [`WHAT_I_HEAR`]. It may ask the audio system, so not on the main
    /// thread.
    pub fn sources(&self) -> Vec<SourceInfo> {
        let sources = self.0.audio.listen_sources();
        lock(&self.0.known).clone_from(&sources);
        sources
    }

    /// What a source is called, as far as that is known.
    pub fn name_of(&self, source: &str) -> String {
        name_of(source, &lock(&self.0.known))
    }

    /// Recognizes a song, or asks first whether that is allowed. If one is being recognized, it goes on.
    pub fn recognize(&self, job: SongJob) -> Began {
        let shown = match job.is_quiet {
            true => Began::Quietly,
            false => Began::Show,
        };
        let settings = self.settings();
        if !settings.is_accepted(QUESTION_VERSION) {
            if job.is_quiet && settings.is_declined(QUESTION_VERSION) {
                return Began::Declined;
            }
            self.ask(Some(job));
            return Began::Show;
        }
        if !self.is_running() {
            self.listen_to(job.source.unwrap_or(settings.source));
        }
        shown
    }

    /// Puts the question to the user, without recognizing something after it.
    pub fn ask_only(&self) {
        self.ask(None);
    }

    fn ask(&self, wish: Option<SongJob>) {
        let mut current = lock(&self.0.current);
        current.end();
        current.state = SongState::Question;
        current.wish = wish;
        drop(current);
        self.0.news.publish(SongNews::Changed);
    }

    /// Keeps the answer to the question. After a yes it goes on with what was wanted, and says whether that
    /// works without a window; `None` if nothing was.
    pub fn answer(&self, is_yes: bool) -> Option<Began> {
        let wish = lock(&self.0.current).wish.take();
        let kept = change(&self.0.settings, |songs| {
            songs.answer(QUESTION_VERSION, is_yes);
        });
        if let Err(error) = kept {
            log::error!("the answer about recognizing songs was not kept: {error}");
        }
        // Without a yes in the settings it would only ask again.
        match wish.filter(|_| is_yes && self.is_allowed()) {
            Some(job) => Some(self.recognize(job)),
            None => {
                self.cancel();
                None
            }
        }
    }

    /// Listens to a source, also if one was being listened to. The user has said yes.
    pub fn listen_to(&self, source: String) {
        self.begin(source, |running, settings, source| {
            let listen = running.listen.clone();
            let source = source.to_owned();
            (running.recognizer).start(settings, move || listen(&source))
        });
    }

    /// Sends the fingerprint of the recognition that failed once more. False if there is none.
    pub fn try_again(&self) -> bool {
        let (again, source) = {
            let current = lock(&self.0.current);
            (current.again.clone(), current.source.clone())
        };
        let Some(signature) = again else {
            return false;
        };
        self.begin(source, move |running, settings, _| {
            running.recognizer.try_again(settings, signature)
        });
        true
    }

    fn begin(
        &self,
        source: String,
        start: impl FnOnce(&Running, &SongSettings, &str) -> Result<Recognition, RecognizeError>
        + Send
        + 'static,
    ) {
        let run = {
            let mut current = lock(&self.0.current);
            current.end();
            current.state = SongState::Running(Stage::Opening);
            current.source.clone_from(&source);
            current.run
        };
        self.set_level(f32::NEG_INFINITY);
        self.set_heard(Duration::ZERO);
        self.0.news.publish(SongNews::Changed);
        let this = self.clone();
        let work = move || {
            let outcome = this.follow(run, &source, start);
            if let Some(outcome) = outcome {
                this.ended(run, &source, outcome);
            }
        };
        if let Err(error) = spawn(NEWS_THREAD, work) {
            self.fail(run, RecognizeError::Stopped(error.to_string()), None);
        }
    }

    /// Runs a recognition and tells how it goes. `None` if it was given up.
    fn follow(
        &self,
        run: u64,
        source: &str,
        start: impl FnOnce(&Running, &SongSettings, &str) -> Result<Recognition, RecognizeError>,
    ) -> Option<Outcome> {
        let failed = |error| Some(Outcome::Failed { error, again: None });
        let running = match self.0.slot.get() {
            Ok(running) => running,
            Err(error) => return failed(RecognizeError::Stopped(error.to_string())),
        };
        wait_for(&running.recognizer);
        let events = {
            // Held, so that nobody can give it up between the look and the start.
            let mut current = lock(&self.0.current);
            if current.run != run {
                return None;
            }
            let recognition = match start(&running, &self.settings(), source) {
                Ok(recognition) => recognition,
                Err(error) => return failed(error),
            };
            let events = recognition.events().clone();
            current.recognition = Some(recognition);
            events
        };
        for event in events {
            match event {
                Event::Stage(stage) => {
                    self.set(run, SongState::Running(stage))?;
                    self.0.news.publish(SongNews::Changed);
                }
                // The other one follows at once.
                Event::Level(level) => self.set_level(level),
                Event::Heard(sound) => {
                    self.set_heard(sound);
                    self.0.levels.publish(());
                }
                Event::Done(outcome) => return Some(outcome),
            }
        }
        failed(RecognizeError::Stopped("it ended without a word".into()))
    }

    fn set_level(&self, level: f32) {
        self.0.level.store(level.to_bits(), Ordering::Relaxed);
    }

    fn set_heard(&self, sound: Duration) {
        let share = sound.as_secs_f32() / MOST.as_secs_f32();
        self.0.heard.store(share.to_bits(), Ordering::Relaxed);
    }

    /// Changes the state, unless the recognition was given up.
    fn set(&self, run: u64, state: SongState) -> Option<()> {
        let mut current = lock(&self.0.current);
        (current.run == run).then(|| current.state = state)
    }

    fn ended(&self, run: u64, source: &str, outcome: Outcome) {
        match outcome {
            Outcome::Found(song) => {
                let song = Arc::new(*song);
                if self.turn() == run
                    && let Ok(running) = self.0.slot.get()
                {
                    running.covers.expect(&song);
                }
                if self.finish(run, SongState::Found(song.clone()), None) {
                    self.0.diagnostics.clear(ServiceId::Songs, REFUSED);
                    self.remember(&song, source);
                }
            }
            Outcome::NotFound => {
                self.0.diagnostics.clear(ServiceId::Songs, REFUSED);
                self.finish(run, SongState::NotFound, None);
            }
            Outcome::Failed { error, again } => self.fail(run, error, again),
        }
    }

    fn fail(&self, run: u64, error: RecognizeError, again: Option<Signature>) {
        if let RecognizeError::Service(NoAnswer::Refused { .. } | NoAnswer::Changed(_)) = &error {
            let problem = Diagnostic::warning(ServiceId::Songs, REFUSED, error.to_string());
            self.0.diagnostics.report(problem);
        }
        let state = SongState::Failed {
            error,
            can_try_again: again.is_some(),
        };
        self.finish(run, state, again);
    }

    /// The end of a recognition. False if it was given up before.
    fn finish(&self, run: u64, state: SongState, again: Option<Signature>) -> bool {
        {
            let mut current = lock(&self.0.current);
            if current.run != run {
                return false;
            }
            current.recognition = None;
            current.state = state.clone();
            current.again = again;
        }
        self.0.news.publish(SongNews::Changed);
        self.0.news.publish(SongNews::Ended(run, state));
        true
    }

    fn remember(&self, song: &Song, source: &str) {
        let Ok(running) = self.0.slot.get() else {
            return;
        };
        let known = lock(&self.0.known).clone();
        let known = known.iter().find(|info| info.id.as_str() == source);
        let kind = match (source, known) {
            (WHAT_I_HEAR, _) => SourceKind::SystemAudio,
            (_, Some(info)) => info.kind,
            _ => Audio::kind_of(source),
        };
        let mut history = lock(&running.history);
        let now = std::time::SystemTime::now();
        let (_, saved) = history.add(song.clone(), kind, now);
        self.publish(&running.covers, &history);
        drop(history);
        self.note_saved(saved);
    }

    /// Says whether the history is on the disk as it should be.
    fn note_saved(&self, saved: Result<(), deck_songs::HistoryError>) {
        let diagnostics = &self.0.diagnostics;
        match saved {
            // The file that is there was not even read, and stays as it is.
            Ok(()) if self.0.is_only_in_memory.load(Ordering::Relaxed) => {}
            Ok(()) => diagnostics.clear(ServiceId::Songs, NOT_SAVED),
            Err(error) => {
                let problem = format!("The history of songs is not saved: {error}");
                let problem = Diagnostic::warning(ServiceId::Songs, NOT_SAVED, problem);
                diagnostics.report(problem);
            }
        }
    }

    /// Gives up what is going on, and forgets what it came to. False if there was nothing.
    pub fn cancel(&self) -> bool {
        let was_idle = {
            let mut current = lock(&self.0.current);
            current.end();
            std::mem::take(&mut current.state) == SongState::Idle
        };
        if !was_idle {
            self.0.news.publish(SongNews::Changed);
        }
        !was_idle
    }

    /// The window that showed this [turn](Self::turn) is gone. A recognition goes on, and everything else is
    /// over: a question that was not answered, and a result that was seen. Something that began since is not
    /// touched, as a window may be cleaned up only after it.
    pub fn leave(&self, turn: u64) {
        if self.is_running() {
            // The page may show it now.
            self.0.news.publish(SongNews::Changed);
        } else if self.turn() == turn {
            self.cancel();
        }
    }

    /// Does what the settings say, until `stopped`.
    fn follow_settings(
        &self,
        running: &Running,
        mut last: SongSettings,
        changes: &Receiver<deck_core::settings::SettingsChange>,
        stopped: &Receiver<()>,
    ) {
        loop {
            let goes_on = flume::Selector::new()
                .recv(changes, |change| change.ok())
                .recv(stopped, |_| None)
                .wait();
            let Some(change) = goes_on else {
                return;
            };
            if change.section != SongSettings::NAME {
                continue;
            }
            let now = self.settings();
            if last.is_accepted(QUESTION_VERSION) && !now.is_accepted(QUESTION_VERSION) {
                self.cancel();
            }
            let kept = |songs: &SongSettings| (songs.keep_history, songs.history_limit);
            if kept(&last) != kept(&now) {
                let mut history = lock(&running.history);
                let saved = history.configure(now.keep_history, now.history_limit);
                self.publish(&running.covers, &history);
                drop(history);
                self.note_saved(saved);
                if !now.keep_history || !self.0.is_only_in_memory.load(Ordering::Relaxed) {
                    running.covers.keep(now.keep_history);
                }
            }
            last = now;
        }
    }
}

impl Current {
    /// Drops everything of the recognition there is.
    fn end(&mut self) {
        self.run += 1;
        self.recognition = None;
        self.again = None;
        self.wish = None;
    }
}

/// Waits until no recognition runs.
fn wait_for(recognizer: &Recognizer) {
    let until = Instant::now() + PATIENCE;
    while recognizer.is_running() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The arguments of [`RECOGNIZE`] and [`RECOGNIZE_QUIETLY`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Wanted {
    source: Option<String>,
}

fn register_commands(songs: &Songs, commands: &CommandRegistry, requests: &Sender<Request>) {
    let words = [
        "shazam",
        "recognise",
        "identify",
        "what song",
        "music",
        "title",
    ];
    let recognize = |id: &str, title: &str, is_quiet: bool| {
        let requests = requests.clone();
        let command = Command::new(id, title)
            .with_category(category::SONGS)
            .with_icon("disc-3")
            .with_keywords(words);
        let handler = move |invocation: &Invocation| {
            let wanted: Wanted = match invocation.args.is_null() {
                true => Wanted::default(),
                false => invocation.parse_args()?,
            };
            let job = SongJob {
                source: wanted.source,
                is_quiet,
            };
            let sent = requests.send(Request::RecognizeSong(job));
            sent.map_err(|_| CommandError::failed("the application is quitting"))
        };
        commands.register(command, Arc::new(handler));
    };
    recognize(RECOGNIZE, "Recognize Song", false);
    recognize(RECOGNIZE_QUIETLY, "Recognize Song Without a Window", true);
    let songs = songs.clone();
    let stop = Command::new(STOP_LISTENING, "Stop Listening")
        .with_category(category::SONGS)
        .with_icon("circle-stop")
        .with_keywords(["cancel", "song", "shazam"]);
    commands.register(
        stop,
        Arc::new(move |_: &Invocation| {
            songs.cancel();
            Ok(())
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(store: &SettingsStore) -> Vec<String> {
        let settings = store.all_descriptors().into_iter();
        let mut settings = settings.filter(|setting| setting.id == DEFAULT_PROVIDER);
        match settings.next().unwrap().kind {
            deck_core::settings::SettingKind::Choice { options } => {
                options.into_iter().map(|(_, name)| name).collect()
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_choices_follow_the_providers() {
        let store = SettingsStore::in_memory();
        register(&store);
        let ids = store
            .all_descriptors()
            .into_iter()
            .map(|setting| setting.id);
        let ids: Vec<_> = ids.filter(|id| id.starts_with("songs.")).collect();
        // In a build that cannot recognize songs, nothing is said about it.
        let expected = [
            ACCEPTED,
            SOURCE,
            DEFAULT_PROVIDER,
            PROVIDERS,
            "songs.keep_history",
            "songs.history_limit",
        ];
        match cfg!(feature = "shazam") {
            true => assert_eq!(ids, expected),
            false => assert_eq!(ids, [DEFAULT_PROVIDER, PROVIDERS]),
        }
        assert_eq!(choices(&store).len(), 6);
        change(&store, |songs| {
            songs.switch("tidal", true);
            songs.switch("spotify", false);
        })
        .unwrap();
        let choices = choices(&store);
        assert!(choices.contains(&"TIDAL".into()) && !choices.contains(&"Spotify".into()));
    }

    #[test]
    fn a_song_is_encoded_like_a_search_of_the_palette() {
        for text in ["AC/DC & co. #1 100% ~\"x\"_-", "Ночь", "\u{591c}\u{1f3b5}"] {
            let provider = deck_songs::MusicProvider::new("x", "X", "https://x.org/?q={query}");
            let engine =
                deck_palette::engines::SearchEngine::new("x", "X", "", "https://x.org/?q={query}");
            let song = deck_songs::Song::new(text, "");
            assert_eq!(provider.search_link(&song), engine.search_url(text));
        }
    }
}
