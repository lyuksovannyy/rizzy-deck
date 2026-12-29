//! Drives the Mixer page the way a user does, over devices and applications that are made up.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/sound.rs"]
mod sound;

use deck_audio::{ChannelConfig, ChannelId, Endpoint, MixId, StreamState};
use deck_core::command::{CommandError, Invocation};
use deck_core::serde_json::{Value, json};
use deck_dsp::{EffectConfig, EffectKind};
use deck_routing::{DeviceRef, RoutingConfig};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Focusable as _, Modifiers, MouseButton,
    Pixels, Point, TestAppContext, Window, point, px, size,
};
use menu::Menus;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::mixer::effects::EffectsView;
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{AudioSettings, Backends, ChainTarget, Request, ServiceId, Services};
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
    start_with(folder, works, |_| {})
}

/// The same with other back ends than usual.
fn start_with(
    folder: &Path,
    works: bool,
    change: impl FnOnce(&mut Backends),
) -> (Headless, FakeSound) {
    let mut app = Headless::prepare(folder).unwrap();
    app.without_default_rules().unwrap();
    app.offer_discord().unwrap();
    let sound = FakeSound::default();
    let system = sound.clone();
    let mut backends = Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(move || match works {
            true => Ok(Box::new(FakeAudio)),
            false => Err(no_audio()),
        })),
        ..app.backends()
    };
    change(&mut backends);
    app.run(backends).unwrap();
    (app, sound)
}

fn open(folder: &Path, cx: &mut TestAppContext) -> Mixer {
    show(start(folder, true), cx)
}

fn show((app, sound): (Headless, FakeSound), cx: &mut TestAppContext) -> Mixer {
    app.install(cx);
    let (page, window) = app.open_page::<MixerPage>(cx);
    let services = app.services.clone();
    settle(cx, "the channels", |cx| {
        let channels = services.audio.config().map(|config| config.channels.len());
        channels.is_ok_and(|count| count >= 7)
            && page.read_with(cx, |page, cx| page.channels().read(cx).strips().len() >= 7)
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

/// Lets the threads of the services and the tasks work for a while.
fn settle_quietly(cx: &mut TestAppContext, time: Duration) {
    let start = Instant::now();
    settle(cx, "some quiet", |_| start.elapsed() > time);
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &[&'static str]) {
    for key in keys {
        act(cx, window, |window, cx| window.press(key, cx));
    }
}

/// Presses the button that has the keyboard: it acts when the key comes up again.
fn push(cx: &mut TestAppContext, window: AnyWindowHandle) {
    use gpui_kit::{InputEvent as _, KeyUpEvent, Keystroke};
    act(cx, window, |window, cx| {
        window.press("space", cx);
        let keystroke = Keystroke::parse("space").unwrap();
        window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
    });
}

fn run(services: &Services, id: &str) -> Result<(), CommandError> {
    services.commands.invoke(&Invocation::new(id))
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

    /// Clicks a control of a channel, after scrolling to it if it is not in sight.
    fn click(&self, cx: &mut TestAppContext, channel: &str, control: &'static str) {
        let id = self.id(channel);
        let channels = self.page.read_with(cx, |page, _| page.channels().clone());
        act(cx, self.window, |window, cx| {
            let list = window.find("strips").bounds();
            let strip = window.find(("strip", id.0)).bounds();
            if strip.left() < list.left() || strip.right() > list.right() {
                let target = ChainTarget::Channel(id);
                channels.update(cx, |channels, cx| channels.focus_on(target, window, cx));
            }
        });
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

    /// Opens the applications on the page App Router, in the same window.
    fn open_apps(&self) {
        self.services().request(Request::OpenAt {
            page: "app_router".into(),
            part: "apps".into(),
        });
    }

    fn show_applications(&self, cx: &mut TestAppContext) {
        self.open_apps();
        settle(cx, "the application", |cx| {
            cx.update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(("app", 0usize)).is_some()
            })
            .unwrap()
        });
    }

    /// Chooses another device for the first application.
    fn move_app(&self, cx: &mut TestAppContext, device: &str) {
        act(cx, self.window, |window, cx| {
            window.within(("app", 0usize)).click("target", cx);
        });
        act(cx, self.window, |window, cx| {
            click_label(window, device, cx);
        });
    }

    /// Where the first application plays, as its button says it.
    fn app_target(&self, cx: &mut TestAppContext) -> Option<String> {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            let target = window.within(("app", 0usize)).find("target");
            target.label().map(str::to_owned)
        })
        .unwrap()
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
    // A paused application whose place nobody knows cannot be pinned: there is nothing to keep.
    mixer.sound.play("Spotify");
    mixer.show_applications(cx);
    assert_eq!(
        mixer.app_target(cx).as_deref(),
        Some("Where Spotify plays: Choose channel")
    );
    act(cx, window, |window, cx| {
        window.within(("app", 0usize)).click("pin", cx);
    });
    assert!(
        (mixer.services().settings.get::<RoutingConfig>().rules).is_empty(),
        "no rule to nowhere"
    );
    mixer.move_app(cx, "Music");
    let target = |cx: &mut TestAppContext| mixer.app_target(cx);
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
fn a_removed_effect_comes_back_as_it_was(cx: &mut TestAppContext) {
    use EffectKind::{Compressor, Gate};
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    let target = ChainTarget::Channel(mixer.id("Microphone"));
    let slots = || {
        let audio = &mixer.services().audio;
        audio.with_chain(target, |chain| chain.slots()).unwrap()
    };
    let kinds = || -> Vec<EffectKind> { slots().iter().map(|s| s.effect.kind()).collect() };
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "gate");
    mixer.add_effect(cx, "compressor");
    // Tuned and switched off, which has to come back, too.
    let effects = mixer.effects(cx).unwrap();
    let gate = mixer
        .services()
        .audio
        .with_chain(target, |chain| {
            let id = chain.nodes()[0].id;
            chain.set_param(id, "threshold_db", -33.0).unwrap();
            chain.set_bypassed(id, true).unwrap();
            id
        })
        .unwrap();
    cx.run_until_parked();
    let before = slots();
    effects.update(cx, |effects, cx| effects.remove(gate, cx));
    assert_eq!(kinds(), [Compressor]);
    act(cx, window, |window, _| {
        let said = window.find("undo-bar").label().map(str::to_owned);
        assert!(said.unwrap().contains(Gate.name()));
    });
    act(cx, window, |window, cx| window.click("undo-removal", cx));
    assert_eq!(slots(), before);
    act(cx, window, |window, _| {
        assert!(window.try_find("undo-bar").is_none());
    });

    // From the keyboard, and all of them.
    press(cx, window, &["delete", "secondary-z"]);
    assert_eq!(slots(), before);
    effects.update(cx, |effects, cx| effects.load(&[], cx));
    assert!(slots().is_empty());
    press(cx, window, &["secondary-z"]);
    assert_eq!(slots(), before);

    // The way back does not stay open.
    press(cx, window, &["delete"]);
    act(cx, window, |window, _| {
        window.find("undo-bar");
    });
    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    act(cx, window, |window, _| {
        assert!(window.try_find("undo-bar").is_none());
    });
}

#[gpui_kit::test]
fn a_removed_effect_of_the_voice_is_one_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let voice = mixer.services().voice.clone();
    voice.choose("Robot").unwrap();
    let target = ChainTarget::Channel(mixer.id("Microphone"));
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "gate");
    let effects = mixer.effects(cx).unwrap();
    let before = mixer.chain("Microphone");
    for at in 0..voice.nodes(target).len() {
        let id = voice.nodes(target)[at];
        effects.update(cx, |effects, cx| effects.remove(id, cx));
        act(cx, mixer.window, |window, cx| {
            window.click("undo-removal", cx);
        });
        assert_eq!(mixer.chain("Microphone"), before);
        assert_eq!(voice.nodes(target).len(), before.len() - 1);
    }
    // All of the voice goes when it is switched off.
    voice.off().unwrap();
    assert_eq!(mixer.chain("Microphone").len(), 1);
}

#[gpui_kit::test]
fn the_service_tells_which_rule_moved_an_application(cx: &mut TestAppContext) {
    use deck_routing::{RoutingRule, RuleOwner};
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let routing = mixer.services().routing.clone();
    let game = DeviceRef::Channel("game".into());
    let rules = ["Discord", "PEAK"].map(|name| RoutingRule::playback(name, game.clone()));
    let settings = &mixer.services().settings;
    settings
        .update(|config: &mut RoutingConfig| config.rules = rules.into())
        .unwrap();
    let news = routing.subscribe();
    // As a game in Wine calls itself.
    let game = mixer.sound.play_as("PEAK.exe", "wine64-preloader");
    settle(cx, "the rule for the game", |_| {
        routing.why() == [(game, RuleOwner::User(1))].into()
    });
    let is_told = || {
        let mut news = news.try_iter();
        news.any(|event| event == deck_routing::RouterEvent::WhyChanged)
    };
    settle(cx, "the news of it", |_| is_told());
    mixer.sound.stop(game);
    settle(cx, "the end of the game", |_| routing.why().is_empty());
}

#[gpui_kit::test]
fn a_rule_for_a_launcher_takes_its_games(cx: &mut TestAppContext) {
    use deck_routing::{RoutingRule, RuleOwner};
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let routing = mixer.services().routing.clone();
    let settings = &mixer.services().settings;
    let rule = RoutingRule::playback("Steam", DeviceRef::Channel("game".into())).with_children();
    settings
        .update(|config: &mut RoutingConfig| config.rules = vec![rule.clone()])
        .unwrap();
    let steam = mixer.sound.start_program("steam", None);
    let game = mixer.sound.start_program("celeste", Some(steam));
    let first = mixer.sound.play_from(game, "Celeste");
    settle(cx, "the rule for Steam", |_| {
        routing.why() == [(first, RuleOwner::User(0))].into()
    });
    mixer.show_applications(cx);
    let says = |cx: &mut TestAppContext, target: &str| {
        let wanted = format!("Where Celeste plays: {target}");
        settle(cx, target, |cx| {
            mixer.app_target(cx).as_ref() == Some(&wanted)
        });
    };
    says(cx, "Game");

    // The game goes on without Steam, and opens a new stream.
    mixer.sound.end_program(steam);
    mixer.sound.stop(first);
    let second = mixer.sound.play_from(game, "Celeste");
    settle(cx, "the rule for the second stream", |_| {
        routing.why() == [(second, RuleOwner::User(0))].into()
    });
    says(cx, "Game");
    // The rule does not take back what was sent to the default by hand.
    mixer.move_app(cx, "System default");
    says(cx, "Test Speakers");

    // The list says what the rule is for, and brings it back whole.
    act(cx, mixer.window, |window, cx| {
        window.click("device-game", cx);
    });
    act(cx, mixer.window, |window, _| {
        let label = window.find(("rule", 0_usize)).label().map(str::to_owned);
        assert!(label.is_some_and(|label| label.starts_with("Steam, and what it starts.")));
    });
    Menus(mixer.window).take(cx, ("rule", 0_usize), "Remove");
    assert!(settings.get::<RoutingConfig>().rules.is_empty());
    act(cx, mixer.window, |window, cx| {
        window.click("undo-removal", cx);
    });
    assert_eq!(settings.get::<RoutingConfig>().rules, [rule]);
}

