//! The services together, over back ends that touch no device.

use deck_audio::{ChannelConfig, ChannelId, DeviceId, DeviceSelection, MixerConfig, SourceConfig};
use deck_capture::PickTarget;
use deck_core::command::{Command, CommandError, Invocation};
use deck_core::flume::unbounded;
use deck_core::keys::{Key, MouseButton};
use deck_core::paths::Paths;
use deck_core::shortcut::Shortcut;
use deck_input::{Backend, InputError, Point, Recorder, Rect, Simulator};
use deck_recorder::{FrameRate, RecorderMode, TrackKind};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, AssetSource as _, TestAppContext};
use rizzy_deck::app;
use rizzy_deck::assets::{Assets, icon_path};
use rizzy_deck::palette::{
    EngineModel, Finish, Outcome, PaletteModel, PaletteView, Results, RowKind,
};
use rizzy_deck::services::headless::{FakeKeys, Headless, settle};
use rizzy_deck::services::{
    AudioNews, AudioSettings, Backends, BindingHealth, ChainTarget, Factory, GlobalKeys, Media,
    OnConflict, Request, ServiceError, ServiceId, Services, Severity, split_source,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn keys(text: &str) -> Shortcut {
    text.parse().unwrap()
}

fn soon(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn invoked(app: &Headless) -> Vec<String> {
    app.requests
        .try_iter()
        .filter_map(|request| match request {
            Request::Invoke(invocation) => Some(invocation.command.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn everything_starts_without_devices_and_stops_in_reverse() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let all = &app.services;
    assert!(all.audio.mixer().is_ok());
    assert!(all.soundboard.pad().is_ok());
    assert!(all.recorder.handle().is_ok());
    assert!(all.macros.engine().is_ok());
    assert!(all.ai.registry().is_ok());
    assert!(all.extensions.host().is_ok());
    assert!(all.shortcuts.system_status().is_ok());
    assert_eq!(
        all.routing.status(),
        Err(ServiceError::Off(ServiceId::Routing))
    );
    let errors: Vec<_> = all
        .diagnostics
        .list()
        .into_iter()
        .filter(|found| found.severity == Severity::Error)
        .collect();
    assert_eq!(errors, []);

    let stopped = all.shutdown();
    assert!(stopped.iter().all(|service| service.in_time), "{stopped:?}");
    let order: Vec<_> = stopped.iter().map(|service| service.service).collect();
    let place = |id| order.iter().position(|found| *found == id).unwrap();
    assert_eq!(place(ServiceId::Shortcuts), 0);
    // Macros let go of their keys while there is still something that can, and the recorder takes
    // sound from the mixer until its files are complete.
    assert!(place(ServiceId::Macros) < place(ServiceId::Input));
    assert!(place(ServiceId::Recorder) < place(ServiceId::Audio));
    assert!(place(ServiceId::Audio) < place(ServiceId::Soundboard));
    assert_eq!(
        all.audio.mixer().map(drop),
        Err(ServiceError::Stopped(ServiceId::Audio))
    );
    assert_eq!(all.shutdown(), [], "a second time there is nothing to do");
}

#[test]
fn a_service_that_fails_or_panics_does_not_stop_the_others() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = Backends {
        input: Some(Arc::new(|| {
            let error = ServiceError::unavailable(ServiceId::Input, "no access to /dev/uinput");
            Err(error.with_fix("add yourself to the group \"input\""))
        })),
        routing: Some(Arc::new(|| {
            let error = "PipeWire does not run";
            Err(ServiceError::unavailable(ServiceId::Routing, error))
        })),
        audio: Some(Arc::new(|| panic!("a bug in a back end"))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    let all = &app.services;
    assert!(all.macros.engine().is_ok());
    assert!(all.shortcuts.system_status().is_ok());

    soon("the failure of the input", || {
        !all.diagnostics.of(ServiceId::Input).is_empty()
    });
    let input = &all.diagnostics.of(ServiceId::Input)[0];
    assert_eq!(input.problem, "No access to /dev/uinput.");
    assert_eq!(
        input.fix.as_deref(),
        Some("Add yourself to the group \"input\".")
    );
    let error = all.input.status().unwrap_err();
    assert!(error.to_string().contains("/dev/uinput"), "{error}");
    assert!(!all.diagnostics.of(ServiceId::Routing).is_empty());
    assert!(!all.diagnostics.of(ServiceId::Audio).is_empty());
    assert!(all.audio.mixer().is_err());
}

#[test]
fn keys_work_as_soon_as_macos_lets_them() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = app.backends();
    let open = backends.input.clone().unwrap();
    let tries = Arc::new(AtomicUsize::new(0));
    let seen = tries.clone();
    let input: Factory<_> = Arc::new(move || {
        if seen.fetch_add(1, Ordering::Relaxed) == 0 {
            let fix = deck_macos::Permission::Accessibility.advice();
            let error = ServiceError::unavailable(ServiceId::Input, "no permission for keys");
            return Err(error.with_fix(fix));
        }
        open()
    });
    app.run(Backends {
        input: Some(input),
        ..backends
    })
    .unwrap();
    assert!(app.services.input.status().is_err());
    // Nobody starts the program again, or changes a setting.
    soon("the second try", || app.services.input.status().is_ok());
    assert_eq!(tries.load(Ordering::Relaxed), 2);
}

/// A keyboard that can be opened but not used any more.
struct Lost(Recorder);

impl Backend for Lost {
    fn name(&self) -> &'static str {
        "lost"
    }
    fn prepare(&mut self, _: Shortcut) -> deck_input::Result<()> {
        Err(InputError::NoDisplay)
    }
    fn is_broken(&self) -> bool {
        true
    }
    fn key(&mut self, _: Key, _: bool) -> deck_input::Result<()> {
        Err(InputError::NoDisplay)
    }
    fn button(&mut self, button: MouseButton, down: bool) -> deck_input::Result<()> {
        self.0.button(button, down)
    }
    fn move_to(&mut self, point: Point, desktop: Rect) -> deck_input::Result<()> {
        self.0.move_to(point, desktop)
    }
    fn move_by(&mut self, dx: i32, dy: i32) -> deck_input::Result<()> {
        self.0.move_by(dx, dy)
    }
    fn scroll(&mut self, dx: f64, dy: f64) -> deck_input::Result<()> {
        self.0.scroll(dx, dy)
    }
    fn type_text(&mut self, text: &str) -> deck_input::Result<()> {
        self.0.type_text(text)
    }
}

#[test]
fn input_that_stops_working_says_so_and_comes_back() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = app.backends();
    let open = backends.input.clone().unwrap();
    let tries = Arc::new(AtomicUsize::new(0));
    let (seen, typed) = (tries.clone(), app.typed.clone());
    let input: Factory<_> = Arc::new(move || match seen.fetch_add(1, Ordering::Relaxed) {
        0 => Ok(Box::new(Simulator::new(Lost(typed.clone()), Duration::ZERO)) as _),
        1 => {
            let error = ServiceError::unavailable(ServiceId::Input, "no access to /dev/uinput");
            Err(error)
        }
        _ => open(),
    });
    app.run(Backends {
        input: Some(input),
        ..backends
    })
    .unwrap();
    let all = &app.services;
    soon("the start", || all.input.status().is_ok());
    assert!(all.diagnostics.of(ServiceId::Input).is_empty());
    let press = || all.input.simulate(|input| input.key_tap(Key::A));
    assert!(press().is_err());
    soon("the failure", || {
        matches!(all.input.status(), Err(ServiceError::Unavailable { .. }))
    });
    assert_eq!(all.diagnostics.of(ServiceId::Input).len(), 1);
    // Nobody starts the program again.
    soon("the next try", || all.input.status().is_ok());
    assert!(all.diagnostics.of(ServiceId::Input).is_empty());
    press().unwrap();
    assert_eq!(app.typed.events().len(), 2);
}

#[test]
fn quitting_while_services_start_leaves_nothing_running() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::prepare(folder.path()).unwrap();
    let keys = app.keys.clone();
    let backends = Backends {
        shortcuts: Some(Arc::new(move || {
            std::thread::sleep(Duration::from_millis(300));
            Ok(Arc::new(keys.clone()) as Arc<dyn GlobalKeys>)
        })),
        ..Backends::none()
    };
    app.services.start(backends);
    std::thread::sleep(Duration::from_millis(100));
    app.services.shutdown();
    assert_eq!(
        app.services.shortcuts.system_status().map(drop),
        Err(ServiceError::Stopped(ServiceId::Shortcuts))
    );
}

fn with_command(folder: &std::path::Path) -> Headless {
    let app = Headless::start(folder).unwrap();
    let command = |id: &str, shortcut| Command::new(id, id).with_shortcut(shortcut);
    for command in [
        command("test.one", keys("Ctrl+Alt+F1")),
        command("test.two", keys("Ctrl+Alt+F2")),
    ] {
        app.services.commands.register(
            command,
            Arc::new(|_: &Invocation| Ok::<(), CommandError>(())),
        );
    }
    assert!(app.keys.wait_for(|bound| {
        let has = |id: &str| bound.iter().any(|spec| spec.id == id);
        has("command:test.one") && has("command:test.two")
    }));
    app
}

fn bound(keys: &FakeKeys, id: &str) -> Option<Shortcut> {
    let bound = keys.bound();
    bound.iter().find(|spec| spec.id == id).map(|s| s.shortcut)
}

#[test]
fn commands_are_bound_rebound_and_cleared() {
    let folder = tempfile::tempdir().unwrap();
    let app = with_command(folder.path());
    let shortcuts = &app.services.shortcuts;
    app.keys.press("command:test.one");
    app.keys.release("command:test.one");
    let mut seen = Vec::new();
    let until = Instant::now() + Duration::from_secs(10);
    while seen.is_empty() && Instant::now() < until {
        seen = invoked(&app);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen, ["test.one"]);

    // Taken keys are refused, unless the other one gives them up.
    let taken = shortcuts.bind(
        &"test.one".into(),
        Some(keys("Ctrl+Alt+F2")),
        OnConflict::Refuse,
    );
    assert!(taken.unwrap_err().to_string().contains("test.two"));
    shortcuts
        .bind(
            &"test.one".into(),
            Some(keys("Ctrl+Alt+F2")),
            OnConflict::Replace,
        )
        .unwrap();
    assert!(app.keys.wait_for(|bound| {
        let one = bound.iter().find(|spec| spec.id == "command:test.one");
        one.is_some_and(|spec| spec.shortcut == keys("Ctrl+Alt+F2"))
            && !bound.iter().any(|spec| spec.id == "command:test.two")
    }));
    assert_eq!(shortcuts.of(&"test.two".into()), None);

    // Keys that somebody refuses to give up change nothing, whoever else has them.
    app.services.commands.register(
        Command::new("test.three", "test.three").with_shortcut(keys("Ctrl+Alt+F3")),
        Arc::new(|_: &Invocation| Ok(())),
    );
    let owner = shortcuts.owner("test");
    owner.register("own", keys("Ctrl+Alt+F3"), "Mine").unwrap();
    for (command, choice) in [("test.two", Some("Ctrl+Alt+F3")), ("test.three", None)] {
        let before = shortcuts.commands();
        let refused = match choice {
            Some(choice) => {
                shortcuts.bind(&command.into(), Some(keys(choice)), OnConflict::Replace)
            }
            None => shortcuts.reset(&command.into(), OnConflict::Replace),
        };
        assert!(refused.unwrap_err().to_string().contains("Mine"));
        assert_eq!(shortcuts.commands(), before);
    }
    drop(owner);

    shortcuts
        .bind(&"test.one".into(), None, OnConflict::Refuse)
        .unwrap();
    assert!((app.keys).wait_for(|bound| bound.iter().all(|spec| spec.id != "command:test.one")));
    shortcuts
        .reset(&"test.one".into(), OnConflict::Refuse)
        .unwrap();
    assert!(app.keys.wait_for(|bound| {
        bound
            .iter()
            .any(|spec| spec.id == "command:test.one" && spec.shortcut == keys("Ctrl+Alt+F1"))
    }));
}

#[test]
fn features_own_shortcuts_and_hear_presses_and_releases() {
    let folder = tempfile::tempdir().unwrap();
    let app = with_command(folder.path());
    let shortcuts = &app.services.shortcuts;
    let talk = shortcuts.owner("push-to-talk");
    talk.register("talk", keys("F13"), "Push to talk").unwrap();
    talk.register("clash", keys("Ctrl+Alt+F1"), "Clash")
        .unwrap();
    assert!((app.keys).wait_for(|bound| bound.iter().any(|spec| spec.id == "push-to-talk:talk")));
    app.keys.press("push-to-talk:talk");
    app.keys.release("push-to-talk:talk");
    let mut heard = Vec::new();
    for _ in 0..2 {
        let event = talk.events().recv_timeout(Duration::from_secs(10)).unwrap();
        heard.push((event.id, event.pressed));
    }
    assert_eq!(heard, [("talk".into(), true), ("talk".into(), false)]);

    let clash = shortcuts
        .list()
        .into_iter()
        .find(|found| found.title == "Clash");
    let health = clash.unwrap().health;
    assert_eq!(
        health,
        BindingHealth::Conflict {
            with: "test.one".into()
        }
    );
    drop(talk);
    assert!((app.keys).wait_for(|bound| bound.iter().all(|spec| spec.id != "push-to-talk:talk")));
    assert!(bound(&app.keys, "command:test.one").is_some());
}

#[test]
fn a_shortcut_is_recorded_by_the_service() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let shortcuts = app.services.shortcuts.clone();
    assert!(shortcuts.can_capture());
    let recording = std::thread::spawn(move || shortcuts.capture(Duration::from_secs(20), |_| {}));
    soon("the recording", || {
        app.keys.finish_capture(Ok(keys("Ctrl+F9")))
    });
    assert_eq!(recording.join().unwrap(), Ok(keys("Ctrl+F9")));
}

#[test]
fn effects_of_the_mixer_come_back_after_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let audio = app.services.audio.clone();
    let news = audio.subscribe();
    let channel = audio.mixer().unwrap().config().channels[0].id;
    let target = ChainTarget::Channel(channel);
    let gain = deck_dsp::EffectKind::ALL[0].default_config();
    audio
        .with_chain(target, |chain| chain.add(gain))
        .unwrap()
        .unwrap();
    assert!(
        news.try_iter()
            .any(|found| matches!(found, AudioNews::ChainChanged(t) if t == target))
    );
    drop(app);

    let app = Headless::start(folder.path()).unwrap();
    let count = (app.services.audio).with_chain(target, |chain| chain.slots().len());
    assert_eq!(count.unwrap(), 1);
}

