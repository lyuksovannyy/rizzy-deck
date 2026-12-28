//! Renders the settings of songs to PNG files without opening a window. Nothing is asked over the network.
//!
//! ```sh
//! cargo run -p rizzy-deck --example songs_screenshots -- docs/screenshots
//! ```

use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
use deck_songs::{MusicProvider, SongSettings};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, HeadlessAppContext, Pixels, Size, Window, px, size};
use rizzy_deck::app;
use rizzy_deck::assets::Assets;
use rizzy_deck::pages;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::MainWindow;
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
    page(&mut cx, &out, "songs-providers-light", WINDOW, |_, _| {})
}

fn page(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    act: impl FnOnce(&mut Window, &mut App),
) -> Outcome {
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
