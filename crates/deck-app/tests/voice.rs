//! The voice changer in the channels of the mixer, without a page: over devices that are made up, as the
//! commands and the files show it. With real sound it is tried in `system_microphone.rs`.

#[path = "support/sound.rs"]
mod sound;

use deck_audio::{ChannelId, MixId, Processor, SPLIT_KEY};
use deck_core::command::{Command, Invocation, category};
use deck_core::fs::load_json;
use deck_core::serde_json::{Value, json};
use deck_dsp::{EffectKind, MAX_EFFECTS, voice_presets};
use rizzy_deck::services::headless::{FakeSound, Headless};
use rizzy_deck::services::{
    AudioSettings, Backends, ChainTarget, Request, ServiceId, VoiceError, tap_id,
};
use sound::RoutesAudio;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The application with its channels, that of the routes included.
fn start(folder: &Path) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
    let system = FakeSound::with_links();
    let backends = Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(|| Ok(Box::new(RoutesAudio::default())))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    eventually("the channels", || {
        (app.services.audio.told_config()).is_ok_and(|config| config.channels.len() >= 8)
    });
    app
}

#[track_caller]
fn eventually(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn id(app: &Headless, name: &str) -> ChannelId {
    let channels = app.services.audio.config().unwrap().channels;
    let found = channels.iter().find(|channel| channel.name == name);
    found.unwrap_or_else(|| panic!("no {name}")).id
}

/// The effects of a channel, and which of them are bypassed.
fn chain(app: &Headless, name: &str) -> Vec<(EffectKind, bool)> {
    let target = ChainTarget::Channel(id(app, name));
    let read = (app.services.audio).with_chain(target, |chain| {
        let nodes = chain.nodes().iter();
        nodes
            .map(|node| (node.config.kind(), node.bypassed))
            .collect()
    });
    read.unwrap()
}

fn is_enabled(app: &Headless, name: &str) -> bool {
    let target = ChainTarget::Channel(id(app, name));
    let audio = &app.services.audio;
    audio
        .with_chain(target, |chain| chain.is_enabled())
        .unwrap()
}

fn add_effects(app: &Headless, name: &str, kinds: &[EffectKind]) {
    let target = ChainTarget::Channel(id(app, name));
    let add = (app.services.audio).with_chain(target, |chain| {
        for kind in kinds {
            chain.add(kind.default_config()).unwrap();
        }
    });
    add.unwrap();
}

fn effects_of(voice: &str) -> Vec<(EffectKind, bool)> {
    let presets = voice_presets();
    let preset = presets.iter().find(|preset| preset.name == voice).unwrap();
    let slots = preset.effects.iter();
    slots.map(|slot| (slot.effect.kind(), false)).collect()
}

fn voices(app: &Headless, names: &[&str]) -> Vec<Option<String>> {
    let voice = &app.services.voice;
    let names = names.iter();
    names.map(|name| voice.voice_of(id(app, name))).collect()
}

fn set_on(app: &Headless, name: &str, on: bool) {
    app.services.voice.set_on(id(app, name), on).unwrap();
}

fn invoke(app: &Headless, command: &str, args: Value) -> Result<(), String> {
    let invocation = Invocation::with_args(command, args);
    let result = app.services.commands.invoke(&invocation);
    result.map_err(|error| error.to_string())
}

fn run(app: &Headless, command: &str) {
    let commands = &app.services.commands;
    commands.invoke(&Invocation::new(command)).unwrap();
}

fn command(app: &Headless, id: &str) -> Option<Command> {
    let all = app.services.commands.list();
    all.into_iter().find(|command| command.id.as_str() == id)
}

fn file(folder: &Path) -> PathBuf {
    folder.join("config/voice-channels.json")
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn three_channels_have_one_voice_and_keep_it_after_a_restart() {
    use EffectKind::{Gate, Reverb};
    let folder = tempfile::tempdir().unwrap();
    let on = |name: &str| Some(name.to_owned());
    {
        let app = start(folder.path());
        let voice = &app.services.voice;
        add_effects(&app, "Game", &[Gate]);
        add_effects(&app, "Soundboard", &[Reverb]);
        let audio = &app.services.audio;
        let off = ChainTarget::Channel(id(&app, "Soundboard"));
        audio
            .with_chain(off, |chain| chain.set_enabled(false))
            .unwrap();

        for name in ["Game", "Soundboard", "Microphone"] {
            assert!(!voice.is_on(id(&app, name)));
            set_on(&app, name, true);
        }
        // The first one, as nobody has chosen any.
        assert_eq!(voice.chosen(), "Robot");
        assert_eq!(chain(&app, "Game")[0], (Gate, false));
        assert_eq!(chain(&app, "Game")[1..], effects_of("Robot"));
        // What the user had switched off there stays silent.
        assert_eq!(chain(&app, "Soundboard")[0], (Reverb, true));
        assert!(is_enabled(&app, "Soundboard"));
        assert!(chain(&app, "Music").is_empty());
        let microphone = id(&app, "Microphone");
        assert_eq!(voice.on_channels()[0], microphone, "it goes first");
        assert_eq!(voice.on_channels().len(), 3);

        voice.choose("ghost").unwrap();
        assert_eq!(voice.voice_of(microphone).as_deref(), Some("Ghost"));
        eventually("the voice of all channels", || {
            voices(&app, &["Game", "Soundboard"]) == [on("Ghost"), on("Ghost")]
        });
        assert_eq!(chain(&app, "Game")[1..], effects_of("Ghost"));
        assert_eq!(chain(&app, "Soundboard")[0], (Reverb, true));
        app.services.shutdown();
    }
    let app = start(folder.path());
    let voice = &app.services.voice;
    let three = ["Microphone", "Soundboard", "Game"];
    assert!(
        voices(&app, &three)
            .iter()
            .all(|voice| *voice == on("Ghost"))
    );
    assert_eq!(voice.current(), on("Ghost"));

    // All of them, and back in the same ones.
    run(&app, "voice.toggle");
    assert_eq!(voice.current(), None);
    assert_eq!(chain(&app, "Game"), [(Gate, false)]);
    assert_eq!(chain(&app, "Soundboard"), [(Reverb, false)]);
    assert!(!is_enabled(&app, "Soundboard"));
    run(&app, "voice.toggle");
    let mut back = voice.on_channels();
    back.sort_unstable();
    let mut expected = three.map(|name| id(&app, name));
    expected.sort_unstable();
    assert_eq!(back, expected);

    // One that was switched off by itself does not come back with the others.
    set_on(&app, "Game", false);
    run(&app, "voice.off");
    run(&app, "voice.set.robot");
    assert_eq!(
        voices(&app, &three),
        [on("Robot"), on("Robot"), None],
        "where it was"
    );
    // The last one is where it was, too.
    set_on(&app, "Microphone", false);
    set_on(&app, "Soundboard", false);
    run(&app, "voice.toggle");
    assert_eq!(voice.on_channels(), [id(&app, "Soundboard")]);
}

#[test]
fn a_voice_begins_on_the_microphone() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let voice = &app.services.voice;
    let microphone = id(&app, "Microphone");
    // Not first in the mixer, and not every channel with a device is one.
    let mixer = app.services.audio.mixer().unwrap();
    mixer.move_channel(microphone, 7).unwrap();
    assert_eq!(voice.microphones(), [(microphone, "Microphone".into())]);
    assert!(voice.channels().len() >= 7);
    voice.choose("Robot").unwrap();
    assert_eq!(voice.on_channels(), [microphone]);

    mixer.remove_channel(microphone).unwrap();
    eventually("the end of the channel", || {
        voice.flush();
        let saved: Value = load_json(file(folder.path())).unwrap();
        saved["channels"] == json!({}) && saved["used"] == json!([])
    });
    assert!(matches!(
        voice.choose("Robot"),
        Err(VoiceError::NoMicrophone)
    ));
    assert_eq!(voice.current(), None);
    // The others do not need one.
    set_on(&app, "Music", true);
    voice.choose("Ghost").unwrap();
    assert_eq!(voices(&app, &["Music"]), [Some("Ghost".into())]);
}

#[test]
fn a_voice_for_one_channel_stays_out_of_the_microphone() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let voice = &app.services.voice;
    voice.choose("Robot").unwrap();
    voice.off().unwrap();
    // It was on the microphone last, where nobody has asked for it now.
    let game = id(&app, "Game");
    voice.choose_for(game, "ghost").unwrap();
    assert_eq!(voice.on_channels(), [game]);
    assert_eq!(voice.chosen(), "Ghost");
    // Where it is on, the others follow, as there is one voice for all.
    voice.choose_for(id(&app, "Music"), "Demon").unwrap();
    let demon = || Some("Demon".to_owned());
    assert!(!voice.voice_in(game).unwrap().is_kept, "it may only wait");
    voice.flush();
    assert_eq!(
        voices(&app, &["Game", "Music", "Microphone"]),
        [demon(), demon(), None]
    );
    assert!(voice.choose_for(game, "nobody").is_err());
    let router = app.services.audio.routes_channel().unwrap();
    assert!(matches!(
        voice.choose_for(router, "Ghost"),
        Err(VoiceError::Outside)
    ));
    assert_eq!(voice.chosen(), "Demon");
}

