//! Renders the recognition of a song and the settings about it to PNG files without opening a window. Shazam,
//! the sound and the cover are pretended, and nothing is asked over the network.
//!
//! ```sh
//! cargo run -p rizzy-deck --example songs_screenshots -- docs/screenshots
//! ```
//!
//! Another argument is a part of the names of the images to make.

use deck_core::accent::Accent;
use deck_core::media::SourceKind;
use deck_core::paths::Paths;
use deck_core::settings::{Appearance, Theme};
use deck_songs::service::QUESTION_VERSION;
use deck_songs::{History, MusicProvider, ServiceError, Song, SongSettings, fake};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, HeadlessAppContext, Pixels, Size, Window, px, size,
};
use rizzy_deck::app;
use rizzy_deck::assets::Assets;
use rizzy_deck::pages;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{Request, Services, SongJob};
use rizzy_deck::shell::{self, MainWindow};
use rizzy_deck::songs::SongView;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const FRAME: Duration = Duration::from_millis(20);
const WINDOW: Size<Pixels> = size(px(1080.0), px(800.0));
const NARROW: Size<Pixels> = size(px(520.0), px(900.0));
const SMALL: Size<Pixels> = size(px(560.0), px(620.0));

fn main() -> Outcome {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    remember(folder.path())?;
    let headless = Headless::start(folder.path())?;
    let settings = headless.services.settings.clone();
    let look = |theme, accent| {
        settings.update::<Appearance>(|it| {
            (it.theme, it.accent, it.glass) = (theme, accent, false);
        })
    };
    look(Theme::Dark, Accent::Green)?;
    settings.update::<SongSettings>(|songs| {
        let radio = MusicProvider {
            icon: Some("radio".into()),
            ..MusicProvider::new("radio", "My radio", "https://example.com/find?q={query}")
        };
        let broken = MusicProvider::new("shop", "Record shop", "https://example.com/records");
        songs.providers = vec![radio, broken];
        songs.move_to("radio", 2);
        songs.switch("youtube", false);
    })?;
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));

    let songs = &headless.songs;
    let service = headless.services.songs.clone();
    popup(&mut cx, &out, "song-question", &[], |_| service.ask_only())?;
    settings.update::<SongSettings>(|songs| songs.answer(QUESTION_VERSION, true))?;
    songs.put_picture(cover()?);
    songs.know(fake::song());
    let begin = |_: &mut App| {
        service.recognize(SongJob::default());
    };
    // Stops before the first request.
    songs.take_time(true);
    popup(&mut cx, &out, "song-listening", &[], begin)?;
    songs.take_time(false);
    growing(&mut cx, &out, &headless, begin)?;
    songs.advance(Duration::from_secs(60));
    songs.know(fake::song());
    popup(&mut cx, &out, "song-found", &[], begin)?;
    let actions = &[rizzy_deck::mod_key!("k")];
    songs.know(fake::song());
    popup(&mut cx, &out, "song-found-actions", actions, begin)?;
    songs.answer([Err(ServiceError::Offline("x".into()))]);
    popup(&mut cx, &out, "song-offline", &[], begin)?;

    for (index, (_, artist, _, hue, _)) in HEARD.iter().enumerate() {
        if let Some(hue) = hue {
            songs.put_picture_at(&address(index, artist), rings(*hue)?);
        }
    }
    let service_now = headless.services.songs.clone();
    history(&mut cx, &out, "songs-page", WINDOW, |_, _| {})?;
    history(&mut cx, &out, "songs-page-menu", WINDOW, |window, cx| {
        window.right_click(("song", 2usize), cx);
    })?;
    let find = |_: &mut Window, _: &mut App| {
        songs.know(fake::song());
        service_now.recognize(SongJob::default());
    };
    history(&mut cx, &out, "songs-page-found", WINDOW, find)?;
    history(&mut cx, &out, "songs-page-narrow", SMALL, find)?;
    songs.take_time(true);
    history(&mut cx, &out, "songs-page-listening", WINDOW, find)?;
    songs.take_time(false);

    page(&mut cx, &out, "songs-providers", WINDOW, |_, _| {})?;
    page(
        &mut cx,
        &out,
        "songs-provider-menu",
        WINDOW,
        |window, cx| {
            window.right_click("provider-row-radio", cx);
        },
    )?;
    let edit = |window: &mut Window, cx: &mut App| {
        window.click("provider-radio", cx);
        window.render_frame(cx);
        window.press("enter", cx);
    };
    page(&mut cx, &out, "songs-provider-form", WINDOW, edit)?;
    page(&mut cx, &out, "songs-providers-narrow", NARROW, edit)?;
    look(Theme::Light, Accent::Blue)?;
    cx.run_until_parked();
    songs.know(fake::song());
    popup(&mut cx, &out, "song-found-light", &[], begin)?;
    history(&mut cx, &out, "songs-page-light", WINDOW, |_, _| {})?;
    page(&mut cx, &out, "songs-providers-light", WINDOW, |_, _| {})
}

