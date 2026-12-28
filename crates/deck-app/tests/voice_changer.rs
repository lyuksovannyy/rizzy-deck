//! Drives the page Voice Changer the way a user does, over devices that are made up.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/sound.rs"]
mod sound;

use deck_audio::{ChannelConfig, ChannelId, MixId, SourceConfig};
use deck_core::command::{CommandError, Invocation};
use deck_core::serde_json::json;
use deck_dsp::EffectKind;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Pixels, TestAppContext,
    Window, px, size,
};
use menu::Menus;
use rizzy_deck::pages::diagnostics::DiagnosticsPage;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::voice_changer::VoiceChangerPage;
use rizzy_deck::pages::{self, Page as _};
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{
    AudioSettings, Backends, ChainTarget, Request, ServiceId, Services, VoiceChanger,
};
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

    /// Waits for the channels of the applications as well.
    fn with_all_channels(self, cx: &mut TestAppContext) -> Self {
        let voice = &self.services().voice;
        settle(cx, "the channels", |_| voice.channels().len() >= 7);
        let last = voice.channels().last().unwrap().0;
        settle(cx, "their rows", |cx| {
            act(cx, self.window, |window, _| {
                window.try_find(("used-on", last.0)).is_some()
            })
        });
        self
    }

    fn label(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) -> String {
        act(cx, self.window, |window, _| {
            window.find(id).label().unwrap_or_default().to_owned()
        })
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

fn channel(services: &Services, name: &str) -> ChannelId {
    let channels = services.audio.config().unwrap().channels;
    let found = channels.iter().find(|channel| channel.name == name);
    found.unwrap_or_else(|| panic!("no {name}")).id
}

fn microphone(services: &Services) -> ChannelId {
    channel(services, "Microphone")
}

/// Which one it is of the voices.
fn position(services: &Services, name: &str) -> usize {
    let mut presets = services.voice.presets().iter();
    presets.position(|preset| preset.name == name).unwrap()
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
        for id in ["voice-on", "voice-hear", "used-on", "voices"] {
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
    assert!(!shows(cx, stage.window, "voice-hear"));
    assert!(run(stage.services(), "voice.set.robot").is_err());
    // The other channels do not need one.
    let board = channel(stage.services(), "Soundboard");
    act(cx, stage.window, |window, cx| {
        window.click(("voice-of", board.0), cx);
    });
    assert_eq!(stage.services().voice.on_channels(), [board]);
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
    stage.wait_for(cx, "voice-hear");
    assert!(!shows(cx, stage.window, "open-mixer"));
}

#[gpui_kit::test]
fn every_channel_has_a_switch(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).with_all_channels(cx);
    let services = stage.services();
    let voice = &services.voice;
    let status = |cx: &mut TestAppContext| stage.label(cx, "voice-status");
    let is_row = |cx: &mut TestAppContext, id: ChannelId, text: &str| {
        let label = stage.label(cx, ("used-on", id.0));
        assert_eq!(label, text);
    };
    let names: Vec<String> = voice.channels().into_iter().map(|(_, name)| name).collect();
    assert!(!names.iter().any(|name| name == "App Router"), "{names:?}");
    assert_eq!(status(cx), "Off");
    let (own, game) = (microphone(services), channel(services, "Game"));
    is_row(cx, game, "Game, voice changer off");

    // Switches, which the whole list goes on without.
    act(cx, stage.window, |window, cx| {
        window.click(("voice-of", game.0), cx);
    });
    assert_eq!(voice.on_channels(), [game]);
    assert_eq!(status(cx), "On for Game");
    is_row(cx, game, "Game, voice changer on");
    assert_eq!(stage.current(cx).as_deref(), Some("Robot"));
    assert!(!shows(cx, stage.window, "system-microphone-status"));

    // The keyboard goes through the channels in the order of the mixer.
    stage.press(cx, &["home"]);
    let last = channel(services, names.last().unwrap());
    stage.press(cx, &["end", "enter"]);
    assert!(voice.is_on(last));
    stage.press(cx, &["shift-v"]);
    assert!(!voice.is_on(last));
    stage.press(cx, &["home"]);
    let at = names.iter().position(|name| name == "Microphone").unwrap();
    for _ in 0..at {
        stage.press(cx, &["down"]);
    }
    stage.press(cx, &["space"]);
    assert_eq!(voice.on_channels(), [own, game]);
    assert_eq!(status(cx), "On for 2 channels");
    // Calls hear that, so the page says whether they do.
    assert!(shows(cx, stage.window, "system-microphone-status"));
    let mixer = services.audio.mixer().unwrap();
    mixer.set_send_muted(own, MixId::Microphone, true).unwrap();
    settle(cx, "the hint", |cx| {
        let label = stage.label(cx, ("used-on", own.0));
        label == "Microphone, voice changer on. Calls do not hear it"
    });
    mixer.set_muted(game, true).unwrap();
    settle(cx, "the mute", |cx| {
        stage.label(cx, ("used-on", game.0)).ends_with("on. Muted")
    });

    // Of some it is not what one may think.
    for (name, hint) in [
        ("Soundboard", "Changes what you and others hear"),
        ("Voice Chat", "Changes how others sound to you"),
    ] {
        let id = channel(services, name);
        voice.set_on(id, true).unwrap();
        let expected = format!("{name}, voice changer on. {hint}");
        settle(cx, "the hint", |cx| {
            stage.label(cx, ("used-on", id.0)) == expected
        });
        voice.set_on(id, false).unwrap();
    }

    // The one for all, and back in the same ones.
    act(cx, stage.window, |window, cx| window.click("voice-on", cx));
    assert_eq!(voice.on_channels(), []);
    assert_eq!(status(cx), "Off");
    act(cx, stage.window, |window, cx| window.click("voice-on", cx));
    assert_eq!(voice.on_channels(), [own, game]);
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_channel_and_a_voice(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).with_all_channels(cx);
    let services = stage.services();
    let (window, menus) = (stage.window, Menus(stage.window));
    let game = channel(services, "Game");
    let row = ("used-on", game.0);
    let of_channel = ["Voice changer", "Effects"];
    menus.check(cx, row, &of_channel);
    menus.check_keys(cx, &of_channel);
    menus.take(cx, row, "Voice changer");
    assert!(services.voice.is_on(game));

    let ghost = position(services, "Ghost");
    let of_voice = ["Use this voice", "Record shortcut"];
    menus.check(cx, ("voice", ghost), &of_voice);
    menus.check_keys(cx, &of_voice);
    assert_eq!(
        stage.current(cx).as_deref(),
        Some("Robot"),
        "only looked at"
    );
    menus.take(cx, ("voice", ghost), "Use this voice");
    assert_eq!(stage.current(cx).as_deref(), Some("Ghost"));
    // The keys are those of the voice that was clicked, not of the one before.
    let demon = position(services, "Demon");
    menus.take(cx, ("voice", demon), "Record shortcut");
    let keys = &stage.app.keys;
    settle(cx, "the recording", |_| {
        keys.finish_capture(Ok("Ctrl+F7".parse().unwrap()))
    });
    let bound = |name: &str| services.shortcuts.of(&VoiceChanger::command(name));
    settle(cx, "the shortcut", |_| bound("Demon").is_some());
    assert_eq!(bound("Ghost"), None);
    let with_keys = ["Use this voice", "Change shortcut", "Remove shortcut"];
    menus.check(cx, ("voice", demon), &with_keys);
    menus.take(cx, ("voice", demon), "Remove shortcut");
    assert_eq!(bound("Demon"), None);

    menus.take(cx, row, "Effects");
    settle(cx, "the effects", |cx| {
        page_shown(cx, window) == MixerPage::ID
    });
    stage.wait_for(cx, "chain");
}

#[gpui_kit::test]
fn a_strip_leads_to_a_voice_for_its_channel(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).with_all_channels(cx);
    let services = stage.services();
    let voice = &services.voice;
    // It was on the microphone last.
    voice.choose("Robot").unwrap();
    voice.off().unwrap();
    let game = channel(services, "Game");
    let wanted = |cx: &mut TestAppContext| {
        (stage.page).read_with(cx, |page, cx| page.voices().read(cx).wanted())
    };
    let choose = |cx: &mut TestAppContext| {
        run(services, "mixer.open").unwrap();
        stage.wait_for(cx, "strips");
        Menus(stage.window).take(cx, ("strip", game.0), "Choose a voice\u{2026}");
        settle(cx, "the page", |cx| {
            page_shown(cx, stage.window) == VoiceChangerPage::ID
        });
    };
    choose(cx);
    assert_eq!(wanted(cx), Some(game));
    // Another page ends that.
    run(services, "mixer.open").unwrap();
    settle(cx, "the mixer", |cx| {
        page_shown(cx, stage.window) == MixerPage::ID
    });
    assert_eq!(wanted(cx), None);

    // With the keyboard: the voice after the first one.
    choose(cx);
    stage.press(cx, &["home", "right", "enter"]);
    assert_eq!(voice.on_channels(), [game], "and not on the microphone");
    assert_eq!(voice.chosen(), "Android");
    assert_eq!(wanted(cx), None);
    // It has one by now, so there is nothing to wait for.
    choose(cx);
    assert_eq!(wanted(cx), None);

    // What there is not only opens the page.
    services.request(Request::OpenAt {
        page: "voice_changer".into(),
        part: "channel/999999".into(),
    });
    cx.run_until_parked();
    assert_eq!(wanted(cx), None);
}