#[test]
fn a_channel_without_room_keeps_its_voice() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let voice = &app.services.voice;
    let long = voice_presets();
    let long = long.iter().max_by_key(|p| p.effects.len()).unwrap();
    let short = effects_of("Chipmunk").len();
    assert!(long.effects.len() > short);

    voice.choose("Chipmunk").unwrap();
    add_effects(
        &app,
        "Game",
        &vec![EffectKind::Gain; MAX_EFFECTS - long.effects.len() + 1],
    );
    set_on(&app, "Game", true);
    set_on(&app, "Music", true);
    let before = chain(&app, "Game");
    let error = voice.choose(&long.name).unwrap_err().to_string();
    assert!(error.starts_with("Game has too many effects."), "{error}");
    assert_eq!(voice.chosen(), long.name);
    eventually("the voice of the others", || {
        voices(&app, &["Microphone", "Music"]) == [Some(long.name.clone()), Some(long.name.clone())]
    });
    assert_eq!(voices(&app, &["Game"]), [Some("Chipmunk".into())]);
    assert_eq!(chain(&app, "Game"), before);
    assert!(voice.voice_in(id(&app, "Game")).unwrap().is_kept);
    assert!(!voice.voice_in(id(&app, "Music")).unwrap().is_kept);

    // Nothing changes at all where there is no room for any.
    add_effects(&app, "Browser", &[EffectKind::Gain; MAX_EFFECTS]);
    let browser = id(&app, "Browser");
    assert!(matches!(
        voice.set_on(browser, true),
        Err(VoiceError::Full(names)) if names == ["Browser"]
    ));
    assert_eq!(chain(&app, "Browser").len(), MAX_EFFECTS);
    assert!(!voice.is_on(browser));
}