#[gpui_kit::test]
fn a_removed_rule_comes_back_to_its_place(cx: &mut TestAppContext) {
    use deck_routing::RoutingRule;
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let settings = &mixer.services().settings;
    let rules: Vec<_> = ["Spotify", "Firefox", "Discord"]
        .map(|name| RoutingRule::playback(name, DeviceRef::Channel("game".into())))
        .into();
    settings
        .update(|config: &mut RoutingConfig| config.rules = rules.clone())
        .unwrap();
    mixer.sound.play("Spotify");
    mixer.show_applications(cx);
    act(cx, mixer.window, |window, cx| {
        window.click("device-game", cx)
    });
    Menus(mixer.window).take(cx, ("rule", 1_usize), "Remove");
    assert_eq!(settings.get::<RoutingConfig>().rules.len(), 2);
    act(cx, mixer.window, |window, cx| {
        window.click("undo-removal", cx);
    });
    assert_eq!(settings.get::<RoutingConfig>().rules, rules);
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
    effects.update(cx, |effects, cx| effects.save_as("Hall", cx));
    settle(cx, "the file", |_| {
        let folder = mixer.services().audio.presets_dir();
        deck_dsp::load_presets(folder).is_ok_and(|read| read.presets.len() == 1)
    });
    press(cx, window, &["escape"]);

    mixer.click(cx, "Game", "effects");
    settle_quietly(cx, Duration::from_millis(200));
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
fn tab_reaches_every_part(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    let first = mixer.id(&mixer.names()[0]);
    let second = mixer.id(&mixer.names()[1]);
    // From the strip through its controls, in the order in which they are seen, to the next strip.
    let at = |cx: &mut TestAppContext, control: Option<&'static str>, strip: ChannelId| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let found = match control {
                Some(id) => window.within(("strip", strip.0)).find(id),
                None => window.find(("strip", strip.0)),
            };
            found.focused() == Some(true)
        })
        .unwrap()
    };
    let mut presses = 0;
    while !at(cx, None, first) {
        press(cx, window, &["tab"]);
        presses += 1;
        assert!(presses < 40, "Tab does not reach a strip");
    }
    press(cx, window, &["tab"]);
    assert!(at(cx, Some("monitor-fader"), first));
    press(cx, window, &["tab"]);
    assert!(at(cx, Some("stream-fader"), first));
    // Two numbers, and then the mute buttons.
    let before = mixer.channel(&mixer.names()[0]);
    press(cx, window, &["tab", "tab", "tab"]);
    push(cx, window);
    let name = mixer.names()[0].clone();
    assert_ne!(mixer.channel(&name).monitor.muted, before.monitor.muted);
    push(cx, window);
    press(cx, window, &["tab"]);
    push(cx, window);
    let channel = mixer.channel(&name);
    assert_eq!(channel.monitor.muted, before.monitor.muted);
    assert_ne!(channel.stream.muted, before.stream.muted);
    let mut presses = 0;
    while !at(cx, None, second) {
        press(cx, window, &["tab"]);
        presses += 1;
        assert!(presses < 10, "Tab does not leave the first strip");
    }
    press(cx, window, &["tab", "down"]);
    let name = mixer.names()[1].clone();
    assert_eq!(mixer.channel(&name).monitor.gain_db, -1.0);

    let reaches = |cx: &mut TestAppContext, id: &'static str| {
        // Once around, past every page in the sidebar.
        (0..60).any(|_| {
            press(cx, window, &["tab"]);
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).focused() == Some(true)
            })
            .unwrap()
        })
    };
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "compressor");
    assert!(reaches(cx, "threshold_db"), "a setting");
    assert!(reaches(cx, "chain"), "the list of effects");
}

/// The strips of the mixes, in the order in which they stand.
const MASTERS: [&str; MixId::COUNT] = ["master-monitor", "master-stream", "master-microphone"];

/// Where things are in the window.
struct Places {
    masters: [Bounds<Pixels>; MixId::COUNT],
    /// The room in which the channels scroll.
    list: Bounds<Pixels>,
    strips: Vec<Bounds<Pixels>>,
}

impl Mixer {
    fn places(&self, cx: &mut TestAppContext) -> Places {
        let ids: Vec<ChannelId> = (self.names().iter()).map(|name| self.id(name)).collect();
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            Places {
                masters: MASTERS.map(|id| window.find(id).bounds()),
                list: window.find("strips").bounds(),
                strips: (ids.iter())
                    .map(|id| window.find(("strip", id.0)).bounds())
                    .collect(),
            }
        })
        .unwrap()
    }

    fn resize(&self, cx: &mut TestAppContext, width: f32, height: f32) {
        cx.simulate_window_resize(self.window, size(px(width), px(height)));
        // The new size is known while the first frame is drawn, and what follows from it after that.
        for _ in 0..2 {
            act(cx, self.window, |_, _| {});
        }
    }

    /// Turns the wheel over the channels, by so much that it does not matter how much.
    fn scroll(&self, cx: &mut TestAppContext, delta: Point<Pixels>) {
        use gpui_kit::{InputEvent as _, ScrollDelta, ScrollEvent};
        let position = self.places(cx).list.center();
        act(cx, self.window, |window, cx| {
            window.pointer_move(position, None, cx);
            let event = ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(delta),
                ..Default::default()
            };
            window.dispatch_event(event.to_platform_input(), cx);
        });
    }

    /// Gives the keyboard to what has it when the page opens.
    fn focus_group(&self, cx: &mut TestAppContext) {
        let focus = self.page.read_with(cx, |page, _| page.initial_focus());
        act(cx, self.window, |window, cx| {
            focus.expect("the page has one").focus(window, cx);
        });
    }

    /// Which of the mixes or channels has the keyboard, by its place in the order of the page.
    fn place_of_focus(&self, cx: &mut TestAppContext) -> Option<usize> {
        let channels = self.page.read_with(cx, |page, _| page.channels().clone());
        let ids = self.names().into_iter().map(|name| self.id(&name));
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            let channels = channels.read(cx);
            let masters = channels.masters().iter().map(|view| view.focus_handle(cx));
            let strips = ids.map(|id| {
                let mut strips = channels.strips().iter();
                match strips.find(|strip| strip.read(cx).id() == id) {
                    Some(strip) => strip.focus_handle(cx),
                    None => channels.router().unwrap().focus_handle(cx),
                }
            });
            (masters.chain(strips)).position(|focus| focus.contains_focused(window, cx))
        })
        .unwrap()
    }
}

/// A pixel is lost here and there to rounding.
const ABOUT: Pixels = px(1.5);

#[gpui_kit::test]
fn the_mixes_stand_left_of_the_channels_and_stay_there(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    // The first size of the window, and the smallest.
    for (width, height) in [(1080.0, 720.0), (820.0, 520.0)] {
        mixer.resize(cx, width, height);
        // The line above the strips takes one row or two, depending on what it says.
        settle(cx, "the last word about the microphone", |cx| {
            let line = microphone_line(&mixer, cx);
            line.ends_with("is the system microphone, with Test Microphone")
        });
        mixer.scroll(cx, point(px(9000.0), px(0.0)));
        let before = mixer.places(cx);
        assert!(
            !mixer
                .page
                .read_with(cx, |page, cx| page.channels().read(cx).is_narrow())
        );
        let [monitor, stream, microphone] = before.masters;
        assert!(monitor.right() <= stream.left() && stream.right() <= microphone.left());
        assert!(microphone.right() < before.list.left());
        assert!((before.strips[0].left() - before.list.left()).abs() <= px(3.0));
        // Whole channels are in sight, and there are more.
        assert!(before.strips[1].right() < before.list.right());
        let last = before.strips.len() - 1;
        assert!(before.strips[last].left() > before.list.right());
        for place in before.masters.iter().chain(&before.strips) {
            assert!(place.bottom() <= px(height), "{place:?} in {height}");
        }

        // At the other end of the list the mixes are where they were.
        mixer.scroll(cx, point(px(-9000.0), px(0.0)));
        let after = mixer.places(cx);
        assert_eq!(after.masters, before.masters);
        assert_eq!(after.list, before.list);
        assert!(after.strips[last].right() <= after.list.right() + ABOUT);
        // What was scrolled away lies below them, and does not take their clicks.
        assert!(after.strips[0].right() < after.list.left());
        let muted = |mixer: &Mixer| {
            let config = mixer.services().audio.config().unwrap();
            MixId::ALL.map(|mix| config.mix(mix).muted)
        };
        for (at, master) in MASTERS.into_iter().enumerate() {
            act(cx, mixer.window, |window, cx| {
                window.within(master).click("mute", cx);
            });
            assert!(muted(&mixer)[at], "{master}");
            act(cx, mixer.window, |window, cx| {
                window.within(master).click("mute", cx);
            });
            assert_eq!(muted(&mixer), [false; MixId::COUNT]);
        }
    }
}

/// Presses a key until the keyboard has been everywhere it leads, and tells which mixes and channels
/// had it, each once for every time it came there.
fn follow_focus(
    mixer: &Mixer,
    cx: &mut TestAppContext,
    key: &'static str,
    end: usize,
) -> Vec<usize> {
    let mut seen = Vec::new();
    for _ in 0..200 {
        press(cx, mixer.window, &[key]);
        if let Some(at) = mixer.place_of_focus(cx)
            && seen.last() != Some(&at)
        {
            seen.push(at);
        }
        if seen.last() == Some(&end) {
            return seen;
        }
    }
    panic!("{key} does not lead to {end}, only to {seen:?}");
}

#[gpui_kit::test]
fn tab_goes_from_the_mixes_to_the_channels(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let last = MixId::COUNT + mixer.names().len() - 1;
    for (width, height) in [(1080.0, 720.0), (600.0, 900.0), (600.0, 500.0)] {
        mixer.resize(cx, width, height);
        // From the group around them, which has the keyboard first.
        mixer.focus_group(cx);
        let seen = follow_focus(&mixer, cx, "tab", last);
        assert_eq!(seen, (0..=last).collect::<Vec<_>>(), "{width} by {height}");
        // What has the keyboard is in sight.
        let places = mixer.places(cx);
        let strip = places.strips[places.strips.len() - 1];
        assert!(places.list.contains(&strip.center()), "{width} by {height}");

        let seen = follow_focus(&mixer, cx, "shift-tab", 0);
        assert_eq!(seen, (0..last).rev().collect::<Vec<_>>());
        let places = mixer.places(cx);
        let top = match height < 560.0 {
            true => places.list.top(),
            false => px(0.0),
        };
        assert!(places.masters[0].top() >= top, "{width} by {height}");
    }
}

#[gpui_kit::test]
fn the_arrows_lead_into_the_channels(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let group = |cx: &mut TestAppContext| {
        let found = |window: &mut Window| {
            let group = window.find("mixer");
            (
                group.label().map(str::to_owned),
                group.focused() == Some(true),
            )
        };
        cx.update_window(mixer.window, |_, window, cx| {
            window.render_frame(cx);
            found(window)
        })
        .unwrap()
    };
    assert_eq!(
        group(cx),
        (Some("Channels".into()), true),
        "it has the keyboard first"
    );
    act(cx, mixer.window, |window, _| {
        assert!(window.try_find("tabs").is_none(), "one page, one view");
    });
    let (first, last) = (MixId::COUNT, MixId::COUNT + mixer.names().len() - 1);
    for (width, keys) in [(1080.0, ["right", "left"]), (600.0, ["down", "up"])] {
        mixer.resize(cx, width, 720.0);
        for (key, end) in keys.into_iter().zip([first, last]) {
            mixer.focus_group(cx);
            press(cx, mixer.window, &[key]);
            act(cx, mixer.window, |_, _| {});
            assert_eq!(mixer.place_of_focus(cx), Some(end), "{key} at {width}");
        }
    }

    // The effects take its place, and Escape leads back from there, too.
    mixer.resize(cx, 1080.0, 720.0);
    mixer.click(cx, "Music", "effects");
    assert_eq!(group(cx).0.as_deref(), Some("Effects"));
    mixer.focus_group(cx);
    press(cx, mixer.window, &["right"]);
    assert!(mixer.effects(cx).is_some());
    press(cx, mixer.window, &["escape"]);
    assert!(mixer.effects(cx).is_none());
}

#[gpui_kit::test]
fn a_link_leads_to_a_channel_and_its_effects(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let music = mixer.id("Music");
    let place = MixId::COUNT + mixer.names().iter().position(|n| n == "Music").unwrap();
    let ask = |cx: &mut TestAppContext, part: String| {
        let page = "mixer".to_owned();
        mixer.services().request(Request::OpenAt { page, part });
        cx.run_until_parked();
        act(cx, mixer.window, |_, _| {});
    };
    ask(cx, format!("channel/{music}"));
    assert_eq!(mixer.place_of_focus(cx), Some(place));
    mixer.open_apps();
    cx.run_until_parked();
    ask(cx, format!("channel/{music}/effects"));
    let open = |cx: &mut TestAppContext| {
        let effects = mixer.effects(cx)?;
        Some(effects.read_with(cx, |effects, _| effects.target()))
    };
    assert_eq!(open(cx), Some(ChainTarget::Channel(music)));
    // What is not there changes nothing.
    for part in [
        "",
        "channel",
        "channel/",
        "channel/999/effects",
        "channel/x",
    ] {
        ask(cx, part.into());
        assert_eq!(open(cx), Some(ChainTarget::Channel(music)), "{part}");
    }
    ask(cx, format!("channel/{music}"));
    assert_eq!(open(cx), None);
    assert_eq!(mixer.place_of_focus(cx), Some(place));
}

