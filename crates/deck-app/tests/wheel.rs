//! Turns the wheel over every kind of slider, in windows that are laid out but not shown.

#[path = "support/playing.rs"]
mod playing;
#[path = "support/sound.rs"]
mod sound;

use deck_core::settings::Appearance;
use deck_dsp::EffectConfig;
use deck_radial::RadialMenu;
use deck_recorder::takes::fake::FakeFile;
use deck_recorder::{Scene, SceneCollection, SceneItem, SourceSpec};
use deck_routing::{AudioRoute, DeckSound, RouteDestination, RouteDevice, RouteSource};
use deck_soundboard::{Sound, SoundboardSettings};
use gpui_kit::base::test_support::snapshots;
use gpui_kit::test::{ElementSnapshot, TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ElementId, Entity, InputEvent as _, Modifiers,
    MouseButton, Pixels, Point, ScrollDelta, ScrollEvent, SharedString, TestAppContext, TouchPhase,
    Window, point, px, size,
};
use playing::Made;
use rizzy_deck::mod_key;
use rizzy_deck::pages::Page;
use rizzy_deck::pages::app_router::AppRouterPage;
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::pages::media::player::RecordingPlayer;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::radial::RadialPage;
use rizzy_deck::pages::recorder::{RecorderPage, Tab as Panel};
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::pages::soundboard::SoundboardPage;
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{Backends, ChainTarget};
use sound::{FakeAudio, RoutesAudio};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The lines that GPUI makes of one notch. On Windows this is what a new account has.
const NOTCH: f32 = 3.0;
/// Longer than a turn of the wheel and what is done after it.
const LATER: Duration = Duration::from_millis(400);

fn ctrl() -> Modifiers {
    Modifiers {
        control: true,
        ..Default::default()
    }
}

fn ctrl_shift() -> Modifiers {
    Modifiers {
        shift: true,
        ..ctrl()
    }
}

/// A window with a page, and a hand on the wheel.
struct Hand<'a, P: Page> {
    cx: &'a mut TestAppContext,
    page: Entity<P>,
    window: AnyWindowHandle,
}

impl<'a, P: Page> Hand<'a, P> {
    fn open(app: &Headless, cx: &'a mut TestAppContext) -> Self {
        app.install(cx);
        let (page, window) = app.open_page::<P>(cx);
        // So high that nothing has to be scrolled to be reached.
        cx.simulate_window_resize(window, size(px(1200.0), px(1600.0)));
        let mut hand = Self { cx, page, window };
        hand.act(|_, _| {});
        hand
    }

    fn act<T>(&mut self, act: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        let result = self.cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            let result = act(window, cx);
            window.render_frame(cx);
            result
        });
        self.cx.run_until_parked();
        result.unwrap()
    }

    fn see(&mut self, what: &str, find: impl Fn(&ElementSnapshot) -> bool) -> ElementSnapshot {
        let all = self.act(|window, _| snapshots(window));
        let found = all.iter().rev().find(|element| find(element)).cloned();
        found.unwrap_or_else(|| {
            let names: Vec<_> = all.iter().filter_map(ElementSnapshot::label).collect();
            panic!("no {what} in {names:?}")
        })
    }

    /// The slider with this name.
    fn slider(&mut self, label: &str) -> ElementSnapshot {
        self.see(label, |element| {
            element.numeric_value().is_some() && element.label() == Some(label)
        })
    }

    fn within(&mut self, scope: impl Into<ElementId>, id: impl Into<ElementId>) -> ElementSnapshot {
        let (scope, id) = (scope.into(), id.into());
        self.see(&format!("{id}"), |element| {
            element.path().contains(&scope) && element.path().last() == Some(&id)
        })
    }

    fn value(&mut self, label: &str) -> f64 {
        self.slider(label).numeric_value().unwrap()
    }

    #[track_caller]
    fn assert_value(&mut self, label: &str, wanted: f64) {
        let value = self.value(label);
        assert!(
            (value - wanted).abs() < 1e-4,
            "{label}: {value}, not {wanted}"
        );
    }

    fn wait(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    /// Turns the wheel by a number of notches at a point, in one event, as Linux and Windows tell it.
    /// macOS does not say how many lines a notch has, so there each one is an event.
    fn turn_at(&mut self, at: Point<Pixels>, notches: f32, modifiers: Modifiers) {
        if cfg!(target_os = "macos") && notches.abs() > 1.0 {
            for _ in 0..notches.abs() as usize {
                self.turn_at(at, notches.signum(), modifiers);
            }
            return;
        }
        let lines = notches * NOTCH;
        let lines = match modifiers.shift {
            true => point(lines, 0.0),
            false => point(0.0, lines),
        };
        self.scroll(at, ScrollDelta::Lines(lines), modifiers);
    }

    fn scroll(&mut self, position: Point<Pixels>, delta: ScrollDelta, modifiers: Modifiers) {
        self.act(|window, cx| window.pointer_move(position, None, cx));
        self.scroll_still(position, delta, modifiers);
    }

    /// The same with a pointer that is there already and does not move, so that the last input can be a key.
    fn scroll_still(&mut self, position: Point<Pixels>, delta: ScrollDelta, modifiers: Modifiers) {
        self.act(|window, cx| {
            window.dispatch_event(
                ScrollEvent {
                    position,
                    delta,
                    modifiers,
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        });
    }

    /// The same over a slider, as a turn of its own.
    fn turn(&mut self, label: &str, notches: f32, modifiers: Modifiers) {
        self.wait(LATER);
        let at = self.slider(label).bounds().center();
        self.turn_at(at, notches, modifiers);
    }

    /// Checks a slider: up and down with Ctrl by `step`, and nothing without it.
    #[track_caller]
    fn check(&mut self, label: &str, step: f64) {
        let before = self.value(label);
        self.wait(LATER);
        let at = self.slider(label).bounds().center();
        // It scrolls a panel that has more than there is room for, away from the slider and back.
        for notches in [-1.0, 1.0] {
            self.turn_at(at, notches, Modifiers::default());
            self.assert_value(label, before);
        }
        self.turn(label, -1.0, ctrl());
        self.assert_value(label, before - step);
        self.turn(label, -2.0, ctrl());
        self.assert_value(label, before - 3.0 * step);
        self.turn(label, 1.0, ctrl());
        self.assert_value(label, before - 2.0 * step);
    }
}

fn routing(sound: &FakeSound, app: &Headless) -> Backends {
    let system = sound.clone();
    Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
        audio: Some(Arc::new(|| Ok(Box::new(FakeAudio)))),
        ..app.backends()
    }
}

fn mixer<'a>(app: &mut Headless, cx: &'a mut TestAppContext) -> Hand<'a, MixerPage> {
    let backends = routing(&FakeSound::default(), app);
    app.run(backends).unwrap();
    let audio = app.services.audio.clone();
    let hand = Hand::<MixerPage>::open(app, cx);
    let page = hand.page.clone();
    settle(hand.cx, "the channels", |cx| {
        audio.config().is_ok_and(|now| now.channels.len() >= 8)
            && page.read_with(cx, |page, cx| page.channels().read(cx).strips().len() >= 7)
    });
    hand
}