/// It is in the chain of the channel, so it goes with the effects as a whole.
#[test]
fn a_channel_without_its_effects_has_no_voice() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let voice = &app.services.voice;
    set_on(&app, "Game", true);
    set_on(&app, "Music", true);
    let toggle = format!("mixer.channel.{}.toggle_effects", id(&app, "Game"));
    run(&app, &toggle);
    assert_eq!(voice.on_channels(), [id(&app, "Music")]);
    // It gets the new voice, but nobody has asked to hear it.
    voice.choose("Ghost").unwrap();
    voice.flush();
    assert_eq!(chain(&app, "Game"), effects_of("Ghost"));
    assert!(!is_enabled(&app, "Game"));
    run(&app, &toggle);
    assert_eq!(voices(&app, &["Game"]), [Some("Ghost".into())]);
    run(&app, &toggle);
    run(&app, "voice.off");
    assert!(chain(&app, "Game").is_empty());
    run(&app, "voice.toggle");
    assert_eq!(voice.on_channels(), [id(&app, "Music")]);
}

#[test]
fn commands_name_the_channel() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let voice = &app.services.voice;
    let game = id(&app, "Game");
    let set = |args: Value| invoke(&app, "voice.set_channel", args);
    set(json!({"channel": "game", "on": true})).unwrap();
    set(json!({"channel": "Game", "on": true})).unwrap();
    assert!(voice.is_on(game));
    set(json!({"channel": game.0})).unwrap();
    assert!(!voice.is_on(game));
    set(json!({"channel": SPLIT_KEY})).unwrap();
    assert!(voice.is_on(id(&app, "Soundboard")));

    for (args, why) in [
        (
            json!({"channel": "App Router"}),
            "the App Router has no voice changer",
        ),
        (json!({"channel": "Nobody"}), "there is no channel"),
        (json!({"on": true}), "it needs a channel"),
        // The mixes are no channels.
        (json!({"mix": "monitor"}), "it needs a channel"),
    ] {
        let error = set(args).unwrap_err();
        assert!(error.contains(why), "{error}");
    }

    let toggle = format!("voice.channel.{game}.toggle");
    let found = command(&app, &toggle).unwrap();
    assert_eq!(found.title, "Toggle Voice Changer on Game");
    assert_eq!(found.category, category::VOICE);
    run(&app, &toggle);
    assert!(voice.is_on(game));
    let notices: Vec<String> = (app.requests.try_iter())
        .filter_map(|request| match request {
            Request::Notify(notice) => Some(notice.title),
            _ => None,
        })
        .collect();
    assert_eq!(notices.last().unwrap(), "Voice changer on for Game");
    assert!(command(&app, "voice.channel.soundboard.toggle").is_some());
    assert!(command(&app, "voice.channel.app-router.toggle").is_none());

    // They follow the mixer.
    let mixer = app.services.audio.mixer().unwrap();
    mixer.set_name(game, "Games").unwrap();
    eventually("the new name", || {
        command(&app, &toggle).is_some_and(|found| found.title.ends_with("on Games"))
    });
    app.services.audio.remove_channel(game).unwrap();
    eventually("the end of the command", || {
        command(&app, &toggle).is_none()
    });
}

