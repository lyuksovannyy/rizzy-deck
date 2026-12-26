//! The recorder: one instance for the application, with its commands, so that a shortcut can start
//! a recording before the Recorder page was ever opened.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::notify::Level;
use super::state::{ServiceError, ServiceId, Slot};
use super::{Audio, Lifecycle, Media, MediaSource, Notice, Notifier, Sharing};
use deck_capture::PickTarget;
use deck_core::bus::Bus;
use deck_core::command::CommandRegistry;
use deck_core::flume::{self, Selector};
use deck_core::fs::SetAside;
use deck_core::media::SourceId;
use deck_core::paths::Paths;
use deck_core::platform::Platform;
use deck_core::settings::{Section as _, SettingsStore};
use deck_recorder::{
    BuiltinSources, Ffmpeg, IsoMedia, IsoSource, Phase, Recorder as Engine, RecorderError,
    RecorderEvent, RecorderHandle, RecorderMode, RecorderSettings, RecordingSetup, Scene,
    SceneCollection, SceneItem, Shortfall, SourceProvider, SourceSpec, SplitRules, UnreadableFile,
};
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How often the rules of split mode are applied while there are some.
const LOOK: Duration = Duration::from_secs(1);
/// The same without any, to notice that there are some now.
const REST: Duration = Duration::from_secs(5);
/// How long a recording gets to complete its files when the application quits.
const FINISH_LIMIT: Duration = Duration::from_secs(60);

/// The recorder service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Recorder {
    slot: Slot<RecorderHandle>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
}