#[gpui_kit::test]
fn faders_go_by_a_decibel(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = mixer(&mut app, cx);
    let services = app.services.clone();
    let mixer = services.audio.mixer().unwrap();
    let music = || {
        let channels = mixer.config().channels.into_iter();
        let mut music = channels.filter(|channel| channel.name == "Music");
        music.next().unwrap()
    };
    let label = "Music, Monitor level";
    hand.turn(label, -3.0, ctrl());
    hand.turn(label, -4.0, ctrl_shift());
    assert_eq!(music().monitor.gain_db, -3.4);
    hand.turn(label, 1.0, ctrl());
    assert_eq!(music().monitor.gain_db, -2.4);
    assert_eq!(music().stream.gain_db, 0.0);
    hand.assert_value(label, f64::from(-2.4_f32));
    assert_eq!(hand.slider(label).value(), Some("-2.4 dB"));
    hand.turn(label, -1.0, ctrl_shift());
    assert_eq!(music().monitor.gain_db, -2.5);

    // Several events before the next frame count one by one.
    hand.wait(LATER);
    let position = hand.slider(label).bounds().center();
    let window = hand.window;
    for _ in 0..3 {
        let event = ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0.0, -NOTCH)),
            modifiers: ctrl(),
            ..Default::default()
        };
        hand.cx
            .update_window(window, |_, window, cx| {
                window.dispatch_event(event.to_platform_input(), cx);
            })
            .unwrap();
    }
    hand.act(|_, _| {});
    assert_eq!(music().monitor.gain_db, -5.5);

    // Faders that are linked move together.
    mixer.set_linked(music().id, true).unwrap();
    hand.turn(label, 1.0, ctrl());
    let levels = || (music().monitor.gain_db, music().stream.gain_db);
    assert_eq!(levels(), (-4.5, 1.0));

    // An event makes five steps at most, and the end of the way takes the wheel, too.
    hand.turn("Music, Stream level", 30.0, ctrl());
    assert_eq!(levels(), (0.5, 6.0));
    for _ in 0..4 {
        hand.turn("Music, Stream level", 5.0, ctrl());
    }
    assert_eq!(levels().1, 12.0);

    hand.check("Stream mix level", 1.0);
}