#[test]
fn the_former_file_is_read_once_and_left_alone() {
    let folder = tempfile::tempdir().unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/voice/config");
    let config = folder.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    for name in ["mixer.json", "mixer-effects.json", "voice.json"] {
        std::fs::copy(from.join(name), config.join(name)).unwrap();
    }
    let former = std::fs::read_to_string(config.join("voice.json")).unwrap();
    {
        let app = start(folder.path());
        let voice = &app.services.voice;
        assert_eq!(voice.on_channels(), [ChannelId(1)]);
        assert_eq!(voice.current().as_deref(), Some("Robot"));
        voice.flush();
        let saved: Value = load_json(file(folder.path())).unwrap();
        assert_eq!(saved["version"], 1);
        assert_eq!(saved["chosen"], "Robot");
        assert_eq!(saved["channels"]["1"]["voice"], "Robot");
        voice.choose("Ghost").unwrap();
        voice.off().unwrap();
        app.services.shutdown();
    }
    let now = std::fs::read_to_string(config.join("voice.json")).unwrap();
    assert_eq!(now, former);
    let app = start(folder.path());
    let voice = &app.services.voice;
    assert_eq!(voice.current(), None, "the old file does not count");
    assert_eq!(voice.chosen(), "Ghost");
    assert!(chain(&app, "Microphone").is_empty());
}

#[test]
fn a_file_of_a_newer_version_is_not_touched() {
    let folder = tempfile::tempdir().unwrap();
    let newer = r#"{"version": 2, "chosen": {"any": "thing"}}"#;
    write(&file(folder.path()), newer);
    // Not this one either, since the newer version has read it long ago.
    let former = r#"{"last": "Ghost"}"#;
    write(&folder.path().join("config/voice.json"), former);
    let app = start(folder.path());
    let services = &app.services;
    let all = services.diagnostics.of(ServiceId::Audio);
    let problem = all.iter().find(|found| found.key == "voice-newer").unwrap();
    assert!(problem.problem.contains("newer version"), "{problem:?}");
    assert_eq!(services.voice.chosen(), "Robot");
    services.voice.choose("Demon").unwrap();
    services.shutdown();
    assert_eq!(std::fs::read_to_string(file(folder.path())).unwrap(), newer);
}