/// The mixer of a new user on Windows has the desktop in the stream mix.
#[test]
fn a_new_recording_has_the_desktop_once() {
    let folder = tempfile::tempdir().unwrap();
    let device = DeviceSelection::Id(DeviceId::new(deck_audio::DESKTOP_SOUND));
    let mut desktop = ChannelConfig::new("Desktop", SourceConfig::Device { device });
    desktop.id = ChannelId(7);
    desktop.monitor.muted = true;
    let mixer = MixerConfig {
        channels: vec![desktop],
        ..MixerConfig::default()
    };
    let paths = Paths::with_root(folder.path());
    paths.create_all().unwrap();
    mixer.save(MixerConfig::file(&paths)).unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let tracks = app.services.recorder.handle().unwrap().setup().audio;
    let ids: Vec<_> = tracks
        .iter()
        .map(|track| track.source_id.as_str())
        .collect();
    assert_eq!(ids, ["mixer:stream"]);
}

#[test]
fn effects_can_be_edited_while_the_mixer_is_off() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::prepare(folder.path()).unwrap();
    let gain = || deck_dsp::EffectKind::ALL[0].default_config();
    let stream = ChainTarget::Mix(deck_audio::MixId::Stream);
    let early = app
        .services
        .audio
        .with_chain(stream, |chain| chain.slots().len());
    assert!(early.is_err(), "nothing was read from the file yet");
    drop(app);

    let app = Headless::start(folder.path()).unwrap();
    let audio = app.services.audio.clone();
    let channel = ChainTarget::Channel(audio.config().unwrap().channels[0].id);
    let switch = |on: bool| {
        let change = |audio: &mut AudioSettings| audio.enabled = on;
        app.services.settings.update(change).unwrap();
        soon("switching the mixer", || audio.mixer().is_ok() == on);
    };
    switch(false);
    assert!(!audio.config().unwrap().channels.is_empty());
    for target in [stream, channel] {
        let added = audio.with_chain(target, |chain| chain.add(gain()));
        added.unwrap().unwrap();
    }
    let bogus = ChainTarget::Channel(deck_audio::ChannelId(9_999));
    assert!(audio.with_chain(bogus, |_| ()).is_err());
    switch(true);
    let count = |target| audio.with_chain(target, |chain| chain.slots().len());
    assert_eq!((count(stream).unwrap(), count(channel).unwrap()), (1, 1));
    // Edited once more, and then the application quits while the mixer is off.
    switch(false);
    let added = audio.with_chain(stream, |chain| chain.add(gain()));
    added.unwrap().unwrap();
    drop(app);

    let app = Headless::start(folder.path()).unwrap();
    let count = |target| (app.services.audio).with_chain(target, |chain| chain.slots().len());
    assert_eq!((count(stream).unwrap(), count(channel).unwrap()), (2, 1));
}