#[gpui_kit::test]
fn a_turn_stays_with_what_it_began_on(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = mixer(&mut app, cx);
    let (game, music) = ("Game, Monitor level", "Music, Monitor level");
    let soon = Duration::from_millis(100);
    let at = |hand: &mut Hand<MixerPage>, label| hand.slider(label).bounds().center();
    let on_game = at(&mut hand, game);

    // The page scrolls, and a fader comes under the pointer.
    hand.turn_at(on_game, -1.0, Modifiers::default());
    let on_game = at(&mut hand, game);
    hand.wait(soon);
    hand.turn_at(on_game, -1.0, ctrl());
    hand.assert_value(game, 0.0);
    hand.wait(LATER);
    // That still belonged to the page, whose strips do not fit, so they went on.
    let now = at(&mut hand, game);
    assert!(now.x < on_game.x, "{now:?} after {on_game:?}");
    let (on_game, on_music) = (now, at(&mut hand, music));
    hand.turn_at(on_game, -1.0, ctrl());
    hand.assert_value(game, -1.0);
    // The pointer goes on to the next one.
    for _ in 0..4 {
        hand.wait(soon);
        hand.turn_at(on_music, -1.0, ctrl());
    }
    hand.assert_value(music, 0.0);
    hand.wait(LATER);
    hand.turn_at(on_music, -1.0, ctrl());
    hand.assert_value(music, -1.0);
    hand.assert_value(game, -1.0);

    // Not while a button is held.
    hand.wait(LATER);
    hand.act(|window, cx| window.pointer_down(on_music, MouseButton::Left, cx));
    let event = ScrollEvent {
        position: on_music,
        delta: ScrollDelta::Lines(point(0.0, -NOTCH)),
        modifiers: ctrl(),
        ..Default::default()
    };
    hand.act(|window, cx| window.dispatch_event(event.to_platform_input(), cx));
    hand.assert_value(music, -1.0);
    hand.act(|window, cx| window.pointer_up(on_music, MouseButton::Left, cx));

    // The keyboard stays where it is.
    hand.turn(game, -1.0, ctrl());
    hand.assert_value(game, -2.0);
    assert_eq!(hand.slider(music).focused(), Some(true));
}

#[gpui_kit::test]
fn a_touchpad_goes_by_the_way(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = mixer(&mut app, cx);
    let label = "Music, Monitor level";
    let at = hand.slider(label).bounds().center();
    for _ in 0..8 {
        let delta = ScrollDelta::Pixels(point(px(0.0), px(-10.0)));
        hand.scroll(at, delta, ctrl());
    }
    hand.assert_value(label, -2.0);
}

#[gpui_kit::test]
fn effects_go_by_their_unit(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = mixer(&mut app, cx);
    let services = app.services.clone();
    let id = {
        let channels = services.audio.config().unwrap().channels.into_iter();
        let mut game = channels.filter(|channel| channel.name == "Game");
        game.next().unwrap().id
    };
    let target = ChainTarget::Channel(id);
    let page = hand.page.clone();
    hand.act(|window, cx| {
        page.update(cx, |page, cx| page.open_effects(target, window, cx));
    });
    let add = |hand: &mut Hand<MixerPage>, name| {
        hand.act(|window, cx| window.press("a", cx));
        hand.act(|window, cx| window.input(name, cx));
        hand.act(|window, cx| window.press("enter", cx));
    };
    add(&mut hand, "equalizer");
    let bands = || {
        let read = (services.audio).with_chain(target, |chain| chain.nodes()[0].config.clone());
        match read.unwrap() {
            EffectConfig::ParametricEq(params) => params.bands,
            other => panic!("{other:?}"),
        }
    };
    hand.check("Gain", 1.0);
    hand.check("Frequency", 1.0);

    // A band in the picture: the gain with Ctrl, and the width without.
    let index = (bands().iter())
        .position(|band| rizzy_deck::pages::mixer::graph::has_gain(band.shape))
        .unwrap();
    let before = bands()[index];
    let turn = |hand: &mut Hand<MixerPage>, notches, modifiers| {
        hand.wait(LATER);
        let at = hand.within("graph", ("band", index)).bounds().center();
        hand.turn_at(at, notches, modifiers);
    };
    turn(&mut hand, 2.0, ctrl());
    assert_eq!(bands()[index].gain_db, before.gain_db + 2.0);
    assert_eq!(
        (bands()[index].q, bands()[index].freq_hz),
        (before.q, before.freq_hz)
    );
    turn(&mut hand, 1.0, Modifiers::default());
    assert_eq!(bands()[index].gain_db, before.gain_db + 2.0);
    assert!(bands()[index].q > before.q * 1.2);

    // A band that lies on another one covers it, for the wheel as for the button of the mouse.
    let last = bands().len() - 1;
    let edited = (services.audio).with_chain(target, |chain| {
        let node = &chain.nodes()[0];
        let (id, mut config) = (node.id, node.config.clone());
        let EffectConfig::ParametricEq(params) = &mut config else {
            panic!("{config:?}");
        };
        params.bands[last] = params.bands[index];
        chain.set_config(id, config)
    });
    edited.unwrap().unwrap();
    hand.wait(LATER);
    let place = |hand: &mut Hand<MixerPage>, band: usize| {
        hand.within("graph", ("band", band)).bounds().center()
    };
    assert_eq!(place(&mut hand, last), place(&mut hand, index));
    let before = bands();
    turn(&mut hand, -1.0, ctrl());
    assert_eq!(bands()[last].gain_db, before[last].gain_db - 1.0);
    assert_eq!(bands()[index], before[index]);
    // They are still so close that the last one covers the other.
    let at = place(&mut hand, index);
    hand.act(|window, cx| window.drag(at, at + point(px(0.0), px(-30.0)), cx));
    assert!(bands()[last].gain_db > before[last].gain_db - 1.0);
    assert_eq!(bands()[index], before[index]);

    add(&mut hand, "compressor");
    hand.check("Threshold", 1.0);
    hand.check("Release", 1.0);
}