#[gpui_kit::test]
fn a_channel_that_keeps_its_voice_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).with_all_channels(cx);
    let services = stage.services();
    let voice = &services.voice;
    let long = voice.presets().iter().max_by_key(|it| it.effects.len());
    let long = long.unwrap().clone();
    let game = channel(services, "Game");
    voice.choose("Chipmunk").unwrap();
    let fill = |chain: &mut deck_dsp::ChainHandle| {
        for _ in 0..=deck_dsp::MAX_EFFECTS - long.effects.len() {
            chain.add(EffectKind::Gain.default_config()).unwrap();
        }
    };
    let target = ChainTarget::Channel(game);
    services.audio.with_chain(target, fill).unwrap();
    voice.set_on(game, true).unwrap();
    assert!(voice.choose(&long.name).is_err());
    settle(cx, "the hint", |cx| {
        let label = stage.label(cx, ("used-on", game.0));
        label == "Game, voice changer on. Keeps Chipmunk: too many effects"
    });
    stage.settle_on(cx, Some(&long.name));
}

#[gpui_kit::test]
fn the_page_says_how_much_later_a_voice_comes(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).ready(cx);
    assert_eq!(stage.label(cx, "voice-delay"), "Adds 25 ms", "Robot");
    // Also of one that is only looked at.
    stage.press(cx, &["right"]);
    assert_eq!(stage.label(cx, "voice-delay"), "Adds 4 ms", "Android");
    assert!(stage.services().voice.on_channels().is_empty());
}

