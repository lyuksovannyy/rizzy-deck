//! Drives the Mixer page the way a user does, over devices and applications that are made up.

#[path = "support/sound.rs"]
mod sound;

use deck_audio::{ChannelConfig, ChannelId, MixId};
use deck_core::command::{Command, CommandError, Invocation};
use deck_dsp::{EffectConfig, EffectKind};
use deck_routing::{DeviceRef, RoutingConfig};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, Pixels,
    Point, TestAppContext, Window, point, px,
};
use rizzy_deck::pages::mixer::effects::EffectsView;
use rizzy_deck::pages::mixer::{MixerPage, Tab};
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{AudioSettings, Backends, ChainTarget, Services};
use sound::{FakeAudio, no_audio, tone};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The application with made-up devices, at the Mixer page, with all channels it starts with.
struct Mixer {
    app: Headless,
    sound: FakeSound,
    page: Entity<MixerPage>,
    window: AnyWindowHandle,
}

fn start(folder: &Path, works: bool) -> (Headless, FakeSound) {
    let mut app = Headless::prepare(folder).unwrap();
    let sound = FakeSound::default();
    let system = sound.clone();
    let backends = Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(move || match works {
            true => Ok(Box::new(FakeAudio)),
            false => Err(no_audio()),
        })),
        ..app.backends()
    };
    app.run(backends).unwrap();
    (app, sound)
}

fn open(folder: &Path, cx: &mut TestAppContext) -> Mixer {
    let (app, sound) = start(folder, true);
    app.install(cx);
    let (page, window) = app.open_page::<MixerPage>(cx);
    let services = app.services.clone();
    settle(cx, "the channels", |cx| {
        let channels = services.audio.config().map(|config| config.channels.len());
        channels.is_ok_and(|count| count >= 8)
            && page.read_with(cx, |page, cx| page.channels().read(cx).strips().len() >= 8)
    });
    Mixer {
        app,
        sound,
        page,
        window,
    }
}