#[gpui_kit::test]
fn routes_go_by_a_percent(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let sound = FakeSound::with_links();
    let backends = Backends {
        audio: Some(Arc::new(|| Ok(Box::new(RoutesAudio::default())))),
        ..routing(&sound, &app)
    };
    app.run(backends).unwrap();
    let route = AudioRoute::new(
        "",
        RouteSource::Deck {
            sound: DeckSound::Channel("music".into()),
        },
        RouteDestination::Output {
            device: RouteDevice::default(),
        },
    );
    let id = app.services.routes.save(route).unwrap();
    let mut hand = Hand::<AppRouterPage>::open(&app, cx);
    hand.act(|_, _| {});
    let label = "Volume of Music channel to Default output";
    hand.check(label, 1.0);
    hand.assert_value(label, 98.0);
    // It is saved when the wheel rests, and tenths make a percent in the end.
    let saved = || {
        let routes = app.services.routes.list().into_iter();
        let mut saved = routes.filter(|info| info.route.id == id);
        saved.next().unwrap().route.volume
    };
    settle(hand.cx, "the volume", |cx| {
        cx.executor().advance_clock(LATER);
        saved() == 98
    });
    for _ in 0..10 {
        hand.turn(label, 1.0, ctrl_shift());
    }
    hand.assert_value(label, 99.0);
}

/// A sound of one second that is not silent.
fn wav() -> Vec<u8> {
    let (rate, frames) = (8_000_u32, 80_000_u32);
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + frames * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]);
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((frames * 2).to_le_bytes());
    for frame in 0..frames {
        wav.extend(((frame % 40) as i16 * 50).to_le_bytes());
    }
    wav
}

#[gpui_kit::test]
fn sounds_go_by_a_percent_and_a_hundredth_of_a_second(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let mut hand = Hand::<SoundboardPage>::open(&app, cx);
    let pad = app.services.soundboard.pad().unwrap();
    let file = folder.path().join("Horn.wav");
    std::fs::write(&file, wav()).unwrap();
    let board = pad.library(|library| library.current_board().id.clone());
    for added in pad.import_files(&board, vec![file]) {
        added.unwrap();
    }
    let horn = || -> Option<Sound> {
        pad.library(|library| library.current_board().sounds.first().cloned())
    };
    settle(hand.cx, "the sound", |_| horn().is_some());

    // The volumes of the board are settings, in whole percents.
    let settings = app.services.settings.clone();
    let volume = || settings.get::<SoundboardSettings>().microphone_volume;
    let others = "Volume of what others hear";
    let labels = hand.act(|window, _| {
        let all = snapshots(window);
        let labels = all.iter().filter(|it| it.numeric_value().is_some());
        labels
            .filter_map(|it| it.label().map(str::to_owned))
            .collect::<Vec<_>>()
    });
    assert!(labels.iter().any(|label| label == others), "{labels:?}");
    hand.check(others, 0.01);
    assert!((volume() - 0.98).abs() < 1e-9, "{}", volume());
    for _ in 0..10 {
        hand.turn(others, -1.0, ctrl_shift());
    }
    assert!((volume() - 0.97).abs() < 1e-9, "{}", volume());

    // The panel of the sound.
    hand.act(|window, cx| {
        window.press("e", cx);
    });
    let window = hand.window;
    settle(hand.cx, "the picture", |cx| {
        let shows = cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("trim-start").is_some()
        });
        shows.unwrap()
    });
    hand.wait(LATER);
    let at = hand.slider("Volume").bounds().center();
    hand.turn_at(at, -1.0, ctrl());
    hand.turn_at(at, -1.0, ctrl());
    hand.assert_value("Volume", 0.98);
    assert_eq!(horn().unwrap().volume, 1.0, "it is saved once, at the end");
    hand.wait(LATER);
    settle(hand.cx, "the volume", |_| horn().unwrap().volume == 0.98);

    // Its handles, which are saved in the same way.
    let at = hand.slider("Start").bounds().center();
    hand.turn_at(at, 3.0, ctrl());
    hand.turn_at(at, 1.0, ctrl());
    hand.assert_value("Start", 0.04);
    assert!(horn().unwrap().trim_start.is_zero());
    hand.wait(LATER);
    settle(hand.cx, "the start", |_| {
        horn().unwrap().trim_start == Duration::from_millis(40)
    });
    hand.turn("Fade out", 2.0, ctrl());
    hand.assert_value("Fade out", 0.02);
    hand.check("End", 0.01);

    // Where the end lies on the start, it is the one that is dragged and turned.
    let drag_end = |hand: &mut Hand<SoundboardPage>, to: Point<Pixels>| {
        let from = hand.slider("End").bounds().center();
        hand.act(|window, cx| window.drag(from, to, cx));
        hand.wait(LATER);
    };
    let on_start = hand.slider("Start").bounds().center();
    let far = hand.slider("End").bounds().center() + point(px(20.0), px(0.0));
    drag_end(&mut hand, on_start + point(px(3.0), px(0.0)));
    let (start, end) = (hand.value("Start"), hand.value("End"));
    assert!(hand.slider("End").bounds().contains(&on_start), "{end}");
    hand.turn_at(on_start, 1.0, ctrl());
    hand.assert_value("End", end + 0.01);
    hand.assert_value("Start", start);
    hand.wait(LATER);
    drag_end(&mut hand, far);
    hand.assert_value("Start", start);
    assert!(hand.value("End") > 9.0);

    // Closing the panel at once loses nothing.
    hand.turn("Start", 1.0, ctrl());
    hand.act(|window, cx| window.click("close-details", cx));
    settle(hand.cx, "the last change", |_| {
        horn().unwrap().trim_start == Duration::from_millis(50)
    });
}