#[gpui_kit::test]
fn in_a_narrow_window_the_mixes_stand_above_the_channels(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    mixer.resize(cx, 600.0, 720.0);
    assert!(
        mixer
            .page
            .read_with(cx, |page, cx| page.channels().read(cx).is_narrow())
    );
    let before = mixer.places(cx);
    let [monitor, stream, microphone] = before.masters;
    assert!(monitor.bottom() <= stream.top() && stream.bottom() <= microphone.top());
    assert!(microphone.bottom() <= before.list.top() + ABOUT);
    assert!(before.strips[0].top() >= before.list.top());
    assert!(
        before.strips[0].bottom() < before.list.bottom(),
        "a whole channel"
    );
    mixer.scroll(cx, point(px(0.0), px(-9000.0)));
    let after = mixer.places(cx);
    assert_eq!(after.masters, before.masters);
    assert!(after.strips[0].bottom() < after.list.top());

    // The lowest window in which they stand still has room for a channel.
    mixer.resize(cx, 600.0, 560.0);
    mixer.scroll(cx, point(px(0.0), px(9000.0)));
    let places = mixer.places(cx);
    assert!(places.masters[2].bottom() <= places.list.top() + ABOUT);
    assert!(places.strips[0].bottom() < places.list.bottom());

    // Not once the options above them take that room.
    let options = |cx: &mut TestAppContext| {
        act(cx, mixer.window, |window, cx| {
            window.click("system-microphone-options", cx);
        });
        for _ in 0..2 {
            act(cx, mixer.window, |_, _| {});
        }
    };
    for height in [600.0, 660.0] {
        mixer.resize(cx, 600.0, height);
        let places = mixer.places(cx);
        assert!(places.masters[2].bottom() <= places.list.top() + ABOUT);
        options(cx);
        mixer.scroll(cx, point(px(0.0), px(9000.0)));
        let places = mixer.places(cx);
        assert_eq!(places.masters[0].top(), places.list.top());
        let hidden = places.strips[0].bottom() - places.list.bottom();
        mixer.scroll(cx, point(px(0.0), -hidden.max(px(0.0))));
        let places = mixer.places(cx);
        assert!(places.strips[0].top() >= places.list.top(), "{height}");
        assert!(places.strips[0].bottom() <= places.list.bottom() + ABOUT);
        options(cx);
        let places = mixer.places(cx);
        assert!(places.masters[2].bottom() <= places.list.top() + ABOUT);
    }

    // In a lower window they scroll with the channels.
    mixer.resize(cx, 600.0, 400.0);
    mixer.scroll(cx, point(px(0.0), px(9000.0)));
    let before = mixer.places(cx);
    assert_eq!(before.masters[0].top(), before.list.top());
    mixer.scroll(cx, point(px(0.0), px(-150.0)));
    let after = mixer.places(cx);
    for (before, after) in before.masters.iter().zip(&after.masters) {
        assert_eq!(after.top(), before.top() - px(150.0));
    }
    assert_eq!(after.strips[0].top(), before.strips[0].top() - px(150.0));
    mixer.scroll(cx, point(px(0.0), px(-9000.0)));
    let last = after.strips.len() - 1;
    let after = mixer.places(cx);
    assert!(after.strips[last].bottom() <= after.list.bottom() + ABOUT);

    // Back from the effects of a mix, it is in sight.
    act(cx, mixer.window, |window, cx| {
        let target = ChainTarget::Mix(MixId::Monitor);
        (mixer.page).update(cx, |page, cx| page.open_effects(target, window, cx));
    });
    act(cx, mixer.window, |window, cx| {
        (mixer.page).update(cx, |page, cx| page.close_effects(window, cx));
    });
    act(cx, mixer.window, |_, _| {});
    assert_eq!(mixer.place_of_focus(cx), Some(0));
    let places = mixer.places(cx);
    assert_eq!(places.masters[0].top(), places.list.top());
}

#[gpui_kit::test]
fn levels_are_typed_in_decibels(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    let mut type_level = |button: &'static str, text: &'static str, key: &'static str| {
        mixer.click(cx, "Music", button);
        act(cx, window, |window, cx| window.input(text, cx));
        press(cx, window, &[key]);
        let music = mixer.channel("Music");
        (music.monitor.gain_db, music.stream.gain_db)
    };
    assert_eq!(type_level("stream-level", "-7,5 dB", "enter"), (0.0, -7.5));
    assert_eq!(type_level("monitor-level", "99", "enter"), (12.0, -7.5));
    assert_eq!(type_level("monitor-level", "-3", "escape"), (12.0, -7.5));
    assert_eq!(type_level("monitor-level", "loud", "enter"), (12.0, -7.5));

    act(cx, window, |window, cx| {
        click_label(window, "Stream mix level: 0.0 dB. Type a value", cx);
    });
    act(cx, window, |window, cx| window.input("-4.5", cx));
    press(cx, window, &["enter"]);
    let config = mixer.services().audio.config().unwrap();
    assert_eq!(config.mix(MixId::Stream).gain_db, -4.5);
}

#[gpui_kit::test]
fn a_voice_with_fewer_effects_ends_in_another_run(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let left = {
        let mixer = open(folder.path(), cx);
        let voice = mixer.services().voice.clone();
        voice.choose("Robot").unwrap();
        let target = ChainTarget::Channel(mixer.id("Microphone"));
        mixer.click(cx, "Microphone", "effects");
        let effects = mixer.effects(cx).unwrap();
        let first = voice.nodes(target)[0];
        effects.update(cx, |effects, cx| effects.remove(first, cx));
        cx.run_until_parked();
        assert_eq!(voice.current().as_deref(), Some("Robot"));
        let left = mixer.chain("Microphone").len();
        settle_quietly(cx, Duration::from_millis(100));
        voice.flush();
        cx.update_window(mixer.window, |_, window, _| window.remove_window())
            .unwrap();
        mixer.services().shutdown();
        left
    };
    let (app, _) = start(folder.path(), true);
    let voice = app.services.voice.clone();
    let until = Instant::now() + Duration::from_secs(20);
    while voice.current().is_none() {
        assert!(Instant::now() < until, "the voice is found again");
        std::thread::sleep(Duration::from_millis(5));
    }
    let target = ChainTarget::Channel(voice.channel().unwrap());
    let count = || {
        let count = app.services.audio.with_chain(target, |c| c.nodes().len());
        count.unwrap()
    };
    assert_eq!(count(), left);
    voice.off().unwrap();
    assert_eq!(count(), 0, "all of it is gone");
}

#[gpui_kit::test]
fn the_voice_stays_with_its_microphone(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let audio = mixer.services().audio.mixer().unwrap();
    let voice = mixer.services().voice.clone();
    let first = mixer.id("Microphone");
    let source = deck_audio::SourceConfig::default_input();
    let second = (audio.add_channel(ChannelConfig::new("Guitar", source))).unwrap();
    voice.choose("Robot").unwrap();
    assert_eq!(voice.channel(), Some(first));
    // The other microphone is the first one now.
    audio.move_channel(second, 0).unwrap();
    voice.choose("Ghost").unwrap();
    assert_eq!(voice.channel(), Some(first));
    assert!(mixer.chain("Guitar").is_empty());
    voice.off().unwrap();
    assert!(mixer.chain("Microphone").is_empty());
}

#[gpui_kit::test]
fn a_voice_leaves_effects_that_were_off_alone(cx: &mut TestAppContext) {
    use EffectKind::{Gate, Reverb};
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let voice = mixer.services().voice.clone();
    let target = ChainTarget::Channel(mixer.id("Microphone"));
    let audio = &mixer.services().audio;
    let is_enabled = || {
        audio
            .with_chain(target, |chain| chain.is_enabled())
            .unwrap()
    };
    let own = audio.with_chain(target, |chain| {
        chain.add(Gate.default_config()).unwrap();
        let off = chain.add(Reverb.default_config()).unwrap();
        chain.set_bypassed(off, true).unwrap();
        chain.set_enabled(false);
    });
    own.unwrap();
    voice.choose("Robot").unwrap();
    assert!(is_enabled());
    let chain = mixer.chain("Microphone");
    assert_eq!(chain[..2], [(Gate, true), (Reverb, true)]);
    assert!(!chain[2].1);
    voice.choose("Ghost").unwrap();
    voice.off().unwrap();
    assert!(!is_enabled());
    assert_eq!(mixer.chain("Microphone"), [(Gate, false), (Reverb, true)]);
}

#[gpui_kit::test]
fn an_application_with_other_rules_is_moved_by_hand(cx: &mut TestAppContext) {
    use deck_routing::RoutingRule;
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let settings = &mixer.services().settings;
    let set_rule = |pattern: &str, enabled| {
        let mut rule = RoutingRule::playback(pattern, DeviceRef::Channel("game".into()));
        rule.enabled = enabled;
        settings
            .update(|config: &mut RoutingConfig| config.rules = vec![rule])
            .unwrap();
    };
    set_rule("Spotify", false);
    let stream = mixer.sound.play("Spotify");
    mixer.show_applications(cx);
    mixer.move_app(cx, "Music");
    let says = |cx: &mut TestAppContext, target: &str| {
        let wanted = format!("Where Spotify plays: {target}");
        settle(cx, target, |cx| {
            mixer.app_target(cx).as_ref() == Some(&wanted)
        });
    };
    says(cx, "Music");

    // A rule for many applications decides, until somebody asks for the default.
    mixer.sound.stop(stream);
    set_rule("Spot*", true);
    mixer.sound.play("Spotify");
    says(cx, "Game");
    mixer.move_app(cx, "System default");
    says(cx, "Test Speakers");
}

#[gpui_kit::test]
fn a_number_that_was_not_changed_stays_exact(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "compressor");
    let target = ChainTarget::Channel(mixer.id("Microphone"));
    let read = || mixer.config("Microphone", 0).param("threshold_db").unwrap();
    let set = mixer.services().audio.with_chain(target, |chain| {
        let id = chain.nodes()[0].id;
        chain.set_param(id, "threshold_db", -20.123_456).unwrap();
    });
    set.unwrap();
    let exact = read();
    cx.run_until_parked();
    act(cx, window, |window, cx| {
        window.click("threshold_db-value", cx);
    });
    press(cx, window, &["enter"]);
    assert_eq!(read(), exact);
}

#[gpui_kit::test]
fn a_mix_gets_its_first_effect_with_the_keyboard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let target = ChainTarget::Mix(MixId::Stream);
    act(cx, mixer.window, |window, cx| {
        (mixer.page).update(cx, |page, cx| page.open_effects(target, window, cx));
    });
    mixer.add_effect(cx, "limiter");
    let count = (mixer.services().audio).with_chain(target, |chain| chain.nodes().len());
    assert_eq!(count.unwrap(), 1);
}

#[gpui_kit::test]
fn a_new_equalizer_and_a_reset_one_are_the_same(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "equalizer");
    let new = mixer.config("Microphone", 0);
    act(cx, window, |window, cx| {
        let from = window.find(("band", 1usize)).bounds().center();
        window.drag(from, from + point(px(60.0), px(-40.0)), cx);
    });
    assert_ne!(mixer.config("Microphone", 0), new);
    act(cx, window, |window, cx| window.click("reset", cx));
    assert_eq!(mixer.config("Microphone", 0), new);
    let EffectConfig::ParametricEq(params) = new else {
        panic!("not an equalizer")
    };
    assert!(!params.bands.is_empty());
}

#[gpui_kit::test]
fn a_preset_can_be_undone_after_the_effects_were_closed(cx: &mut TestAppContext) {
    use EffectKind::{Gate, Reverb};
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "gate");
    let effects = mixer.effects(cx).unwrap();
    let slots = [Reverb.default_config().into()];
    effects.update(cx, |effects, cx| effects.load(&slots, cx));
    drop(effects);
    press(cx, window, &["escape"]);
    assert!(mixer.effects(cx).is_none());
    mixer.click(cx, "Microphone", "effects");
    assert_eq!(mixer.chain("Microphone"), [(Reverb, false)]);
    act(cx, window, |window, cx| window.click("presets", cx));
    act(cx, window, |window, cx| {
        click_label(window, "Bring back the effects from before", cx);
    });
    assert_eq!(mixer.chain("Microphone"), [(Gate, false)]);
}

#[gpui_kit::test]
fn a_recording_goes_to_the_convolver_it_was_chosen_for(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let target = ChainTarget::Channel(mixer.id("Microphone"));
    let ids = mixer.services().audio.with_chain(target, |chain| {
        [0, 1].map(|_| chain.add(EffectKind::Convolver.default_config()).unwrap())
    });
    let [first, second] = ids.unwrap();
    mixer.click(cx, "Microphone", "effects");
    let effects = mixer.effects(cx).unwrap();
    let impulse = deck_dsp::ImpulseResponse::new(48_000, 1, &[1.0, 0.5]).unwrap();
    effects.update(cx, |effects, cx| {
        // Chosen for the first one; then the user went on to the second.
        effects.select(Some(second), cx);
        effects.set_impulse(first, Some(impulse), cx);
    });
    let has = |index| match mixer.config("Microphone", index) {
        EffectConfig::Convolver(params) => params.impulse.is_some(),
        other => panic!("{other:?}"),
    };
    assert!(has(0) && !has(1));
}

#[gpui_kit::test]
fn muting_everywhere_is_seen_and_undone(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    mixer.click(cx, "Music", "monitor-mute");
    mixer.click(cx, "Music", "stream-mute");
    let id = mixer.id("Music");
    act(cx, mixer.window, |window, _| {
        window.within(("strip", id.0)).find("unmute");
    });
    mixer.click(cx, "Music", "unmute");
    let music = mixer.channel("Music");
    assert!(!music.monitor.muted && !music.stream.muted);
}

