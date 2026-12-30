//! Renders the states of the pages Mixer, App Router and Voice Changer to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example mixer_screenshots -- docs/screenshots
//! ```
//!
//! The services are the application's own. The audio devices and the applications that play are
//! made up: the inputs produce tones that rise and fall, and the outputs swallow what they get.
//! With `ONLY=channels,app-router-routes` it renders only those pictures, though it goes through all states.
//! With `--cables` it renders only the virtual cables and the details of a device, with `--routes` it renders only the view of the routes, with `--rules` only that of the applications, and with `--measure` it prints what a frame
//! costs with twelve channels instead.

#[path = "../tests/support/sound.rs"]
mod sound;

use deck_audio::{ChannelConfig, DeviceSelection, Endpoint, Meter, Meters, MixId, SourceConfig};
use deck_core::accent::Accent;
use deck_core::media::AudioFormat;
use deck_core::settings::{Appearance, Theme};
use deck_dsp::{ChainSlot, CompressorParams, EffectConfig, EffectKind, EqBand, ParametricEqParams};
use deck_palette::apps::{App, Launch};
use deck_palette::open::CommandLine;
use deck_routing::{
    AppRef, AudioRoute, CablePair, DeckSound, DeviceRef, Direction, MatchField, RouteDestination,
    RouteDevice, RouteMode, RouteSource, RoutingBackend as _, RoutingConfig, RoutingRule,
    RuleOwner,
};
use gpui_kit::base::Root;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, Pixels, Size, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::app_router::route_editor::End;
use rizzy_deck::pages::app_router::{AppRouterPage, View};
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::mixer::effects::EffectsView;
use rizzy_deck::pages::voice_changer::VoiceChangerPage;
use rizzy_deck::pages::{self, Page};
use rizzy_deck::services::headless::{FakeSound, Headless};
use rizzy_deck::services::{
    AudioSettings, Backends, ChainTarget, OnConflict, ServiceError, ServiceId, Services,
    VoiceChanger,
};
use rizzy_deck::shell::MainWindow;
use sound::{FakeAudio, RoutesAudio, fill_mixer};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));

struct Studio {
    cx: HeadlessAppContext,
    app: Headless,
    out: PathBuf,
}

fn context() -> HeadlessAppContext {
    let cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx
}

impl Studio {
    /// An application with these back ends in a folder of its own.
    fn open(folder: &Path, out: &Path, works: bool) -> Result<(Self, FakeSound)> {
        let system = FakeSound::default();
        let studio = Self::with(folder, out, &system, move || match works {
            true => Ok(Box::new(FakeAudio)),
            false => Err(sound::no_audio()),
        })?;
        Ok((studio, system))
    }

    fn with(
        folder: &Path,
        out: &Path,
        system: &FakeSound,
        audio: impl Fn() -> Result<Box<dyn deck_audio::Backend>, ServiceError> + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut app = Headless::prepare(folder)?;
        app.without_default_rules()?;
        // The one that the mixer records, under the same name.
        system.plug_in_microphone("shure", "Shure MV7");
        system.choose_microphone("shure");
        let apps = system.clone();
        let backends = Backends {
            routing: Some(Arc::new(move || Ok(Arc::new(apps.clone())))),
            audio: Some(Arc::new(audio)),
            ..app.backends()
        };
        app.run(backends)?;
        let mut cx = context();
        let (services, requests) = (app.services.clone(), app.requests.clone());
        cx.update(|cx| rizzy_deck::app::install(services, requests, cx));
        let studio = Self {
            cx,
            app,
            out: out.to_owned(),
        };
        studio.wear(Accent::Green, Theme::Dark, 1.0)?;
        Ok(studio)
    }

    fn wear(&self, accent: Accent, theme: Theme, ui_scale: f64) -> Result<()> {
        self.app.services.settings.set(&Appearance {
            theme,
            accent,
            ui_scale,
            glass: false,
            ..Default::default()
        })?;
        Ok(())
    }