#[test]
fn a_channel_of_an_application_is_removed_with_its_output() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let audio = &app.services.audio;
    for round in 0..40 {
        let route = audio.add_app_channel("Chat").unwrap();
        let find = || {
            let config = audio.config().unwrap();
            let mut channels = config.channels.iter().map(|channel| channel.id);
            channels.find(|id| audio.app_channel(*id).as_ref() == Some(&route))
        };
        soon("the channel", || find().is_some());
        let channel = find().unwrap();
        // The keeper follows the change of the settings at the same time.
        let removed = audio.remove_channel(channel);
        assert!(removed.is_ok(), "round {round}: {removed:?}");
        assert!(audio.config().unwrap().channel(channel).is_none());
        let routing: deck_routing::RoutingConfig = app.services.settings.get();
        assert!(routing.channels.iter().all(|found| found.id != route));
    }
    std::thread::sleep(Duration::from_millis(300));
    let names = audio.config().unwrap().channels;
    assert!(names.iter().all(|channel| channel.name != "Chat"));
}

#[test]
fn a_held_sound_ends_when_its_board_is_left() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let change = |settings: &mut deck_soundboard::SoundboardSettings| {
        settings.current_board_only = true;
    };
    app.services.settings.update(change).unwrap();
    let pad = app.services.soundboard.pad().unwrap();
    soon("the setting", || pad.settings().current_board_only);
    let file = folder.path().join("long.wav");
    std::fs::write(&file, silence(30)).unwrap();
    let board = pad.library(|library| library.current_board().id.clone());
    let sound = pad.import_files(&board, [file]).remove(0).unwrap();
    let other = pad
        .edit_library(|library| {
            library.update_sound(&sound, |sound| {
                sound.mode = deck_soundboard::PlayMode::Hold;
                sound.shortcut = Some(keys("Ctrl+F5"));
            })?;
            library.add_board("Other")
        })
        .unwrap();
    pad.open_board(&board).unwrap();
    let id = format!("soundboard:sound.{sound}");
    let is_bound = |bound: &[deck_hotkeys::HotkeySpec]| bound.iter().any(|spec| spec.id == id);
    assert!(app.keys.wait_for(is_bound));

    app.keys.press(&id);
    soon("the sound", || !pad.player().voices().is_empty());
    pad.open_board(&other).unwrap();
    // The system lets go of a shortcut that is taken away.
    assert!(app.keys.wait_for(|bound| !is_bound(bound)));
    soon("the end of the sound", || pad.player().voices().is_empty());
}