#[gpui_kit::test]
fn somebody_in_a_call_becomes_a_channel(cx: &mut TestAppContext) {
    use deck_sunbird::protocol::{Call, CallKind, Participant, Snapshot, Source, SourceType};
    use deck_sunbird::protocol::{StreamKey, TapState, TapStatus, source_id};
    use deck_sunbird::sender::{Server, ServerConfig};
    use deck_sunbird::{Endpoint, Receiver, ReceiverConfig, clock, ring::Format};

    let folder = tempfile::tempdir().unwrap();
    let endpoint = match cfg!(windows) {
        true => Endpoint::new(format!(r"\\.\pipe\rizzy-deck-mixer-{}", std::process::id())),
        false => Endpoint::new(folder.path().join("run").join("sunbird.sock")),
    };
    let config = ServerConfig {
        endpoint: endpoint.clone(),
        plugin: "9.9".into(),
    };
    let discord = Server::start(config, || {}).unwrap();
    let source = |user: &str, kind| Source {
        id: source_id(user, kind),
        kind,
        user_id: user.into(),
        live: true,
        audio_live: true,
        video_live: false,
        note: String::new(),
    };
    let person = |id: &str, name: &str, is_self| Participant {
        user_id: id.into(),
        name: name.into(),
        is_self,
        ..Participant::default()
    };
    discord.set_state(Snapshot {
        call: Some(Call {
            kind: CallKind::Server,
            guild_id: Some("1".into()),
            guild_name: "Birds".into(),
            channel_id: "2".into(),
            channel_name: "Nest".into(),
        }),
        participants: vec![person("10", "me", true), person("20", "Ann", false)],
        sources: vec![
            source("10", SourceType::Microphone),
            source("20", SourceType::Voice),
        ],
        tap: TapStatus {
            state: TapState::Ready,
            message: String::new(),
        },
    });
    let app = start_with(folder.path(), true, |backends| {
        backends.discord = Some(Arc::new(move || {
            Receiver::start(ReceiverConfig {
                endpoint: endpoint.clone(),
                client: "test".into(),
                retry: Duration::from_millis(20),
            })
            .map_err(|error| panic!("{error}"))
        }));
    });
    let mixer = show(app, cx);
    let window = mixer.window;
    let link = mixer.services().media.discord().clone();
    settle(cx, "the call", |_| link.sources().len() == 2);

    act(cx, window, |window, cx| window.click("add-channel", cx));
    act(cx, window, |window, cx| {
        assert!(window.try_find_by_label("Your microphone").is_none());
        click_label(window, "Ann", cx);
    });
    settle(cx, "the channel", |_| {
        mixer.names().contains(&"Ann".to_owned())
    });
    let ann = mixer.channel("Ann");
    assert!(ann.monitor.muted, "Discord plays it already");
    assert!(!ann.stream.muted);

    // What Ann says is in the channel.
    let key = StreamKey::audio("discord:20:voice");
    let format = Format::PcmI16 {
        rate: 48_000,
        channels: 1,
    };
    let audio = mixer.services().audio.mixer().unwrap();
    settle(cx, "the voice", |_| {
        discord.publish(&key, format, clock::now_ns(), 960, |slot| {
            slot.as_chunks_mut::<2>().0.fill(8000i16.to_le_bytes());
            true
        });
        let meters = audio.meters();
        let mut meters = meters.channels.iter();
        meters.any(|(id, meter)| *id == ann.id && meter.peak[0] > 0.1)
    });
}

/// The names of what others hear through the virtual microphone.
fn sent(mixer: &Mixer) -> Vec<String> {
    let config = mixer.services().audio.config().unwrap();
    let sent = config.channels.into_iter().filter(|c| c.to_microphone);
    sent.map(|channel| channel.name).collect()
}

#[gpui_kit::test]
fn the_virtual_microphone_has_a_mix_of_its_own(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let window = mixer.window;
    assert_eq!(sent(&mixer), ["Microphone", "Soundboard"]);
    let audio = mixer.services().audio.clone();
    let output = |mix| audio.config().unwrap().mix(mix).device.clone();
    let on = |name: &str| {
        deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new(format!("pulseaudio:{name}")))
    };
    settle(cx, "the outputs", |_| {
        output(MixId::Microphone) == on("rizzy_deck.microphone_feed")
            && output(MixId::Stream) == on("rizzy_deck.stream")
    });

    mixer.click(cx, "Music", "to-microphone");
    assert!(mixer.channel("Music").to_microphone);
    mixer.click(cx, "Music", "stream-mute");
    let music = mixer.channel("Music");
    assert!(music.stream.muted && music.to_microphone, "two decisions");
    mixer.click(cx, "Music", "stream-fader");
    press(cx, window, &["v"]);
    assert!(!mixer.channel("Music").to_microphone);

    // Out of a mute for all, a channel comes back into one mix only.
    let id = mixer.id("Microphone");
    audio.mixer().unwrap().set_muted(id, true).unwrap();
    settle_quietly(cx, Duration::from_millis(300));
    mixer.click(cx, "Microphone", "monitor-mute");
    let microphone = mixer.channel("Microphone");
    assert!(!microphone.muted && !microphone.monitor.muted);
    assert!(microphone.stream.muted && !microphone.to_microphone);

    act(cx, window, |window, cx| {
        click_label(window, "Mute the virtual microphone", cx);
    });
    let config = audio.config().unwrap();
    assert!(config.microphone.muted && !config.stream.muted);
}

/// The one strip of the soundboard, tall and flat: each control is about its own mix.
#[gpui_kit::test]
fn the_soundboard_has_one_strip(cx: &mut TestAppContext) {
    const NAME: &str = "Soundboard";
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let own = |name: &String| name.starts_with(NAME);
    assert_eq!(mixer.names().iter().filter(|name| own(name)).count(), 1);
    let sends = || {
        let channel = mixer.channel(NAME);
        MixId::ALL.map(|mix| !channel.muted && !channel.send(mix).muted)
    };
    let id = mixer.id(NAME);
    let window = mixer.window;
    for (width, is_tall) in [(1080.0, true), (406.0, false)] {
        cx.simulate_window_resize(window, size(px(width), px(720.0)));
        act(cx, window, |window, _| {
            let strip = window.within(("strip", id.0));
            let size = strip.find("monitor-fader").bounds().size;
            assert_eq!(size.height > size.width, is_tall);
        });
        let click = |cx: &mut TestAppContext, control: &'static str| {
            act(cx, window, |window, cx| {
                window.within(("strip", id.0)).click(control, cx);
            });
            settle_quietly(cx, Duration::from_millis(100));
        };
        assert_eq!(sends(), [true; 3]);
        // The icon says what it is for and how it stands.
        let says = |cx: &mut TestAppContext, on: bool| {
            act(cx, window, |window, _| {
                let strip = window.within(("strip", id.0));
                let found = strip.find("to-microphone");
                assert_eq!(found.label(), Some("Soundboard, heard in calls"));
                assert_eq!(found.checked(), Some(on));
                let bounds = found.bounds();
                assert_eq!(bounds.size.width, bounds.size.height, "an icon, no words");
            });
        };
        says(cx, true);
        click(cx, "to-microphone");
        assert_eq!(sends(), [true, true, false]);
        says(cx, false);
        click(cx, "stream-fader");
        press(cx, window, &["v"]);
        assert_eq!(sends(), [true; 3]);
        says(cx, true);
        click(cx, "monitor-mute");
        assert_eq!(sends(), [false, true, true]);
        click(cx, "stream-mute");
        assert_eq!(sends(), [false, false, true]);
        click(cx, "monitor-mute");
        click(cx, "stream-mute");
    }

    // Muted in one mix after the other, it comes back for the user alone: it may have been kept from
    // the others on purpose.
    let audio = mixer.services().audio.mixer().unwrap();
    for control in ["to-microphone", "stream-mute", "monitor-mute"] {
        mixer.click(cx, NAME, control);
    }
    assert_eq!(sends(), [false; 3]);
    act(cx, window, |window, _| {
        let strip = window.within(("strip", id.0));
        assert_eq!(
            strip.find("unmute").label(),
            Some("Unmute Soundboard for you")
        );
    });
    mixer.click(cx, NAME, "unmute");
    assert_eq!(sends(), [true, false, false]);
    for control in ["to-microphone", "stream-mute"] {
        mixer.click(cx, NAME, control);
    }
    // Muted as a whole, it comes back as it was.
    audio.set_muted(id, true).unwrap();
    settle_quietly(cx, Duration::from_millis(300));
    mixer.click(cx, NAME, "unmute");
    assert_eq!(sends(), [true; 3]);
    // The page hears only of what is different a moment later.
    settle_quietly(cx, Duration::from_millis(300));
    // Muted as a whole, into the mix that was asked for.
    audio.set_muted(id, true).unwrap();
    settle_quietly(cx, Duration::from_millis(300));
    assert_eq!(sends(), [false; 3]);
    mixer.click(cx, NAME, "monitor-mute");
    assert_eq!(sends(), [true, false, false]);
}

/// Writes a mixer from when the soundboard had two channels, 2 for the user and 3 for the others.
/// `user` and `others` are what is not as usual in them, and `effects` has their chains. Returns the
/// folder with the files.
fn write_two_channels(
    folder: &Path,
    user: &Value,
    others: &Value,
    effects: &Value,
) -> std::path::PathBuf {
    let app = Headless::prepare(folder).unwrap();
    let config_dir = app.services.paths.config_dir.clone();
    drop(app);
    let with = |mut channel: Value, more: &Value| {
        for (key, value) in more.as_object().unwrap() {
            channel[key] = value.clone();
        }
        channel
    };
    let old = json!({ "version": 2, "next_channel_id": 4, "channels": [
        { "id": 1, "name": "Microphone", "to_microphone": true,
          "source": { "type": "device", "device": "default" } },
        with(json!({ "id": 2, "name": "Soundboard (Me)",
          "source": { "type": "push", "key": "soundboard.monitor" } }), user),
        with(json!({ "id": 3, "name": "Soundboard (Microphone)", "to_microphone": true,
          "source": { "type": "push", "key": "soundboard.stream" } }), others),
    ] });
    std::fs::write(config_dir.join("mixer.json"), old.to_string()).unwrap();
    let effects = json!({ "channels": effects });
    std::fs::write(config_dir.join("mixer-effects.json"), effects.to_string()).unwrap();
    config_dir
}

/// A chain that changes the level, as it is in the file.
fn gain_chain(db: f32, enabled: bool) -> Value {
    use deck_dsp::{ChainSlot, GainParams};
    let slot = ChainSlot::from(EffectConfig::from(GainParams { gain_db: db }));
    json!({ "enabled": enabled, "effects": [slot] })
}

/// Commands from before are about the side that they were about, whatever state that is in.
#[test]
fn commands_of_the_old_channels_leave_the_other_side_alone() {
    use MixId::{Microphone, Monitor, Stream};
    let folder = tempfile::tempdir().unwrap();
    // Calls are muted as a whole, and were on the stream alone before.
    let calls = json!({ "muted": true, "to_microphone": false, "linked": true });
    write_two_channels(
        folder.path(),
        &json!({ "linked": true }),
        &calls,
        &json!({}),
    );
    let (app, _sound) = start(folder.path(), true);
    let audio = &app.services.audio;
    let channel = || {
        let config = audio.config().unwrap();
        config.channel(ChannelId(3)).unwrap().clone()
    };
    let run = |id: &str, args: Value| {
        let call = Invocation::with_args(id, args);
        app.services.commands.invoke(&call).unwrap();
        let channel = channel();
        [Monitor, Stream, Microphone].map(|mix| !channel.muted && !channel.send(mix).muted)
    };
    let command = |id: &str| run(id, Value::Null);
    let set = |name: Value, muted: bool| {
        run("mixer.set_mute", json!({ "channel": name, "muted": muted }))
    };
    let (calls, me) = ("Soundboard (Microphone)", "Soundboard (Me)");
    assert_eq!(
        command("mixer.channel.3.unmute"),
        [true, true, false],
        "not into a call"
    );
    assert_eq!(command("mixer.channel.3.toggle_mute"), [true, false, false]);
    assert_eq!(command("mixer.channel.3.toggle_mute"), [true, true, false]);
    assert_eq!(set(json!(calls), true), [true, false, false]);
    assert_eq!(set(json!(3), false), [true, true, false]);
    assert_eq!(set(json!(me), true), [false, true, false]);
    assert_eq!(command("mixer.channel.2.toggle_mute"), [true, true, false]);
    assert_eq!(command("mixer.channel.3.toggle_mute.microphone"), [true; 3]);
    // Out of a mute of everything, one side comes back.
    assert_eq!(command("mixer.channel.soundboard.mute"), [false; 3]);
    assert_eq!(command("mixer.channel.3.unmute"), [false, true, true]);
    assert_eq!(command("mixer.channel.2.unmute"), [true; 3]);

    // The faders are linked, but never were across the two.
    assert!(channel().linked);
    let levels = || (channel().monitor.gain_db, channel().stream.gain_db);
    command("mixer.channel.3.volume_up");
    assert_eq!(levels(), (0.0, 2.0));
    command("mixer.channel.2.volume_down");
    assert_eq!(levels(), (-2.0, 2.0));
    run("mixer.set_volume", json!({ "channel": calls, "db": -9 }));
    assert_eq!(levels(), (-2.0, -9.0));
    assert!(channel().linked);
    command("mixer.channel.soundboard.volume_up");
    assert_eq!(levels(), (0.0, -7.0));
}