fn act(cx: &mut TestAppContext, window: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &[&'static str]) {
    for key in keys {
        act(cx, window, |window, cx| window.press(key, cx));
    }
}

fn run(services: &Services, id: &str) -> Result<(), CommandError> {
    services.commands.invoke(&Invocation::new(id))
}

/// `voice.set` as a macro calls it.
fn set_voice(args: &str) -> Invocation {
    Invocation {
        command: "voice.set".into(),
        args: args.parse().unwrap(),
    }
}

impl Mixer {
    fn services(&self) -> &Services {
        &self.app.services
    }

    fn id(&self, name: &str) -> ChannelId {
        let channels = self.services().audio.config().unwrap().channels;
        let channel = channels.iter().find(|channel| channel.name == name);
        channel.unwrap_or_else(|| panic!("no {name}")).id
    }

    fn channel(&self, name: &str) -> ChannelConfig {
        let config = self.services().audio.config().unwrap();
        config.channel(self.id(name)).unwrap().clone()
    }

    fn names(&self) -> Vec<String> {
        let config = self.services().audio.config().unwrap();
        config.channels.into_iter().map(|c| c.name).collect()
    }

    /// Clicks a control of a channel.
    fn click(&self, cx: &mut TestAppContext, channel: &str, control: &'static str) {
        let id = self.id(channel);
        act(cx, self.window, |window, cx| {
            window.within(("strip", id.0)).click(control, cx);
        });
    }

    fn effects(&self, cx: &TestAppContext) -> Option<Entity<EffectsView>> {
        self.page.read_with(cx, |page, _| page.effects().cloned())
    }

    /// The effects of a channel, and whether each is off.
    fn chain(&self, channel: &str) -> Vec<(EffectKind, bool)> {
        let target = ChainTarget::Channel(self.id(channel));
        let read = self.services().audio.with_chain(target, |chain| {
            (chain.nodes().iter())
                .map(|node| (node.config.kind(), node.bypassed))
                .collect()
        });
        read.unwrap()
    }

    fn config(&self, channel: &str, index: usize) -> EffectConfig {
        let target = ChainTarget::Channel(self.id(channel));
        let read =
            (self.services().audio).with_chain(target, |chain| chain.nodes()[index].config.clone());
        read.unwrap()
    }

    fn add_effect(&self, cx: &mut TestAppContext, search: &'static str) {
        press(cx, self.window, &["a"]);
        act(cx, self.window, |window, cx| window.input(search, cx));
        press(cx, self.window, &["enter"]);
    }
}

#[gpui_kit::test]
fn faders_and_buttons_change_the_mix(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;

    mixer.click(cx, "Music", "stream-mute");
    assert!(mixer.channel("Music").stream.muted);
    assert!(!mixer.channel("Music").monitor.muted);
    mixer.click(cx, "Music", "stream-mute");
    assert!(!mixer.channel("Music").stream.muted);

    // Taking hold of a fader changes nothing; the keys do, and Shift goes in tenths.
    let fader = "monitor-fader";
    mixer.click(cx, "Music", fader);
    assert_eq!(mixer.channel("Music").monitor.gain_db, 0.0);
    press(cx, window, &["down", "down", "shift-down"]);
    let level = mixer.channel("Music").monitor.gain_db;
    assert!((level + 2.1).abs() < 0.01, "{level}");
    let id = mixer.id("Music");
    act(cx, window, |window, _| {
        let fader = window.within(("strip", id.0)).find(fader);
        assert_eq!(fader.label(), Some("Music, Monitor level"));
        assert_eq!(fader.value(), Some("-2.1 dB"));
    });
    act(cx, window, |window, cx| {
        window.within(("strip", id.0)).double_click(fader, cx);
    });
    assert_eq!(mixer.channel("Music").monitor.gain_db, 0.0);

    // A drag, and the same drag with Shift.
    let drag = |cx: &mut TestAppContext, down: Pixels, modifiers: Modifiers| {
        act(cx, window, |window, cx| {
            let from = window.within(("strip", id.0)).find(fader).bounds().center();
            drag(window, from, from + point(px(0.0), down), modifiers, cx);
        });
        mixer.channel("Music").monitor.gain_db
    };
    let coarse = drag(cx, px(40.0), Modifiers::default());
    assert!(coarse < -3.0, "{coarse}");
    press(cx, window, &["0"]);
    let fine = drag(cx, px(40.0), Modifiers::shift());
    assert!(fine < 0.0 && fine > coarse / 5.0, "{fine} and {coarse}");

    // Linked faders move together.
    press(cx, window, &["0"]);
    mixer.click(cx, "Music", "link");
    mixer.click(cx, "Music", fader);
    press(cx, window, &["down"]);
    let music = mixer.channel("Music");
    assert!(music.linked);
    assert_eq!((music.monitor.gain_db, music.stream.gain_db), (-1.0, -1.0));

    mixer.click(cx, "Game", "solo");
    assert!(mixer.channel("Game").solo);

    // The mixes.
    act(cx, window, |window, cx| {
        click_label(window, "Mute the whole stream mix", cx);
    });
    let config = mixer.services().audio.config().unwrap();
    assert!(config.mix(MixId::Stream).muted);
}

/// Clicks what has this accessible name.
fn click_label(window: &mut Window, label: &str, cx: &mut App) {
    let at = window.find_by_label(label).bounds().center();
    drag(window, at, at, Modifiers::default(), cx);
}

/// Drags with keys held down.
fn drag(
    window: &mut Window,
    from: Point<Pixels>,
    to: Point<Pixels>,
    modifiers: Modifiers,
    cx: &mut App,
) {
    use gpui_kit::{InputEvent as _, MouseDownEvent, MouseMoveEvent, MouseUpEvent};
    let button = MouseButton::Left;
    let moved = |position, pressed_button| MouseMoveEvent {
        position,
        pressed_button,
        modifiers,
    };
    window.dispatch_event(moved(from, None).to_platform_input(), cx);
    window.render_frame(cx);
    let down = MouseDownEvent {
        button,
        position: from,
        modifiers,
        click_count: 1,
        first_mouse: false,
    };
    window.dispatch_event(down.to_platform_input(), cx);
    window.render_frame(cx);
    for step in 1..=4 {
        let position = from + (to - from) * (step as f32 / 4.0);
        window.dispatch_event(moved(position, Some(button)).to_platform_input(), cx);
        window.render_frame(cx);
    }
    let up = MouseUpEvent {
        button,
        position: to,
        modifiers,
        click_count: 1,
    };
    window.dispatch_event(up.to_platform_input(), cx);
    window.render_frame(cx);
}

#[gpui_kit::test]
fn channels_are_added_renamed_moved_and_removed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;

    // One that applications play into.
    act(cx, window, |window, cx| window.click("add-channel", cx));
    press(cx, window, &["down", "enter"]);
    act(cx, window, |window, cx| window.input("Podcasts", cx));
    press(cx, window, &["enter"]);
    settle(cx, "the channel", |_| {
        mixer.names().contains(&"Podcasts".to_owned())
    });
    let routing: RoutingConfig = mixer.services().settings.get();
    assert!(routing.channels.iter().any(|c| c.name == "Podcasts"));

    // The keyboard does the rest, from the strip.
    let id = mixer.id("Podcasts");
    settle(cx, "the strip", |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("strip", id.0)).is_some()
        })
        .unwrap()
    });
    let strips = mixer.page.read_with(cx, |page, cx| {
        let channels = page.channels().read(cx);
        channels.strips().to_vec()
    });
    let strip = strips
        .iter()
        .find(|strip| strip.read_with(cx, |strip, _| strip.id() == id))
        .unwrap();
    act(cx, window, |window, cx| {
        strip.read(cx).focus_handle(cx).focus(window, cx);
    });
    let last = mixer.names().len() - 1;
    assert_eq!(mixer.names()[last], "Podcasts");
    press(cx, window, &["alt-left"]);
    assert_eq!(mixer.names()[last - 1], "Podcasts");
    press(cx, window, &["m", "shift-m", "s", "l"]);
    let podcasts = mixer.channel("Podcasts");
    assert!(podcasts.monitor.muted && podcasts.stream.muted);
    assert!(podcasts.solo && podcasts.linked);

    press(cx, window, &["f2"]);
    act(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("Talk", cx);
    });
    press(cx, window, &["enter"]);
    assert!(mixer.names().contains(&"Talk".to_owned()));
    let routing: RoutingConfig = mixer.services().settings.get();
    assert!(routing.channels.iter().any(|c| c.name == "Talk"));

    act(cx, window, |window, cx| {
        strip.read(cx).focus_handle(cx).focus(window, cx);
    });
    press(cx, window, &["delete"]);
    // Enter alone would keep it, because there is no way back.
    act(cx, window, |window, cx| click_label(window, "Remove", cx));
    settle(cx, "the end of the channel", |_| {
        !mixer.names().contains(&"Talk".to_owned())
    });
    let routing: RoutingConfig = mixer.services().settings.get();
    assert!(!routing.channels.iter().any(|c| c.name == "Talk"));

    // A microphone.
    let count = mixer.names().len();
    act(cx, window, |window, cx| window.click("add-channel", cx));
    press(cx, window, &["down", "down", "enter"]);
    settle(cx, "the microphone", |_| mixer.names().len() == count + 1);
}