impl Recorder {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self {
            slot: Slot::new(ServiceId::Recorder, states.clone()),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
        }
    }

    pub(super) fn start(
        &self,
        paths: &Paths,
        media: &Media,
        commands: &CommandRegistry,
        notifier: &Notifier,
        lifecycle: &Lifecycle,
    ) {
        self.slot.starting();
        let changes = self.settings.subscribe();
        let folder = paths.data_dir.join("recorder");
        let is_missing = |name: &str| !folder.join(name).exists();
        let mut has_new_scenes = is_missing("scenes.json");
        let mut has_new_setup = is_missing("setup.json");
        let sources: Arc<dyn SourceProvider> = Arc::new(BuiltinSources::new(media.provider()));
        let recorder = match Engine::start(paths, self.settings.get(), sources) {
            Ok(recorder) => recorder,
            Err(error) => {
                let error = ServiceError::unavailable(ServiceId::Recorder, error);
                self.diagnostics.report_failure(&error);
                self.slot.failed(error);
                return;
            }
        };
        let handle = recorder.handle();
        // One that could not be read starts over like a new one.
        for file in handle.unreadable_files().iter().map(unreadable_name) {
            has_new_scenes |= file == "scenes.json";
            has_new_setup |= file == "setup.json";
        }
        if has_new_setup {
            furnish_setup(&handle, media);
        }
        if has_new_scenes {
            furnish_scenes(&handle);
        }
        self.report_unreadable(&handle, notifier);
        self.check_ffmpeg();
        let events = handle.subscribe();
        handle.register_commands(commands);
        media.discord().set_recorder(handle.clone());

        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let notifier = notifier.clone();
        let worker_handle = handle.clone();
        let media = media.clone();
        follow_rate(&handle, &media, &self.settings);
        let worker = std::thread::Builder::new()
            .name("recorder events".into())
            .spawn(move || {
                enum Next {
                    Event(RecorderEvent),
                    Settings(String),
                    Look,
                    End,
                }
                let mut rules = Rules::default();
                let mut left_out = LeftOut::default();
                // The replay may have begun with the engine, before anybody listened.
                let mut first = Some(RecorderEvent::State(Box::new(worker_handle.state())));
                loop {
                    let pause = rules.follow(&worker_handle, &media);
                    let next = match first.take() {
                        Some(event) => Next::Event(event),
                        None => Selector::new()
                            .recv(&ended, |_| Next::End)
                            .recv(&events, |event| event.map_or(Next::End, Next::Event))
                            .recv(&changes, |change| {
                                change.map_or(Next::End, |change| Next::Settings(change.section))
                            })
                            .wait_timeout(pause)
                            .unwrap_or(Next::Look),
                    };
                    match next {
                        Next::Look => {}
                        Next::Event(event) => {
                            if matches!(event, RecorderEvent::State(_)) {
                                follow_rate(&worker_handle, &media, &this.settings);
                            }
                            if left_out.is_about(&event) {
                                let settings = this.settings.get();
                                let notice = left_out.look(&worker_handle, &media, &settings);
                                notice.into_iter().for_each(|notice| notifier.show(notice));
                            }
                            if !media.discord().is_offered() && is_about_discord(&event) {
                                continue;
                            }
                            if let Some(notice) = news(&event) {
                                notifier.show(notice);
                            }
                        }
                        Next::Settings(section) if section == RecorderSettings::NAME => {
                            worker_handle.set_settings(this.settings.get());
                            follow_rate(&worker_handle, &media, &this.settings);
                            this.check_ffmpeg();
                        }
                        Next::Settings(_) => {}
                        Next::End => break,
                    }
                }
            });
        // Before `ready`, whose result does not matter then: a stop that comes first runs this at
        // once.
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Recorder, FINISH_LIMIT, move || {
            this.slot.stop();
            // Stops and completes what is being recorded.
            drop(recorder);
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the recorder's event thread panicked");
            }
        });
        let _ = self.slot.ready(handle);
    }

    /// Tells of files that could not be read. Without that, scenes would seem to be gone.
    fn report_unreadable(&self, handle: &RecorderHandle, notifier: &Notifier) {
        for found in handle.unreadable_files() {
            let name = unreadable_name(found);
            let (title, lost) = match &*name {
                "scenes.json" => (
                    "The scenes could not be read",
                    "The recorder started with a new scene",
                ),
                _ => (
                    "The choice of what is recorded could not be read",
                    "The recorder has its usual sound again, and no separate files",
                ),
            };
            let problem = match found {
                UnreadableFile::SetAside(aside) => {
                    Diagnostic::set_aside(ServiceId::Recorder, aside, lost)
                }
                UnreadableFile::InPlace { file, reason } => {
                    Diagnostic::stuck_file(ServiceId::Recorder, file, reason, lost)
                }
            };
            let text = problem.fix.clone().unwrap_or_default();
            notifier.show(Notice::new(Level::Warning, title, text).with_tag(&*name));
            self.diagnostics.report(problem);
        }
    }

    /// Looks for ffmpeg again and reports whether it is missing. Runs it, so not on the main
    /// thread.
    pub fn check_ffmpeg(&self) {
        let settings: RecorderSettings = self.settings.get();
        match Ffmpeg::locate(settings.ffmpeg()) {
            Ok(_) => self.diagnostics.clear(ServiceId::Recorder, "ffmpeg"),
            Err(error) => {
                let problem = ffmpeg_problem(&error, settings.ffmpeg());
                let fix = match ffmpeg_command() {
                    Some(command) => format!("Install it with `{command}`, then try again."),
                    None => "Install it, then try again.".to_owned(),
                };
                self.diagnostics.report(
                    Diagnostic::warning(ServiceId::Recorder, "ffmpeg", problem).with_fix(fix),
                );
            }
        }
    }

    /// The recorder's own handle: scenes, setup, recording, replay, preview frames, events.
    /// Everything there may be used, except for `register_commands`, `set_settings` (change the
    /// "recorder" section of the settings), `set_call`, `set_participants` and `set_matched`, which are
    /// taken care of.
    ///
    /// # For a page
    ///
    /// - The mode and what each records are in [`RecorderHandle::setup`]: `mode`, and for split mode
    ///   `split.sources` and `split.fps`. Change them with [`RecorderHandle::set_setup`], which also
    ///   saves them. [`super::Media::sources`] has what can be chosen, and [`split_source`] makes the
    ///   entry for it.
    /// - [`RecorderHandle::state`] and [`RecorderEvent::State`] say how a recording is doing: `mode`,
    ///   `tracks` with the health of every file, and `frames` with the measured frame rate and what is
    ///   too slow.
    pub fn handle(&self) -> Result<RecorderHandle, ServiceError> {
        self.slot.get()
    }
}