#[gpui_kit::test]
fn in_a_narrow_window_the_channels_are_above_the_voices(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).with_all_channels(cx);
    let places = |cx: &mut TestAppContext, width: f32| -> [Bounds<Pixels>; 2] {
        cx.simulate_window_resize(stage.window, size(px(width), px(560.0)));
        act(cx, stage.window, |window, _| {
            ["used-on", "voices"].map(|id| window.find(id).bounds())
        })
    };
    let [channels, voices] = places(cx, 1000.0);
    assert!(channels.right() <= voices.left());
    let [channels, voices] = places(cx, 600.0);
    assert!(channels.bottom() <= voices.top());
    assert!(channels.size.height > px(60.0) && voices.size.height > px(60.0));
    // The last channel can be reached.
    let all = stage.services().voice.channels();
    let last = all.last().unwrap().0;
    act(cx, stage.window, |window, cx| {
        window.click(("used-on", all[0].0.0), cx);
    });
    stage.press(cx, &["end"]);
    let row = act(cx, stage.window, |window, _| {
        window.find(("used-on", last.0)).bounds()
    });
    assert!(row.bottom() <= channels.bottom() + px(1.0), "{row:?}");
}

#[gpui_kit::test]
fn levels_do_not_draw_the_list_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stage = Stage::open(cx, folder.path()).with_all_channels(cx);
    let game = channel(stage.services(), "Game");
    stage.services().voice.set_on(game, true).unwrap();
    let list = (stage.page).read_with(cx, |page, _| page.used_on().clone());
    settle(cx, "the meter", |cx| {
        list.read_with(cx, |list, _| list.meter(game).is_some())
    });
    let start = Instant::now();
    settle(cx, "some quiet", |_| {
        start.elapsed() > Duration::from_millis(400)
    });
    let counts = |cx: &mut TestAppContext| {
        list.read_with(cx, |list, cx| {
            (list.renders, list.meter(game).unwrap().read(cx).renders)
        })
    };
    let before = counts(cx);
    settle(cx, "the level", |cx| {
        cx.update_window(stage.window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        counts(cx).1 > before.1 + 2
    });
    assert_eq!(counts(cx).0, before.0);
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
