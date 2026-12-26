//! Renders the popup and the page of the clipboard history to PNG files, without a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example clipboard_screenshots -- docs/screenshots
//! ```
//!
//! The services run over the stand-ins of [`rizzy_deck::services::headless`]: the clipboard of the
//! user is neither read nor changed.

use deck_clipboard::content::{Content, HTML, PNG, URIS};
use deck_clipboard::{Config, Engine, EntryId, HISTORY, Options};
use deck_core::accent::Accent;
use deck_core::paths::Paths;
use deck_core::settings::{Appearance, Theme};
use deck_hotkeys::{BackendAttempt, BackendKind, BackendStatus, BindingState};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, HeadlessAppContext, Pixels, Size, Window, px,
    size,
};
use image::{Rgba, RgbaImage};
use rizzy_deck::assets::Assets;
use rizzy_deck::clipboard::{HistoryView, Mode};
use rizzy_deck::pages::clipboard::{ClipboardPage, View};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, mod_key, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The popup without the shadow that is around it on Linux.
const POPUP: Size<Pixels> = size(px(860.0), px(540.0));
const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const SMALLEST: Size<Pixels> = size(px(820.0), px(1200.0));

const POEM: &str = "Meeting notes, Thursday\n\n1. The release moves to the 14th, because the \
    installer for Windows still asks for a restart.\n2. Ana writes the text for the website and \
    sends it around before Monday.\n3. We keep the old export format for one more version, and say \
    so in the notes.\n\nOpen questions\n  - Who tests the new microphone filter with a USB \
    headset?\n  - Do we need a second language for the first start?";

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let out = PathBuf::from(args.next().unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    fill(folder.path())?;
    let headless = Headless::start(folder.path())?;
    let engine = headless.services.clipboard.engine()?;

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));
    let mut studio = Studio { cx, headless, out };
    studio.wear(Theme::Dark, Accent::Green, 1.0)?;

    let press = |keys: Vec<&'static str>| {
        move |_: &Entity<HistoryView>, window: &mut Window, cx: &mut App| {
            for key in keys {
                window.press(key, cx);
                window.render_frame(cx);
            }
        }
    };
    let search = |text: &'static str| {
        move |_: &Entity<HistoryView>, window: &mut Window, cx: &mut App| window.input(text, cx)
    };
    studio.popup("clipboard-popup", POPUP, |_, _, _| {})?;
    studio.popup("clipboard-image", POPUP, press(vec!["down"]))?;
    studio.popup("clipboard-files", POPUP, press(vec!["down", "down"]))?;
    studio.popup(
        "clipboard-color",
        POPUP,
        press(vec!["down", "down", "down"]),
    )?;
    studio.popup("clipboard-pins", POPUP, press(vec!["up"]))?;
    studio.popup("clipboard-search", POPUP, search("ana"))?;
    studio.popup(
        "clipboard-actions",
        POPUP,
        press(vec![mod_key!("k"), "down"]),
    )?;
    studio.popup("clipboard-paste-as", POPUP, press(vec![mod_key!("l")]))?;
    studio.popup("clipboard-editor", POPUP, press(vec![mod_key!("e")]))?;
    studio.popup("clipboard-no-results", POPUP, search("zebra"))?;

    studio.page("clipboard-page", WINDOW, View::History, |_, _, _| {})?;
    let mark = |_: &Entity<ClipboardPage>, window: &mut Window, cx: &mut App| {
        window.press("down", cx);
        window.press("shift-down", cx);
        window.press("shift-down", cx);
    };
    studio.page("clipboard-bulk", WINDOW, View::History, mark)?;
    // All of it, without scrolling.
    let tall = size(px(1080.0), px(1560.0));
    studio.page("clipboard-settings", tall, View::Settings, |_, _, _| {})?;
    studio.page("clipboard-narrow", SMALLEST, View::History, |_, _, _| {})?;

    studio.wear(Theme::Dark, Accent::Green, 2.0)?;
    studio.page(
        "clipboard-narrow-scaled",
        SMALLEST,
        View::History,
        |_, _, _| {},
    )?;
    studio.page(
        "clipboard-settings-narrow",
        SMALLEST,
        View::Settings,
        |_, _, _| {},
    )?;
    let large = size(px(1000.0), px(900.0));
    studio.popup("clipboard-popup-scaled", large, |_, _, _| {})?;

    studio.wear(Theme::Light, Accent::Blue, 1.0)?;
    studio.popup("clipboard-light", POPUP, |_, _, _| {})?;
    studio.page("clipboard-page-light", WINDOW, View::History, |_, _, _| {})?;
    studio.wear(Theme::Dark, Accent::Green, 1.0)?;

    studio.popup("clipboard-undo", POPUP, press(vec!["down", "delete"]))?;
    engine.pause(Some(Duration::from_secs(3600)))?;
    studio.popup("clipboard-paused", POPUP, |_, _, _| {})?;
    studio.headless.keys.report(|status| {
        status.backends = vec![BackendStatus {
            backend: BackendKind::Portal,
            available: true,
            message: "Registers keys with the desktop.".into(),
        }];
        for binding in &mut status.bindings {
            if binding.id == "command:clipboard.history" {
                binding.state = BindingState::Failed;
                binding.attempts = vec![BackendAttempt {
                    backend: BackendKind::Portal,
                    state: BindingState::Failed,
                    message:
                        "The desktop gave it no keys: you did not allow it, or something else \
                              has them. You can still set them in the desktop's shortcut settings, \
                              under Rizzy Deck."
                            .into(),
                }];
            }
        }
    });
    studio.page(
        "clipboard-shortcut-taken",
        WINDOW,
        View::History,
        |_, _, _| {},
    )?;
    engine.clear(None, true);
    studio.popup("clipboard-paused-empty", POPUP, |_, _, _| {})?;
    engine.resume()?;
    studio.popup("clipboard-empty", POPUP, |_, _, _| {})
}