/// The highest frame rate anything is recorded with.
fn recorded_rate(
    setup: &RecordingSetup,
    scene: Option<&Scene>,
    settings: &RecorderSettings,
) -> u32 {
    fn own<'a>(sources: impl IntoIterator<Item = &'a IsoSource>) -> f64 {
        let rates = sources
            .into_iter()
            .filter_map(|source| match &source.media {
                IsoMedia::Video { fps, .. } => *fps,
                IsoMedia::Audio { .. } => None,
            });
        rates.map(|rate| rate.as_f64()).fold(0.0, f64::max)
    }
    let rate = match setup.mode {
        RecorderMode::Split => own(setup.split.recorded()).max(setup.split.fps.as_f64()),
        RecorderMode::Standard => {
            let single = match settings.record_sources {
                true => own(&setup.sources).max(f64::from(settings.source_fps)),
                false => 0.0,
            };
            single.max(scene.map_or(0.0, |scene| scene.fps.as_f64()))
        }
    };
    rate.ceil() as u32
}

/// Has the screens and cameras deliver as many pictures as are recorded. Not while something is
/// recorded already: opening them anew takes a moment, in which the picture stands still.
fn follow_rate(recorder: &RecorderHandle, media: &Media, settings: &SettingsStore) {
    if recorder.is_recording() {
        return;
    }
    let scenes = recorder.scenes();
    let rate = recorded_rate(&recorder.setup(), scenes.active_scene(), &settings.get());
    media.set_recorded_rate(rate);
}

/// What a scene or a setup is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// A recording.
    Recording,
    /// The instant replay.
    Replay,
    /// The virtual camera, which shows a scene in either mode of the recorder.
    Camera,
}

/// The screens, windows and cameras that are in use then, each once, with their names. What the rules of
/// split mode find is not among them: nobody is asked for that.
pub fn pictures_of(
    what: Use,
    setup: &RecordingSetup,
    scene: Option<&Scene>,
    settings: &RecorderSettings,
) -> Vec<(String, SourceSpec)> {
    let is_split = what != Use::Camera && setup.mode == RecorderMode::Split;
    let (has_scene, has_files) = match what {
        Use::Camera => (true, false),
        _ if is_split => (false, true),
        Use::Recording => (settings.record_program, settings.record_sources),
        Use::Replay => (true, settings.replay_sources),
    };
    let items = scene.into_iter().filter(|_| has_scene);
    let items = items.flat_map(|scene| &scene.items);
    let shown = items.filter(|item| item.visible).map(|item| {
        let name = match (item.name.trim(), &item.source) {
            ("", SourceSpec::Window { .. }) => "Window",
            ("", SourceSpec::Camera { .. }) => "Camera",
            ("", _) => "Screen",
            (name, _) => name,
        };
        (name.to_owned(), &item.source)
    });
    let files: Vec<&IsoSource> = match (has_files, is_split) {
        (false, _) => Vec::new(),
        (true, true) => setup.split.recorded().collect(),
        (true, false) => setup.sources.iter().collect(),
    };
    let files = files.into_iter().filter_map(|file| match &file.media {
        IsoMedia::Video { source, .. } => Some((file.name.clone(), source)),
        IsoMedia::Audio { .. } => None,
    });
    let mut found: Vec<(String, SourceSpec)> = Vec::new();
    for (name, source) in shown.chain(files) {
        if Media::shared_id(source).is_some() && !found.iter().any(|(_, other)| other == source) {
            found.push((name, source.clone()));
        }
    }
    found
}

/// Those of them that stay empty because the user has not chosen them, or does not share them. Without the
/// ones that the user is being asked for right now.
pub(super) fn left_out(
    media: &Media,
    pictures: &[(String, SourceSpec)],
) -> Vec<(SourceId, String)> {
    let mut left: Vec<(SourceId, String)> = Vec::new();
    for (name, source) in pictures {
        if let Some(id) = Media::shared_id(source)
            && media.sharing(source) != Sharing::Ready
            && !media.is_asking(source)
        {
            left.push((id.clone(), name.clone()));
        }
    }
    left
}