/// Turns the files below a folder into those of a version that called it the soundpad.
fn make_old(folder: &std::path::Path) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if path.is_dir() {
            make_old(&path);
        } else if name.ends_with(".json") || name.ends_with(".toml") {
            let text = std::fs::read_to_string(&path).unwrap();
            let old = text
                .replace("Soundboard (Me)", "Soundboard (Monitor)")
                .replace("Soundboard (Microphone)", "Soundboard (Stream)")
                .replace("soundboard", "soundpad")
                .replace("Soundboard", "Soundpad");
            std::fs::write(&path, old).unwrap();
        }
        if name == "soundboard" {
            // Windows does not rename a folder while somebody has a file of it open, such as a virus scanner.
            let until = std::time::Instant::now() + Duration::from_secs(20);
            while let Err(error) = std::fs::rename(&path, path.with_file_name("soundpad")) {
                assert!(
                    cfg!(windows) && std::time::Instant::now() < until,
                    "{error}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// Gives the soundboard two channels in the file of the mixer, as it had then: one for the user and
/// one for the others. Returns the id of the first.
fn split_soundboard(folder: &std::path::Path) -> ChannelId {
    let file = MixerConfig::file(&Paths::with_root(folder));
    let text = std::fs::read_to_string(&file).unwrap();
    let mut mixer: deck_core::serde_json::Value = deck_core::serde_json::from_str(&text).unwrap();
    let id = mixer["next_channel_id"].as_u64().unwrap();
    mixer["next_channel_id"] = (id + 1).into();
    let channels = mixer["channels"].as_array_mut().unwrap();
    let is_it = |channel: &deck_core::serde_json::Value| channel["source"]["key"] == "soundboard";
    let at = channels.iter().position(is_it).unwrap();
    let mut user = channels[at].clone();
    user["id"] = id.into();
    user["name"] = "Soundboard (Me)".into();
    user["source"]["key"] = "soundboard.monitor".into();
    user["to_microphone"] = false.into();
    channels[at]["name"] = "Soundboard (Microphone)".into();
    channels[at]["source"]["key"] = "soundboard.stream".into();
    channels.insert(at, user);
    std::fs::write(&file, mixer.to_string()).unwrap();
    ChannelId(id)
}

#[test]
fn everything_from_before_the_soundboard_had_its_name_still_works() {
    let folder = tempfile::tempdir().unwrap();
    let stop = "soundboard.stop_all";
    let (sound, mut channels) = {
        let app = Headless::start(folder.path()).unwrap();
        let all = &app.services;
        let file = folder.path().join("long.wav");
        std::fs::write(&file, silence(30)).unwrap();
        let pad = all.soundboard.pad().unwrap();
        let board = pad.library(|library| library.current_board().id.clone());
        let sound = pad.import_files(&board, [file]).remove(0).unwrap();
        let mixer = all.audio.mixer().unwrap();
        let stream = mixer.channel_for_key("soundboard").unwrap();
        mixer
            .set_fader(stream, deck_audio::MixId::Stream, -9.0)
            .unwrap();
        (all.settings)
            .set_value("soundboard.microphone_volume", 0.25)
            .unwrap();
        let bound = all
            .shortcuts
            .bind(&stop.into(), Some(keys("Ctrl+F7")), OnConflict::Refuse);
        bound.unwrap();
        let mut makro = deck_macros::Macro::new("Quiet");
        makro.press = vec![deck_macros::Action::InvokeCommand(Invocation::new(stop))];
        all.macros.save(makro).unwrap();
        let store = all.radial.store().unwrap();
        store
            .edit(|library| {
                let menu = deck_radial::RadialMenu::new("Sounds");
                let page = menu.pages[0].id.clone();
                library.menus = vec![menu];
                let play = Invocation::with_args("soundboard.play", sound.as_str());
                library.add_item(&page, Some(0), deck_radial::RadialItem::new("Horn", play))?;
                Ok(())
            })
            .unwrap();
        let channels = mixer.config().channels;
        all.shutdown();
        all.save_settings();
        (sound, channels)
    };
    let user = split_soundboard(folder.path());
    make_old(folder.path());
    let mut joined = channels.iter_mut();
    joined.find(|c| c.source.is_split()).unwrap().joined = Some(user);
    let data = Paths::with_root(folder.path()).data_dir;
    assert!(data.join("soundpad/library.json").is_file());
    assert!(!data.join("soundboard").exists());

    let app = Headless::start(folder.path()).unwrap();
    let all = &app.services;
    assert_eq!(all.audio.mixer().unwrap().config().channels, channels);
    let volume = all.settings.get_value("soundboard.microphone_volume");
    assert_eq!(volume, Some(0.25.into()));
    assert_eq!(all.shortcuts.of(&stop.into()), Some(keys("Ctrl+F7")));
    let makro = &all.macros.list()[0];
    let run = deck_macros::Action::InvokeCommand(Invocation::new(stop));
    assert_eq!(makro.press, [run]);

    // The item of the menu plays, and so does what still has the old id.
    let pad = all.soundboard.pad().unwrap();
    let library = all.radial.library();
    let horn = library.menus[0].pages[0].slots.get(0).unwrap();
    assert_eq!(horn.action.command.as_str(), "soundboard.play");
    all.commands.invoke(&horn.action).unwrap();
    soon("the sound", || !pad.player().voices().is_empty());
    (all.commands)
        .invoke(&Invocation::new("soundpad.stop_all"))
        .unwrap();
    soon("silence", || pad.player().voices().is_empty());
    (all.commands)
        .invoke(&Invocation::new(format!("soundpad.play.{sound}")))
        .unwrap();
    soon("the sound", || !pad.player().voices().is_empty());
    let commands = all.commands.list();
    assert!(commands.iter().all(|c| !c.id.is_under("soundpad")));

    // The mixer writes its new names on its own, the settings with their next change.
    all.save_settings();
    all.shutdown();
    let config = Paths::with_root(folder.path()).config_dir;
    for file in ["settings.toml", "mixer.json"] {
        let text = std::fs::read_to_string(config.join(file)).unwrap();
        assert!(!text.to_lowercase().contains("soundpad"), "{file}: {text}");
        assert!(text.contains("soundboard"), "{file}: {text}");
    }
    // Macros and menus have them since they were read.
    let macros = std::fs::read_dir(data.join("macros")).unwrap();
    let macros = macros.map(|entry| entry.unwrap().path());
    let mut checked = 0;
    for file in macros.chain([data.join("radial/menus.json")]) {
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("soundpad"), "{file:?}: {text}");
        checked += usize::from(text.contains("soundboard."));
    }
    assert_eq!(checked, 2);
    assert!(!data.join("soundpad").exists());
    assert!(all.diagnostics.of(ServiceId::Soundboard).is_empty());
}

/// A silent sound file of this many seconds.
fn silence(seconds: u32) -> Vec<u8> {
    let (rate, bytes) = (8_000_u32, 2_u32);
    let length = seconds * rate * bytes;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + length).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * bytes).to_le_bytes());
    wav.extend((bytes as u16).to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(length.to_le_bytes());
    wav.resize(wav.len() + length as usize, 0);
    wav
}

