//! Drives the page Voice Changer the way a user does, over devices that are made up.

#[path = "support/sound.rs"]
mod sound;

use deck_audio::{ChannelConfig, ChannelId, SourceConfig};
use deck_core::command::{CommandError, Invocation};
use deck_core::serde_json::json;
use deck_dsp::EffectKind;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window};
use rizzy_deck::pages::diagnostics::DiagnosticsPage;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::voice_changer::VoiceChangerPage;
use rizzy_deck::pages::{self, Page as _};
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{AudioSettings, Backends, ChainTarget, ServiceId, Services};
use rizzy_deck::shell::MainWindow;
use sound::{FakeAudio, no_audio};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn start(folder: &Path, works: bool) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
    let system = FakeSound::default();
    let backends = Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(move || match works {
            true => Ok(Box::new(FakeAudio)),
            false => Err(no_audio()),
        })),
        ..app.backends()
    };
    app.run(backends).unwrap();
    app
}

/// The application with made-up devices, at the page.
struct Stage {
    app: Headless,
    page: Entity<VoiceChangerPage>,
    window: AnyWindowHandle,
}

fn act<R>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let result = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let result = f(window, cx);
            window.render_frame(cx);
            result
        })
        .unwrap();
    cx.run_until_parked();
    result
}

impl Stage {
    fn open(cx: &mut TestAppContext, folder: &Path) -> Self {
        Self::with(cx, start(folder, true))
    }

    fn with(cx: &mut TestAppContext, app: Headless) -> Self {
        app.install(cx);
        let (page, window) = app.open_page::<VoiceChangerPage>(cx);
        Self { app, page, window }
    }

    fn services(&self) -> &Services {
        &self.app.services
    }

    /// Waits for the microphone, without which there are no voices.
    fn ready(self, cx: &mut TestAppContext) -> Self {
        self.wait_for(cx, "voices");
        self
    }

    fn wait_for(&self, cx: &mut TestAppContext, id: &'static str) {
        settle(cx, id, |cx| shows(cx, self.window, id));
    }

    fn press(&self, cx: &mut TestAppContext, keys: &[&str]) {
        for key in keys {
            act(cx, self.window, |window, cx| window.press(key, cx));
        }
    }

    /// The voice that the page says is on.
    fn current(&self, cx: &TestAppContext) -> Option<String> {
        self.page.read_with(cx, |page, cx| {
            page.voices().read(cx).current().map(str::to_owned)
        })
    }

    fn settle_on(&self, cx: &mut TestAppContext, voice: Option<&str>) {
        settle(cx, &format!("{voice:?}"), |cx| {
            self.current(cx).as_deref() == voice
        });
    }
}

fn shows(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> bool {
    act(cx, window, |window, _| window.try_find(id).is_some())
}

fn run(services: &Services, id: &str) -> Result<(), CommandError> {
    services.commands.invoke(&Invocation::new(id))
}

fn microphone(services: &Services) -> ChannelId {
    let channels = services.audio.config().unwrap().channels;
    let found = channels.iter().find(|channel| channel.name == "Microphone");
    found.unwrap().id
}

/// The effects of the microphone.
fn chain(services: &Services) -> Vec<EffectKind> {
    let target = ChainTarget::Channel(microphone(services));
    let read = (services.audio).with_chain(target, |chain| {
        let nodes = chain.nodes().iter();
        nodes.map(|node| node.config.kind()).collect()
    });
    read.unwrap()
}

/// Waits without a window for what the threads of the services bring about.
#[track_caller]
fn soon(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The title of the page in the main window.
fn page_shown(cx: &mut TestAppContext, window: AnyWindowHandle) -> &'static str {
    let root = window.downcast::<Root>().unwrap();
    let main = root.read_with(cx, |root, _| root.view().clone()).unwrap();
    let main = main.downcast::<MainWindow>().unwrap();
    let view = main.read_with(cx, |main, _| main.current_view()).unwrap();
    if view.clone().downcast::<MixerPage>().is_ok() {
        MixerPage::ID
    } else if view.downcast::<VoiceChangerPage>().is_ok() {
        VoiceChangerPage::ID
    } else {
        "another"
    }
}

#[test]
fn the_page_stands_under_the_mixer() {
    let ids: Vec<&str> = pages::all().iter().map(|page| page.id).collect();
    let mixer = ids.iter().position(|id| *id == "mixer").unwrap();
    assert_eq!(ids[mixer + 1], "voice_changer");
}

#[gpui_kit::test]
fn voices_change_by_click_and_by_command_and_survive_a_restart(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    {
        let stage = Stage::open(cx, folder.path()).ready(cx);
        let (window, services) = (stage.window, stage.services().clone());
        assert_eq!(stage.current(cx), None);
        act(cx, window, |window, cx| window.click(("voice", 0usize), cx));
        assert_eq!(stage.current(cx).as_deref(), Some("Robot"));
        assert!(!chain(&services).is_empty());

        run(&services, "voice.next").unwrap();
        stage.settle_on(cx, Some("Android"));
        let shown =
            (stage.page).read_with(cx, |page, cx| page.voices().read(cx).shown().to_owned());
        assert_eq!(shown, "Android", "the details follow the voice");
        run(&services, "voice.off").unwrap();
        stage.settle_on(cx, None);
        assert!(chain(&services).is_empty());

        let set = |name: &str| Invocation::with_args("voice.set", json!({ "name": name }));
        services.commands.invoke(&set("ghost")).unwrap();
        stage.settle_on(cx, Some("Ghost"));
        assert!(services.commands.invoke(&set("nobody")).is_err());

        // The switch, by hand and by command.
        act(cx, window, |window, cx| window.click("voice-on", cx));
        assert_eq!(stage.current(cx), None);
        run(&services, "voice.toggle").unwrap();
        stage.settle_on(cx, Some("Ghost"));

        let hears = || {
            let config = services.audio.config().unwrap();
            let channel = config.channel(microphone(&services)).unwrap();
            !channel.monitor.muted
        };
        let before = hears();
        run(&services, "voice.hear").unwrap();
        assert_ne!(hears(), before);
        // With the keyboard: the third voice.
        act(cx, window, |window, cx| window.click(("voice", 0usize), cx));
        stage.press(cx, &["right", "right", "enter"]);
        assert_eq!(stage.current(cx).as_deref(), Some("Cyborg"));

        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        // This writes the last change, too.
        services.shutdown();
    }
    let app = start(folder.path(), true);
    let voice = app.services.voice.clone();
    soon("the voice of the last run", || {
        voice.current().as_deref() == Some("Cyborg")
    });
    voice.off().unwrap();
    assert_eq!(voice.current(), None);
    assert!(chain(&app.services).is_empty());
}

/// Copies the files of a version that had the voice changer in the Mixer.
fn old_files(to: &Path) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/voice");
    for file in [
        "config/settings.toml",
        "config/voice.json",
        "config/mixer.json",
        "config/mixer-effects.json",
        "data/macros/macro_480c3850.json",
        "data/radial/menus.json",
    ] {
        let to = to.join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(from.join(file), to).unwrap();
    }
}

