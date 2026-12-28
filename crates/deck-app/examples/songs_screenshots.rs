//! Renders the recognition of a song and the settings about it to PNG files without opening a window. Shazam,
//! the sound and the cover are pretended, and nothing is asked over the network.
//!
//! ```sh
//! cargo run -p rizzy-deck --example songs_screenshots -- docs/screenshots
//! ```
//!
//! Another argument is a part of the names of the images to make.

use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
use deck_songs::service::QUESTION_VERSION;
use deck_songs::{MusicProvider, ServiceError, SongSettings, fake};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, HeadlessAppContext, Pixels, Size, Window, px, size};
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
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(800.0));
const NARROW: Size<Pixels> = size(px(520.0), px(900.0));

fn main() -> Outcome {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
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
    popup(&mut cx, &out, "song-found", &[], begin)?;
    let actions = &[rizzy_deck::mod_key!("k")];
    songs.know(fake::song());
    popup(&mut cx, &out, "song-found-actions", actions, begin)?;
    songs.answer([Err(ServiceError::Offline("x".into()))]);
    popup(&mut cx, &out, "song-offline", &[], begin)?;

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
    let settle = |cx: &mut HeadlessAppContext| -> Outcome {
        for _ in 0..75 {
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        }
        Ok(())
    };
    settle(cx)?;
    for key in keys {
        cx.update_window(window, |_, window, cx| window.press(key, cx))?;
        settle(cx)?;
    }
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

fn page(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    act: impl FnOnce(&mut Window, &mut App),
) -> Outcome {
    if !is_wanted(name) {
        return Ok(());
    }
    let entry = pages::find("settings").ok_or("no settings page")?;
    let mut main = None;
    let window = cx.open_window(size, |window, cx: &mut App| {
        let view = cx.new(|cx| MainWindow::new(entry, window, cx));
        main = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    let (main, window) = (main.ok_or("no window")?, window.into());
    let settle = |cx: &mut HeadlessAppContext| -> Outcome {
        // Lets what other threads do arrive.
        for _ in 0..10 {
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
