//! Renders the soundboard to PNG files without opening a window or a device.
//!
//! ```sh
//! cargo run -p rizzy-deck --example soundboard_screenshots -- docs/screenshots
//! ```
//!
//! The page is the application's own, over running services with stand-ins for the devices. The
//! sounds are made here, so that there are waveforms to see.

#[path = "../tests/support/sound.rs"]
mod sound;

use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
use deck_soundboard::{PlayMode, Sound, SoundIcon, SoundId, Soundboard};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, MouseButton, Pixels,
    SharedString, Size, point, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::{self, Page as _, soundboard::SoundboardPage};
use rizzy_deck::services::headless::{FakeSound, Headless};
use rizzy_deck::services::{Backends, Services};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, mod_key};
use std::error::Error;
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Done = Result<(), Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
/// High enough for all there is to set on a sound.
const HIGH: Size<Pixels> = size(px(1080.0), px(1000.0));
const SMALLEST: Size<Pixels> = size(px(820.0), px(520.0));

/// Name, picture, color, seconds, shortcut, mode.
type Pad = (
    &'static str,
    &'static str,
    &'static str,
    f32,
    &'static str,
    PlayMode,
);

const STREAM: [Pad; 14] = [
    (
        "Air horn",
        "📣",
        "#e5484d",
        1.8,
        "Ctrl+Alt+1",
        PlayMode::Restart,
    ),
    ("Rimshot", "🥁", "", 0.9, "Ctrl+Alt+2", PlayMode::Overlap),
    (
        "Sad trombone",
        "🎺",
        "#3e63dd",
        4.2,
        "Ctrl+Alt+3",
        PlayMode::Toggle,
    ),
    ("Applause", "👏", "", 7.5, "Ctrl+Alt+4", PlayMode::Toggle),
    ("Crickets", "", "", 12.0, "", PlayMode::Toggle),
    ("Drum roll", "🥁", "", 5.6, "F13", PlayMode::Hold),
    ("Level up", "🎉", "#30a46c", 1.4, "", PlayMode::Overlap),
    (
        "Dramatic chipmunk stares into the camera",
        "🐿️",
        "",
        5.1,
        "",
        PlayMode::Restart,
    ),
    ("Record scratch", "", "", 1.1, "", PlayMode::Overlap),
    (
        "Intro music",
        "🎵",
        "#8e4ec6",
        94.0,
        "Ctrl+Shift+Alt+I",
        PlayMode::Toggle,
    ),
    ("Door bell", "🔔", "", 2.0, "", PlayMode::Overlap),
    ("Vine boom", "💥", "", 1.6, "F14", PlayMode::Overlap),
    ("Quack", "🦆", "#f5d90a", 0.4, "", PlayMode::Overlap),
    ("Rain", "", "", 60.0, "", PlayMode::Toggle),
];
const GAMES: [Pad; 3] = [
    ("Victory horns", "🎺", "", 6.0, "", PlayMode::Toggle),
    ("Respawn", "👻", "#ffffff", 1.2, "", PlayMode::Overlap),
    ("Horn section", "", "#000000", 3.0, "", PlayMode::Overlap),
];

fn main() -> Done {
    let out = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .unwrap_or_else(|| "docs/screenshots".into()),
    );
    std::fs::create_dir_all(&out)?;
    empty_and_full(&out)?;
    broken(&out)
}

/// A headless application over these services.
fn application(app: &Headless) -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    // The services have threads of their own.
    cx.allow_parking();
    let (services, requests) = (app.services.clone(), app.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));
    cx
}

fn wear(cx: &mut HeadlessAppContext, theme: Theme, accent: Accent, ui_scale: f64) -> Done {
    let settings = cx.update(|cx| Services::global(cx).settings.clone());
    settings.set(&Appearance {
        theme,
        accent,
        ui_scale,
        glass: false,
        ..Default::default()
    })?;
    cx.run_until_parked();
    Ok(())
}

