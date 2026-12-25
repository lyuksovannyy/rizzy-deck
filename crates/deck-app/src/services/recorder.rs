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
use deck_core::paths::Paths;
use deck_core::settings::{Section as _, SettingsStore};
use deck_recorder::{
    AudioTrackSpec, BuiltinSources, Ffmpeg, Recorder as Engine, RecorderEvent, RecorderHandle,
    RecorderSettings, Scene, SceneCollection, SceneItem, SourceProvider, SourceSpec,
};
use std::sync::Arc;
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
        let is_new = !paths.data_dir.join("recorder").join("scenes.json").exists();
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
        if is_new {
            furnish(&handle);
        }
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

    fn check_ffmpeg(&self) {
        let settings: RecorderSettings = self.settings.get();
        match Ffmpeg::locate(settings.ffmpeg()) {
            Ok(_) => self.diagnostics.clear(ServiceId::Recorder, "ffmpeg"),
            Err(error) => self.diagnostics.report(Diagnostic::warning(
                ServiceId::Recorder,
                "ffmpeg",
                error.to_string(),
            )),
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

/// What a new user records: the screen, with what the audience of the mixer hears.
fn furnish(recorder: &RecorderHandle) {
    let mut setup = recorder.setup();
    if setup.audio.is_empty() {
        setup
            .audio
            .push(AudioTrackSpec::new("mixer:stream", "Stream Mix"));
        recorder.set_setup(setup);
    }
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

/// What the user hears of without looking at the page.
fn news(event: &RecorderEvent) -> Option<Notice> {
    let folder = |folder: &std::path::Path| folder.display().to_string();
    let notice = match event {
        RecorderEvent::Started { .. } => {
            Notice::new(Level::Info, "Recording", "").with_tag("recorder")
        }
        RecorderEvent::Finished { folder: path, .. } => {
            Notice::new(Level::Success, "Recording saved", folder(path)).with_tag("recorder")
        }
        RecorderEvent::ReplaySaved { folder: path, .. } => {
            Notice::new(Level::Success, "Replay saved", folder(path)).with_tag("replay")
        }
        RecorderEvent::SourceFailed { source, error } => Notice::new(
            Level::Warning,
            format!("{source} cannot be recorded"),
            error.to_string(),
        ),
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
        | RecorderEvent::FormatDeferred { .. }
        | RecorderEvent::EncoderReplaced { .. } => return None,
    };
    Some(notice)
}