/// What the user hears does not get other effects behind their back.
#[test]
fn a_joined_soundboard_is_never_louder_for_the_user() {
    let (soft, off) = (gain_chain(-20.0, true), gain_chain(-20.0, false));
    let nothing = json!({ "enabled": true, "effects": [] });
    for (user, others, is_muted, presets) in [
        (&soft, &nothing, true, 1),
        (&nothing, &soft, true, 0),
        // The same ones, which were off for the user.
        (&off, &soft, true, 0),
        (&soft, &off, true, 0),
        (&soft, &soft, false, 0),
        // Nothing was on.
        (&off, &nothing, false, 1),
        (&nothing, &nothing, false, 0),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let effects = json!({ "2": user, "3": others });
        write_two_channels(folder.path(), &json!({}), &json!({}), &effects);
        for _ in 0..2 {
            let (app, _sound) = start(folder.path(), true);
            let audio = &app.services.audio;
            let config = audio.config().unwrap();
            let channel = config.channel(ChannelId(3)).unwrap();
            assert_eq!(channel.monitor.muted, is_muted, "{user} {others}");
            assert!(!channel.stream.muted && channel.to_microphone);
            let found = deck_dsp::load_presets(audio.presets_dir()).unwrap().presets;
            assert_eq!(found.len(), presets, "{user} {others}");
        }
    }
}

/// The effects that the user had on the soundboard wait until they can be a preset.
#[test]
fn effects_are_kept_until_they_are_a_preset() {
    let folder = tempfile::tempdir().unwrap();
    let effects = json!({ "2": gain_chain(-5.0, true) });
    let config_dir = write_two_channels(folder.path(), &json!({}), &json!({}), &effects);
    let app = Headless::prepare(folder.path()).unwrap();
    let presets = app.services.audio.presets_dir().to_owned();
    drop(app);
    // A file where the folder belongs.
    std::fs::create_dir_all(presets.parent().unwrap()).unwrap();
    std::fs::write(&presets, "").unwrap();
    let waits = || {
        let text = std::fs::read_to_string(config_dir.join("mixer-effects.json")).unwrap();
        let file: Value = deck_core::serde_json::from_str(&text).unwrap();
        file["channels"]["2"] == gain_chain(-5.0, true)
    };
    let unmute = |app: &Headless| {
        let mixer = app.services.audio.mixer().unwrap();
        (mixer.set_send_muted(ChannelId(3), MixId::Monitor, false)).unwrap();
    };
    for _ in 0..2 {
        let (app, _sound) = start(folder.path(), true);
        unmute(&app);
        drop(app);
        assert!(waits());
    }
    std::fs::remove_file(&presets).unwrap();
    let (app, _sound) = start(folder.path(), true);
    let config = app.services.audio.config().unwrap();
    let is_muted = config.channel(ChannelId(3)).unwrap().monitor.muted;
    assert!(!is_muted, "only at the first start");
    drop(app);
    assert!(!waits());
    let found = deck_dsp::load_presets(&presets).unwrap().presets;
    assert_eq!(found.len(), 1);
    let kept = deck_core::serde_json::to_value(&found[0].1.effects).unwrap();
    assert_eq!(kept, gain_chain(-5.0, true)["effects"]);
}

/// What was made while the soundboard had two channels, one for the user and one for the others.
#[test]
fn what_names_the_old_channels_of_the_soundboard_still_works() {
    let folder = tempfile::tempdir().unwrap();
    let effects = json!({ "2": gain_chain(-5.0, true), "3": gain_chain(-7.0, true) });
    let config_dir = write_two_channels(folder.path(), &json!({}), &json!({}), &effects);
    let file = config_dir.join("mixer.json");

    let gains = |app: &Headless| {
        let target = ChainTarget::Channel(ChannelId(3));
        let read = |chain: &mut deck_dsp::ChainHandle| {
            let nodes = chain.nodes().iter();
            nodes
                .map(|node| node.config.param("gain_db").unwrap())
                .collect::<Vec<_>>()
        };
        app.services.audio.with_chain(target, read).unwrap()
    };
    let (app, _sound) = start(folder.path(), true);
    let audio = &app.services.audio;
    let commands = &app.services.commands;
    let channel = || {
        audio
            .config()
            .unwrap()
            .channel(ChannelId(3))
            .unwrap()
            .clone()
    };
    // The effects that others heard stay, and the user's are kept as a preset.
    assert_eq!(gains(&app), [-7.0]);
    let presets = deck_dsp::load_presets(audio.presets_dir()).unwrap().presets;
    assert_eq!(presets.len(), 1);
    // They are other ones, so the user is asked first.
    assert!(channel().monitor.muted && !channel().stream.muted);
    (audio.mixer().unwrap())
        .set_send_muted(ChannelId(3), MixId::Monitor, false)
        .unwrap();

    // Shortcuts and macros by the old id: what the user hears, and nothing else.
    let run = |id: &str, args: Value| commands.invoke(&Invocation::with_args(id, args));
    run("mixer.channel.2.toggle_mute", Value::Null).unwrap();
    assert!(channel().monitor.muted && !channel().stream.muted && channel().to_microphone);
    run("mixer.channel.2.toggle_mute", Value::Null).unwrap();
    assert!(!channel().monitor.muted);
    let is_offered = commands.list();
    let mut is_offered = is_offered.iter().map(|command| command.id.as_str());
    assert!(is_offered.all(|id| !id.starts_with("mixer.channel.2.")));
    // By the names they had.
    for (args, expected) in [
        (
            json!({ "channel": "Soundboard (Me)", "db": -10 }),
            (-10.0, 0.0),
        ),
        (
            json!({ "channel": 2, "mix": "monitor", "db": -11 }),
            (-11.0, 0.0),
        ),
        (
            json!({ "channel": "Soundboard (Microphone)", "mix": "stream", "db": -12 }),
            (-11.0, -12.0),
        ),
    ] {
        run("mixer.set_volume", args).unwrap();
        let now = channel();
        assert_eq!((now.monitor.gain_db, now.stream.gain_db), expected);
    }
    let refused = run(
        "mixer.set_volume",
        json!({ "channel": 2, "mix": "stream", "db": 0 }),
    );
    assert!(refused.is_err());

    // Recordings of either channel.
    let sources = audio.tap_sources();
    for id in ["mixer:channel:2", "mixer:channel:3"] {
        assert!(
            sources.iter().any(|source| source.id.as_str() == id),
            "{id}"
        );
        audio.open_tap(&id.into()).unwrap();
    }

    // Written once, and the same after that.
    let config = audio.config().unwrap();
    drop(app);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("soundboard."), "{text}");
    let (app, _sound) = start(folder.path(), true);
    let again = app.services.audio.config().unwrap();
    assert_eq!(again.channel(ChannelId(3)), config.channel(ChannelId(3)));
    assert_eq!(gains(&app), [-7.0]);
    let presets = deck_dsp::load_presets(app.services.audio.presets_dir())
        .unwrap()
        .presets;
    assert_eq!(presets.len(), 1);
}

#[test]
fn a_mixer_from_before_the_microphone_mix_is_brought_up_to_date() {
    bring_up_to_date(false);
}

#[cfg(target_os = "linux")]
#[test]
fn an_old_mixer_is_brought_up_to_date_without_its_other_file() {
    bring_up_to_date(true);
}

fn bring_up_to_date(is_other_file_lost: bool) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path(), true);
    let wait = |app: &Headless, what: &str, done: &dyn Fn(&deck_audio::MixerConfig) -> bool| {
        let until = Instant::now() + Duration::from_secs(20);
        while !app.services.audio.config().is_ok_and(|c| done(&c)) {
            assert!(Instant::now() < until, "{what} did not happen");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&app, "the channels", &|c| c.channels.len() >= 8);
    let config_dir = app.services.paths.config_dir.clone();
    drop(app);

    // What the version before wrote.
    let file = config_dir.join("mixer.json");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut old: serde_json::Value = serde_json::from_str(&text).unwrap();
    old["version"] = 1.into();
    old["stream"] = old["microphone"].take();
    old["stream"]["gain_db"] = (-3.0).into();
    old.as_object_mut().unwrap().remove("microphone");
    for channel in old["channels"].as_array_mut().unwrap() {
        channel.as_object_mut().unwrap().remove("to_microphone");
        if channel["name"] == "Music" {
            channel["stream"]["muted"] = true.into();
        }
    }
    std::fs::write(&file, old.to_string()).unwrap();
    if is_other_file_lost {
        std::fs::remove_file(config_dir.join("mixer-effects.json")).unwrap();
    }

    let (app, _sound) = start(folder.path(), true);
    let on = |name: &str| {
        deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new(format!("pulseaudio:{name}")))
    };
    wait(&app, "the outputs", &|c| {
        c.stream.device == on("rizzy_deck.stream")
            && c.microphone.device == on("rizzy_deck.microphone_feed")
    });
    let config = app.services.audio.config().unwrap();
    assert_eq!(config.microphone.gain_db, -3.0);
    let is_sent = |name: &str| {
        let mut channels = config.channels.iter();
        channels.find(|c| c.name == name).unwrap().to_microphone
    };
    assert!(is_sent("Microphone") && is_sent("Game"), "as it was");
    assert!(
        !is_sent("Voice Chat"),
        "the people of a call heard themselves"
    );
    assert!(!is_sent("Music"));
    drop(app);
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("to_microphone"), "it is saved");
}

#[gpui_kit::test]
fn the_devices_go_when_the_mixer_is_off(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let routing = mixer.services().routing.clone();
    settle(cx, "the devices", |_| routing.devices().len() == 8);
    let enable = |on: bool| {
        let change = |audio: &mut AudioSettings| audio.enabled = on;
        mixer.services().settings.update(change).unwrap();
    };
    enable(false);
    settle(cx, "the end of the devices", |_| {
        routing.devices().is_empty()
    });
    let kept: RoutingConfig = mixer.services().settings.get();
    assert!(kept.enabled, "that is no setting of the user");
    enable(true);
    settle(cx, "the devices again", |_| routing.devices().len() == 8);
}

#[test]
fn applications_play_on_when_the_mixer_cannot_start() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path(), false);
    let until = Instant::now() + Duration::from_secs(20);
    while app.services.audio.mixer().is_ok() || !app.services.routing.devices().is_empty() {
        assert!(Instant::now() < until, "the devices are still there");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn everything_is_sent_through_the_mixer_with_one_click(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    mixer.open_apps();
    settle(cx, "the switch", |cx| {
        cx.update_window(mixer.window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("send-all-on").is_some()
        })
        .unwrap()
    });
    let sink = || {
        let config: RoutingConfig = mixer.services().settings.get();
        config.default_sink
    };
    act(cx, mixer.window, |window, cx| {
        window.click("send-all-on", cx)
    });
    assert_eq!(sink(), Some(DeviceRef::Channel("system".into())));
    act(cx, mixer.window, |window, cx| {
        window.click("send-all-on", cx)
    });
    assert_eq!(sink(), None);
}

#[gpui_kit::test]
fn the_desktop_can_be_recorded(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let services = mixer.services().clone();
    let desktop = services.audio.desktop_source().unwrap();
    let listed = services.media.sources().into_iter();
    let found = listed.into_iter().find(|source| source.info.id == desktop);
    assert!(found.is_some_and(|source| source.audio));
    let sound = services.media.open_audio(&desktop).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < until, "the desktop is silent");
        let chunk = sound.items().recv_timeout(Duration::from_secs(5)).unwrap();
        if chunk.samples().iter().any(|sample| sample.abs() > 0.01) {
            break;
        }
    }
    // It is no channel of the mixer.
    assert!(mixer.names().iter().all(|name| !name.contains("esktop")));

    // Once a channel has it, the stream mix has it, too.
    let mut channel = ChannelConfig::new(
        "Everything",
        deck_audio::SourceConfig::Device {
            device: deck_audio::DeviceSelection::DefaultLoopback,
        },
    );
    assert!(!channel.to_microphone, "a call would hear itself");
    channel.monitor.muted = true;
    services
        .audio
        .mixer()
        .unwrap()
        .add_channel(channel)
        .unwrap();
    assert_eq!(services.audio.desktop_source(), None);
}

#[gpui_kit::test]
fn the_decks_own_devices_are_no_sources(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    act(cx, mixer.window, |window, cx| {
        window.click("add-channel", cx)
    });
    act(cx, mixer.window, |window, _| {
        assert!(window.try_find_by_label("Scarlett 2i2 Line In").is_some());
        assert!(window.try_find_by_label("Rizzy Deck Microphone").is_none());
    });
}