fn empty_and_full(out: &Path) -> Done {
    let folder = tempfile::tempdir()?;
    let mut app = Headless::prepare(folder.path())?;
    let backends = Backends {
        routing: Some(Arc::new(|| Ok(Arc::new(FakeSound::default())))),
        // With outputs, or the page would say that nobody hears anything.
        audio: Some(Arc::new(|| Ok(Box::new(sound::FakeAudio)))),
        ..app.backends()
    };
    app.run(backends)?;
    let mut cx = application(&app);
    let cx = &mut cx;
    wear(cx, Theme::Dark, Accent::Green, 1.0)?;

    let mut shot = Shot::open(cx, WINDOW)?;
    shot.save(cx, out, "soundboard-empty")?;

    let pad = app.services.soundboard.pad()?;
    fill(&pad, &folder.path().join("files"))?;
    let find = |name: &str| -> Result<SoundId, Box<dyn Error>> {
        let id = pad.library(|library| {
            let mut sounds = library.sounds();
            sounds
                .find(|(_, sound)| sound.name == name)
                .map(|(_, sound)| sound.id.clone())
        });
        Ok(id.ok_or("no such sound")?)
    };
    for name in ["Applause", "Intro music", "Rain"] {
        pad.trigger(&find(name)?)?;
    }
    std::thread::sleep(Duration::from_millis(1500));
    pad.trigger(&find("Air horn")?)?;
    std::thread::sleep(Duration::from_millis(500));
    shot.press(cx, &["right", "right"])?;
    shot.save(cx, out, "soundboard-boards")?;

    let trombone = find("Sad trombone")?;
    shot.page
        .update_in_window(cx, shot.window, |page, window, cx| {
            page.open_details(&trombone, window, cx);
        })?;
    pad.stop_all();
    wear(cx, Theme::Dark, Accent::Purple, 1.0)?;
    pad.trigger(&trombone)?;
    std::thread::sleep(Duration::from_millis(1300));
    shot.save(cx, out, "soundboard-second-accent")?;
    wear(cx, Theme::Light, Accent::Blue, 1.0)?;
    shot.save(cx, out, "soundboard-light")?;
    pad.stop_all();
    wear(cx, Theme::Dark, Accent::Green, 1.0)?;

    shot.press(cx, &["escape", "escape", mod_key!("f"), "h", "o", "r", "n"])?;
    shot.save(cx, out, "soundboard-search")?;
    shot.press(cx, &["escape", mod_key!("f"), "f", "a", "i", "l"])?;
    shot.save(cx, out, "soundboard-tag-search")?;
    shot.press(cx, &["escape"])?;

    // More pads in a row than there is room for, with keys of any length.
    let stream = pad.library(|library| library.current_board().id.clone());
    pad.edit_library(|library| library.update_board(&stream, |board| board.columns = Some(8)))?;
    pad.trigger(&find("Quack")?)?;
    pad.trigger(&find("Rain")?)?;
    app.services
        .settings
        .set_value("soundboard.microphone_volume", 0.6)?;
    std::thread::sleep(Duration::from_millis(600));
    let (from, to) = (find("Sad trombone")?, find("Door bell")?);
    cx.update_window(shot.window, |_, window, cx| {
        window.render_frame(cx);
        let from = window.find(SharedString::from(format!("sound-{from}")));
        let to = window.find(SharedString::from(format!("sound-{to}")));
        let to = to.bounds().origin + point(px(8.0), px(20.0));
        window.pointer_down(from.bounds().center(), MouseButton::Left, cx);
        window.pointer_move(to, Some(MouseButton::Left), cx);
        window.pointer_move(to, Some(MouseButton::Left), cx);
    })?;
    shot.save(cx, out, "soundboard-dense")?;
    cx.update_window(shot.window, |_, window, cx| {
        window.pointer_up(point(px(700.0), px(600.0)), MouseButton::Left, cx);
    })?;
    pad.stop_all();
    pad.edit_library(|library| library.update_board(&stream, |board| board.columns = None))?;

    app.services.settings.set_value("audio.enabled", false)?;
    shot.save(cx, out, "soundboard-mixer-off")?;
    app.services.settings.set_value("audio.enabled", true)?;
    shot.wait(cx)?;

    let bad = folder.path().join("files/Voice memo.mp3");
    std::fs::write(&bad, "this is not a sound")?;
    let gone = folder.path().join("files/Moved away.wav");
    shot.page.update_in_window(cx, shot.window, |page, _, cx| {
        page.import(vec![bad, gone], cx);
    })?;
    shot.save(cx, out, "soundboard-import")?;
    shot.click(cx, "dismiss-import")?;
    // Somebody has switched the microphone off in the mixer.
    let mixer = app.services.audio.mixer()?;
    let calls = app.services.audio.soundboard_channel();
    let calls = calls.ok_or("no channel for calls")?;
    mixer.set_send_muted(calls, deck_audio::MixId::Microphone, true)?;
    shot.wait(cx)?;
    shot.click(cx, "microphone-why")?;
    shot.save(cx, out, "soundboard-microphone")?;
    shot.press(cx, &["escape"])?;
    shot.page
        .update_in_window(cx, shot.window, |page, window, cx| {
            page.initial_focus()
                .unwrap_or_else(|| cx.focus_handle())
                .focus(window, cx);
        })?;
    shot.press(cx, &["home", "delete"])?;
    shot.save(cx, out, "soundboard-delete")?;
    shot.close(cx)?;

    let mut shot = Shot::open(cx, HIGH)?;
    shot.page
        .update_in_window(cx, shot.window, |page, window, cx| {
            page.open_details(&trombone, window, cx);
        })?;
    shot.save(cx, out, "soundboard-details")?;
    shot.click(cx, "emoji-button")?;
    shot.press(cx, &["tab", "tab", "tab", "down", "right"])?;
    shot.save(cx, out, "soundboard-emoji")?;
    shot.close(cx)?;

    let mut shot = Shot::open(cx, HIGH)?;
    shot.click(cx, "board-keys-button")?;
    shot.save(cx, out, "soundboard-keys")?;
    shot.close(cx)?;

    // The smallest window, and the largest interface in it.
    wear(cx, Theme::Dark, Accent::Green, 2.0)?;
    let mut shot = Shot::open(cx, SMALLEST)?;
    pad.trigger(&find("Applause")?)?;
    std::thread::sleep(Duration::from_millis(900));
    shot.save(cx, out, "soundboard-narrow")?;
    shot.click(cx, "volumes-button")?;
    shot.save(cx, out, "soundboard-narrow-volumes")?;
    shot.press(cx, &["escape"])?;
    shot.page
        .update_in_window(cx, shot.window, |page, window, cx| {
            page.open_details(&trombone, window, cx);
        })?;
    shot.save(cx, out, "soundboard-narrow-details")?;
    shot.close(cx)
}