    /// Lets the threads of the services work for a while.
    fn wait(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn window(&mut self, size: Size<Pixels>) -> Result<(Entity<MixerPage>, AnyWindowHandle)> {
        self.window_at(size)
    }

    /// The main window at a page.
    fn window_at<P: Page>(&mut self, size: Size<Pixels>) -> Result<(Entity<P>, AnyWindowHandle)> {
        let entry = pages::find(P::ID).ok_or("no such page")?;
        let mut main = None;
        let window = self.cx.open_window(size, |window, cx| {
            let view = cx.new(|cx| MainWindow::new(entry, window, cx));
            main = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        let main = main.ok_or("the window has no view")?;
        let page = self.cx.update(|cx| main.read(cx).current_view());
        let page = page.ok_or("no page")?.downcast::<P>();
        Ok((page.map_err(|_| "another page")?, window.into()))
    }

    fn shoot(&mut self, window: AnyWindowHandle, name: &str) -> Result<()> {
        let only = std::env::var("ONLY");
        if only.is_ok_and(|only| only.split(',').all(|one| one != name)) {
            self.wait(Duration::from_millis(100));
            return Ok(());
        }
        self.wait(Duration::from_millis(700));
        let image = self.cx.capture_screenshot(window)?;
        let of_another =
            (["voice-changer", "app-router"].iter()).any(|page| name.starts_with(page));
        let path = self.out.join(match of_another {
            true => format!("{name}.png"),
            false => format!("mixer-{name}.png"),
        });
        image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_raw(image.width(), image.height(), image.into_raw())
                .ok_or("not an image")?,
        )
        .into_rgb8()
        .save(&path)?;
        println!("{}", path.display());
        Ok(())
    }

    /// The options of the system microphone, with an application that has one of its own.
    fn shoot_system_microphone(
        &mut self,
        page: &Entity<MixerPage>,
        window: AnyWindowHandle,
        system: &FakeSound,
    ) -> Result<()> {
        let call = system.record("Discord");
        let graph = system.graph();
        let shure = graph.node_by_name("shure").ok_or("no microphone")?.id;
        system.move_stream(call, Some(shure))?;
        self.wait(Duration::from_millis(500));
        let toggle = |studio: &mut Self| {
            page.update(&mut studio.cx, |page, cx| {
                let line = page.system_microphone().clone();
                line.update(cx, |line, cx| line.toggle_options(cx));
            });
        };
        toggle(self);
        self.shoot(window, "system-microphone")?;
        toggle(self);
        system.stop(call);
        // It is given up for another output of the microphone mix.
        let mixer = self.app.services.audio.mixer()?;
        let output = mixer.config().microphone.device;
        mixer.select_output(MixId::Microphone, DeviceSelection::None)?;
        self.shoot(window, "system-microphone-failed")?;
        mixer.select_output(MixId::Microphone, output)?;
        self.wait(Duration::from_millis(500));
        Ok(())
    }

    /// Shows the effects of a channel, with the second one chosen.
    fn open_effects(
        &mut self,
        page: &Entity<MixerPage>,
        window: AnyWindowHandle,
        target: ChainTarget,
    ) -> Result<Entity<EffectsView>> {
        let second = self
            .app
            .services
            .audio
            .with_chain(target, |chain| chain.nodes().get(1).map(|node| node.id))?;
        let effects = self.cx.update_window(window, |_, window, cx| {
            page.update(cx, |page, cx| {
                page.open_effects(target, window, cx);
                page.effects().cloned()
            })
        })?;
        let effects = effects.ok_or("no effects")?;
        effects.update(&mut self.cx, |effects, cx| effects.select(second, cx));
        Ok(effects)
    }

    fn close(&mut self, window: AnyWindowHandle) -> Result<()> {
        self.cx
            .update_window(window, |_, window, _| window.remove_window())?;
        self.cx.run_until_parked();
        Ok(())
    }
}

fn main() -> Result<()> {
    let mut arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let measured = arguments.iter().any(|argument| argument == "--measure");
    let only_routes = arguments.iter().any(|argument| argument == "--routes");
    let only_rules = arguments.iter().any(|argument| argument == "--rules");
    let only_cables = arguments.iter().any(|argument| argument == "--cables");
    let is_option = |argument: &std::ffi::OsString| {
        ["--measure", "--routes", "--rules", "--cables"]
            .iter()
            .any(|option| argument == option)
    };
    arguments.retain(|argument| !is_option(argument));
    let mut arguments = arguments.into_iter();
    let out = PathBuf::from(
        arguments
            .next()
            .unwrap_or_else(|| "docs/screenshots".into()),
    );
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    if measured {
        return measure(folder.path(), &out);
    }
    if !only_routes && !only_rules {
        cables(&folder.path().join("cables"), &out)?;
    }
    if only_cables {
        return Ok(());
    }
    if !only_routes {
        rules(&folder.path().join("rules"), &out)?;
    }
    if only_rules {
        return Ok(());
    }
    routes(&folder.path().join("routes"), &out)?;
    if only_routes {
        return Ok(());
    }

    let (mut studio, system) = Studio::open(&folder.path().join("full"), &out, true)?;
    system.play("Spotify");
    system.play("Firefox");
    system.play("Celeste");
    system.record("OBS Studio");
    fill_mixer(&studio.app.services)?;
    route_applications(&mut studio)?;
    // Paused: it is connected to nothing.
    system.play("Podcast Player");
    let (page, window) = studio.window(WINDOW)?;
    studio.shoot(window, "channels")?;
    // The volumes of the Soundboard page come before its channel, and calls are left out.
    let settings = studio.app.services.settings.clone();
    let soundboard = studio.app.services.audio.soundboard_channel();
    let soundboard = soundboard.ok_or("no soundboard")?;
    let mixer = studio.app.services.audio.mixer()?;
    settings.set_value("soundboard.monitor_volume", 0.0)?;
    settings.set_value("soundboard.microphone_volume", 0.6)?;
    mixer.set_send_muted(soundboard, MixId::Microphone, true)?;
    studio.wait(Duration::from_millis(300));
    studio.shoot(window, "soundboard")?;
    settings.set_value("soundboard.monitor_volume", 1.0)?;
    settings.set_value("soundboard.microphone_volume", 1.0)?;
    mixer.set_send_muted(soundboard, MixId::Microphone, false)?;
    studio.shoot_system_microphone(&page, window, &system)?;
    voice_changer(&mut studio)?;
    fill_chain(&studio.app.services)?;
    let microphone = find_channel(&studio.app.services, "Microphone")?;
    let effects = studio.open_effects(&page, window, microphone)?;
    studio.shoot(window, "effects")?;
    let second = studio.app.services.audio.with_chain(microphone, |chain| {
        let mut nodes = chain.nodes().iter();
        nodes
            .find(|node| node.config.kind() == EffectKind::ParametricEq)
            .map(|node| node.id)
    })?;
    effects.update(&mut studio.cx, |effects, cx| effects.select(second, cx));
    studio.shoot(window, "equalizer")?;
    studio.cx.update_window(window, |_, window, cx| {
        effects.update(cx, |effects, cx| effects.open_catalog(window, cx));
    })?;
    studio.shoot(window, "catalog")?;
    if let Some(second) = second {
        effects.update(&mut studio.cx, |effects, cx| {
            effects.select(Some(second), cx);
            effects.remove(second, cx);
        });
        studio.shoot(window, "effects-undo")?;
        studio.cx.update_window(window, |_, window, cx| {
            effects.update(cx, |effects, cx| effects.undo(window, cx));
        })?;
    }
    studio.open_effects(&page, window, ChainTarget::Mix(MixId::Stream))?;
    studio.shoot(window, "effects-empty")?;
    studio.close(window)?;
    // Only one view at a time gets the spectrum.
    drop((page, effects));

    let (_page, window) = studio.window(size(px(820.0), px(520.0)))?;
    studio.shoot(window, "small")?;
    studio.close(window)?;

    // About 350 design pixels for the page.
    let narrow = size(px(406.0), px(720.0));
    let (page, window) = studio.window(narrow)?;
    studio.shoot(window, "narrow")?;
    let effects = studio.open_effects(&page, window, microphone)?;
    effects.update(&mut studio.cx, |effects, cx| effects.select(second, cx));
    studio.shoot(window, "narrow-effects")?;
    studio.close(window)?;
    drop((page, effects));

    studio.wear(Accent::Orange, Theme::Light, 1.0)?;
    let (page, window) = studio.window(WINDOW)?;
    studio.shoot(window, "orange-light")?;
    studio.wear(Accent::Purple, Theme::Dark, 1.0)?;
    let effects = studio.open_effects(&page, window, microphone)?;
    effects.update(&mut studio.cx, |effects, cx| effects.select(second, cx));
    studio.shoot(window, "purple")?;
    studio.close(window)?;
    drop((page, effects));

    // What is hard: many channels, long names, silence, and the accent that warnings have too.
    crowd(&studio.app.services)?;
    studio.wear(Accent::Red, Theme::Dark, 1.0)?;
    let (_page, window) = studio.window(WINDOW)?;
    studio.shoot(window, "crowded")?;
    studio.close(window)?;

    let (mut studio, _) = Studio::open(&folder.path().join("empty"), &out, true)?;
    studio
        .app
        .services
        .settings
        .update(|routing: &mut RoutingConfig| {
            routing.channels.clear();
        })?;
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        studio.wait(Duration::from_millis(50));
        let config = studio.app.services.audio.config()?;
        // What the application makes by itself stays.
        let own = |source: &SourceConfig| source.is_split() || source.is_outside();
        for channel in config.channels.iter().filter(|c| !own(&c.source)) {
            let _ = studio.app.services.audio.remove_channel(channel.id);
        }
    }
    let (_page, window) = studio.window(WINDOW)?;
    studio.shoot(window, "empty")?;
    studio.close(window)?;
    let (_page, window) = studio.window_at::<VoiceChangerPage>(WINDOW)?;
    studio.shoot(window, "voice-changer-empty")?;
    studio.close(window)?;

    let (mut studio, _) = Studio::open(&folder.path().join("broken"), &out, false)?;
    let (_page, window) = studio.window(WINDOW)?;
    studio.shoot(window, "unavailable")?;
    studio.close(window)?;
    Ok(())
}

/// The voice in several channels, in the Mixer and on the page Voice Changer: with shortcuts, and narrow.
fn voice_changer(studio: &mut Studio) -> Result<()> {
    // Before the page is there, as its switches would be seen halfway.
    let services = studio.app.services.clone();
    let voice = &services.voice;
    voice.choose("Demon")?;
    for name in ["Soundboard", "Voice Chat"] {
        let ChainTarget::Channel(channel) = find_channel(&services, name)? else {
            return Err("a mix".into());
        };
        voice.set_on(channel, true)?;
    }
    // That of the Mixer, whose strips have the button.
    let (_page, window) = studio.window(WINDOW)?;
    studio.shoot(window, "voices")?;
    studio.close(window)?;
    let (_page, window) = studio.window_at::<VoiceChangerPage>(WINDOW)?;
    studio.shoot(window, "voice-changer")?;
    bind_voices(&services)?;
    // A computer that builds something else meanwhile may not keep up, which is not what this shows.
    services.diagnostics.clear(ServiceId::Audio, "voice-load");
    studio.shoot(window, "voice-changer-shortcuts")?;
    studio.close(window)?;
    let (_page, window) = studio.window_at::<VoiceChangerPage>(size(px(406.0), px(720.0)))?;
    studio.shoot(window, "voice-changer-narrow")?;
    studio.close(window)?;
    // The other pictures have the voice on the microphone alone.
    voice.off()?;
    voice.choose("Demon")?;
    for (id, _) in voice.channels() {
        if !voice.microphones().iter().any(|(own, _)| *own == id) {
            voice.set_on(id, false)?;
        }
    }
    Ok(())
}

/// The applications and the rules on the page App Router.
/// Windows, where the devices of the deck are cables of other products: one that is known and converts, one
/// that the user has marked, VoiceMeeter, and one that is gone. Then the details of an output that breaks up.
fn cables(folder: &Path, out: &Path) -> Result<()> {
    let system = FakeSound::default();
    system.forbid_devices();
    let input = "CABLE Input (VB-Audio Virtual Cable)";
    let input = system.plug_in_output("cable-input", input);
    system.set_format(input, AudioFormat::new(44_100, 2));
    system.plug_in_microphone("cable-output", "CABLE Output (VB-Audio Virtual Cable)");
    system.plug_in_output("vm-in", "Voicemeeter Input (VB-Audio Voicemeeter VAIO)");
    system.plug_in_microphone("vm-out", "Voicemeeter Output (VB-Audio Voicemeeter VAIO)");
    system.plug_in_output("play", "Line Out (Other Cable)");
    system.plug_in_microphone("record", "Line In (Other Cable)");
    let mut studio = Studio::with(folder, out, &system, || Ok(Box::new(FakeAudio)))?;
    let pair = |output: &str, input: &str| CablePair {
        output: output.into(),
        input: input.into(),
    };
    (studio.app.services.settings).update(|routing: &mut RoutingConfig| {
        routing.marked_cables = vec![
            pair("Line Out (Other Cable)", "Line In (Other Cable)"),
            pair("Virtual Out", "Virtual In"),
        ];
        let music = DeviceRef::Channel("music".into());
        routing.rules = vec![RoutingRule::playback("Spotify", music)];
    })?;
    for (size, name) in [
        (size(WINDOW.width, px(1240.0)), "app-router-cables"),
        (size(px(406.0), px(1640.0)), "app-router-narrow-cables"),
    ] {
        let (page, window) = studio.window_at::<AppRouterPage>(size)?;
        page.update(&mut studio.cx, |page, cx| page.show(View::Apps, cx));
        studio.shoot(window, name)?;
        studio.close(window)?;
    }
    let (page, window) = studio.window(WINDOW)?;
    studio.wait(Duration::from_millis(500));
    let mixer = studio.app.services.audio.mixer()?;
    let mut status = mixer.stream_status(Endpoint::Mix(MixId::Monitor));
    let channels = page.read_with(&studio.cx, |page, _| page.channels().clone());
    channels.update(&mut studio.cx, |channels, cx| {
        channels.set_live(false, cx);
        let monitor = channels.masters()[0].read(cx).status().clone();
        monitor.update(cx, |view, cx| {
            let start = Instant::now();
            for second in 0..2 {
                status.underruns += 5;
                view.show(&status, &[], start + Duration::from_secs(second), cx);
            }
            view.open(cx);
        });
    });
    studio.shoot(window, "device-details")?;
    studio.close(window)
}

fn rules(folder: &Path, out: &Path) -> Result<()> {
    let system = FakeSound::with_links();
    let mut studio = Studio::with(folder, out, &system, || {
        Ok(Box::new(RoutesAudio::default()))
    })?;
    let to = |id: &str| DeviceRef::Channel(id.into());
    let title = |pattern: &str, device| {
        RoutingRule::playback(pattern, device).with_field(MatchField::Media)
    };
    let off = RoutingRule {
        enabled: false,
        ..RoutingRule::playback("Minecraft*", to("game"))
    };
    let list = vec![
        title("*soundcloud*", to("music")),
        RoutingRule::playback("Celeste", to("game")),
        RoutingRule::playback("Spotify", to("music")),
        RoutingRule::playback("Firefox", to("browser")),
        off,
        RoutingRule::playback("celeste", to("music")),
        RoutingRule::playback("Alarm Clock", DeviceRef::Default),
        RoutingRule::recording("*discord*", DeviceRef::Microphone),
        RoutingRule::playback("Steam", to("game")).with_children(),
        RoutingRule::playback("Game", to("game")).with_field(MatchField::Role),
    ];
    let services = studio.app.services.clone();
    services
        .settings
        .update(|routing: &mut RoutingConfig| routing.rules = list)?;
    // The question whether the default rules are wanted, as somebody with a mixer sees it.
    let ask = |routing: &mut RoutingConfig| routing.default_rules.enabled = None;
    services.settings.update(ask)?;
    system.play("Spotify");
    let song = system.play("Firefox");
    system.title(song, "Night Drive | SoundCloud");
    let news = system.play("Firefox");
    system.title(news, "News - YouTube");
    let steam = system.start_program("steam", None);
    let game = system.start_program("PEAK.exe", Some(steam));
    system.play_from(game, "PEAK.exe");
    let video = system.play("VLC");
    system.record("Discord");
    studio.wait(Duration::from_millis(500));
    services
        .routing
        .with_router(|router| router.move_stream(video, Some(&DeviceRef::Stream)))??;

    let tall = size(WINDOW.width, px(1240.0));
    let narrow = size(px(406.0), px(1240.0));
    for (size, names) in [
        (
            tall,
            [
                "app-router-apps",
                "app-router-rules",
                "app-router-rules-edit",
            ],
        ),
        (
            narrow,
            [
                "app-router-narrow-apps",
                "app-router-narrow-rules",
                "app-router-narrow-rules-edit",
            ],
        ),
    ] {
        let (page, window) = studio.window_at::<AppRouterPage>(size)?;
        page.update(&mut studio.cx, |page, cx| page.show(View::Apps, cx));
        studio.shoot(window, names[0])?;
        let answer = |routing: &mut RoutingConfig| routing.default_rules.enabled = Some(true);
        services.settings.update(answer)?;
        studio.wait(Duration::from_millis(500));
        let view = page.read_with(&studio.cx, |page, _| page.apps().clone());
        // The devices of these are open then.
        for index in [2, 8] {
            studio.cx.update_window(window, |_, window, cx| {
                view.update(cx, |view, cx| {
                    view.show_rule(RuleOwner::User(index), window, cx)
                });
            })?;
        }
        studio.shoot(window, names[1])?;
        studio.cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.edit(RuleOwner::User(8), window, cx));
        })?;
        studio.shoot(window, names[2])?;
        studio.close(window)?;
        services.settings.update(ask)?;
    }
    // Those for games, before anybody has decided.
    let (page, window) = studio.window_at::<AppRouterPage>(tall)?;
    page.update(&mut studio.cx, |page, cx| page.show(View::Apps, cx));
    let view = page.read_with(&studio.cx, |page, _| page.apps().clone());
    studio.wait(Duration::from_millis(500));
    studio.cx.update_window(window, |_, window, cx| {
        let steam = RuleOwner::Default("game.steam");
        view.update(cx, |view, cx| view.show_rule(steam, window, cx));
    })?;
    studio.shoot(window, "app-router-defaults-off")?;
    studio.close(window)?;
    let answer = |routing: &mut RoutingConfig| routing.default_rules.enabled = Some(true);
    services.settings.update(answer)?;
    studio.wear(Accent::Orange, Theme::Light, 1.0)?;
    let (page, window) = studio.window_at::<AppRouterPage>(tall)?;
    page.update(&mut studio.cx, |page, cx| page.show(View::Apps, cx));
    let view = page.read_with(&studio.cx, |page, _| page.apps().clone());
    studio.wait(Duration::from_millis(500));
    studio.cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.show_rule(RuleOwner::User(2), window, cx)
        });
    })?;
    studio.shoot(window, "app-router-rules-light")?;
    studio.close(window)
}