/// Says what is missing, so that nobody finds out only when it is too late. The desktop does not ask then:
/// nobody was told that it would, and its dialog could cover a game.
pub(super) fn left_out_notice(what: Use, left: &[(SourceId, String)]) -> Option<Notice> {
    let names: Vec<_> = (left.iter())
        .map(|(_, name)| format!("\u{201c}{name}\u{201d}"))
        .collect();
    let (last, others) = names.split_last()?;
    let (title, it) = match others {
        [] => (format!("{last} is not shared"), "it"),
        _ => (
            format!("{} and {last} are not shared", others.join(", ")),
            "them",
        ),
    };
    let missing = match (what, others.is_empty()) {
        (Use::Camera, true) => "The virtual camera leaves it out.",
        (Use::Camera, false) => "The virtual camera leaves them out.",
        (_, true) => "It is recorded without a picture.",
        (_, false) => "They are recorded without a picture.",
    };
    let text = format!("{missing} Open the recorder to share {it}.");
    let tag = match what {
        Use::Camera => "not shared, camera",
        _ => "not shared",
    };
    Some(Notice::new(Level::Warning, title, text).with_tag(tag))
}

/// Tells once in every recording and replay of each source that is left out.
#[derive(Default)]
struct LeftOut {
    /// Whether a recording and the replay are on.
    running: (bool, bool),
    told: HashSet<SourceId>,
}

impl LeftOut {
    /// Whether this may have changed what is left out.
    fn is_about(&mut self, event: &RecorderEvent) -> bool {
        match event {
            RecorderEvent::State(state) => {
                let now = (state.phase != Phase::Idle, state.replay.active);
                std::mem::replace(&mut self.running, now) != now
            }
            RecorderEvent::SceneChanged(_) => true,
            RecorderEvent::SourceFailed { error, .. } => Media::is_unshared(error),
            _ => false,
        }
    }

    fn look(
        &mut self,
        recorder: &RecorderHandle,
        media: &Media,
        settings: &RecorderSettings,
    ) -> Option<Notice> {
        let (setup, scenes) = (recorder.setup(), recorder.scenes());
        let uses = [
            (self.running.0, Use::Recording),
            (self.running.1, Use::Replay),
        ];
        let mut left: Vec<(SourceId, String)> = Vec::new();
        for (_, what) in uses.into_iter().filter(|(is_on, _)| *is_on) {
            let pictures = pictures_of(what, &setup, scenes.active_scene(), settings);
            for new in left_out(media, &pictures) {
                if !left.contains(&new) {
                    left.push(new);
                }
            }
        }
        if self.running == (false, false) {
            self.told.clear();
        }
        let is_new = left.iter().any(|(id, _)| !self.told.contains(id));
        // One that is shared now is told again when that ends.
        self.told = left.iter().map(|(id, _)| id.clone()).collect();
        left_out_notice(Use::Recording, &left).filter(|_| is_new)
    }
}

/// Gives the recorder what the rules of split mode are about.
#[derive(Default)]
struct Rules {
    matched: Vec<IsoSource>,
    /// When the screens and windows were listed last.
    listed: Option<Instant>,
}