/// A folder with a plain name, because pages show it. It is the same for every run, so that the pictures are.
fn plain_folder() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("rizzy-deck")
        .rand_bytes(0)
        .tempdir()
}

/// A library that cannot be read.
fn broken(out: &Path) -> Done {
    let folder = plain_folder()?;
    let mut app = Headless::prepare(folder.path())?;
    let library = app
        .services
        .paths
        .data_subdir("soundboard")?
        .join("library.json");
    std::fs::write(library, "{ this is not a library")?;
    app.run(app.backends())?;
    let mut cx = application(&app);
    let cx = &mut cx;
    wear(cx, Theme::Dark, Accent::Green, 1.0)?;
    let mut shot = Shot::open(cx, WINDOW)?;
    shot.save(cx, out, "soundboard-unavailable")?;
    shot.close(cx)
}

/// A window with the page.
struct Shot {
    window: AnyWindowHandle,
    page: Page,
}

/// The page, with a way to change it that says so when it is gone.
struct Page(Entity<SoundboardPage>);

impl Page {
    fn update_in_window(
        &self,
        cx: &mut HeadlessAppContext,
        window: AnyWindowHandle,
        change: impl FnOnce(
            &mut SoundboardPage,
            &mut gpui_kit::Window,
            &mut gpui_kit::Context<SoundboardPage>,
        ),
    ) -> Done {
        cx.update_window(window, |_, window, cx| {
            self.0.update(cx, |page, cx| change(page, window, cx));
        })?;
        Ok(())
    }
}