/// The view of the routes: empty, while a route is made, and with one in each state.
fn routes(folder: &Path, out: &Path) -> Result<()> {
    let system = FakeSound::with_links();
    let mut studio = Studio::with(folder, out, &system, || {
        Ok(Box::new(RoutesAudio::default()))
    })?;
    install(&studio.app, &folder.join("icons"))?;
    system.plug_in("Desk Speakers");
    system.play("Celeste");
    let song = system.play("Firefox");
    system.title(song, "Nocturne in E-flat major");
    let talk = system.play("Firefox");
    system.title(talk, "A talk about sound");
    system.play("Discord");
    let call = system.record("Discord");
    let app = |name: &str| AppRef {
        name: name.into(),
        binary: String::new(),
        ..AppRef::default()
    };
    let of = |name: &str| RouteSource::App {
        app: app(name),
        title: None,
    };
    let to = |name: &str| RouteDestination::App {
        app: app(name),
        keep_microphone: false,
    };

    let (page, window) = studio.window_at::<AppRouterPage>(WINDOW)?;
    studio.shoot(window, "app-router-routes-empty")?;
    let view = page.read_with(&studio.cx, |page, _| page.routes().clone());
    studio.cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.add(window, cx));
    })?;
    studio.shoot(window, "app-router-routes-add-source")?;
    let editor = view.read_with(&studio.cx, |view, _| view.editor().cloned());
    let editor = editor.ok_or("no editor")?;
    let choose = |studio: &mut Studio, end, title: &str| -> Result<()> {
        let id = editor.read_with(&studio.cx, |editor, _| {
            let offers = editor.offers();
            let sources = offers.sources.iter().map(|offer| &offer.choice);
            let destinations = offers.destinations.iter().map(|offer| &offer.choice);
            let choice = match end {
                End::Source => sources.into_iter().find(|choice| choice.title == title),
                End::Destination => destinations
                    .into_iter()
                    .find(|choice| choice.title == title),
            };
            choice.map(|choice| choice.id.clone())
        });
        let id = id.ok_or(format!("no {title}"))?;
        studio.cx.update_window(window, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.open_picker(end, false, window, cx);
                editor.choose(end, &id, window, cx);
            });
        })?;
        Ok(())
    };
    choose(&mut studio, End::Source, "Discord")?;
    studio.shoot(window, "app-router-routes-add-destination")?;
    let search = editor.read_with(&studio.cx, |editor, _| editor.picker().cloned());
    let search = search.ok_or("no list")?;
    // A program that does not run is found when it is asked for.
    studio.cx.update_window(window, |_, window, cx| {
        search.update(cx, |list, cx| list.search_for("sig", window, cx));
    })?;
    studio.shoot(window, "app-router-routes-add-search")?;
    choose(&mut studio, End::Source, "Celeste")?;
    studio.wait(Duration::from_millis(300));
    choose(&mut studio, End::Destination, "Discord")?;
    studio.shoot(window, "app-router-routes-add")?;
    editor.update(&mut studio.cx, |editor, cx| editor.save(cx));
    studio.wait(Duration::from_millis(300));

    let services = studio.app.services.clone();
    let speakers = services.routing.graph()?;
    let speakers = speakers
        .nodes
        .values()
        .find(|node| node.description == "Desk Speakers");
    let speakers = RouteDevice::of(speakers.ok_or("no speakers")?);
    let mut to_speakers = AudioRoute::new(
        "",
        of("Firefox"),
        RouteDestination::Output { device: speakers },
    );
    to_speakers.keep_audible = false;
    to_speakers.volume = 60;
    services.routes.save(to_speakers)?;
    let podcast = || RouteDestination::Microphone {
        name: "Podcast Microphone".into(),
    };
    let default_input = RouteSource::Input {
        device: RouteDevice::default(),
    };
    let mut voice = AudioRoute::new("shure-mv7-to-podcast-microphone", default_input, podcast());
    voice.name = "Podcast voice".into();
    voice.mono = true;
    services.routes.save(voice)?;
    services
        .routes
        .save(AudioRoute::new("", of("Spotify"), podcast()))?;
    // One that is off, and one that feeds back since something else has changed.
    let mut soundboard = AudioRoute::new(
        "",
        RouteSource::Deck {
            sound: DeckSound::Soundboard,
        },
        to("Discord"),
    );
    soundboard.enabled = false;
    services.routes.save(soundboard)?;
    services.settings.update(|config: &mut RoutingConfig| {
        let output = || RouteDevice::default();
        let source = RouteSource::Output { device: output() };
        let destination = RouteDestination::Output { device: output() };
        config
            .routes
            .push(AudioRoute::new("loop", source, destination));
    })?;
    studio.wait(Duration::from_millis(1500));
    studio.shoot(window, "app-router-routes")?;
    router_strip(&mut studio, window)?;
    studio.wear(Accent::Orange, Theme::Light, 1.0)?;
    studio.shoot(window, "app-router-routes-light")?;
    studio.wear(Accent::Green, Theme::Dark, 1.0)?;
    services
        .settings
        .update(|audio: &mut AudioSettings| audio.enabled = false)?;
    studio.shoot(window, "app-router-routes-off")?;
    services
        .settings
        .update(|audio: &mut AudioSettings| audio.enabled = true)?;
    studio.close(window)?;
    drop((page, view, editor));

    let (page, window) = studio.window_at::<AppRouterPage>(size(px(406.0), px(720.0)))?;
    studio.wait(Duration::from_millis(1500));
    studio.shoot(window, "app-router-routes-narrow")?;
    system.stop(call);
    let view = page.read_with(&studio.cx, |page, _| page.routes().clone());
    studio.cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.add(window, cx));
    })?;
    studio.shoot(window, "app-router-routes-narrow-add")?;
    studio.close(window)?;
    drop((page, view));

    // What is hard: many routes and applications, long names, a warning, silence, and the accent
    // that problems have too.
    system.record("Discord");
    for name in [
        "Microsoft Flight Simulator 2024 Premium Deluxe Edition",
        "Audacity",
        "Blender",
        "Hades",
        "Krita",
        "Telegram",
        "VLC",
    ] {
        system.play(name);
    }
    let quad = system.plug_in("HyperX QuadCast S USB Condenser Microphone Analog Stereo");
    let quad = services.routing.graph()?.node(quad).map(RouteDevice::of);
    let everything = RouteSource::Output {
        device: RouteDevice::default(),
    };
    let mut call = AudioRoute::new("", everything, to("Discord"));
    call.name = "Everything into the call".into();
    services.routes.save(call)?;
    let flight = of("Microsoft Flight Simulator 2024 Premium Deluxe Edition");
    let mut flight = AudioRoute::new(
        "",
        flight,
        RouteDestination::Output {
            device: quad.ok_or("no output")?,
        },
    );
    flight.muted = true;
    services.routes.save(flight)?;
    studio.wear(Accent::Red, Theme::Dark, 1.0)?;
    let (page, window) = studio.window_at::<AppRouterPage>(WINDOW)?;
    studio.wait(Duration::from_millis(1500));
    studio.shoot(window, "app-router-routes-crowded")?;
    let view = page.read_with(&studio.cx, |page, _| page.routes().clone());
    studio.cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.add(window, cx));
    })?;
    studio.shoot(window, "app-router-routes-add-crowded")?;
    studio.close(window)?;
    drop((page, view));

    studio.wear(Accent::Green, Theme::Dark, 1.0)?;
    let (_page, window) = studio.window_at::<AppRouterPage>(size(px(1920.0), px(1080.0)))?;
    studio.wait(Duration::from_millis(1500));
    studio.shoot(window, "app-router-routes-wide")?;
    studio.close(window)?;
    Ok(())
}