/// A history as it is after some days.
fn fill(folder: &Path) -> Result<()> {
    let paths = Paths::with_root(folder);
    paths.create_all()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let time = Arc::new(AtomicU64::new(now));
    let clock = time.clone();
    let options = Options {
        clock: Box::new(move || clock.load(Ordering::Relaxed)),
        ..Options::new(paths.data_subdir("clipboard")?, Config::default())
    };
    let (engine, _) = Engine::open(options)?;
    let add = |age: u64, app: &str, content: Content| -> Result<EntryId> {
        time.store(now - age, Ordering::Relaxed);
        Ok(engine.add(content, Some(app.to_owned()))?)
    };
    const HOUR: u64 = 3600;
    let address = add(
        9 * 24 * HOUR,
        "Kate",
        Content::text("Ana Meyer\n12 Harbour Street\n20457 Hamburg"),
    )?;
    let greeting = add(
        6 * 24 * HOUR,
        "Thunderbird",
        Content::text("Thank you for your message. I will answer it within two days."),
    )?;
    let work = add(
        5 * 24 * HOUR,
        "Konsole",
        Content::text("ssh deploy@build.example.com"),
    )?;
    for (age, app, text) in [
        (4 * 24 * HOUR, "Konsole", "git rebase --interactive main"),
        (
            3 * 24 * HOUR,
            "Firefox",
            "https://docs.rs/serde/latest/serde/trait.Serialize.html",
        ),
        (
            2 * 24 * HOUR,
            "Kate",
            "{\"name\":\"deck\",\"tags\":[1,2,3]}",
        ),
        (26 * HOUR, "Discord", "Are you there at eight? Ana is, too."),
        (8 * HOUR, "Konsole", "cargo test --workspace"),
        (5 * HOUR, "Firefox", "https://example.com/tickets/4711"),
        (3 * HOUR, "Kate", "fn main() {\n    println!(\"Hello\");\n}"),
        (2 * HOUR, "Dolphin", "Quarterly report, final version"),
    ] {
        add(age, app, Content::text(text))?;
    }
    add(3000, "GIMP", Content::text("#2f9e6e"))?;
    let files = "file:///home/you/Pictures/Harbour%20at%20night.png\r\n\
                 file:///home/you/Documents/Invoice%202026-118.pdf\r\n\
                 file:///home/you/Documents/notes.md\r\n";
    add(
        1500,
        "Dolphin",
        Content::new().with(URIS, files.as_bytes().to_vec()),
    )?;
    add(400, "Spectacle", Content::new().with(PNG, picture()?))?;
    let notes = Content::text(POEM).with(HTML, format!("<p>{POEM}</p>").into_bytes());
    add(20, "LibreOffice Writer", notes)?;

    engine.set_pinned(&[greeting, address], true);
    engine.set_note(address, "Address of Ana")?;
    let tab = engine.add_tab("Work")?;
    engine.put_in(&[work], tab, true)?;
    engine.add_tab("Snippets")?;
    assert_eq!(engine.snapshot().tabs[0].id, HISTORY);
    engine.stop();
    Ok(())
}