#[gpui_kit::test]
fn commands_reach_every_channel_and_mix(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let services = mixer.services().clone();
    let (registry, audio) = (&services.commands, &services.audio);
    let run = |id: &str, args: Value| registry.invoke(&Invocation::with_args(id, args));
    let press = |id: &str| run(id, Value::Null).unwrap();
    let music = mixer.id("Music");
    let config = || audio.config().unwrap();
    let channel = || config().channel(music).unwrap().clone();
    let own = |action: &str| format!("mixer.channel.{music}.{action}");

    let was = channel();
    press(&own("toggle_mute"));
    assert_eq!(channel().muted, !was.muted);
    press(&own("unmute"));
    assert!(!channel().muted);
    press(&own("toggle_mute.stream"));
    assert_eq!(channel().stream.muted, !was.stream.muted);
    press(&own("toggle_mute.microphone"));
    assert_eq!(channel().to_microphone, !was.to_microphone);
    press(&own("toggle_solo"));
    assert_eq!(channel().solo, !was.solo);
    press(&own("volume_down"));
    let now = channel();
    assert_eq!(now.monitor.gain_db, was.monitor.gain_db - 2.0);
    assert_eq!(now.stream.gain_db, was.stream.gain_db - 2.0);
    let effects = || {
        let is_enabled = |chain: &mut deck_dsp::ChainHandle| chain.is_enabled();
        (audio.with_chain(ChainTarget::Channel(music), is_enabled)).unwrap()
    };
    let before = effects();
    press(&own("toggle_effects"));
    assert_eq!(effects(), !before);
    press("mixer.mix.stream.mute");
    assert!(config().stream.muted && !config().monitor.muted);

    // Macros name the channel and give the numbers.
    let args = json!({"channel": "music", "mix": "stream", "db": -20});
    run("mixer.set_volume", args).unwrap();
    assert_eq!(channel().stream.gain_db, -20.0);
    run("mixer.adjust_volume", json!({"mix": "monitor", "db": -3})).unwrap();
    assert_eq!(config().monitor.gain_db, -3.0);
    for args in [
        Value::Null,
        json!({"channel": "Music"}),
        json!({"channel": "Nope", "db": 1}),
    ] {
        let refused = run("mixer.set_volume", args);
        assert!(matches!(refused, Err(CommandError::InvalidArgs { .. })));
    }

    // They follow the channels.
    let title = || registry.get(&own("mute")).map(|command| command.title);
    let handle = audio.mixer().unwrap();
    handle.set_name(music, "Tunes").unwrap();
    settle(cx, "the new name", |_| {
        title().as_deref() == Some("Mute Tunes")
    });
    audio.remove_channel(music).unwrap();
    settle(cx, "the commands to go", |_| title().is_none());
}

#[gpui_kit::test]
fn it_is_known_where_discord_plays(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let audio = mixer.services().audio.clone();
    let place = || {
        let place = audio.discord_place();
        (place.on_desktop, place.in_stream)
    };
    assert_eq!(place(), (true, false), "it does not play yet");
    let stream = mixer.sound.play("Discord");
    settle(cx, "the application", |_| {
        let graph = mixer.services().routing.graph().unwrap();
        graph.node(stream).is_some()
    });
    assert_eq!(place(), (true, false));
    mixer.show_applications(cx);
    mixer.move_app(cx, "Voice Chat");
    settle(cx, "the move", |_| place() == (false, true));
    let handle = audio.mixer().unwrap();
    let id = mixer.id("Voice Chat");
    handle.set_send_muted(id, MixId::Stream, true).unwrap();
    settle(cx, "the mute", |_| place() == (false, false));
}

/// Waits until the mixer has its channels and the outputs of its mixes.
#[cfg(target_os = "linux")]
fn wait_for_outputs(app: &Headless) -> deck_audio::MixerConfig {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let config = app.services.audio.config().unwrap();
        let is_there = |mix| config.mix(mix).device != deck_audio::DeviceSelection::None;
        if config.channels.len() >= 8 && is_there(MixId::Microphone) && is_there(MixId::Stream) {
            return config;
        }
        assert!(Instant::now() < until, "{config:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_mixer_that_cannot_be_read_starts_over_like_a_new_one() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _sound) = start(folder.path(), true);
    let first = wait_for_outputs(&app);
    let services = &app.services;
    let add = |target| {
        let add = |chain: &mut deck_dsp::ChainHandle| {
            chain.add(EffectKind::Gain.default_config()).unwrap();
        };
        services.audio.with_chain(target, add).unwrap();
    };
    let game = first.channels.iter().find(|c| c.name == "Game").unwrap().id;
    add(ChainTarget::Channel(game));
    add(ChainTarget::Mix(MixId::Stream));
    let config_dir = services.paths.config_dir.clone();
    drop(app);

    std::fs::write(config_dir.join("mixer.json"), "{ nonsense").unwrap();
    for _ in 0..2 {
        // The second time it is what was saved.
        let (app, _sound) = start(folder.path(), true);
        let now = wait_for_outputs(&app);
        let names = |config: &deck_audio::MixerConfig| -> Vec<_> {
            config.channels.iter().map(|c| c.name.clone()).collect()
        };
        assert_eq!(names(&now), names(&first));
        for mix in MixId::ALL {
            assert_eq!(now.mix(mix).device, first.mix(mix).device);
        }
        // The effects of the old channels are in none of the new ones.
        let effects = |target| {
            let count = |chain: &mut deck_dsp::ChainHandle| chain.nodes().len();
            app.services.audio.with_chain(target, count).unwrap()
        };
        for channel in &now.channels {
            assert_eq!(effects(ChainTarget::Channel(channel.id)), 0);
        }
        assert_eq!(effects(ChainTarget::Mix(MixId::Stream)), 1);
    }
    let kept = |start: &str| {
        let files = std::fs::read_dir(&config_dir).unwrap();
        let mut names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        names.any(|name| name.starts_with(start))
    };
    assert!(kept("mixer.broken-") && kept("mixer-effects.broken-"));
}

#[test]
fn a_new_mixer_that_was_only_switched_off_is_still_new() {
    let folder = tempfile::tempdir().unwrap();
    let run = |enabled: bool| {
        let mut app = Headless::prepare(folder.path()).unwrap();
        app.services.settings.register::<AudioSettings>();
        let settings = &app.services.settings;
        settings
            .update::<AudioSettings>(|audio| audio.enabled = enabled)
            .unwrap();
        let backends = Backends {
            audio: Some(Arc::new(|| Ok(Box::new(FakeAudio)))),
            ..app.backends()
        };
        app.run(backends).unwrap();
        app
    };
    let app = run(false);
    let mix = ChainTarget::Mix(MixId::Stream);
    let add = |chain: &mut deck_dsp::ChainHandle| {
        chain.add(EffectKind::Gain.default_config()).unwrap();
    };
    app.services.audio.with_chain(mix, add).unwrap();
    drop(app);
    let app = run(true);
    let channels = app.services.audio.config().unwrap().channels;
    assert!(channels.iter().any(|channel| channel.name == "Microphone"));
    let count = |chain: &mut deck_dsp::ChainHandle| chain.nodes().len();
    assert_eq!(app.services.audio.with_chain(mix, count).unwrap(), 1);
}

/// What the line about the system microphone says.
fn microphone_line(mixer: &Mixer, cx: &mut TestAppContext) -> String {
    cx.update_window(mixer.window, |_, window, cx| {
        window.render_frame(cx);
        let line = window.find("system-microphone-status");
        line.label().unwrap_or_default().to_owned()
    })
    .unwrap()
}

/// The default input of the made-up system.
fn default_input(sound: &FakeSound) -> String {
    use deck_routing::RoutingBackend as _;
    sound.graph().defaults.source.clone().unwrap_or_default()
}

const OWN_MICROPHONE: &str = "rizzy_deck.microphone";

#[gpui_kit::test]
fn the_deck_is_the_system_microphone_until_it_is_switched_off(cx: &mut TestAppContext) {
    use deck_routing::RoutingBackend as _;
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (sound, window) = (mixer.sound.clone(), mixer.window);
    let says = |cx: &mut TestAppContext, words: &str| {
        settle(cx, words, |cx| microphone_line(&mixer, cx).contains(words));
    };
    says(cx, "is the system microphone, with Test Microphone");
    assert_eq!(default_input(&sound), OWN_MICROPHONE);
    // The channel goes on recording the real one, and is not the deck's.
    let source = mixer.channel("Microphone").source;
    assert_eq!(source, deck_audio::SourceConfig::default_input());

    // The user chooses another one in the system.
    let headset = sound.plug_in_microphone("test.headset", "Test Headset");
    sound.choose_microphone("test.headset");
    says(cx, "with Test Headset");
    assert_eq!(default_input(&sound), OWN_MICROPHONE);

    // An application with a microphone of its own is listed, and moved on request.
    let call = sound.record("Old Call");
    sound.move_stream(call, Some(headset)).unwrap();
    act(cx, window, |window, cx| {
        window.click("system-microphone-options", cx);
    });
    let on = |name: &'static str| {
        let sound = sound.clone();
        move || {
            let graph = sound.graph();
            let devices = graph.devices_of(call);
            devices.iter().any(|id| graph.nodes[id].name == name)
        }
    };
    settle(cx, "the list", |_| {
        mixer.services().routing.system_microphone().direct.len() == 1
    });
    assert!(on("test.headset")());
    act(cx, window, |window, cx| {
        window.click("move-direct-recorders", cx);
    });
    settle(cx, "the move", |_| on(OWN_MICROPHONE)());

    act(cx, window, |window, cx| {
        window.click("system-microphone", cx)
    });
    says(cx, "without effects and the soundboard");
    let is_back = |_: &mut TestAppContext| default_input(&sound) == "test.headset";
    settle(cx, "the return", is_back);
    act(cx, window, |window, cx| {
        window.click("system-microphone", cx)
    });
    says(cx, "with Test Headset");

    // Without its output, nobody would hear the microphone mix.
    let handle = mixer.services().audio.mixer().unwrap();
    let speakers = deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new("test:speakers"));
    handle.select_output(MixId::Microphone, speakers).unwrap();
    says(cx, "plays into another output");
    settle(cx, "the return", is_back);
    let feed = "pulseaudio:rizzy_deck.microphone_feed";
    let feed = deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new(feed));
    handle.select_output(MixId::Microphone, feed).unwrap();
    says(cx, "with Test Headset");
}

#[test]
fn the_system_gets_its_microphone_back_on_every_way_out() {
    let folder = tempfile::tempdir().unwrap();
    let until = |what: &str, condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let (app, sound) = start(folder.path(), true);
    let is_ours = || default_input(&sound) == OWN_MICROPHONE;
    until("the takeover", &is_ours);
    // The mixer is switched off, and the virtual devices.
    let mix = |on: bool| {
        let change = |audio: &mut AudioSettings| audio.enabled = on;
        app.services.settings.update(change).unwrap();
    };
    let route = |on: bool| {
        let change = |routing: &mut RoutingConfig| routing.enabled = on;
        app.services.settings.update(change).unwrap();
    };
    for switch in [&mix as &dyn Fn(bool), &route] {
        switch(false);
        until("the end", &|| default_input(&sound) == "test.microphone");
        switch(true);
        until("the beginning", &is_ours);
    }
    // The way of a signal, of a panic and of a normal end.
    app.services.shutdown();
    assert_eq!(default_input(&sound), "test.microphone");
    drop(app);

    // Without a mixer nobody gets a silent microphone.
    let (app, sound) = start(folder.path(), false);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(default_input(&sound), "test.microphone");
    drop(app);
}