/// The strip that all routes have in the Mixer: standing and lying, and what the page of the routes says
/// while it is muted. `window` has that page.
fn router_strip(studio: &mut Studio, window: AnyWindowHandle) -> Result<()> {
    let routes = studio.app.services.audio.routes_channel();
    let routes = routes.ok_or("the routes have no channel")?;
    let target = ChainTarget::Channel(routes);
    studio.app.services.audio.with_chain(target, |chain| {
        chain.add(CompressorParams::default())?;
        chain.add(EffectKind::Delay.default_config())
    })??;
    // The way through them takes a moment.
    studio.wait(Duration::from_millis(3000));
    for (size, name) in [
        (WINDOW, "routes"),
        (size(px(406.0), px(1100.0)), "routes-narrow"),
    ] {
        let (_page, window) = studio.window(size)?;
        studio.wait(Duration::from_millis(1000));
        studio.shoot(window, name)?;
        studio.close(window)?;
    }
    let (page, effects) = studio.window(WINDOW)?;
    studio.open_effects(&page, effects, target)?;
    studio.wait(Duration::from_millis(1500));
    studio.shoot(effects, "routes-effects")?;
    studio.close(effects)?;
    (studio.app.services.audio).with_chain(target, |chain| chain.replace_all(&[]))??;
    let mixer = studio.app.services.audio.mixer()?;
    mixer.set_muted(routes, true)?;
    studio.wait(Duration::from_millis(300));
    studio.shoot(window, "app-router-routes-muted")?;
    mixer.set_muted(routes, false)?;
    studio.wait(Duration::from_millis(300));
    Ok(())
}