impl Shot {
    fn open(cx: &mut HeadlessAppContext, size: Size<Pixels>) -> Result<Self, Box<dyn Error>> {
        let entry = pages::find("soundboard").ok_or("no such page")?;
        let mut main = None;
        let window = cx.open_window(size, |window, cx| {
            let view = cx.new(|cx| MainWindow::new(entry, window, cx));
            main = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        let window = AnyWindowHandle::from(window);
        cx.update_window(window, |_, window, cx| {
            window.activate_window();
            window.render_frame(cx);
        })?;
        let main = main.ok_or("the window has no view")?;
        let page = cx.update(|cx| main.read(cx).current_view());
        let page = page.ok_or("no page is open")?.downcast::<SoundboardPage>();
        let page = Page(page.map_err(|_| "another page is open")?);
        Ok(Self { window, page })
    }

    fn press(&mut self, cx: &mut HeadlessAppContext, keys: &[&'static str]) -> Done {
        for key in keys {
            cx.update_window(self.window, |_, window, cx| window.press(key, cx))?;
            cx.run_until_parked();
        }
        Ok(())
    }

    fn click(&mut self, cx: &mut HeadlessAppContext, id: &'static str) -> Done {
        cx.update_window(self.window, |_, window, cx| window.click(id, cx))?;
        cx.run_until_parked();
        Ok(())
    }

    /// Lets threads answer, and short motions end.
    fn wait(&mut self, cx: &mut HeadlessAppContext) -> Done {
        for _ in 0..15 {
            std::thread::sleep(Duration::from_millis(20));
            cx.advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))?;
        }
        Ok(())
    }

    fn save(&mut self, cx: &mut HeadlessAppContext, out: &Path, name: &str) -> Done {
        self.wait(cx)?;
        let image = cx.capture_screenshot(self.window)?;
        image.save(out.join(format!("{name}.png")))?;
        println!("{name}");
        Ok(())
    }

    fn close(self, cx: &mut HeadlessAppContext) -> Done {
        cx.update_window(self.window, |_, window, _| window.remove_window())?;
        cx.run_until_parked();
        Ok(())
    }
}

/// Puts sounds on three boards.
fn fill(pad: &Soundboard, files: &Path) -> Done {
    std::fs::create_dir_all(files)?;
    let stream = pad.library(|library| library.current_board().id.clone());
    pad.edit_library(|library| {
        library.update_board(&stream, |board| board.name = "Stream".into())
    })?;
    add(pad, &stream, files, &STREAM)?;
    let games = pad.edit_library(|library| library.add_board("Games"))?;
    add(pad, &games, files, &GAMES)?;
    pad.edit_library(|library| {
        library.update_board(&games, |board| {
            board.icon = Some(SoundIcon::Emoji("🎮".into()));
        })?;
        library.add_board("Meetings")?;
        library.set_current_board(&stream)
    })?;
    Ok(())
}

fn add(pad: &Soundboard, board: &deck_soundboard::BoardId, files: &Path, pads: &[Pad]) -> Done {
    for (index, (name, picture, color, seconds, keys, mode)) in pads.iter().enumerate() {
        let file = files.join(format!("{name}.wav"));
        std::fs::write(&file, noise(*seconds, index))?;
        let mut added = pad.import_files(board, [&file]);
        let id = added.pop().ok_or("nothing was added")??;
        let (color, keys) = (color.parse().ok(), keys.parse().ok());
        pad.edit_library(|library| {
            library.update_sound(&id, |sound: &mut Sound| {
                sound.icon = (!picture.is_empty()).then(|| SoundIcon::Emoji((*picture).into()));
                sound.color = color;
                sound.shortcut = keys;
                sound.mode = *mode;
                if *name == "Sad trombone" {
                    sound.trim_start = Duration::from_millis(350);
                    sound.trim_end = Some(Duration::from_millis(3700));
                    sound.fade_in = Duration::from_millis(200);
                    sound.fade_out = Duration::from_millis(800);
                    sound.tags = vec!["fail".into(), "classic".into()];
                }
            })
        })?;
    }
    Ok(())
}

/// A sound file with a few notes that die away.
fn noise(seconds: f32, seed: usize) -> Vec<u8> {
    let rate = 16_000_u32;
    let frames = (seconds * rate as f32) as u32;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + frames * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((frames * 2).to_le_bytes());
    let notes = 3 + seed % 3;
    for frame in 0..frames {
        let at = frame as f32 / frames as f32 * notes as f32;
        let (note, within) = (at.floor(), at.fract());
        let loud = (within * 30.0).min(1.0) * (-within * 3.0).exp() * (0.5 + 0.12 * note);
        let time = frame as f32 / rate as f32;
        let tone = (time * TAU * (330.0 - 40.0 * note)).sin();
        let tremble = 0.75 + 0.25 * (time * TAU * 5.0).sin();
        let sample = (tone * tremble * loud * 30_000.0) as i16;
        wav.extend(sample.to_le_bytes());
    }
    wav
}