impl Rules {
    /// Looks what there is, and says how long to wait before the next look.
    fn follow(&mut self, recorder: &RecorderHandle, media: &Media) -> Duration {
        let state = recorder.state();
        let setup = recorder.setup();
        let rules = &setup.split.rules;
        let is_on = setup.mode == RecorderMode::Split && rules.is_any();
        if !is_on && self.matched.is_empty() {
            return REST;
        }
        let is_recording = state.phase != Phase::Idle;
        // A replay has to have what appeared while it was filled.
        let is_running = is_recording || state.replay.active;
        let has_pictures = rules.screens || !rules.windows_of.is_empty();
        let is_old = (self.listed).is_none_or(|listed| listed.elapsed() > 2 * LOOK);
        // Where the desktop asks for each, looking again finds nothing that a rule could add.
        let is_asked = || {
            let sources = media.sources();
            sources
                .iter()
                .any(|source| Media::is_picker(&source.info.id))
        };
        if is_on && has_pictures && is_running && is_old && !is_asked() {
            self.listed = Some(Instant::now());
            media.refresh();
        }
        let mut found: Vec<IsoSource> = match is_on {
            true => (media.sources().iter())
                .filter(|source| is_matched(rules, source))
                .filter_map(split_source)
                .collect(),
            false => Vec::new(),
        };
        // A window whose title has changed is still the one that is recorded.
        for new in &mut found {
            if let Some(old) = self.matched.iter().find(|old| old.same_media(new)) {
                new.clone_from(old);
            }
        }
        if is_recording {
            // What goes away may come back into the same file.
            let gone = self.matched.iter();
            let gone = gone.filter(|old| !found.iter().any(|new| new.same_media(old)));
            let gone: Vec<_> = gone.cloned().collect();
            found.splice(0..0, gone);
        }
        if found != self.matched {
            recorder.set_matched(found.clone());
            self.matched = found;
        }
        if is_on { LOOK } else { REST }
    }
}

/// Whether a rule of split mode adds this source.
pub fn is_matched(rules: &SplitRules, source: &MediaSource) -> bool {
    use deck_core::media::SourceKind;
    let info = &source.info;
    match info.kind {
        // Where the desktop asks for each, nobody can say what there is.
        _ if Media::is_picker(&info.id) => false,
        SourceKind::Display => rules.screens,
        SourceKind::Window => rules.windows_of.contains(&info.detail),
        SourceKind::AppAudio => rules.apps && Audio::is_app(&info.id),
        _ => false,
    }
}

/// What split mode records of a source that was chosen from [`super::Media::sources`]. `None` for
/// something that is neither a picture nor a sound.
pub fn split_source(source: &MediaSource) -> Option<IsoSource> {
    use deck_core::media::SourceKind;
    let (id, name) = (source.info.id.clone(), source.info.name.clone());
    let spec = match source.info.kind {
        // On Wayland every use has a choice of its own.
        SourceKind::Display if Media::is_picker(&id) => SourceSpec::Display {
            id: Media::new_picker_id(PickTarget::Display),
        },
        SourceKind::Window if Media::is_picker(&id) => SourceSpec::Window {
            id: Media::new_picker_id(PickTarget::Window),
            title: String::new(),
        },
        SourceKind::Display => SourceSpec::Display { id },
        SourceKind::Window => SourceSpec::Window {
            id,
            title: name.clone(),
        },
        SourceKind::Camera => SourceSpec::Camera { id },
        kind if source.audio => return Some(IsoSource::audio(name, id, kind)),
        _ => return None,
    };
    Some(IsoSource::video(name, spec))
}

/// Whether this is about a source of a call, from what was saved while they were offered.
fn is_about_discord(event: &RecorderEvent) -> bool {
    match event {
        RecorderEvent::SourceFailed { source, .. } | RecorderEvent::SourceEnded { source, .. } => {
            let source = source.to_lowercase();
            ["discord camera of", "discord stream of", "discord:"]
                .iter()
                .any(|start| source.starts_with(start))
        }
        _ => false,
    }
}

fn ffmpeg_problem(error: &RecorderError, set: Option<&Path>) -> String {
    match (error, set) {
        (RecorderError::FfmpegMissing { .. }, None) => {
            "Recording needs ffmpeg, which was not found.".to_owned()
        }
        (RecorderError::FfmpegMissing { .. }, Some(path)) => format!(
            "Recording needs ffmpeg, and {} from the settings does not work.",
            path.display()
        ),
        (RecorderError::FfmpegTooOld { version, path, .. }, _) => format!(
            "Recording needs ffmpeg 5.1 or newer, and {} is {version}.",
            path.display()
        ),
        (other, _) => other.to_string(),
    }
}