/// Installs some programs with icons of their own, and leaves one of those that play without.
fn install(app: &Headless, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let apps = [
        ("Celeste", "#5b6ee1", "M5 17 L10 7 L13 12 L15 9 L19 17 Z"),
        ("Discord", "#4c9f70", "M6 8 H18 V15 H12 L8 18 V15 H6 Z"),
        (
            "Firefox",
            "#d9653b",
            "M12 5 A7 7 0 1 0 19 12 L14 12 L12 9 Z",
        ),
        (
            "Signal",
            "#3a76f0",
            "M12 6 A6 5 0 1 0 12 16 L16 18 L15 15 A6 5 0 0 0 12 6 Z",
        ),
        (
            "Audacity",
            "#8a5bd1",
            "M6 11 H8 V13 H6 Z M10 7 H12 V17 H10 Z M14 9 H16 V15 H14 Z",
        ),
    ];
    let mut installed = Vec::new();
    for (name, color, shape) in apps {
        let file = folder.join(format!("{name}.svg"));
        let picture = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" width=\"64\" \
             height=\"64\"><rect width=\"24\" height=\"24\" rx=\"6\" fill=\"{color}\"/>\
             <path d=\"{shape}\" fill=\"#ffffff\"/></svg>"
        );
        std::fs::write(&file, picture)?;
        let program = name.to_lowercase();
        installed.push(App {
            id: format!("{program}.desktop"),
            name: name.into(),
            description: String::new(),
            keywords: Vec::new(),
            icon: Some(deck_palette::Icon::Image(file)),
            path: None,
            launch: Launch::Command(CommandLine::new(program, Vec::<String>::new())),
            actions: Vec::new(),
        });
    }
    app.install_apps(installed);
    Ok(())
}

