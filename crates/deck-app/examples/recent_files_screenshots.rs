//! Renders the recent files of the page Media and the palette to PNG files without opening a window. The files are
//! made up.
//!
//! ```sh
//! cargo run -p rizzy-deck --example recent_files_screenshots -- docs/screenshots
//! ```
//!
//! It starts itself again with a temporary folder as that of the user, so that the paths look like anybody's.

use deck_core::accent::Accent;
use deck_core::paths::Paths;
use deck_core::serde_json::json;
use deck_core::settings::{Appearance, Theme};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, ExternalPaths, FileDropEvent,
    HeadlessAppContext, Pixels, PlatformInput, Render, Size, Window, point, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::media::{MediaPage, View};
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const NARROW: Size<Pixels> = size(px(410.0), px(520.0));
const PALETTE: Size<Pixels> = size(px(750.0), px(480.0));
/// Set in the process that draws.
const HOME: &str = "RECENT_FILES_HOME";

/// The files, what they are, and how many minutes ago each was opened. The last one is gone.
const FILES: [(&str, &str, u64); 8] = [
    ("Pictures/Norway/Lake at noon.jpg", "picture", 3),
    ("Videos/Birthday.mkv", "video", 41),
    ("Pictures/Norway/Ferry.heic", "picture", 95),
    ("Music/Made Up/01 Low Tide.flac", "sound", 260),
    ("Pictures/Reactions/Slow clap.gif", "animation", 1500),
    (
        "Videos/Talks/Tides and how to read them.webm",
        "video",
        3100,
    ),
    ("Pictures/Norway/Cabin.png", "picture", 4500),
    ("Downloads/Floor plan.png", "picture", 9000),
];

fn main() -> Outcome {
    let Some(home) = std::env::var_os(HOME).map(PathBuf::from) else {
        let home = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(std::env::args_os().skip(1))
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env(HOME, home.path())
            .status()?;
        return status.success().then_some(()).ok_or("it failed".into());
    };
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = home.join("deck");
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let mut files = Vec::new();
    for (index, (name, kind, minutes)) in FILES.into_iter().enumerate() {
        let path = home.join(name);
        if index + 1 < FILES.len() {
            std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
            std::fs::write(&path, "")?;
        }
        let opened = now - minutes * 60_000;
        files.push(json!({ "path": path, "kind": kind, "opened_unix_ms": opened }));
    }
    let paths = Paths::with_root(&folder);
    paths.create_all()?;
    let list = json!({ "files": files }).to_string();
    std::fs::write(paths.state_dir.join("recent-files.json"), list)?;

    let headless = Headless::start(&folder)?;
    let settings = headless.services.settings.clone();
    let look = |theme, accent| {
        settings.update::<Appearance>(|it| {
            (it.theme, it.accent, it.glass) = (theme, accent, false);
        })
    };
    look(Theme::Dark, Accent::Green)?;
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));

    let window = media(&mut cx, WINDOW)?;
    save(&mut cx, window, &out, "media-files")?;
    let window = media(&mut cx, WINDOW)?;
    cx.update_window(window, |_, window, cx| {
        window.right_click(("recent-file", 1_usize), cx);
    })?;
    save(&mut cx, window, &out, "media-files-menu")?;
    let window = media(&mut cx, NARROW)?;
    save(&mut cx, window, &out, "media-files-narrow")?;
    let mut palette = None;
    let window = open(&mut cx, PALETTE, |window, cx| {
        let view = PaletteView::new(window, cx);
        view.focus(window, cx);
        palette = Some(cx.entity());
        view
    })?;
    let palette = palette.ok_or("no palette")?;
    cx.update_window(window, |_, window, cx| {
        palette.update(cx, |view, cx| view.set_query("norway", window, cx));
    })?;
    save(&mut cx, window, &out, "palette-recent-files")?;
    look(Theme::Light, Accent::Blue)?;
    cx.run_until_parked();
    let window = media(&mut cx, WINDOW)?;
    save(&mut cx, window, &out, "media-files-light")?;
    look(Theme::Dark, Accent::Green)?;
    cx.run_until_parked();
    let window = media(&mut cx, WINDOW)?;
    let position = point(px(600.0), px(400.0));
    let paths = ExternalPaths(vec![home.join(FILES[0].0)].into());
    for event in [
        FileDropEvent::Entered { position, paths },
        FileDropEvent::Pending { position },
    ] {
        cx.update_window(window, |_, window, cx| {
            window.dispatch_event(PlatformInput::FileDrop(event), cx);
        })?;
    }
    save(&mut cx, window, &out, "media-drop")
}

/// The main window with the recent files.
fn media(cx: &mut HeadlessAppContext, size: Size<Pixels>) -> Outcome<AnyWindowHandle> {
    let entry = pages::find("media").ok_or("no such page")?;
    let mut main = None;
    let window = open(cx, size, |window, cx| {
        main = Some(cx.entity());
        MainWindow::new(entry, window, cx)
    })?;
    let main = main.ok_or("no window")?;
    cx.update_window(window, |_, window, cx| {
        let page = main.read(cx).current_view();
        if let Some(Ok(page)) = page.map(|page| page.downcast::<MediaPage>()) {
            page.update(cx, |page, cx| page.show(View::Files, window, cx));
        }
    })?;
    settle(cx, window)?;
    Ok(window)
}

fn open<V: Render>(
    cx: &mut HeadlessAppContext,
    size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
) -> Outcome<AnyWindowHandle> {
    let window = cx.open_window(size, |window, cx: &mut App| {
        let view = cx.new(|cx| build(window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    Ok(window.into())
}

/// Lets what other threads do arrive.
fn settle(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Outcome {
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
    }
    Ok(())
}

fn save(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path, name: &str) -> Outcome {
    settle(cx, window)?;
    let path = out.join(format!("{name}.png"));
    cx.capture_screenshot(window)?.save(&path)?;
    println!("{}", path.display());
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}