#[gpui_kit::test]
fn what_an_older_version_saved_works_on(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    old_files(folder.path());
    let stage = Stage::open(cx, folder.path()).ready(cx);
    let services = stage.services();
    // The voice that was on, with its effects in the chain of the microphone.
    stage.settle_on(cx, Some("Robot"));
    assert_eq!(services.voice.on_channels(), [microphone(services)]);
    let effects = chain(services).len();
    assert!(effects > 0);

    let keys = &stage.app.keys;
    let ids = [
        "mixer.open",
        "voice.hear",
        "voice.next",
        "voice.off",
        "voice.set.ghost",
        "voice.toggle",
    ];
    assert!(keys.wait_for(|bound| {
        let has = |id: &&str| bound.iter().any(|spec| spec.id == format!("command:{id}"));
        ids.iter().all(has)
    }));
    keys.press("command:voice.next");
    stage.settle_on(cx, Some("Android"));
    keys.press("command:voice.off");
    stage.settle_on(cx, None);
    assert!(chain(services).is_empty(), "nothing of the old voice stays");
    keys.press("command:voice.toggle");
    stage.settle_on(cx, Some("Android"));
    let voice = &services.voice;
    let heard = voice.is_heard();
    keys.press("command:voice.hear");
    settle(cx, "hearing the own voice", |_| voice.is_heard() != heard);

    // A macro and an item of a radial menu.
    keys.press("macros:macro_480c3850");
    stage.settle_on(cx, Some("Ghost"));
    let menus = services.radial.library().menus.clone();
    let slots = menus[0].pages[0].slots.iter();
    let actions: Vec<_> = slots.flatten().map(|item| item.action.clone()).collect();
    assert_eq!(actions.len(), 2);
    services.commands.invoke(&actions[0]).unwrap();
    stage.settle_on(cx, Some("Robot"));
    services.commands.invoke(&actions[1]).unwrap();
    settle(cx, "the page of the item", |cx| {
        page_shown(cx, stage.window) == MixerPage::ID
    });

    // There and back.
    run(services, "voice_changer.open").unwrap();
    settle(cx, "the new page", |cx| {
        page_shown(cx, stage.window) == VoiceChangerPage::ID
    });
    keys.press("command:mixer.open");
    settle(cx, "the page of the shortcut", |cx| {
        page_shown(cx, stage.window) == MixerPage::ID
    });
}

#[gpui_kit::test]
fn the_keyboard_is_at_the_voices_and_reaches_the_rest(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).ready(cx);
    let has_it = |cx: &mut TestAppContext, id: &'static str| {
        act(cx, stage.window, |window, _| {
            window.find(id).focused() == Some(true)
        })
    };
    assert!(has_it(cx, "voices"));
    stage.press(cx, &["right", "enter"]);
    assert_eq!(stage.current(cx).as_deref(), Some("Android"));
    for key in ["tab", "shift-tab"] {
        for id in ["voice-on", "voice-hear", "voices"] {
            let mut presses = 0;
            while !has_it(cx, id) {
                presses += 1;
                assert!(presses < 60, "{key} does not lead to {id}");
                stage.press(cx, &[key]);
            }
        }
    }
}