fn find_channel(services: &Services, name: &str) -> Result<ChainTarget> {
    let channels = services.audio.config()?.channels;
    let channel = channels.iter().find(|channel| channel.name == name);
    let channel = channel.ok_or(format!("no {name}"))?;
    Ok(ChainTarget::Channel(channel.id))
}

/// Puts the applications where somebody would, and keeps one of them there.
fn route_applications(studio: &mut Studio) -> Result<()> {
    let services = studio.app.services.clone();
    studio.wait(Duration::from_millis(500));
    let graph = services
        .routing
        .with_router(|router| router.backend().graph())?;
    for (app, device) in [
        ("Spotify", DeviceRef::Channel("music".into())),
        ("Firefox", DeviceRef::Channel("browser".into())),
        ("Celeste", DeviceRef::Channel("game".into())),
        ("OBS Studio", DeviceRef::Microphone),
    ] {
        let streams = graph.nodes.values().filter(|node| node.app.name == app);
        for stream in streams.map(|node| node.id) {
            services
                .routing
                .with_router(|router| router.move_stream(stream, Some(&device)))??;
        }
    }
    services.settings.update(|routing: &mut RoutingConfig| {
        routing.rules.push(RoutingRule {
            enabled: true,
            direction: Direction::Playback,
            field: MatchField::App,
            pattern: "Spotify".into(),
            mode: RouteMode::Move,
            target: DeviceRef::Channel("music".into()),
            with_children: false,
        });
    })?;
    Ok(())
}