#[test]
fn a_microphone_that_is_kept_is_kept_in_the_next_run() {
    let folder = tempfile::tempdir().unwrap();
    let inherits = |app: &Headless, name: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        let found = || app.services.routing.system_microphone().inherited;
        while found().is_none_or(|found| found.name != name) {
            assert!(Instant::now() < deadline, "{name}: {:?}", found());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let follow = |app: &Headless, on: bool| {
        let change = |routing: &mut RoutingConfig| routing.follow_system_microphone = on;
        app.services.settings.update(change).unwrap();
    };
    let kept = |app: &Headless| {
        let routing: RoutingConfig = app.services.settings.get();
        routing.fixed_microphone
    };
    let (app, _sound) = start(folder.path(), true);
    inherits(&app, "test.microphone");
    follow(&app, false);
    let deadline = Instant::now() + Duration::from_secs(20);
    while kept(&app).is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    app.services.save_settings();
    drop(app);

    // The system has another default when it starts again.
    let (app, _sound) = start_with(folder.path(), true, |backends| {
        let sound = FakeSound::default();
        sound.plug_in_microphone("test.headset", "Test Headset");
        sound.choose_microphone("test.headset");
        backends.routing = Some(Arc::new(move || Ok(Arc::new(sound.clone()))));
    });
    inherits(&app, "test.microphone");
    follow(&app, true);
    let deadline = Instant::now() + Duration::from_secs(20);
    while kept(&app).is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn records(name: &str) -> deck_audio::SourceConfig {
    let device = deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new(name));
    deck_audio::SourceConfig::Device { device }
}

/// What is said about the system microphone outside of the Mixer.
fn obstacle(app: &Headless) -> Option<String> {
    let known = app.services.diagnostics.of(ServiceId::Routing);
    let mut known = known.into_iter();
    let found = known.find(|problem| problem.key == "system-microphone")?;
    Some(format!("{} {}", found.problem, found.fix?))
}

#[gpui_kit::test]
fn the_line_names_the_microphones_that_calls_hear(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (sound, window) = (mixer.sound.clone(), mixer.window);
    let says = |cx: &mut TestAppContext, words: &str| {
        settle(cx, words, |cx| microphone_line(&mixer, cx).ends_with(words));
    };
    says(cx, "is the system microphone, with Test Microphone");
    let handle = mixer.services().audio.mixer().unwrap();
    let voice = mixer.id("Microphone");

    // The user has chosen a device in the mixer.
    handle.set_source(voice, records("test:line")).unwrap();
    says(cx, "with Scarlett 2i2 Line In");
    handle.set_muted(voice, true).unwrap();
    says(cx, "Scarlett 2i2 Line In is muted in the mixer");
    let second = deck_audio::ChannelConfig::new("Second", records("test:gone"));
    let second = handle.add_channel(second).unwrap();
    says(cx, "Scarlett 2i2 Line In is muted in the mixer");
    handle.set_source(second, records("test:shure")).unwrap();
    says(cx, "with Shure MV7");
    handle.set_muted(voice, false).unwrap();
    says(cx, "with Scarlett 2i2 Line In and Shure MV7");
    handle.remove_channel(second).unwrap();
    handle
        .set_source(voice, deck_audio::SourceConfig::default_input())
        .unwrap();
    says(cx, "with Test Microphone");
    let routing = mixer.services().routing.clone();
    assert!(routing.mute_microphone(None).unwrap());
    says(
        cx,
        "Test Microphone is muted in the system. Calls still hear sounds",
    );
    // The mute is for whichever microphone the mixer has.
    handle.set_source(voice, records("test:line")).unwrap();
    says(
        cx,
        "Scarlett 2i2 Line In is muted in the system. Calls still hear sounds",
    );
    handle
        .set_source(voice, deck_audio::SourceConfig::default_input())
        .unwrap();
    assert!(!routing.mute_microphone(None).unwrap());
    says(cx, "with Test Microphone");
    handle.set_mix_muted(MixId::Microphone, true).unwrap();
    says(cx, "the microphone mix is muted");
    handle.set_mix_muted(MixId::Microphone, false).unwrap();

    // Taken out of the mix in the middle of a call: the call must not get the real one instead.
    let alone = "no microphone is in the microphone mix, so calls hear only sounds";
    handle
        .set_send_muted(voice, MixId::Microphone, true)
        .unwrap();
    says(cx, alone);
    assert_eq!(default_input(&sound), OWN_MICROPHONE);
    handle
        .set_send_muted(voice, MixId::Microphone, false)
        .unwrap();
    says(cx, "with Test Microphone");
    handle
        .set_source(voice, deck_audio::SourceConfig::None)
        .unwrap();
    says(cx, alone);
    handle.remove_channel(voice).unwrap();
    says(cx, alone);
    assert_eq!(default_input(&sound), OWN_MICROPHONE);
    assert_eq!(obstacle(&mixer.app), None);

    // Switched on anew, it asks first. Not before the change to off has arrived: both at once are
    // no change.
    let switch = |cx: &mut TestAppContext| {
        act(cx, window, |window, cx| {
            window.click("system-microphone", cx)
        });
    };
    switch(cx);
    settle(cx, "switching off", |_| {
        default_input(&sound) == "test.microphone"
    });
    switch(cx);
    let asks = "no microphone is in the microphone mix, so calls would hear only sounds";
    says(cx, asks);
    settle(cx, "the return", |_| {
        default_input(&sound) == "test.microphone"
    });
    assert!(
        obstacle(&mixer.app)
            .unwrap()
            .contains("calls would hear only sounds")
    );
    act(cx, window, |window, cx| window.click("sounds-only", cx));
    says(cx, alone);
    settle(cx, "the takeover", |_| {
        default_input(&sound) == OWN_MICROPHONE
    });
    assert_eq!(obstacle(&mixer.app), None);
}

/// A mixer from before this, from which the user has taken the microphone.
#[test]
fn a_mixer_without_a_microphone_asks_before_it_takes_over() {
    let folder = tempfile::tempdir().unwrap();
    let until = |what: &str, condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let (app, sound) = start(folder.path(), true);
    until("the takeover", &|| default_input(&sound) == OWN_MICROPHONE);
    let mixer = app.services.audio.mixer().unwrap();
    let channels = mixer.config().channels;
    let voice = channels.iter().find(|channel| channel.name == "Microphone");
    mixer.remove_channel(voice.unwrap().id).unwrap();
    app.services.shutdown();
    drop(app);

    let (app, sound) = start(folder.path(), true);
    until("the question", &|| app.services.routing.lacks_microphone());
    until("the report", &|| obstacle(&app).is_some());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(default_input(&sound), "test.microphone");
    // A microphone is as good as an answer.
    let voice = deck_audio::SourceConfig::default_input();
    let mixer = app.services.audio.mixer().unwrap();
    mixer.add_channel(ChannelConfig::new("Me", voice)).unwrap();
    until("the takeover", &|| default_input(&sound) == OWN_MICROPHONE);
    assert_eq!(obstacle(&app), None);
}

/// What keeps the deck from being the system microphone is told outside of the Mixer, too.
#[test]
fn a_takeover_that_cannot_be_is_reported() {
    let folder = tempfile::tempdir().unwrap();
    let (app, sound) = start(folder.path(), true);
    let until = |what: &str, condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(Instant::now() < deadline, "{what}: {:?}", obstacle(&app));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let is_ours = || default_input(&sound) == OWN_MICROPHONE;
    until("the takeover", &is_ours);
    assert_eq!(obstacle(&app), None);
    let says = |words: &str| obstacle(&app).is_some_and(|text| text.contains(words));

    let mixer = app.services.audio.mixer().unwrap();
    let feed = mixer.config().microphone.device;
    for output in [
        deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new("test:speakers")),
        deck_audio::DeviceSelection::None,
    ] {
        mixer.select_output(MixId::Microphone, output).unwrap();
        until("the report", &|| says("plays into another output"));
        mixer
            .select_output(MixId::Microphone, feed.clone())
            .unwrap();
        until("the end", &|| obstacle(&app).is_none() && is_ours());
    }
    type Change = fn(&mut RoutingConfig);
    let changes: [(&str, Change); 3] = [
        ("devices are switched off", |c| c.enabled = false),
        ("microphone is switched off", |c| {
            c.microphone_device = false
        }),
        ("another default input", |c| {
            c.default_source = Some(DeviceRef::Device("test.microphone".into()));
        }),
    ];
    let before: RoutingConfig = app.services.settings.get();
    for (words, change) in changes {
        app.services.settings.update(change).unwrap();
        until(words, &|| says(words));
        app.services.settings.set(&before).unwrap();
        until("the end", &|| obstacle(&app).is_none() && is_ours());
    }
    // Whoever does not want it is not told, nor whoever has switched off the mixer.
    let off = |config: &mut AudioSettings| config.enabled = false;
    app.services.settings.update(off).unwrap();
    until("the end", &|| !is_ours());
    assert_eq!(obstacle(&app), None);
}