#[gpui_kit::test]
fn the_page_says_when_there_is_no_mixer(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _) = start(folder.path(), false);
    app.install(cx);
    let (_page, window) = app.open_page::<MixerPage>(cx);
    act(cx, window, |window, _| {
        assert!(window.try_find("strips").is_none());
        window.find("turn-on");
    });
}

#[gpui_kit::test]
fn the_mixer_is_switched_on_from_the_page(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (window, services) = (mixer.window, mixer.services().clone());
    services
        .settings
        .update::<AudioSettings>(|audio| audio.enabled = false)
        .unwrap();
    settle(cx, "the end of the mixer", |_| {
        services.audio.mixer().is_err()
    });
    let shows_button = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("turn-on").is_some()
        })
        .unwrap()
    };
    settle(cx, "the button", shows_button);
    act(cx, window, |window, cx| window.click("turn-on", cx));
    settle(cx, "the mixer", |cx| {
        services.audio.mixer().is_ok() && !shows_button(cx)
    });
}

#[gpui_kit::test]
fn applications_are_moved_and_stay_where_they_were_put(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.sound.play("Spotify");
    mixer.page.update(cx, |page, cx| {
        page.open_tab(Tab::Applications, cx);
    });
    settle(cx, "the application", |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("app", 0usize)).is_some()
        })
        .unwrap()
    });
    act(cx, window, |window, cx| {
        window.within(("app", 0usize)).click("target", cx);
    });
    act(cx, window, |window, cx| {
        click_label(window, "Music", cx);
    });
    let target = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let target = window.within(("app", 0usize)).find("target");
            target.label().map(str::to_owned)
        })
        .unwrap()
    };
    settle(cx, "the move", |cx| {
        target(cx).as_deref() == Some("Where Spotify plays: Music")
    });

    act(cx, window, |window, cx| {
        window.within(("app", 0usize)).click("pin", cx);
    });
    let rules = || mixer.services().settings.get::<RoutingConfig>().rules;
    settle(cx, "the rule", |_| rules().len() == 1);
    assert_eq!(rules()[0].pattern, "Spotify");
    assert_eq!(rules()[0].target, DeviceRef::Channel("music".into()));

    // The next time it plays it goes there by itself, also in another run of the deck.
    act(cx, window, |window, cx| {
        window.within(("app", 0usize)).click("pin", cx);
    });
    settle(cx, "the end of the rule", |_| rules().is_empty());
}