#[gpui_kit::test]
fn the_recorder_goes_by_a_decibel_and_a_percent(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let mut hand = Hand::<RecorderPage>::open(&app, cx);
    let page = hand.page.clone();
    let recorder = app.services.recorder.handle().unwrap();
    let color = SourceSpec::Color {
        color: deck_core::color::Rgb::new(200, 40, 40),
    };
    let mut item = SceneItem::new(color, 0.0, 0.0, 400.0, 200.0);
    item.name = "Box".into();
    let id = item.id.clone();
    let scene = Scene::new("Test").with_item(item);
    recorder.set_scenes(SceneCollection::of(scene)).unwrap();
    settle(hand.cx, "the scene", |cx| {
        page.read_with(cx, |page, _| {
            page.scene().is_some_and(|scene| scene.name == "Test")
        })
    });
    page.update(hand.cx, |page, cx| page.select(Some(id), cx));
    hand.check("Opacity", 1.0);
    let opacity = page.read_with(hand.cx, |page, _| page.selected_item().unwrap().opacity);
    assert!((opacity - 0.98).abs() < 1e-6, "{opacity}");

    page.update(hand.cx, |page, cx| page.open_tab(Panel::Audio, cx));
    let label = "Volume of Microphone";
    hand.check(label, 1.0);
    let setup = recorder.setup();
    let mut tracks = setup.audio.iter();
    let gain = (tracks.find(|track| track.name == "Microphone").unwrap()).gain;
    assert!((20.0 * gain.log10() + 2.0).abs() < 0.01, "{gain}");
}

/// The player with a recording of ten seconds.
fn player<'a>(
    folder: &Path,
    app: &mut Headless,
    cx: &'a mut TestAppContext,
) -> Hand<'a, MediaPage> {
    let made = Made {
        videos: &[("Wide", (1920, 1080)), ("Left", (1920, 1080))],
        sounds: &["Microphone", "Music"],
        ..Made::default()
    };
    playing::write(&folder.join("recordings").join("one"), 1_000_000, &made);
    app.media.set_others(FakeFile {
        sounds: 1,
        ..FakeFile::video(1920, 1080)
    });
    let backends = app.backends();
    app.run(backends).unwrap();
    let mut hand = Hand::<MediaPage>::open(app, cx);
    hand.wait_for_pictures();
    hand
}