#[test]
fn a_question_waits_for_the_page() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.services.ai.ask(rizzy_deck::services::Prompt {
        text: "why?".into(),
        submit: true,
    });
    assert!(
        app.requests
            .try_iter()
            .any(|request| matches!(request, Request::OpenPage(page) if page == "ai"))
    );
    assert_eq!(app.services.ai.take_pending().unwrap().text, "why?");
    assert_eq!(app.services.ai.take_pending(), None);
}

// The palette.

fn install(cx: &mut TestAppContext, app: &Headless) {
    // The other end of an empty channel: the test reads the requests itself.
    let (_, unused) = unbounded();
    let services = app.services.clone();
    // Threads of the services wake tasks, such as when the list of media changes.
    cx.executor().allow_parking();
    cx.update(|cx| app::install(services, unused, cx));
}

fn open(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::Entity<PaletteView>,
    gpui_kit::WindowHandle<gpui_kit::base::Root>,
) {
    let mut view = None;
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(750.0), gpui_kit::px(480.0)),
        |window, cx| {
            let palette = cx.new(|cx| PaletteView::new(window, cx));
            view = Some(palette.clone());
            gpui_kit::base::Root::new(palette, window, cx)
        },
    );
    (view.unwrap(), window)
}

fn first_row(cx: &TestAppContext, view: &gpui_kit::Entity<PaletteView>) -> String {
    view.read_with(cx, |view, _| {
        view.selected_row().map(|row| row.id.to_string())
    })
    .unwrap_or_default()
}