/// A sea at dusk.
fn picture() -> Result<Vec<u8>> {
    let picture = RgbaImage::from_fn(1280, 720, |x, y| {
        let (fx, fy) = (x as f32 / 1280.0, y as f32 / 720.0);
        let sun = ((fx - 0.68).powi(2) * 3.2 + (fy - 0.5).powi(2)).sqrt();
        if fy > 0.62 {
            let wave = ((fy * 90.0 + (fx * 30.0).sin()).sin() * 9.0) as i32;
            let shine = (40.0 * (1.0 - (fx - 0.68).abs() * 5.0).max(0.0)) as i32;
            let part = |base: i32| (base + wave + shine).clamp(0, 255) as u8;
            return Rgba([part(32), part(52), part(84), 255]);
        }
        if sun < 0.07 {
            return Rgba([255, 226, 160, 255]);
        }
        let glow = (1.0 - sun * 1.6).max(0.0);
        let part = |low: f32, high: f32| (low + (high - low) * glow) as u8;
        Rgba([part(48.0, 246.0), part(44.0, 140.0), part(92.0, 96.0), 255])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

struct Studio {
    cx: HeadlessAppContext,
    headless: Headless,
    out: PathBuf,
}

impl Studio {
    fn wear(&mut self, theme: Theme, accent: Accent, ui_scale: f64) -> Result<()> {
        self.headless.services.settings.set(&Appearance {
            theme,
            accent,
            glass: false,
            ui_scale,
            ..Default::default()
        })?;
        self.settle();
        Ok(())
    }

    /// Lets the services and the main thread come to rest.
    fn settle(&mut self) {
        for _ in 0..15 {
            std::thread::sleep(Duration::from_millis(20));
            self.cx.run_until_parked();
        }
    }

    fn popup(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        prepare: impl FnOnce(&Entity<HistoryView>, &mut Window, &mut App),
    ) -> Result<()> {
        let mut view = None;
        let window = self.cx.open_window(size, |window, cx| {
            let history = cx.new(|cx| HistoryView::new(Mode::Popup, window, cx));
            history.update(cx, |history, cx| history.focus(window, cx));
            view = Some(history.clone());
            cx.new(|cx| Root::new(history, window, cx))
        })?;
        self.settle();
        let view = view.ok_or("the window has no view")?;
        self.cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            prepare(&view, window, cx);
            window.render_frame(cx);
        })?;
        self.shoot(name, window.into())
    }

    fn page(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        view: View,
        prepare: impl FnOnce(&Entity<ClipboardPage>, &mut Window, &mut App),
    ) -> Result<()> {
        let entry = pages::find("clipboard").ok_or("no such page")?;
        let mut main = None;
        let window = self.cx.open_window(size, |window, cx| {
            let view = cx.new(|cx| MainWindow::new(entry, window, cx));
            main = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        self.settle();
        let main = main.ok_or("the window has no view")?;
        self.cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let page = main.read(cx).current_view();
            if let Some(Ok(page)) = page.map(|page| page.downcast::<ClipboardPage>()) {
                page.update(cx, |page, cx| page.open(view, cx));
                window.render_frame(cx);
                prepare(&page, window, cx);
            }
            window.render_frame(cx);
        })?;
        self.shoot(name, window.into())
    }

    fn shoot(&mut self, name: &str, window: AnyWindowHandle) -> Result<()> {
        self.settle();
        // Animations advance with the frames.
        for _ in 0..12 {
            self.cx
                .update_window(window, |_, window, cx| window.render_frame(cx))?;
            std::thread::sleep(Duration::from_millis(16));
            self.cx.advance_clock(Duration::from_millis(50));
        }
        let path: &Path = &self.out.join(format!("{name}.png"));
        self.cx.capture_screenshot(window)?.save(path)?;
        println!("{}", path.display());
        self.cx
            .update_window(window, |_, window, _| window.remove_window())?;
        self.settle();
        Ok(())
    }
}