/// Whether the image was asked for.
fn is_wanted(name: &str) -> bool {
    std::env::args()
        .nth(2)
        .is_none_or(|part| name.contains(&part))
}

/// A made-up cover: a boat of paper on the sea in the evening.
fn cover() -> Outcome<Vec<u8>> {
    const SIDE: u32 = 400;
    let picture = image::RgbImage::from_fn(SIDE, SIDE, |x, y| {
        let (x, y) = (x as f32 / SIDE as f32, y as f32 / SIDE as f32);
        let wave = 0.68 + 0.012 * (x * 25.0).sin();
        let side = (x - 0.5).abs();
        let is_sail = y > 0.3 && y < 0.58 && side < (y - 0.3) * 0.7;
        let is_hull = (0.58..0.7).contains(&y) && side < 0.34 - (y - 0.58) * 1.2;
        let sun = (x - 0.76).hypot(y - 0.24) < 0.08;
        image::Rgb(match () {
            () if y > wave => [24, 66, 92],
            () if is_sail => [245, 240, 228],
            () if is_hull => [222, 212, 194],
            () if sun => [255, 214, 140],
            () => [230 - (y * 60.0) as u8, 120 + (y * 60.0) as u8, 96],
        })
    });
    let mut file = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut file, image::ImageFormat::Jpeg)?;
    Ok(file.into_inner())
}

/// Made-up songs: title, artist, album, the color of the cover if there is one, and how many hours ago.
const HEARD: [(&str, &str, &str, Option<f32>, u64); 9] = [
    ("Harbour Lights", "The Example", "Tides", Some(0.55), 0),
    ("Nine Doors", "Ada Quill", "Rooms", Some(0.05), 1),
    ("Slow Copper", "Nobody & Sons", "", None, 2),
    ("Glass Orchard", "Ada Quill", "Rooms", Some(0.3), 26),
    ("Winter Ferry", "The Example", "Tides", Some(0.62), 27),
    (
        "Paper Moon Station",
        "Ines Marlow",
        "Night Trains",
        Some(0.75),
        28,
    ),
    ("Low Sun", "Field Notes", "Long Way", Some(0.12), 75),
    (
        "Seven Umbrellas",
        "Ines Marlow",
        "Night Trains",
        Some(0.9),
        76,
    ),
    (
        "Kitchen Radio",
        "Nobody & Sons",
        "Small Hours",
        Some(0.45),
        77,
    ),
];

fn address(index: usize, artist: &str) -> String {
    let artist = artist.to_lowercase().replace([' ', '&'], "-");
    format!("https://images.example.com/{artist}-{index}.jpg")
}

/// Writes a history with them.
fn remember(folder: &Path) -> Outcome {
    let folder = Paths::with_root(folder).data_dir.join("songs");
    let mut history = History::open(folder, true, 500).history;
    let now = SystemTime::now();
    for (index, (title, artist, album, hue, hours)) in HEARD.iter().enumerate().rev() {
        let mut song = Song::new(*title, *artist);
        song.album = (!album.is_empty()).then(|| (*album).to_owned());
        song.year = (!album.is_empty()).then(|| "2026".to_owned());
        song.pictures.cover = hue.map(|_| address(index, artist));
        let source = match index % 4 {
            2 => SourceKind::Microphone,
            _ => SourceKind::SystemAudio,
        };
        let time = now - Duration::from_secs(hours * 3600 + 60 * index as u64);
        history.add(song, source, time).1?;
    }
    Ok(())
}

/// A made-up cover: rings of one color.
fn rings(hue: f32) -> Outcome<Vec<u8>> {
    let color = |light: f32| {
        let part = |offset: f32| {
            let wave = ((hue + offset) * std::f32::consts::TAU).cos();
            ((light + 0.25 * wave) * 255.0).clamp(0.0, 255.0) as u8
        };
        image::Rgb([part(0.0), part(0.67), part(0.33)])
    };
    let picture = image::RgbImage::from_fn(200, 200, |x, y| {
        let far = (x as f32 - 70.0).hypot(y as f32 - 130.0);
        color(0.3 + 0.1 * (far / 28.0).floor() % 0.5)
    });
    let mut file = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut file, image::ImageFormat::Png)?;
    Ok(file.into_inner())
}