#[gpui_kit::test]
fn the_palette_calculates_and_remembers(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    install(cx, &app);
    let (view, window) = open(cx);
    let typed = |cx: &mut TestAppContext, text: &str| {
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.set_query(text, window, cx));
            })
            .unwrap();
        cx.run_until_parked();
    };
    let output = |cx: &TestAppContext| {
        view.read_with(cx, |view, _| match &view.selected_row()?.kind {
            RowKind::Calculation { output, .. } => Some(output.to_string()),
            RowKind::Item | RowKind::Detailed(_) => None,
        })
    };
    typed(cx, "2+2");
    assert_eq!(first_row(cx, &view), "calculator:result");
    assert_eq!(output(cx).as_deref(), Some("4"));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |view, cx| view.focus(window, cx));
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle(cx, "copying", |cx| {
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        copied.as_deref() == Some("4")
    });
    typed(cx, "ans * 10");
    assert_eq!(output(cx).as_deref(), Some("40"));

    // Taking the same result twice remembers what is on the screen, not what the text comes to
    // with the result itself as the last answer.
    let enter = |cx: &mut TestAppContext| {
        cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new())));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
        settle(cx, "copying", |cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            copied.as_deref() == Some("40")
        });
    };
    enter(cx);
    enter(cx);
    typed(cx, "ans + 1");
    assert_eq!(output(cx).as_deref(), Some("41"));
}

#[gpui_kit::test]
fn a_command_waits_until_the_palette_has_closed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let (ran, runs) = unbounded();
    let handler = move |_: &Invocation| {
        let _ = ran.send(());
        Err(CommandError::failed("out of paper"))
    };
    (app.services.commands).register(
        Command::new("test.fails", "Fails always"),
        Arc::new(handler),
    );
    app.install(cx);
    cx.update(|cx| rizzy_deck::palette::set_model(Silent, cx));
    let mut model = EngineModel::new(&app.services);
    let (_view, window) = open(cx);
    let outcome = window
        .update(cx, |_, window, cx| {
            search(&mut model, "fails always", cx);
            model.activate("command:test.fails", "0", window, cx)
        })
        .unwrap();
    assert!(matches!(outcome, Outcome::HideThen(_)));
    cx.run_until_parked();
    assert_eq!(runs.len(), 0);
    let Outcome::HideThen(after) = outcome else {
        unreachable!()
    };
    cx.update(|cx| after.run(cx));
    settle(cx, "the command", |_| runs.len() == 1);
}

#[gpui_kit::test]
fn extensions_add_rows_to_the_palette(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    install(cx, &app);
    let (view, window) = open(cx);
    window
        .update(cx, |_, window, cx| {
            view.update(cx, |view, cx| view.set_query("#ff8800", window, cx));
        })
        .unwrap();
    settle(cx, "a row of Color Tools", |cx| {
        first_row(cx, &view).starts_with("extension:")
    });
}

/// Searches with the model alone and returns what it shows.
fn search(model: &mut EngineModel, query: &str, cx: &mut App) -> Results {
    let (updates, _) = rizzy_deck::palette::Updates::channel();
    model.search(query, updates, cx)
}

fn ids(results: &Results) -> Vec<String> {
    let rows = results.sections.iter().flat_map(|section| &section.rows);
    rows.map(|row| row.id.to_string()).collect()
}

#[gpui_kit::test]
fn late_answers_belong_to_their_search(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let services = app.services.clone();
    let (_, unused) = unbounded();
    cx.update(|cx| {
        app::install(services.clone(), unused, cx);
        // Takes the place of the one that was installed, whose thread ends with the next answer.
        rizzy_deck::palette::set_model(Silent, cx);
    });
    let mut model = EngineModel::new(&services);
    let (old, old_answers) = rizzy_deck::palette::Updates::channel();
    let (new, new_answers) = rizzy_deck::palette::Updates::channel();
    cx.update(|cx| {
        model.search("#ff8800", old, cx);
        model.search("#0088ff", new, cx);
    });
    let answer = new_answers
        .recv_timeout(Duration::from_secs(20))
        .map(|(_, results)| ids(&results));
    assert!(
        answer
            .unwrap()
            .iter()
            .any(|id| id.starts_with("extension:")),
        "the newer search is answered"
    );
    assert_eq!(old_answers.try_iter().count(), 0);

    // The same text again keeps what came late.
    let again = cx.update(|cx| ids(&search(&mut model, "#0088ff", cx)));
    assert!(again.iter().any(|id| id.starts_with("extension:")));
}

struct Silent;

impl PaletteModel for Silent {
    fn search(&mut self, _: &str, _: rizzy_deck::palette::Updates, _: &mut App) -> Results {
        Results::default()
    }

    fn activate(&mut self, _: &str, _: &str, _: &mut gpui_kit::Window, _: &mut App) -> Outcome {
        Outcome::Stay
    }
}

#[gpui_kit::test]
fn what_the_engine_did_becomes_what_the_palette_does(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let services: Services = app.services.clone();
    install(cx, &app);
    cx.update(|cx| rizzy_deck::palette::set_model(Silent, cx));
    let mut model = EngineModel::new(&services);
    let (_view, window) = open(cx);
    let mut choose = |cx: &mut TestAppContext, query: &str, row: &str, action: &str| {
        let later = window
            .update(cx, |_, window, cx| {
                let results = search(&mut model, query, cx);
                assert!(
                    ids(&results).iter().any(|id| id == row),
                    "{:?}",
                    ids(&results)
                );
                match model.activate(row, action, window, cx) {
                    Outcome::Later(finished) => finished,
                    _ => panic!("the work belongs on another thread"),
                }
            })
            .unwrap();
        let finish: Finish = later.recv_timeout(Duration::from_secs(20)).unwrap();
        window
            .update(cx, |_, window, cx| finish(window, cx))
            .unwrap()
    };
    assert!(matches!(
        choose(cx, "close to tray", "setting:general.close_to_tray", "0"),
        Outcome::Stay
    ));
    assert!(matches!(
        choose(cx, "close to tray", "setting:general.close_to_tray", "1"),
        Outcome::Hide
    ));
    assert!(app.requests.try_iter().any(
        |request| matches!(request, Request::OpenSetting(Some(id)) if id == "general.close_to_tray")
    ));
    // The third thing to do with a result is to go on with it.
    assert!(matches!(
        choose(cx, "6*7", "calculator:result", "2"),
        Outcome::SetQuery(query) if query == "42"
    ));

    // A question goes to whoever takes it: the answers of the AI page, at first.
    assert!(matches!(
        choose(cx, "@ why", "ai:ask", "0"),
        Outcome::Push(_)
    ));
    cx.update(|cx| {
        let handler = |prompt: rizzy_deck::services::Prompt, _: &mut _, _: &mut _| {
            Outcome::Done(prompt.text.into())
        };
        rizzy_deck::palette::set_ask_handler(handler, cx);
    });
    assert!(matches!(
        choose(cx, "@ why", "ai:ask", "0"),
        Outcome::Done(text) if text == "why"
    ));
    assert_eq!(services.ai.take_pending(), None);
}

