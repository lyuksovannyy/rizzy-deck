//! The recorder: one instance for the application, with its commands, so that a shortcut can start
//! a recording before the Recorder page was ever opened.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::notify::Level;
use super::state::{ServiceError, ServiceId, Slot};
use super::{Lifecycle, Media, Notice, Notifier};
use deck_capture::PickTarget;
use deck_core::bus::Bus;
use deck_core::command::CommandRegistry;
use deck_core::flume::{self, Selector};
use deck_core::fs::SetAside;
use deck_core::paths::Paths;
use deck_core::platform::Platform;
use deck_core::settings::{Section as _, SettingsStore};
use deck_recorder::{
    BuiltinSources, Ffmpeg, Recorder as Engine, RecorderError, RecorderEvent, RecorderHandle,
    RecorderSettings, Scene, SceneCollection, SceneItem, SourceProvider, SourceSpec,
    UnreadableFile,
};
use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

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
        let worker = std::thread::Builder::new()
            .name("recorder events".into())
            .spawn(move || {
                enum Next {
                    Event(RecorderEvent),
                    Settings(String),
                    End,
                }
                loop {
                    let next = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(&events, |event| event.map_or(Next::End, Next::Event))
                        .recv(&changes, |change| {
                            change.map_or(Next::End, |change| Next::Settings(change.section))
                        })
                        .wait();
                    match next {
                        Next::Event(event) => {
                            if let Some(notice) = news(&event) {
                                notifier.show(notice);
                            }
                        }
                        Next::Settings(section) if section == RecorderSettings::NAME => {
                            worker_handle.set_settings(this.settings.get());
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
    /// "recorder" section of the settings), `set_call` and `set_participants`, which are taken
    /// care of.
    pub fn handle(&self) -> Result<RecorderHandle, ServiceError> {
        self.slot.get()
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
        // The page asks for it in the place of the picture.
        RecorderEvent::SourceFailed { error, .. } if Media::is_not_chosen(error) => return None,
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