/// The window in which a song is recognized, after `begin`.
fn popup(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    keys: &[&str],
    begin: impl FnOnce(&mut App),
) -> Outcome {
    if !is_wanted(name) {
        return Ok(());
    }
    let window = open_popup(cx, begin)?;
    frames(cx, window, 150)?;
    for key in keys {
        cx.update_window(window, |_, window, cx| window.press(key, cx))?;
        frames(cx, window, 75)?;
    }
    save_popup(cx, window, out, name)
}

/// The same window while the bar becomes the card.
fn growing(
    cx: &mut HeadlessAppContext,
    out: &Path,
    headless: &Headless,
    begin: impl FnOnce(&mut App),
) -> Outcome {
    let name = "song-growing";
    if !is_wanted(name) {
        return Ok(());
    }
    // The song before, so that its cover is known.
    let window = open_popup(cx, |cx| begin(cx))?;
    frames(cx, window, 75)?;
    headless.songs.advance(Duration::from_secs(60));
    headless.songs.know(fake::song());
    let gate = headless.songs.hold();
    let songs = &headless.services.songs;
    songs.listen_to(String::new());
    frames(cx, window, 75)?;
    drop(gate);
    while songs.is_running() {
        std::thread::sleep(FRAME);
    }
    frames(cx, window, 5)?;
    save_popup(cx, window, out, name)
}

fn open_popup(
    cx: &mut HeadlessAppContext,
    begin: impl FnOnce(&mut App),
) -> Outcome<AnyWindowHandle> {
    cx.update(begin);
    // The window of the application itself: a result that is in none becomes a notification.
    cx.update(shell::show_songs);
    cx.run_until_parked();
    let window = cx.update(|cx| {
        let mut windows = cx.windows().into_iter();
        windows.find(|window| {
            let root = window.downcast::<Root>();
            let root = root.and_then(|root| root.read(cx).ok());
            root.is_some_and(|root| root.view().clone().downcast::<SongView>().is_ok())
        })
    });
    let window = window.ok_or("no window")?;
    cx.update_window(window, |_, window, _| window.activate_window())?;
    Ok(window)
}

/// Draws this many frames, and lets what other threads do arrive.
fn frames(cx: &mut HeadlessAppContext, window: AnyWindowHandle, count: usize) -> Outcome {
    for _ in 0..count {
        std::thread::sleep(FRAME);
        // What moves goes by it.
        cx.advance_clock(FRAME);
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            // The desktop would tell of a new size by itself.
            window.bounds_changed(cx);
            window.render_frame(cx);
        })?;
    }
    Ok(())
}

/// Takes the picture and closes the window.
fn save_popup(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    out: &Path,
    name: &str,
) -> Outcome {
    // At the size that it asked for last.
    cx.update_window(window, |_, window, cx| {
        window.bounds_changed(cx);
        window.render_frame(cx);
    })?;
    let path = out.join(format!("{name}.png"));
    cx.capture_screenshot(window)?.save(&path)?;
    cx.update(|cx| {
        Services::global(cx).songs.cancel();
        Services::global(cx).request(Request::HideAll);
    });
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    println!("{}", path.display());
    Ok(())
}

/// The page Songs.
fn history(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    act: impl FnOnce(&mut Window, &mut App),
) -> Outcome {
    open(cx, out, name, "songs", size, act)
}

/// The settings about songs.
fn page(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    act: impl FnOnce(&mut Window, &mut App),
) -> Outcome {
    open(cx, out, name, "settings", size, act)
}

fn open(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    id: &str,
    size: Size<Pixels>,
    act: impl FnOnce(&mut Window, &mut App),
) -> Outcome {
    if !is_wanted(name) {
        return Ok(());
    }
    let entry = pages::find(id).ok_or("no such page")?;
    let mut main = None;
    let window = cx.open_window(size, |window, cx: &mut App| {
        let view = cx.new(|cx| MainWindow::new(entry, window, cx));
        main = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    let (main, window) = (main.ok_or("no window")?, window.into());
    let settle = |cx: &mut HeadlessAppContext| -> Outcome {
        // Lets what other threads do arrive.
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        }
        Ok(())
    };
    cx.update_window(window, |_, window, cx| {
        let page = main.read(cx).current_view();
        if let Some(Ok(page)) = page.map(|page| page.downcast::<SettingsPage>()) {
            page.update(cx, |page, cx| page.show_section("songs", window, cx));
        }
    })?;
    settle(cx)?;
    cx.update_window(window, |_, window, cx| act(window, cx))?;
    settle(cx)?;
    let path = out.join(format!("{name}.png"));
    cx.capture_screenshot(window)?.save(&path)?;
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    println!("{}", path.display());
    Ok(())
}