#[gpui_kit::test]
fn a_notice_reaches_a_window_or_the_system(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::prepare(folder.path()).unwrap();
    let (services, requests) = (app.services.clone(), app.requests.clone());
    cx.executor().allow_parking();
    cx.update(|cx| app::install(services.clone(), requests, cx));
    services.notify.error("Nothing works", "at all");
    // Goes to the system, because there is no window.
    cx.run_until_parked();
    services.request(Request::ShowWindow);
    cx.run_until_parked();
    let window = cx.windows()[0];
    let toasts = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.activate_window();
            window.notifications(cx).len()
        })
        .unwrap()
    };
    assert_eq!(toasts(cx), 0);
    services.notify.success("Replay saved", "/videos");
    services.notify.success("Replay saved", "/videos/2");
    cx.run_until_parked();
    assert_eq!(toasts(cx), 1, "the second takes the place of the first");
}

#[test]
fn quitting_does_not_wait_for_sounds_that_end_later() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    // As the channels of a Discord call do, until Discord stops, after the capture has.
    let sound = app.services.media.open_audio(&"mixer:stream".into());
    let sound = sound.unwrap();
    let start = std::time::Instant::now();
    let stopped = app.services.shutdown();
    let took = start.elapsed();
    assert!(stopped.iter().all(|service| service.in_time), "{stopped:?}");
    assert!(took < Duration::from_secs(3), "it took {took:?}");
    drop(sound);
}

/// Every command of a running application, those of the pages and services included.
#[gpui_kit::test]
fn commands_have_icons_and_titles_in_one_style(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    install(cx, &app);
    let commands = app.services.commands.list();
    for id in ["recorder.start", "soundboard.stop_all", "vcam.toggle"] {
        assert!(
            commands.iter().any(|command| command.id.as_str() == id),
            "no {id}"
        );
    }
    for command in commands {
        let (id, title) = (&command.id, &command.title);
        let small = [
            "a", "an", "and", "by", "from", "in", "of", "on", "or", "the", "to", "with",
        ];
        for (index, word) in title.split(' ').enumerate() {
            let is_small = index > 0 && small.contains(&word);
            let starts = word
                .chars()
                .next()
                .is_some_and(|first| !first.is_lowercase());
            assert!(is_small || starts, "{id}: {title}");
        }
        let icon = command.icon.unwrap_or_else(|| panic!("{id} has no icon"));
        let path = icon_path(&icon);
        assert!(Assets.load(&path).unwrap().is_some(), "{id}: no {icon}");
    }
}

#[test]
fn damaged_settings_are_kept_and_reported() {
    let folder = tempfile::tempdir().unwrap();
    let file = {
        let app = Headless::start(folder.path()).unwrap();
        app.services.settings.save().unwrap();
        app.services.settings.path().unwrap().to_owned()
    };
    std::fs::write(&file, "[general\nbroken").unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let problems = app.services.diagnostics.of(ServiceId::Settings);
    let [problem] = problems.as_slice() else {
        panic!("{problems:?}");
    };
    assert!(problem.problem.contains("default settings"), "{problem:?}");
    let kept = std::fs::read_to_string(problem.kept_file().unwrap()).unwrap();
    assert_eq!(kept, "[general\nbroken");
}

#[gpui_kit::test]
fn the_empty_palette_starts_with_what_the_deck_is_for(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let mut model = EngineModel::new(&app.services);
    let results = cx.update(|cx| search(&mut model, "", cx));
    let shown = ids(&results);
    assert_eq!(
        shown[..7],
        [
            "command:recorder.start",
            "command:soundboard.open",
            "command:macros.open",
            "command:ai.ask",
            "command:microphone.toggle_mute",
            "command:settings.open",
            "calculator:example",
        ],
        "{shown:#?}"
    );
    assert_eq!(shown[7], "command:recorder.open", "{shown:#?}");
    for unwanted in [
        "command:voice.set",
        "command:soundboard.play",
        "command:macros.run",
    ] {
        assert!(!shown.iter().any(|id| id == unwanted), "{unwanted}");
    }
    assert!(!shown.iter().any(|id| id.starts_with("command:voice.set.")));
    // They are a search away.
    let found = cx.update(|cx| ids(&search(&mut model, "voice robot", cx)));
    assert!(
        found.iter().any(|id| id.starts_with("command:voice.set.")),
        "{found:?}"
    );
}

#[test]
fn commands_that_need_arguments_take_no_shortcut() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let services = &app.services;
    let all = services.commands.list();
    let needy: Vec<_> = all.iter().filter(|command| command.needs_args).collect();
    assert!(!needy.is_empty());
    let offered: Vec<_> = services.shortcuts.commands();
    for command in needy {
        assert!(
            offered.iter().all(|(other, ..)| other.id != command.id),
            "{}",
            command.id
        );
        // The palette and the command line still can.
        assert!(services.commands.get(command.id.as_str()).is_some());
    }
}

/// A Discord that would answer, and how often it was asked for.
fn with_discord(app: &Headless) -> (Backends, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let backends = Backends {
        discord: Some(Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
            Err(ServiceError::unavailable(ServiceId::Discord, "a test"))
        })),
        ..app.backends()
    };
    (backends, asked)
}