/// The delay stands beside each mix. A mark comes with repeated dropouts, and the details tell what to try.
#[gpui_kit::test]
fn a_device_that_breaks_up_is_marked_and_explained(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let monitor = {
        let page = mixer.page.read_with(cx, |page, _| page.channels().clone());
        page.read_with(cx, |channels, cx| {
            channels.masters()[0].read(cx).status().clone()
        })
    };
    let stats = || {
        let mixer = mixer.services().audio.mixer().unwrap();
        mixer.stream_status(Endpoint::Mix(MixId::Monitor))
    };
    settle(cx, "the output", |_| {
        matches!(stats().state, StreamState::Running { .. })
    });
    // Nobody looks at the page any more, so that only this test says how the device is doing.
    let channels = mixer.page.read_with(cx, |page, _| page.channels().clone());
    channels.update(cx, |channels, cx| channels.set_live(false, cx));
    let mut status = stats();
    let start = Instant::now();
    let mut show = |cx: &mut TestAppContext, underruns: u64, second: u64| {
        status.underruns = underruns;
        let at = start + Duration::from_secs(second);
        monitor.update(cx, |view, cx| view.show(&status, &[], at, cx));
        act(cx, mixer.window, |_, _| {});
        monitor.read_with(cx, |view, _| view.is_marked())
    };
    let before = stats().underruns;
    assert!(!show(cx, before, 1000));
    assert!(!show(cx, before + 2, 1001), "that may happen");
    assert!(show(cx, before + 5, 1002));

    let menus = Menus(mixer.window);
    menus.take(cx, "master-monitor", "Device details");
    let shown = |cx: &mut TestAppContext| {
        let mut is_there = false;
        act(cx, mixer.window, |window, _| {
            is_there = window.try_find("device-details-content").is_some();
        });
        is_there
    };
    assert!(shown(cx));
    let details = monitor.read_with(cx, |view, _| view.details()).unwrap();
    assert!(
        details.iter().any(|line| line.contains("5 times")),
        "{details:?}"
    );
    assert!(
        details
            .iter()
            .any(|line| line.starts_with("Format: 48000 Hz"))
    );
    press(cx, mixer.window, &["escape"]);
    assert!(!shown(cx));
    assert!(!show(cx, before + 5, 1070), "a minute without any");
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_channel(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (window, menus) = (mixer.window, Menus(mixer.window));
    let game = ("strip", mixer.id("Game").0);
    // The button says what there is.
    mixer.click(cx, "Game", "channel-menu");
    let items = menus.items(cx);
    press(cx, window, &["escape"]);
    let items: Vec<_> = items.iter().map(String::as_str).collect();
    assert_eq!(items[0], "Rename\u{2026}");
    assert_eq!(items.last(), Some(&"Remove\u{2026}"));

    menus.check(cx, game, &items);
    act(cx, window, |window, _| {
        assert_eq!(window.find(game).focused(), Some(true), "it is selected");
    });
    menus.check_keys(cx, &items);
    menus.take(cx, game, "Mute everywhere");
    assert!(mixer.channel("Game").muted);
    let place = |mixer: &Mixer| mixer.names().iter().position(|name| name == "Game");
    let before = place(&mixer).unwrap();
    menus.take(cx, game, "Move right");
    assert_eq!(place(&mixer), Some(before + 1));
    // The question is that of the button.
    let count = mixer.names().len();
    menus.take(cx, game, "Remove\u{2026}");
    assert_eq!(mixer.names().len(), count);
    act(cx, window, |window, cx| click_label(window, "Remove", cx));
    settle(cx, "the end of the channel", |_| place(&mixer).is_none());

    // The mixes. Only that of the monitor has more than its buttons.
    let of_monitor = [
        "Effects",
        "Mute",
        "Device details",
        "Solo silences the stream, too",
    ];
    menus.check(cx, "master-monitor", &of_monitor);
    for (id, mix) in [
        ("master-stream", MixId::Stream),
        ("master-microphone", MixId::Microphone),
    ] {
        menus.check(cx, id, &of_monitor[..3]);
        let muted = || mixer.services().audio.config().unwrap().mix(mix).muted;
        for expected in [true, false] {
            menus.take(cx, id, "Mute");
            assert_eq!(muted(), expected, "{id}");
        }
    }
    let scope = || mixer.services().audio.config().unwrap().solo_scope;
    let first = scope();
    menus.take(cx, "master-monitor", of_monitor[3]);
    assert_ne!(scope(), first);
    menus.take(cx, "master-monitor", of_monitor[3]);
    assert_eq!(scope(), first);
    menus.take(cx, "master-stream", "Effects");
    assert!(mixer.effects(cx).is_some());
}

/// Everything that a strip does with a button or a key is in its menu, too.
#[gpui_kit::test]
fn the_menu_of_a_channel_does_what_its_buttons_do(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let menus = Menus(mixer.window);
    let game = ("strip", mixer.id("Game").0);
    let state = || {
        let channel = mixer.channel("Game");
        [
            channel.solo,
            channel.monitor.muted,
            channel.stream.muted,
            channel.to_microphone,
            channel.linked,
        ]
    };
    let before = state();
    let items = [
        "Solo",
        "Mute for you",
        "Mute for the stream",
        "Heard in calls",
        "Move both faders together",
    ];
    for (index, item) in items.into_iter().enumerate() {
        let mut then = before;
        then[index] = !then[index];
        menus.take(cx, game, item);
        assert_eq!(state(), then, "{item}");
        menus.take(cx, game, item);
        assert_eq!(state(), before, "{item} again");
    }
    assert!(mixer.effects(cx).is_none());
    menus.take(cx, game, "Effects");
    assert!(mixer.effects(cx).is_some());
}

/// The button, the key and the menu do the same.
#[gpui_kit::test]
fn a_strip_turns_the_voice_changer_on_and_off(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let menus = Menus(mixer.window);
    let voice = mixer.services().voice.clone();
    let game = mixer.id("Game");
    let strip = ("strip", game.0);
    let button = |cx: &mut TestAppContext| {
        settle_quietly(cx, Duration::from_millis(50));
        let mut found = None;
        act(cx, mixer.window, |window, _| {
            let button = window.within(strip).find("voice");
            assert_eq!(button.label(), Some("Game, voice changer"));
            found = button.checked();
        });
        found
    };
    let effects = |cx: &mut TestAppContext| {
        let channels = mixer.page.read_with(cx, |page, _| page.channels().clone());
        channels.read_with(cx, |channels, cx| {
            let mut strips = channels.strips().iter().map(|strip| strip.read(cx));
            let strip = strips.find(|strip| strip.id() == game).unwrap();
            strip.state().effects
        })
    };
    let own = mixer
        .services()
        .audio
        .with_chain(ChainTarget::Channel(game), |chain| {
            chain.add(EffectKind::Gate.default_config()).unwrap();
        });
    own.unwrap();
    assert_eq!(button(cx), Some(false));
    assert_eq!(effects(cx), 1);

    for turn in 0..3 {
        for expected in [true, false] {
            match turn {
                0 => mixer.click(cx, "Game", "voice"),
                1 => press(cx, mixer.window, &["shift-v"]),
                _ => menus.take(cx, strip, "Voice changer"),
            }
            assert_eq!(voice.is_on(game), expected, "{turn}");
            assert_eq!(button(cx), Some(expected), "{turn}");
            // Those of the voice do not count, and the user's own stays.
            assert_eq!(effects(cx), 1, "{turn}");
            assert_eq!(mixer.chain("Game")[0], (EffectKind::Gate, false));
        }
    }
    assert!(!voice.is_on(mixer.id("Microphone")));
    // V alone is another key, and still for calls.
    let before = mixer.channel("Game").to_microphone;
    press(cx, mixer.window, &["v"]);
    assert_ne!(mixer.channel("Game").to_microphone, before);
    assert!(!voice.is_on(game));

    // The voice is in the chain, so it goes with the effects as a whole. The button knows.
    voice.set_on(game, true).unwrap();
    assert_eq!(button(cx), Some(true));
    run(
        mixer.services(),
        &format!("mixer.channel.{game}.toggle_effects"),
    )
    .unwrap();
    assert_eq!(button(cx), Some(false));

    // The strip of the routes has none.
    let router = mixer.services().audio.routes_channel().unwrap();
    act(cx, mixer.window, |window, _| {
        assert!(
            window
                .within(("strip", router.0))
                .try_find("voice")
                .is_none()
        );
    });
    // Lying on its side, a strip has the button, too.
    mixer.resize(cx, 600.0, 900.0);
    mixer.click(cx, "Microphone", "voice");
    assert!(voice.is_on(mixer.id("Microphone")));
}

/// The field of a level has a menu of its own, to paste with.
#[gpui_kit::test]
fn a_right_click_on_a_level_that_is_typed_is_for_the_field(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (window, menus) = (mixer.window, Menus(mixer.window));
    mixer.click(cx, "Music", "stream-level");
    menus.check_field(cx, "level-input");
    press(cx, window, &["secondary-a"]);
    act(cx, window, |window, cx| window.input("-7.5", cx));
    press(cx, window, &["enter"]);
    assert_eq!(mixer.channel("Music").stream.gain_db, -7.5);

    act(cx, window, |window, cx| {
        click_label(window, "Stream mix level: 0.0 dB. Type a value", cx);
    });
    menus.check_field(cx, "level-input");
}

/// The picture above the list is higher for an equalizer, and must not change below the pointer.
#[gpui_kit::test]
fn a_second_right_click_on_an_effect_replaces_the_first_menu(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (window, menus) = (mixer.window, Menus(mixer.window));
    mixer.click(cx, "Microphone", "effects");
    for name in ["gate", "equalizer", "compressor"] {
        mixer.add_effect(cx, name);
    }
    act(cx, window, |window, cx| window.click(("node", 1_usize), cx));
    let place = |cx: &mut TestAppContext, index: usize| {
        let mut bounds = None;
        act(cx, window, |window, _| {
            bounds = Some(window.find(("node", index)).bounds());
        });
        bounds.unwrap()
    };
    let before = place(cx, 2);
    menus.right_click(cx, ("node", 0_usize));
    assert_eq!(menus.items(cx).len(), 4);
    // The first menu covers the middle of the row.
    let at = before.origin + point(px(8.0), before.size.height / 2.0);
    for _ in 0..2 {
        menus.right_click_at(cx, at);
        assert_eq!(place(cx, 2), before, "it stays where it was");
        assert_eq!(menus.items(cx).len(), 4, "its menu is there");
    }
    menus.choose(cx, "Remove");
    let kinds: Vec<_> = (mixer.chain("Microphone").into_iter())
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(kinds, [EffectKind::Gate, EffectKind::ParametricEq]);
    // Without a menu the picture is as high as the selected effect needs.
    act(cx, window, |window, cx| window.click(("node", 1_usize), cx));
    let high = place(cx, 0);
    menus.right_click(cx, ("node", 0_usize));
    assert_eq!(place(cx, 0), high);
    press(cx, window, &["escape"]);
    assert!(place(cx, 0).top() < high.top());
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_an_effect(cx: &mut TestAppContext) {
    use EffectKind::{Compressor, Gate, ParametricEq};
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (window, menus) = (mixer.window, Menus(mixer.window));
    mixer.click(cx, "Microphone", "effects");
    for name in ["gate", "equalizer", "compressor"] {
        mixer.add_effect(cx, name);
    }
    let kinds = || -> Vec<EffectKind> {
        let chain = mixer.chain("Microphone");
        chain.into_iter().map(|(kind, _)| kind).collect()
    };
    let of_effect = ["Switch off", "Move up", "Move down", "Remove"];
    // The picture of an equalizer is higher than the others, and above the list.
    for index in [1_usize, 0, 1, 2] {
        menus.check(cx, ("node", index), &of_effect);
        menus.check_keys(cx, &of_effect);
    }
    menus.take(cx, ("node", 1_usize), "Switch off");
    assert_eq!(mixer.chain("Microphone")[1], (ParametricEq, true));
    menus.right_click(cx, ("node", 1_usize));
    assert_eq!(menus.items(cx)[0], "Switch on");
    menus.choose(cx, "Switch on");
    assert_eq!(mixer.chain("Microphone")[1], (ParametricEq, false));
    menus.take(cx, ("node", 0_usize), "Move down");
    assert_eq!(kinds(), [ParametricEq, Gate, Compressor]);
    menus.take(cx, ("node", 2_usize), "Move up");
    assert_eq!(kinds(), [ParametricEq, Compressor, Gate]);
    menus.take(cx, ("node", 2_usize), "Remove");
    assert_eq!(kinds(), [ParametricEq, Compressor]);
    act(cx, window, |window, cx| window.click("undo-removal", cx));
    assert_eq!(kinds().len(), 3);
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_band(cx: &mut TestAppContext) {
    use deck_dsp::BandShape;
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (window, menus) = (mixer.window, Menus(mixer.window));
    mixer.click(cx, "Microphone", "effects");
    mixer.add_effect(cx, "equalizer");
    let bands = || match mixer.config("Microphone", 0) {
        EffectConfig::ParametricEq(params) => params.bands,
        other => panic!("{other:?}"),
    };
    let shapes = BandShape::ALL.iter().map(|shape| shape.label());
    let items: Vec<_> = (["Switch off"].into_iter())
        .chain(shapes)
        .chain(["Remove band"])
        .collect();
    let before = bands();
    // By its number, and by its handle in the picture.
    for entry in ["chip", "band"] {
        menus.check(cx, (entry, 1_usize), &items);
    }
    act(cx, window, |window, cx| window.click(("chip", 2_usize), cx));
    menus.check_keys(cx, &items);
    assert_eq!(bands(), before);

    menus.take(cx, ("chip", 1_usize), "Switch off");
    assert!(!bands()[1].enabled && bands()[0].enabled);
    menus.right_click(cx, ("band", 1_usize));
    assert_eq!(menus.items(cx)[0], "Switch on");
    menus.choose(cx, "Switch on");
    assert_eq!(bands(), before);
    let shape = (BandShape::ALL.iter()).find(|shape| **shape != before[2].shape);
    let shape = *shape.unwrap();
    menus.take(cx, ("band", 2_usize), shape.label());
    assert_eq!(bands()[2].shape, shape);
    menus.take(cx, ("chip", 0_usize), "Remove band");
    assert_eq!(bands().len(), before.len() - 1);
    assert_eq!(bands()[0], before[1]);
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_an_application_and_its_rule(cx: &mut TestAppContext) {
    use deck_routing::RoutingRule;
    let folder = tempfile::tempdir().unwrap();
    let mixer = open(folder.path(), cx);
    let (window, menus) = (mixer.window, Menus(mixer.window));
    let settings = &mixer.services().settings;
    let rules: Vec<_> = ["Zoom", "Firefox"]
        .map(|name| RoutingRule::playback(name, DeviceRef::Channel("game".into())))
        .into();
    settings
        .update(|config: &mut RoutingConfig| config.rules = rules.clone())
        .unwrap();
    mixer.sound.play("Spotify");
    mixer.show_applications(cx);
    cx.simulate_window_resize(window, size(px(1080.0), px(1800.0)));

    // What the buttons of the application say.
    menus.right_click(cx, ("app", 0_usize));
    let of_app = menus.items(cx);
    press(cx, window, &["escape"]);
    assert_eq!(of_app, ["Plays into", "Choose a channel first"]);
    let of_app: Vec<_> = of_app.iter().map(String::as_str).collect();
    menus.check(cx, ("app", 0_usize), &of_app);

    act(cx, window, |window, cx| window.click("device-game", cx));
    let of_rule = [
        "Turn off",
        "Edit\u{2026}",
        "Move to",
        "Check this rule first",
        "Duplicate\u{2026}",
        "Remove",
    ];
    menus.check(cx, ("rule", 1_usize), &of_rule);
    let config = || settings.get::<RoutingConfig>();
    for _ in 0..2 {
        act(cx, window, |window, cx| {
            window.within(("rule", 1_usize)).click("enabled", cx);
        });
    }
    menus.check_keys(cx, &of_rule);
    menus.take(cx, ("rule", 1_usize), "Turn off");
    assert!(!config().rules[1].enabled && config().rules[0].enabled);
    menus.take(cx, ("rule", 1_usize), "Turn on");
    assert_eq!(config().rules, rules);
    menus.right_click(cx, ("rule", 0_usize));
    press(cx, window, &["down", "down", "down", "right"]);
    let devices = menus.items(cx);
    assert!(
        devices.iter().any(|name| name.contains("Music")),
        "{devices:?}"
    );
    let music = devices.iter().find(|name| name.contains("Music")).unwrap();
    menus.choose(cx, music);
    assert_eq!(config().rules[0].target, DeviceRef::Channel("music".into()));
    menus.take(cx, ("rule", 0_usize), "Remove");
    assert_eq!(config().rules, rules[1..]);
    act(cx, window, |window, cx| window.click("undo-removal", cx));
    assert_eq!(config().rules.len(), 2);

    // The devices. An output goes with its channel, so there is a question.
    settle_quietly(cx, Duration::from_millis(300));
    menus.right_click(cx, "device-music");
    let of_output = menus.items(cx);
    press(cx, window, &["escape"]);
    assert_eq!(of_output.last().unwrap(), "Remove\u{2026}");
    let of_output: Vec<_> = of_output.iter().map(String::as_str).collect();
    menus.check(cx, "device-music", &of_output);
    let count = mixer.names().len();
    menus.take(cx, "device-music", "Remove\u{2026}");
    assert_eq!(mixer.names().len(), count);
    act(cx, window, |window, cx| click_label(window, "Remove", cx));
    settle(cx, "the end of the output", |_| mixer.names().len() < count);
    // A rule leads there still, so it has a row until that is gone.
    settle(cx, "the row of what was removed", |cx| {
        let mut is_told = false;
        act(cx, window, |window, _| {
            let label = window.find("device-music").label().map(str::to_owned);
            is_told = label.as_deref() == Some("music (removed)");
        });
        is_told
    });
    settle_quietly(cx, Duration::from_millis(300));

    let was_on = config().stream_device;
    let label = if was_on { "Turn off" } else { "Turn on" };
    menus.take(cx, "device-stream", label);
    assert_eq!(config().stream_device, !was_on);
}