/// Shortcuts for some of the voices, short and long.
fn bind_voices(services: &Services) -> Result<()> {
    for (voice, shortcut) in [("Robot", "Ctrl+1"), ("Alien Queen", "Ctrl+Alt+Shift+F11")] {
        let command = VoiceChanger::command(voice);
        (services.shortcuts).bind(&command, Some(shortcut.parse()?), OnConflict::Refuse)?;
    }
    Ok(())
}

/// Twelve channels: one with a long name, one silent, one alone, and one that is too loud.
fn crowd(services: &Services) -> Result<()> {
    let mixer = services.audio.mixer()?;
    let mut names = [
        "Friends in the living room",
        "Guitar",
        "Synthesizer",
        "Line In",
    ]
    .into_iter();
    while mixer.config().channels.len() < 12 {
        let name = names.next().unwrap_or("Extra");
        mixer.add_channel(ChannelConfig::new(name, sound::tone(440.0, -20.0)))?;
    }
    for channel in mixer.config().channels {
        match channel.name.as_str() {
            "Guitar" => mixer.set_source(channel.id, sound::tone(330.0, 6.0))?,
            "Friends in the living room" => {
                // Before the others, to be seen without scrolling.
                mixer.move_channel(channel.id, 1)?;
            }
            "Game" => {
                for mix in MixId::ALL {
                    mixer.set_send_muted(channel.id, mix, true)?;
                }
            }
            _ => {}
        }
    }
    let guitar = mixer.config().channels;
    if let Some(guitar) = guitar.iter().find(|channel| channel.name == "Guitar") {
        mixer.move_channel(guitar.id, 2)?;
        mixer.set_solo(guitar.id, true)?;
    }
    Ok(())
}