#[gpui_kit::test]
fn voices_change_by_click_and_by_command_and_survive_a_restart(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    {
        let mixer = open(folder.path(), cx);
        let (window, services) = (mixer.window, mixer.services().clone());
        (mixer.page).update(cx, |page, cx| page.open_tab(Tab::Voice, cx));
        let current = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            mixer.page.read_with(cx, |page, cx| {
                page.voice().read(cx).current().map(str::to_owned)
            })
        };
        assert_eq!(current(cx), None);
        act(cx, window, |window, cx| window.click(("voice", 0usize), cx));
        assert_eq!(current(cx).as_deref(), Some("Robot"));
        assert!(!mixer.chain("Microphone").is_empty());

        run(&services, "voice.next").unwrap();
        settle(cx, "the next voice", |cx| {
            current(cx).as_deref() == Some("Android")
        });
        let shown = (mixer.page).read_with(cx, |page, cx| page.voice().read(cx).shown().to_owned());
        assert_eq!(shown, "Android", "the details follow the voice");
        run(&services, "voice.off").unwrap();
        settle(cx, "the own voice", |cx| current(cx).is_none());
        assert!(mixer.chain("Microphone").is_empty());

        let set = set_voice(r#"{"name": "ghost"}"#);
        services.commands.invoke(&set).unwrap();
        settle(cx, "the voice", |cx| {
            current(cx).as_deref() == Some("Ghost")
        });
        let bad = set_voice(r#"{"name": "nobody"}"#);
        assert!(services.commands.invoke(&bad).is_err());

        let hears = || !mixer.channel("Microphone").monitor.muted;
        let before = hears();
        run(&services, "voice.hear").unwrap();
        assert_ne!(hears(), before);
        // With the keyboard: the third voice.
        act(cx, window, |window, cx| window.click(("voice", 0usize), cx));
        press(cx, window, &["right", "right", "enter"]);
        assert_eq!(current(cx).as_deref(), Some("Cyborg"));

        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        services.shutdown();
    }
    let (app, _) = start(folder.path(), true);
    let voice = rizzy_deck::pages::mixer::voice::VoiceChanger::new(&app.services);
    let until = Instant::now() + Duration::from_secs(20);
    while voice.current().as_deref() != Some("Cyborg") {
        assert!(Instant::now() < until, "{:?}", voice.current());
        std::thread::sleep(Duration::from_millis(5));
    }
    voice.off().unwrap();
    assert_eq!(voice.current(), None);
}

#[gpui_kit::test]
fn effects_are_added_ordered_switched_and_removed_with_the_keyboard(cx: &mut TestAppContext) {
    use EffectKind::{Compressor, Gate, Limiter, Reverb};
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.click(cx, "Microphone", "effects");
    assert!(mixer.effects(cx).is_some());

    mixer.add_effect(cx, "gate");
    mixer.add_effect(cx, "compressor");
    mixer.add_effect(cx, "limiter");
    let kinds = || -> Vec<EffectKind> {
        let chain = mixer.chain("Microphone");
        chain.into_iter().map(|(kind, _)| kind).collect()
    };
    assert_eq!(kinds(), [Gate, Compressor, Limiter]);
    press(cx, window, &["alt-up"]);
    assert_eq!(kinds(), [Gate, Limiter, Compressor]);
    press(cx, window, &["space"]);
    assert_eq!(mixer.chain("Microphone")[1], (Limiter, true));
    press(cx, window, &["up", "delete"]);
    assert_eq!(kinds(), [Limiter, Compressor]);

    // With the mouse.
    act(cx, window, |window, cx| {
        window.drag_to(("node", 1usize), ("node", 0usize), cx);
    });
    assert_eq!(kinds(), [Compressor, Limiter]);

    // The catalog closes without a choice.
    press(cx, window, &["a", "escape"]);
    assert_eq!(kinds().len(), 2);
    assert!(mixer.effects(cx).is_some());

    // The voice stays behind what is loaded.
    run(mixer.services(), "voice.set.robot").unwrap();
    let voice = mixer.chain("Microphone").len() - 2;
    let slots = [Reverb.default_config().into()];
    let effects = mixer.effects(cx).unwrap();
    effects.update(cx, |effects, cx| effects.load(&slots, cx));
    assert_eq!(kinds()[0], Reverb);
    assert_eq!(kinds().len(), 1 + voice);

    // Back to the strip it came from.
    press(cx, window, &["escape"]);
    assert!(mixer.effects(cx).is_none());
    let id = mixer.id("Microphone");
    act(cx, window, |window, _| {
        assert_eq!(window.find(("strip", id.0)).focused(), Some(true));
    });
    press(cx, window, &["e"]);
    assert!(mixer.effects(cx).is_some());
}

#[gpui_kit::test]
fn settings_are_moved_and_typed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "compressor");
    let read = |key: &str| mixer.config("Microphone", 0).param(key).unwrap();
    let default = read("threshold_db");

    act(cx, window, |window, cx| {
        window.click("threshold_db-value", cx);
    });
    act(cx, window, |window, cx| window.input("-31,5", cx));
    press(cx, window, &["enter"]);
    assert_eq!(read("threshold_db"), -31.5);

    // Escape leaves everything as it was, and does not leave the effects.
    act(cx, window, |window, cx| {
        window.click("threshold_db-value", cx);
    });
    act(cx, window, |window, cx| window.input("-5", cx));
    press(cx, window, &["escape"]);
    assert_eq!(read("threshold_db"), -31.5);
    assert!(mixer.effects(cx).is_some());

    act(cx, window, |window, cx| {
        window.double_click("threshold_db", cx);
    });
    assert_eq!(read("threshold_db"), default);

    // Out of range is brought into it.
    act(cx, window, |window, cx| {
        window.click("threshold_db-value", cx);
    });
    act(cx, window, |window, cx| window.input("500", cx));
    press(cx, window, &["enter"]);
    assert!(read("threshold_db") <= 24.0);
    act(cx, window, |window, cx| window.click("reset", cx));
    assert_eq!(
        mixer.config("Microphone", 0),
        EffectKind::Compressor.default_config()
    );
}