/// The names of voices change. Then its effects are still there to be taken out.
#[test]
fn a_voice_that_is_gone_can_be_taken_off() {
    let folder = tempfile::tempdir().unwrap();
    {
        let app = start(folder.path());
        add_effects(&app, "Game", &[EffectKind::Gate]);
        set_on(&app, "Game", true);
        app.services.shutdown();
    }
    let text = std::fs::read_to_string(file(folder.path())).unwrap();
    write(&file(folder.path()), &text.replace("Robot", "Bygone"));
    let app = start(folder.path());
    let voice = &app.services.voice;
    assert_eq!(voice.current().as_deref(), Some("Bygone"));
    assert_eq!(voice.chosen(), "Robot");
    voice.off().unwrap();
    assert_eq!(chain(&app, "Game"), [(EffectKind::Gate, false)]);
    voice.toggle_all().unwrap();
    assert_eq!(voices(&app, &["Game"]), [Some("Robot".into())]);
}

/// Radio has a noise of its own. Nobody plays into "System", and nobody should hear it there all day.
#[test]
fn a_voice_is_silent_in_a_channel_without_a_sound() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let services = &app.services;
    services.voice.choose("Radio").unwrap();
    services.voice.off().unwrap();
    let system = id(&app, "System");
    let tap = services.audio.open_tap(&tap_id(system)).unwrap();
    set_on(&app, "System", true);
    let start = Instant::now();
    let mut heard_until = None;
    while start.elapsed() < Duration::from_secs(7) {
        let chunk = tap.chunks.recv_timeout(Duration::from_secs(5)).unwrap();
        let samples = chunk.samples().iter();
        let peak = samples.fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        if peak > 0.0 {
            heard_until = Some(start.elapsed());
        }
    }
    let heard_until = heard_until.expect("the noise is there at first");
    assert!(
        (3.0..6.5).contains(&heard_until.as_secs_f32()),
        "{heard_until:?}"
    );
}

/// Takes longer for a block than there is.
struct Slow;

impl Processor for Slow {
    fn prepare(&mut self, _: u32, _: u16, _: usize) {}

    fn process(&mut self, _: &mut [f32]) {
        std::thread::sleep(Duration::from_millis(7));
    }
}

#[test]
fn a_mixer_that_cannot_keep_up_is_told_and_refuses_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let services = &app.services;
    let is_told = || {
        let all = services.diagnostics.of(ServiceId::Audio);
        all.iter().any(|found| found.key == "voice-load")
    };
    let mixer = services.audio.mixer().unwrap();
    let slow: Box<dyn Processor> = Box::new(Slow);
    mixer.set_mix_processor(MixId::Stream, Some(slow)).unwrap();
    eventually("the load", || mixer.peak_load() > 1.0);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!is_told(), "no voice is on");

    app.requests.try_iter().for_each(drop);
    set_on(&app, "Game", true);
    let notices = app.requests.try_iter();
    let is_warned = |request| matches!(request, Request::Notify(notice) if notice.title == "The mixer is close to its limit");
    assert!(notices.into_iter().any(is_warned));
    eventually("the problem", is_told);
    set_on(&app, "Game", false);
    assert!(!is_told(), "it may be better now");
}

#[test]
fn a_mixer_that_is_off_keeps_its_voices() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    let services = &app.services;
    set_on(&app, "Game", true);
    let switch = |on| {
        let settings = &services.settings;
        settings.update::<AudioSettings>(|audio| audio.enabled = on)
    };
    switch(false).unwrap();
    eventually("the end of the mixer", || services.audio.mixer().is_err());
    assert_eq!(voices(&app, &["Game"]), [Some("Robot".into())]);
    set_on(&app, "Music", true);
    switch(true).unwrap();
    eventually("the next mixer", || services.audio.mixer().is_ok());
    let mixer = services.audio.mixer().unwrap();
    assert_eq!(services.voice.on_channels().len(), 2);
    // It runs in both.
    eventually("the delay of the voice", || {
        let delay = |name| mixer.processor_latency(id(&app, name));
        [delay("Game"), delay("Music")]
            .iter()
            .all(|delay| delay.is_some_and(|frames| frames > 0))
    });
}