/// The command that installs ffmpeg on this system, if there is a usual one.
pub fn ffmpeg_command() -> Option<&'static str> {
    static COMMAND: OnceLock<Option<&'static str>> = OnceLock::new();
    *COMMAND.get_or_init(|| match Platform::current() {
        Platform::Windows => Some("winget install Gyan.FFmpeg"),
        Platform::MacOs => Some("brew install ffmpeg"),
        Platform::Linux => {
            let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            linux_command(&release)
        }
    })
}

/// Goes by the distribution, or by the one it is made from.
fn linux_command(os_release: &str) -> Option<&'static str> {
    let value = |key: &str| {
        let mut lines = os_release.lines();
        let value = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
        value
            .unwrap_or_default()
            .trim_matches(['"', '\''])
            .to_owned()
    };
    let names = format!("{} {}", value("ID"), value("ID_LIKE"));
    names.split_whitespace().find_map(|name| match name {
        "arch" | "cachyos" | "manjaro" => Some("sudo pacman -S ffmpeg"),
        "debian" | "ubuntu" => Some("sudo apt install ffmpeg"),
        "fedora" => Some("sudo dnf install ffmpeg"),
        "suse" | "opensuse" => Some("sudo zypper install ffmpeg"),
        _ => None,
    })
}

/// The name of a file that could not be read.
fn unreadable_name(found: &UnreadableFile) -> Cow<'_, str> {
    let (UnreadableFile::SetAside(SetAside { file, .. }) | UnreadableFile::InPlace { file, .. }) =
        found;
    file.file_name().unwrap_or_default().to_string_lossy()
}

/// What a new user hears in a recording: everything that is heard, and the microphone.
fn furnish_setup(recorder: &RecorderHandle, media: &Media) {
    let mut setup = recorder.setup();
    setup.audio = media.default_tracks();
    recorder.set_setup(setup);
}

/// What a new user records: the screen.
fn furnish_scenes(recorder: &RecorderHandle) {
    let mut scene = Scene::new("Screen");
    let size = (scene.canvas.width as f32, scene.canvas.height as f32);
    let screen = SourceSpec::Display {
        id: Media::new_picker_id(PickTarget::Display),
    };
    let mut item = SceneItem::new(screen, 0.0, 0.0, size.0, size.1);
    item.name = "Screen".into();
    // Elsewhere the display has an id that is only known once it was listed, on the page.
    if cfg!(target_os = "linux") {
        scene = scene.with_item(item);
    }
    if let Err(error) = recorder.set_scenes(SceneCollection::of(scene)) {
        log::error!("the first scene could not be saved: {error}");
    }
}

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

/// A source for a title. What was picked in the dialog of the desktop has only a number.
fn source_name(described: &str) -> String {
    if let Some((_, id)) = described.split_once(' ')
        && Media::is_picker(&id.into())
    {
        return if id.starts_with("portal:display") {
            "The chosen screen".to_owned()
        } else {
            "The chosen window".to_owned()
        };
    }
    capitalized(described)
}