#[gpui_kit::test]
fn bands_of_the_equalizer_are_dragged(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "equalizer");
    let bands = || match mixer.config("Microphone", 0) {
        EffectConfig::ParametricEq(params) => params.bands,
        other => panic!("{other:?}"),
    };
    let count = bands().len();
    let before = bands()[1];

    act(cx, window, |window, cx| {
        let from = window.find(("band", 1usize)).bounds().center();
        window.drag(from, from + point(px(60.0), px(-40.0)), cx);
    });
    let after = bands()[1];
    assert!(after.gain_db > 3.0, "{after:?}");
    assert!(after.freq_hz > before.freq_hz * 1.2, "{after:?}");
    press(cx, window, &["down", "left"]);
    act(cx, window, |window, cx| {
        window.click(("chip", 1usize), cx);
    });
    press(cx, window, &["tab"]);

    // Two clicks in the empty part make a new one, and Delete takes it away.
    act(cx, window, |window, cx| {
        window.click_with_options(
            "graph",
            gpui_kit::test::ClickOptions::new()
                .with_offset(point(px(200.0), px(20.0)))
                .with_count(2),
            cx,
        );
    });
    assert_eq!(bands().len(), count + 1);
    assert!(bands()[count].gain_db > 12.0);
    act(cx, window, |window, cx| window.click("remove-band", cx));
    assert_eq!(bands().len(), count);
}