impl Hand<'_, MediaPage> {
    fn wait_for_pictures(&mut self) {
        let (window, page) = (self.window, self.page.clone());
        settle(self.cx, "the first pictures", |cx| {
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            page.read_with(cx, |page, cx| {
                let player = page.recording_player();
                player.is_some_and(|player| player.read(cx).has_pictures())
            })
        });
    }

    fn ask<T>(&self, ask: impl FnOnce(&RecordingPlayer) -> T) -> T {
        self.page.read_with(self.cx, |page, cx| {
            ask(page.recording_player().unwrap().read(cx))
        })
    }

    /// Gives the player the keyboard, and presses these.
    fn press(&mut self, keys: &[&'static str]) {
        let focus = self.ask(RecordingPlayer::focus_handle);
        self.act(|window, cx| focus.focus(window, cx));
        for key in keys {
            self.act(|window, cx| window.press(key, cx));
        }
    }

    fn edit(&mut self) {
        self.press(&["e"]);
        self.wait_for_pictures();
        assert!(self.ask(RecordingPlayer::is_editing));
    }

    fn click_label(&mut self, label: &str) {
        let found = self.see(label, |element| element.label() == Some(label));
        let at = found.bounds().center();
        self.act(|window, cx| {
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }

    /// The part of the time that the timeline shows.
    fn seen(&self) -> std::ops::Range<Duration> {
        let timeline = self.ask(|player| player.timeline().unwrap());
        timeline.read_with(self.cx, |timeline, _| timeline.seen())
    }

    fn trim(&self) -> (u64, Option<u64>) {
        self.ask(|player| (player.edit().start_ms, player.edit().end_ms))
    }
}

#[gpui_kit::test]
fn the_effects_on_a_recording_go_by_what_they_show(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = player(folder.path(), &mut app, cx);
    hand.edit();
    hand.click_label("Effects");
    for label in ["Brightness", "Contrast", "Saturation"] {
        hand.check(label, 1.0);
    }
    hand.turn("Blur", 5.0, ctrl());
    hand.check("Blur", 1.0);
    let look = hand.ask(|player| player.edit().track("Wide").look);
    assert!((look.brightness + 0.02).abs() < 1e-5, "{look:?}");
    assert!((look.blur - 0.03).abs() < 1e-5, "{look:?}");

    // A turn is one step back, however many notches it has.
    hand.wait(LATER);
    let at = hand.slider("Contrast").bounds().center();
    for _ in 0..3 {
        hand.turn_at(at, 1.0, ctrl());
        hand.wait(Duration::from_millis(50));
    }
    hand.assert_value("Contrast", 1.0);
    hand.wait(LATER);
    hand.press(&[mod_key!("z")]);
    hand.assert_value("Contrast", -2.0);

    hand.act(|window, cx| window.click(("effect", 0_usize), cx));
    for label in ["Fade in", "Fade out"] {
        hand.turn(label, 5.0, ctrl());
        hand.check(label, 0.1);
    }
    for _ in 0..3 {
        hand.turn("Fade in", 1.0, ctrl_shift());
    }
    let fades = hand.ask(|player| (player.edit().fade_in_ms, player.edit().fade_out_ms));
    assert_eq!(fades, (330, 300));

    // Whole, two videos, then the sounds.
    hand.act(|window, cx| window.click(("effect", 3_usize), cx));
    hand.check("Volume", 1.0);
    let volume = |hand: &Hand<MediaPage>| {
        hand.ask(|player| player.edit().track("Microphone").sound.volume_db)
    };
    assert_eq!(volume(&hand), -2.0);

    // The same volume in the list of tracks. A small change that is taken back is not where the next one starts.
    hand.click_label("Tracks");
    let label = "Volume of Microphone";
    hand.assert_value(label, -2.0);
    hand.turn(label, -2.0, ctrl_shift());
    assert!((volume(&hand) + 2.2).abs() < 1e-4, "{}", volume(&hand));
    hand.wait(LATER);
    hand.press(&[mod_key!("z")]);
    hand.turn(label, -1.0, ctrl());
    assert_eq!(volume(&hand), -3.0);
    assert_eq!(
        hand.ask(|player| player.view().track("Microphone").volume_db),
        0.0
    );
}

#[gpui_kit::test]
fn a_turn_after_a_key_is_a_step_of_its_own(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = player(folder.path(), &mut app, cx);
    hand.edit();
    hand.click_label("Effects");
    let notch = ScrollDelta::Lines(point(0.0, NOTCH));
    let at = hand.slider("Contrast").bounds().center();
    hand.act(|window, cx| window.pointer_move(at, None, cx));
    hand.press(&["home"]);
    // Two turns, with two notches each. For GPUI the last input is still the key.
    for _ in 0..2 {
        hand.wait(LATER);
        for _ in 0..2 {
            hand.scroll_still(at, notch, ctrl());
            hand.wait(Duration::from_millis(50));
        }
        assert!(hand.act(|window, _| window.last_input_was_keyboard()));
    }
    hand.assert_value("Contrast", 4.0);
    hand.wait(LATER);
    hand.press(&[mod_key!("z")]);
    hand.assert_value("Contrast", 2.0);
    hand.press(&[mod_key!("z")]);
    hand.assert_value("Contrast", 0.0);

    // Steps with the keys are still undone together, but not with the turn after them.
    // The knob does not take the keyboard, so the click is beside it.
    let bounds = hand.slider("Contrast").bounds();
    let at = at + point(bounds.size.width * 0.2, px(0.0));
    hand.act(|window, cx| {
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    });
    let clicked = hand.value("Contrast");
    for _ in 0..3 {
        hand.act(|window, cx| window.press("right", cx));
    }
    let pressed = hand.value("Contrast");
    assert!(pressed > clicked + 1.5, "{clicked} {pressed}");
    hand.wait(LATER);
    hand.scroll_still(at, notch, ctrl());
    hand.assert_value("Contrast", pressed + 1.0);
    hand.wait(LATER);
    hand.press(&[mod_key!("z")]);
    hand.assert_value("Contrast", pressed);
    hand.press(&[mod_key!("z")]);
    hand.assert_value("Contrast", clicked);

    // The same on an end of the timeline.
    let start = hand.slider("Start").bounds().center();
    hand.act(|window, cx| {
        window.pointer_move(start, None, cx);
        window.pointer_down(start, MouseButton::Left, cx);
        window.pointer_up(start, MouseButton::Left, cx);
    });
    let clicked = hand.trim();
    for _ in 0..2 {
        hand.act(|window, cx| window.press("right", cx));
    }
    let pressed = hand.trim();
    assert_ne!(pressed, clicked);
    hand.wait(LATER);
    hand.scroll_still(start, notch, ctrl());
    assert_ne!(hand.trim(), pressed);
    hand.wait(LATER);
    hand.press(&[mod_key!("z")]);
    assert_eq!(hand.trim(), pressed);
    hand.press(&[mod_key!("z")]);
    assert_eq!(hand.trim(), clicked);
}

#[gpui_kit::test]
fn the_timeline_zooms_and_its_ends_go_by_a_picture(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = player(folder.path(), &mut app, cx);
    hand.edit();
    let whole = Duration::ZERO..Duration::from_secs(10);
    let middle = hand.see("the timeline", |element| {
        element.path().last() == Some(&"timeline".into())
    });
    let middle = middle.bounds().center();
    hand.wait(LATER);
    hand.turn_at(middle, 1.0, ctrl());
    let near = hand.seen();
    assert!(near.start > whole.start && near.end < whole.end, "{near:?}");
    assert_eq!(hand.ask(RecordingPlayer::position), Duration::ZERO);
    // It goes on zooming when an end comes under the pointer.
    hand.wait(Duration::from_millis(100));
    for _ in 0..4 {
        hand.turn_at(middle, -5.0, ctrl());
    }
    assert_eq!(hand.seen(), whole);
    let on_start = hand.slider("Start").bounds().center();
    hand.turn_at(on_start, 1.0, ctrl());
    assert_eq!(hand.trim(), (0, None));
    assert_ne!(hand.seen(), whole);
    hand.turn_at(on_start, -5.0, ctrl());
    assert_eq!(hand.seen(), whole);

    // Sixty pictures a second.
    hand.turn("Start", 1.0, ctrl());
    assert_eq!(hand.trim(), (16, None));
    hand.turn("Start", 2.0, ctrl());
    assert_eq!(hand.trim(), (50, None));
    hand.turn("Start", -1.0, ctrl());
    assert_eq!(hand.trim(), (33, None));
    hand.turn("Start", -1.0, Modifiers::default());
    assert_eq!(hand.trim(), (33, None));
    hand.turn("End", -3.0, ctrl());
    assert_eq!(hand.trim(), (33, Some(9950)));
    assert_eq!(hand.seen(), whole, "it does not zoom there");
    for _ in 0..10 {
        hand.turn("End", 1.0, ctrl_shift());
    }
    assert_eq!(hand.trim(), (33, Some(9966)), "ten tenths");
    hand.wait(LATER);
    hand.press(&[mod_key!("z"), mod_key!("z")]);
    assert_eq!(hand.trim(), (33, None));

    // Seen closely, the end goes away from under the pointer and is still what is turned.
    hand.press(&["home"]);
    hand.press(&["="; 9]);
    let near = hand.seen();
    assert_eq!(near.end - near.start, Duration::from_millis(500));
    hand.wait(LATER);
    let start = hand.slider("Start").bounds();
    for _ in 0..4 {
        hand.turn_at(start.center(), 1.0, ctrl());
        hand.wait(Duration::from_millis(50));
    }
    assert_eq!(hand.trim(), (100, None));
    assert_eq!(hand.seen(), near);
    let moved = hand.slider("Start").bounds();
    assert!(moved.left() > start.right(), "{start:?} {moved:?}");
    // All of it is one step back, and then the wheel is free again.
    hand.wait(LATER);
    hand.press(&[mod_key!("z")]);
    assert_eq!(hand.trim(), (33, None));
    hand.turn_at(middle, -1.0, ctrl());
    assert_ne!(hand.seen(), near);

    // The ends meet at a tenth of a second.
    hand.press(&["x"]);
    for _ in 0..12 {
        hand.act(|window, cx| window.click("zoom-out", cx));
    }
    assert_eq!(hand.seen(), whole);
    for _ in 0..125 {
        hand.turn("End", -5.0, ctrl());
        if hand.trim().1 == Some(100) {
            break;
        }
    }
    assert_eq!(hand.trim(), (0, Some(100)));
}

#[gpui_kit::test]
fn nothing_turns_while_the_original_is_overwritten(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = player(folder.path(), &mut app, cx);
    hand.edit();
    hand.turn("Start", 5.0, ctrl());
    let label = "Volume of Music";
    hand.turn(label, -3.0, ctrl());
    app.writer.take_time(Duration::from_secs(600));
    hand.act(|window, cx| window.click("save-menu", cx));
    hand.click_label("Save in place, over the original\u{2026}");
    hand.click_label("Overwrite the original");
    let path = folder.path().join("recordings").join("one");
    settle(hand.cx, "the writer", |_| {
        app.services.exports.is_overwriting(&path) && !app.writer.asked().is_empty()
    });
    let before = hand.ask(|player| player.edit().clone());
    hand.turn(label, -1.0, ctrl());
    hand.assert_value(label, -3.0);
    hand.turn("Start", 1.0, ctrl());
    hand.click_label("Effects");
    hand.turn("Brightness", 1.0, ctrl());
    hand.assert_value("Brightness", 0.0);
    assert_eq!(hand.ask(|player| player.edit().clone()), before);
}

#[gpui_kit::test]
fn the_player_goes_by_a_second_a_decibel_and_a_percent(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut hand = player(folder.path(), &mut app, cx);
    let page = hand.page.clone();
    let position = |hand: &Hand<MediaPage>| {
        page.read_with(hand.cx, |page, cx| {
            page.recording_player().unwrap().read(cx).position()
        })
    };
    let settle_at = |hand: &mut Hand<MediaPage>, millis: u64| {
        let wanted = Duration::from_millis(millis);
        settle(hand.cx, &format!("{wanted:?}"), |cx| {
            let position = page.read_with(cx, |page, cx| {
                page.recording_player().unwrap().read(cx).position()
            });
            position.abs_diff(wanted) < Duration::from_millis(20)
        });
    };
    hand.turn("Time", 3.0, ctrl());
    settle_at(&mut hand, 3000);
    hand.turn("Time", -1.0, ctrl());
    settle_at(&mut hand, 2000);
    hand.turn("Time", 1.0, Modifiers::default());
    assert!(position(&hand).abs_diff(Duration::from_secs(2)) < Duration::from_millis(20));

    hand.check("Volume of Music", 1.0);
    let volume = hand.see("the volume", |element| {
        let label = element.label().unwrap_or_default();
        element.numeric_value().is_some() && label.starts_with("Volume, ")
    });
    let before = volume.numeric_value().unwrap();
    hand.wait(LATER);
    hand.turn_at(volume.bounds().center(), -1.0, ctrl());
    let label = SharedString::from(format!("Volume, {:.0} %", (before - 0.01) * 100.0));
    hand.assert_value(&label, before - 0.01);
}

#[gpui_kit::test]
fn a_radial_menu_grows_by_a_percent(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let store = app.services.radial.store().unwrap();
    let id = (store.edit(|library| library.add_menu(RadialMenu::new("Main")))).unwrap();
    let mut hand = Hand::<RadialPage>::open(&app, cx);
    let size = || {
        let library = app.services.radial.library();
        let look = library.menu(&id).unwrap().appearance;
        look.item_size / deck_radial::Appearance::default().item_size
    };
    let before = size();
    hand.act(|window, cx| window.click(("menu", 0_usize), cx));
    let at = hand.slider("Size").bounds().center();
    hand.turn_at(at, 1.0, ctrl());
    assert_eq!(size(), before, "it is saved when the wheel rests");
    hand.wait(LATER);
    assert!((size() - before - 0.01).abs() < 1e-6, "{}", size());
    hand.check("Size", 0.01);
    hand.wait(LATER);
    assert!((size() - before + 0.01).abs() < 1e-6, "{}", size());
}

#[gpui_kit::test]
fn settings_go_by_a_percent_or_a_step(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let mut hand = Hand::<SettingsPage>::open(&app, cx);
    let page = hand.page.clone();
    let settings = app.services.settings.clone();
    let appearance = || settings.get::<Appearance>();
    hand.act(|window, cx| {
        page.update(cx, |page, cx| page.show_section("appearance", window, cx));
    });

    let label = title(&app, "appearance.window_opacity");
    settings
        .set_value("appearance.window_opacity", 0.95)
        .unwrap();
    hand.act(|_, _| {});
    hand.check(&label, 0.01);
    let opacity = appearance().window_opacity;
    assert!((opacity - 0.93).abs() < 1e-9, "{opacity}");

    // This slider goes in steps of 5 %. The size changes when the wheel rests, or it would run away.
    let label = title(&app, "appearance.ui_scale");
    let before = appearance().ui_scale;
    hand.wait(LATER);
    let at = hand.slider(&label).bounds().center();
    hand.turn_at(at, 1.0, ctrl());
    hand.turn_at(at, 1.0, ctrl());
    assert_eq!(appearance().ui_scale, before);
    hand.wait(LATER);
    let scale = appearance().ui_scale;
    assert!((scale - before - 0.02).abs() < 1e-9, "{scale}");
}

/// What a setting is called on its page.
fn title(app: &Headless, id: &str) -> String {
    let all = app.services.settings.all_descriptors();
    let setting = all.iter().find(|setting| setting.id == id);
    setting.unwrap_or_else(|| panic!("no {id}")).title.clone()
}

/// A page that is longer than the window goes on scrolling, except over a slider with Ctrl.
#[gpui_kit::test]
fn a_page_does_not_scroll_with_a_slider(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let mut hand = Hand::<SettingsPage>::open(&app, cx);
    let page = hand.page.clone();
    hand.act(|window, cx| {
        page.update(cx, |page, cx| page.show_section("appearance", window, cx));
    });
    (hand.cx).simulate_window_resize(hand.window, size(px(1000.0), px(420.0)));
    hand.act(|_, _| {});
    let label = title(&app, "appearance.ui_scale");
    let place = |hand: &mut Hand<SettingsPage>| hand.slider(&label).bounds().center();
    // Brings it to where it can be reached.
    for _ in 0..40 {
        if place(&mut hand).y < px(300.0) {
            break;
        }
        hand.turn_at(point(px(700.0), px(250.0)), -1.0, Modifiers::default());
    }
    hand.wait(LATER);
    let start = place(&mut hand);
    assert!(start.y < px(400.0), "{start:?}");
    // Down to the end of its range, where it still takes the wheel.
    for _ in 0..12 {
        hand.turn_at(start, -5.0, ctrl());
    }
    assert_eq!(place(&mut hand), start);
    hand.wait(LATER);
    let start = place(&mut hand);
    hand.turn_at(start, 1.0, Modifiers::default());
    assert_ne!(place(&mut hand), start, "without Ctrl the page scrolls");
}