/// What a frame costs while twelve channels sound.
fn measure(folder: &Path, out: &Path) -> Result<()> {
    const FRAMES: u32 = 600;
    let (mut studio, _) = Studio::open(folder, out, true)?;
    fill_mixer(&studio.app.services)?;
    let mixer = studio.app.services.audio.mixer()?;
    for number in mixer.config().channels.len()..12 {
        mixer.add_channel(ChannelConfig::new(
            format!("Extra {number}"),
            sound::tone(440.0, -20.0),
        ))?;
    }
    let (page, window) = studio.window(size(px(1320.0), px(720.0)))?;
    studio.wait(Duration::from_millis(700));
    let channels = page.read_with(&studio.cx, |page, _| page.channels().clone());
    // Its own levels from here on, so that every frame has something to move.
    channels.update(&mut studio.cx, |channels, cx| channels.set_live(false, cx));
    let ids: Vec<_> = mixer.config().channels.iter().map(|c| c.id).collect();
    println!("{} channels, {FRAMES} frames each", ids.len());
    let renders = |studio: &Studio| {
        page.read_with(&studio.cx, |page, cx| {
            let channels = channels.read(cx);
            let strips = channels.strips().iter();
            let strips = strips.map(|strip| strip.read(cx).renders).sum::<usize>();
            (page.renders, channels.renders, strips)
        })
    };
    for (what, whole) in [("only the meters", false), ("everything", true)] {
        let before = renders(&studio);
        let mut times = Vec::new();
        for frame in 0..FRAMES {
            let peak = |channel: usize| {
                let wave = (frame as f32 * 0.3 + channel as f32).sin();
                0.3 + 0.25 * wave
            };
            let level = |channel| Meter {
                peak: [peak(channel), peak(channel + 3)],
                rms: [peak(channel) * 0.6, peak(channel + 3) * 0.6],
                ..Default::default()
            };
            let levels = Arc::new(Meters {
                channels: (ids.iter().enumerate())
                    .map(|(index, id)| (*id, level(index)))
                    .collect(),
                others: Vec::new(),
                monitor: level(20),
                stream: level(21),
                microphone: level(22),
            });
            let now = Instant::now() + Duration::from_millis(33) * frame;
            let start = Instant::now();
            channels.update(&mut studio.cx, |channels, cx| {
                channels.follow(&levels, now, cx);
            });
            studio.cx.update_window(window, |_, window, cx| {
                if whole {
                    window.refresh();
                }
                window.draw(cx).clear(cx);
            })?;
            times.push(start.elapsed());
        }
        let after = renders(&studio);
        times.sort();
        let mean = times.iter().sum::<Duration>() / FRAMES;
        println!(
            "{what}: mean {mean:?}, median {:?}, 99th percentile {:?}; \
             drawn again: page {}, list {}, strips {}",
            times[times.len() / 2],
            times[times.len() * 99 / 100],
            after.0 - before.0,
            after.1 - before.1,
            after.2 - before.2,
        );
    }
    Ok(())
}

/// A chain as somebody with a microphone would build it.
fn fill_chain(services: &Services) -> Result<()> {
    let target = find_channel(services, "Microphone")?;
    let equalizer = ParametricEqParams {
        bands: vec![
            EqBand::high_pass(80.0),
            EqBand::bell(240.0, -4.0, 1.2),
            EqBand::bell(3200.0, 5.0, 0.9),
            EqBand::high_shelf(9000.0, 3.5),
        ],
        ..Default::default()
    };
    let slots: Vec<ChainSlot> = vec![
        EffectKind::NoiseSuppression.default_config().into(),
        EffectConfig::Compressor(CompressorParams {
            threshold_db: -30.0,
            ..Default::default()
        })
        .into(),
        EffectConfig::ParametricEq(equalizer).into(),
        ChainSlot {
            effect: EffectKind::DeEsser.default_config(),
            bypassed: true,
        },
        EffectKind::Limiter.default_config().into(),
    ];
    services.audio.with_chain(target, |chain| {
        for (index, slot) in slots.into_iter().enumerate() {
            chain.insert(index, slot)?;
        }
        Ok::<_, deck_dsp::ChainError>(())
    })??;
    Ok(())
}