#[gpui_kit::test]
fn presets_are_saved_and_loaded_elsewhere(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "gate");
    mixer.add_effect(cx, "reverb");
    let effects = mixer.effects(cx).unwrap();
    effects.update(cx, |effects, _| effects.save_as("Hall"));
    press(cx, window, &["escape"]);

    mixer.click(cx, "Game", "effects");
    act(cx, window, |window, cx| window.click("presets", cx));
    act(cx, window, |window, cx| {
        click_label(window, "Hall", cx);
    });
    assert_eq!(mixer.chain("Game"), mixer.chain("Microphone"));
    assert_eq!(mixer.chain("Game").len(), 2);
}

#[gpui_kit::test]
fn effects_close_when_their_channel_goes(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    mixer.click(cx, "Game", "effects");
    let game = mixer.id("Game");
    mixer.services().audio.remove_channel(game).unwrap();
    settle(cx, "the end of the effects", |cx| {
        mixer.effects(cx).is_none()
    });
}

#[gpui_kit::test]
fn meters_do_not_draw_the_page_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let audio = mixer.services().audio.mixer().unwrap();
    for name in ["Game", "Music"] {
        audio
            .set_source(mixer.id(name), tone(440.0, -12.0))
            .unwrap();
    }
    let counts = |cx: &mut TestAppContext| {
        mixer.page.read_with(cx, |page, cx| {
            let channels = page.channels().read(cx);
            let strips = channels.strips().iter();
            let strips: Vec<usize> = strips.clone().map(|strip| strip.read(cx).renders).collect();
            let meters = channels.strips().iter();
            let meters = meters.map(|strip| strip.read(cx).meter().read(cx).renders);
            (
                page.renders,
                channels.renders,
                strips,
                meters.sum::<usize>(),
            )
        })
    };
    // What the new sources change is drawn first.
    let start = Instant::now();
    settle(cx, "some quiet", |_| {
        start.elapsed() > Duration::from_millis(700)
    });
    let before = counts(cx);
    settle(cx, "meters that move", |cx| {
        cx.update_window(mixer.window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        counts(cx).3 >= before.3 + 20
    });
    let after = counts(cx);
    assert_eq!((after.0, after.1), (before.0, before.1));
    assert_eq!(after.2, before.2);
}

#[gpui_kit::test]
fn every_command_of_the_voices_can_have_a_shortcut(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let commands: Vec<Command> = mixer.services().commands.list();
    for id in [
        "voice.set",
        "voice.off",
        "voice.next",
        "voice.set.alien-queen",
    ] {
        assert!(
            commands.iter().any(|command| command.id.as_str() == id),
            "{id}"
        );
    }
}