#[gpui_kit::test]
fn without_a_microphone_the_page_leads_to_the_mixer(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).ready(cx);
    let mixer = stage.services().audio.mixer().unwrap();
    mixer.remove_channel(microphone(stage.services())).unwrap();
    stage.wait_for(cx, "open-mixer");
    assert!(run(stage.services(), "voice.set.robot").is_err());
    // The keys of the window work on.
    stage.press(cx, &["ctrl-shift-tab"]);
    assert_eq!(page_shown(cx, stage.window), MixerPage::ID);
    stage.press(cx, &["ctrl-tab"]);
    assert_eq!(page_shown(cx, stage.window), VoiceChangerPage::ID);
    act(cx, stage.window, |window, cx| {
        window.click("open-mixer", cx)
    });
    settle(cx, "the mixer", |cx| {
        page_shown(cx, stage.window) == MixerPage::ID
    });

    // A new one is there at once.
    let new = ChannelConfig::new("Guitar", SourceConfig::default_input());
    mixer.add_channel(new).unwrap();
    run(stage.services(), "voice_changer.open").unwrap();
    stage.wait_for(cx, "voices");
}

#[gpui_kit::test]
fn the_page_turns_the_mixer_on(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).ready(cx);
    run(stage.services(), "voice.set.robot").unwrap();
    let settings = &stage.services().settings;
    let switch = |on| settings.update::<AudioSettings>(|audio| audio.enabled = on);
    switch(false).unwrap();
    stage.wait_for(cx, "turn-on");
    act(cx, stage.window, |window, cx| window.click("turn-on", cx));
    assert!(settings.get::<AudioSettings>().enabled);
    stage.wait_for(cx, "voices");
    stage.settle_on(cx, Some("Robot"));
}

#[gpui_kit::test]
fn the_page_says_why_there_is_no_mixer(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::with(cx, start(folder.path(), false));
    stage.wait_for(cx, "unavailable");
    assert!(shows(cx, stage.window, "turn-on"));
    assert!(!shows(cx, stage.window, "voices"));
}

/// What the user takes out by hand is no part of the voice any more, whether or not a page is open.
#[test]
fn a_voice_without_effects_is_off() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), true);
    let services = &app.services;
    soon("the microphone", || services.voice.channel().is_some());
    services.voice.choose("Robot").unwrap();
    let changes = services.voice.subscribe();
    let target = ChainTarget::Channel(microphone(services));
    let clear = |chain: &mut deck_dsp::ChainHandle| chain.replace_all(&[]).map(drop);
    services.audio.with_chain(target, clear).unwrap().unwrap();
    // Nobody asks, and still it is written down.
    let file = services.paths.config_dir.join("voice-channels.json");
    soon("the end of the voice", || {
        services.voice.flush();
        let saved = std::fs::read_to_string(&file).unwrap_or_default();
        saved.contains("\"channels\": {}") && saved.contains("\"chosen\": \"Robot\"")
    });
    assert!(!changes.is_empty(), "the pages hear of it");
}

#[gpui_kit::test]
fn a_damaged_file_is_kept_and_a_failed_write_is_told_on_this_page(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("config/voice-channels.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{ nonsense").unwrap();
    let stage = Stage::open(cx, folder.path()).ready(cx);
    let services = stage.services();
    assert_eq!(file, services.paths.config_dir.join("voice-channels.json"));
    let all = services.diagnostics.of(ServiceId::Audio);
    let damaged = all.iter().find(|found| found.kept_file().is_some());
    let damaged = damaged.unwrap_or_else(|| panic!("{all:?}"));
    assert!(damaged.problem.contains("voice changer"));
    let kept = std::fs::read_to_string(damaged.kept_file().unwrap()).unwrap();
    assert_eq!(kept, "{ nonsense");

    // Here, and not in the Mixer.
    act(cx, stage.window, |window, cx| {
        window.click("problems-toggle", cx);
    });
    assert!(shows(cx, stage.window, "problems"));
    run(services, "mixer.open").unwrap();
    settle(cx, "the mixer", |cx| {
        page_shown(cx, stage.window) == MixerPage::ID
    });
    assert!(!shows(cx, stage.window, "problems-toggle"));

    // The list of all problems leads here.
    let row = format!("problem-Audio-{}", damaged.key);
    let (_, window) = stage.app.open_page::<DiagnosticsPage>(cx);
    act(cx, window, |window, cx| {
        window
            .within(gpui_kit::SharedString::from(row))
            .click("open-page", cx);
    });
    settle(cx, "the page of the voice", |cx| {
        page_shown(cx, window) == VoiceChangerPage::ID
    });

    // Nothing can be put in the place of a folder that is not empty.
    let found = |key: &str| {
        let all = services.diagnostics.of(ServiceId::Audio);
        all.into_iter().any(|found| found.key == key)
    };
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    services.voice.choose("robot").unwrap();
    settle(cx, "the failure", |_| found("voice"));
    std::fs::remove_dir_all(&file).unwrap();
    services.voice.off().unwrap();
    settle(cx, "a write that works", |_| !found("voice"));
}