#[test]
fn nothing_of_discord_is_there_unless_it_is_switched_on() {
    let folder = tempfile::tempdir().unwrap();
    let speaks_of_it = |text: &str| {
        let text = text.to_lowercase();
        text.contains("discord") || text.contains("sunbird")
    };
    for is_on in [false, true] {
        let mut app = Headless::prepare(folder.path()).unwrap();
        if is_on {
            app.offer_discord().unwrap();
        }
        let (backends, asked) = with_discord(&app);
        app.run(backends).unwrap();
        let services = &app.services;
        let discord = services.media.discord();
        assert_eq!(discord.is_offered(), is_on);
        assert_eq!(asked.load(Ordering::Relaxed), usize::from(is_on));
        let off = ServiceError::Off(ServiceId::Discord);
        assert_eq!(discord.status() == Err(off), !is_on);

        let settings = services.settings.all_descriptors();
        // The switch itself is nowhere, on or off.
        assert!(!settings.iter().any(|it| it.section == "experimental"));
        let mut texts: Vec<String> = settings
            .into_iter()
            .flat_map(|it| [it.id, it.title, it.description, it.keywords.join(" ")])
            .collect();
        for command in services.commands.list() {
            texts.extend([command.id.to_string(), command.title, command.subtitle]);
            texts.extend(command.keywords);
        }
        for report in services.overview() {
            texts.extend([report.service.title().to_owned(), report.detail]);
        }
        for problem in services.diagnostics.list() {
            texts.extend([problem.service.title().to_owned(), problem.problem]);
        }
        let found: Vec<_> = texts.iter().filter(|text| speaks_of_it(text)).collect();
        assert_eq!(!found.is_empty(), is_on, "{found:?}");
    }
}

#[test]
fn split_mode_and_its_sources_are_remembered() {
    let folder = tempfile::tempdir().unwrap();
    {
        let app = Headless::start(folder.path()).unwrap();
        let media = &app.services.media;
        soon("the list", || {
            let sources = media.sources();
            sources
                .iter()
                .any(|source| source.info.id.as_str() == "camera:test")
        });
        let recorder = app.services.recorder.handle().unwrap();
        let mut setup = recorder.setup();
        assert_eq!(setup.mode, RecorderMode::Standard);
        setup.mode = RecorderMode::Split;
        setup.split.fps = FrameRate::whole(120);
        setup.split.sources = ["display:test", "window:test", "camera:test"]
            .into_iter()
            .map(|id| {
                let sources = media.sources();
                let source = sources.iter().find(|source| source.info.id.as_str() == id);
                split_source(source.unwrap()).unwrap()
            })
            .collect();
        assert_eq!(setup.split.sources.len(), 3);
        recorder.set_setup(setup);
        soon("the change", || {
            recorder.setup().mode == RecorderMode::Split
        });
    }
    let app = Headless::start(folder.path()).unwrap();
    let setup = app.services.recorder.handle().unwrap().setup();
    assert_eq!(setup.mode, RecorderMode::Split);
    assert_eq!(setup.split.fps, FrameRate::whole(120));
    let kinds: Vec<_> = setup.split.sources.iter().map(|it| it.kind()).collect();
    let expected = [
        TrackKind::StreamVideo,
        TrackKind::StreamVideo,
        TrackKind::CameraVideo,
    ];
    assert_eq!(kinds, expected);
}

#[test]
fn screens_give_as_many_pictures_as_are_recorded() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let recorder = app.services.recorder.handle().unwrap();
    let media = &app.services.media;
    soon("the list", || {
        let sources = media.sources();
        sources
            .iter()
            .any(|source| source.info.id.as_str() == "display:test")
    });
    let screen = media.open_video(&"display:test".into()).unwrap();
    screen
        .items()
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    assert_eq!(app.screens.rates(), [60.0]);
    // A desktop that is not known to keep the asked rate is asked for some to spare.
    let picker = Media::new_picker_id(PickTarget::Display);
    media.ask(&deck_recorder::SourceSpec::Display { id: picker.clone() });
    let picked = media.open_video(&picker).unwrap();
    picked
        .items()
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    assert_eq!(app.screens.rates(), [60.0, 120.0]);

    let mut setup = recorder.setup();
    setup.mode = RecorderMode::Split;
    setup.split.fps = FrameRate::whole(120);
    recorder.set_setup(setup.clone());
    // Both are open, and opened anew without whoever has them noticing.
    soon("the higher rate", || {
        let mut rates = app.screens.rates();
        rates.sort_by(f64::total_cmp);
        rates == [60.0, 120.0, 120.0, 240.0]
    });
    for stream in [&screen, &picked] {
        while stream.items().try_recv().is_ok() {}
        stream
            .items()
            .recv_timeout(Duration::from_secs(20))
            .unwrap();
    }
    // Fewer are no reason to interrupt anything.
    setup.mode = RecorderMode::Standard;
    recorder.set_setup(setup);
    soon("the change", || {
        recorder.setup().mode == RecorderMode::Standard
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(app.screens.rates().len(), 4);
}

/// Whoever asks while the list is being made may know of something that is not in it yet.
#[test]
fn a_list_asked_for_during_another_one_is_made() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let media = &app.services.media;
    for round in 0..200 {
        let id = format!("window:{round}");
        media.refresh();
        let spec = deck_capture::SourceSpec::Window {
            id: round.to_string(),
            app: "Test".into(),
            title: "New".into(),
        };
        let info = deck_core::media::SourceInfo::new(id.as_str(), spec.kind(), "New");
        let source = deck_capture::CaptureSource {
            info,
            spec,
            size: None,
            formats: Vec::new(),
        };
        app.screens.list(vec![source], Vec::new());
        media.refresh();
        soon("the new window", || {
            let listed = media.sources();
            listed.iter().any(|source| source.info.id.as_str() == id)
        });
    }
}