/// What the user hears of without looking at the page.
fn news(event: &RecorderEvent) -> Option<Notice> {
    let folder = |folder: &std::path::Path| folder.display().to_string();
    let notice = match event {
        RecorderEvent::Started { .. } => {
            Notice::new(Level::Info, "Recording", "").with_tag("recorder")
        }
        RecorderEvent::Finished {
            folder: path,
            more_files,
            ..
        } => {
            let mut text = folder(path);
            if !more_files.is_empty() {
                let parts = more_files.len() + 1;
                text = format!("{text}. An encoder stopped, so the video is in {parts} files.");
            }
            Notice::new(Level::Success, "Recording saved", text).with_tag("recorder")
        }
        RecorderEvent::EncoderReplaced {
            track,
            reason,
            file,
            encoder,
        } => {
            let what = match track.as_str() {
                "program" => "the whole scene".to_owned(),
                other => format!("\u{201c}{other}\u{201d}"),
            };
            let lost = "The last moments before that may be missing.";
            let with = encoder.as_ref().map(|name| format!(" with {name}"));
            let on = match file {
                Some(file) => format!("The recording goes on in {file}"),
                None => "The replay goes on".to_owned(),
            };
            let on = format!("{on}{}. {lost}", with.unwrap_or_default());
            let reason = capitalized(reason.trim_end_matches('.'));
            let title = format!("The encoder of {what} stopped");
            Notice::new(Level::Warning, title, format!("{on} {reason}."))
        }
        RecorderEvent::RateMissed {
            track,
            reason,
            measured,
            wanted,
        } => {
            let title = format!("The recording has {measured:.0} of {wanted:.0} frames per second");
            let help = match reason {
                Shortfall::Encoder => {
                    "Choose another encoder, a lower quality or a smaller picture."
                }
                _ => "Choose a smaller picture or a lower frame rate.",
            };
            let text = format!("{track}: {reason}. {help}");
            Notice::new(Level::Warning, title, text).with_tag("frame rate")
        }
        RecorderEvent::HardwareFull {
            track,
            full,
            instead,
        } => {
            let text = format!(
                "It takes no more videos with {full} at the same time, so \u{201c}{track}\u{201d} \
                 is encoded with {instead}. That needs a good part of the processor."
            );
            Notice::new(Level::Warning, "The graphics card is full", text).with_tag("hardware")
        }
        RecorderEvent::ReplayShortened { length, bytes } => {
            let text = format!(
                "It took {} MB of memory, so it keeps only the last {} s now. Keep it on the disk \
                 or choose a lower quality for a longer one.",
                bytes >> 20,
                length.as_secs()
            );
            Notice::new(Level::Warning, "The instant replay is shorter", text).with_tag("replay")
        }
        RecorderEvent::ReplaySaved { folder: path, .. } => {
            Notice::new(Level::Success, "Replay saved", folder(path)).with_tag("replay")
        }
        // The page says so in the place of the picture, and `LeftOut` while it is recorded.
        RecorderEvent::SourceFailed { error, .. } if Media::is_unshared(error) => return None,
        RecorderEvent::SourceFailed { source, error } => {
            let source = source_name(source);
            Notice::new(
                Level::Warning,
                format!("{source} cannot be recorded"),
                error.to_string(),
            )
            .with_tag(source)
        }
        RecorderEvent::SourceEnded { source, reason } => {
            let source = source_name(source);
            let what = "It is black or silent until it is back.";
            Notice::new(
                Level::Warning,
                format!("{source} is gone"),
                match reason {
                    Some(reason) => format!("{}. {what}", capitalized(reason)),
                    None => what.to_owned(),
                },
            )
            .with_tag(source)
        }
        RecorderEvent::LowDiskSpace { free } => Notice::new(
            Level::Warning,
            "The disk is almost full",
            format!("{} MB are free for the recording.", free >> 20),
        ),
        RecorderEvent::Failed { what, reason } => {
            Notice::new(Level::Error, what.clone(), reason.clone())
        }
        RecorderEvent::State(_)
        | RecorderEvent::Marked { .. }
        | RecorderEvent::SceneChanged(_)
        | RecorderEvent::FormatDeferred { .. } => return None,
    };
    Some(notice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_about_what_can_be_listed() {
        use deck_core::media::{SourceInfo, SourceKind};
        let source = |id: &str, kind, detail: &str| MediaSource {
            info: SourceInfo::new(id, kind, "Name").with_detail(detail),
            video: true,
            audio: false,
            live: true,
            note: String::new(),
        };
        let sources = [
            source("x11:DP-1", SourceKind::Display, "2560 x 1440"),
            source("portal:display", SourceKind::Display, ""),
            source("window:1", SourceKind::Window, "Firefox"),
            source("window:2", SourceKind::Window, "Kate"),
            source("mixer:app:Firefox", SourceKind::AppAudio, ""),
            source("mixer:channel:3", SourceKind::AppAudio, ""),
        ];
        let matched = |rules: SplitRules| -> Vec<&str> {
            let sources = sources.iter().filter(|it| is_matched(&rules, it));
            sources.map(|it| it.info.id.as_str()).collect()
        };
        assert!(matched(SplitRules::default()).is_empty());
        let rules = SplitRules {
            screens: true,
            windows_of: vec!["Firefox".into()],
            apps: true,
        };
        assert_eq!(
            matched(rules),
            ["x11:DP-1", "window:1", "mixer:app:Firefox"]
        );
    }

    #[test]
    fn what_a_recording_uses_goes_by_its_mode() {
        let screen = |n: u32| SourceSpec::Display {
            id: format!("portal:display:{n}").into(),
        };
        let item = |n: u32| SceneItem::new(screen(n), 0.0, 0.0, 10.0, 10.0);
        let mut hidden = item(2);
        hidden.visible = false;
        let mut named = item(3);
        named.name = "Game".into();
        let scene = Scene::new("One")
            .with_item(item(1))
            .with_item(hidden)
            .with_item(named);
        let mut setup = RecordingSetup {
            sources: vec![
                IsoSource::video("Game file", screen(3)),
                IsoSource::video("Chat", screen(4)),
            ],
            ..RecordingSetup::default()
        };
        setup.split.sources = vec![
            IsoSource::video("Left", screen(5)),
            IsoSource::video("Right", screen(6)),
        ];
        setup.split.off = vec!["portal:display:6".into()];
        let mut settings = RecorderSettings {
            record_program: true,
            record_sources: true,
            replay_sources: false,
            ..RecorderSettings::default()
        };
        let names = |what, setup: &RecordingSetup, settings: &RecorderSettings| {
            let used = pictures_of(what, setup, Some(&scene), settings).into_iter();
            used.map(|(name, _)| name).collect::<Vec<_>>()
        };
        assert_eq!(
            names(Use::Recording, &setup, &settings),
            ["Screen", "Game", "Chat"]
        );
        assert_eq!(names(Use::Replay, &setup, &settings), ["Screen", "Game"]);
        settings.record_program = false;
        assert_eq!(
            names(Use::Recording, &setup, &settings),
            ["Game file", "Chat"]
        );
        setup.mode = RecorderMode::Split;
        assert_eq!(names(Use::Recording, &setup, &settings), ["Left"]);
        assert_eq!(names(Use::Camera, &setup, &settings), ["Screen", "Game"]);
    }

    #[test]
    fn what_is_left_out_is_told_in_one_notice() {
        let left = |names: &[&str]| -> Vec<(SourceId, String)> {
            let names = names
                .iter()
                .map(|name| ((*name).into(), (*name).to_owned()));
            names.collect()
        };
        assert_eq!(left_out_notice(Use::Recording, &[]), None);
        let one = left_out_notice(Use::Recording, &left(&["Screen 2"])).unwrap();
        assert_eq!(one.title, "\u{201c}Screen 2\u{201d} is not shared");
        assert!(one.body.starts_with("It is recorded without a picture."));
        let more = left_out_notice(Use::Camera, &left(&["A", "B", "C"])).unwrap();
        assert_eq!(
            more.title,
            "\u{201c}A\u{201d}, \u{201c}B\u{201d} and \u{201c}C\u{201d} are not shared"
        );
        assert_ne!(more.tag, one.tag);
    }

    #[test]
    fn names_one_command_for_the_distribution() {
        let arch = linux_command("NAME=\"Arch Linux\"\nID=arch\n");
        assert_eq!(arch, Some("sudo pacman -S ffmpeg"));
        let mint = linux_command("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n");
        assert_eq!(mint, Some("sudo apt install ffmpeg"));
        assert_eq!(linux_command("ID=other"), None);
    }

    #[test]
    fn sources_have_a_name_in_a_notice() {
        assert_eq!(
            source_name("display portal:display:1f"),
            "The chosen screen"
        );
        assert_eq!(source_name("window portal:window:1f"), "The chosen window");
        assert_eq!(source_name("camera Webcam"), "Camera Webcam");
    }

    #[test]
    fn a_missing_ffmpeg_is_told_without_the_way_to_get_it() {
        let missing = RecorderError::ffmpeg_missing();
        let text = "Recording needs ffmpeg, which was not found.";
        assert_eq!(ffmpeg_problem(&missing, None), text);
        let set = ffmpeg_problem(&missing, Some(Path::new("/a/ffmpeg")));
        assert!(set.contains("/a/ffmpeg from the settings"), "{set}");
    }
}
