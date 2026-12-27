//! Renders the results of reading text and codes on the screen, and the page Scan, to PNG files without
//! opening a window. The pictures and the texts are made up; no screen is looked at.
//!
//! ```sh
//! cargo run -p rizzy-deck --example scan_screenshots -- docs/screenshots
//! ```

#[path = "../tests/support/screens.rs"]
mod screens;

use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
use deck_vision::language::Tag;
use deck_vision::picture::Picture;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, HeadlessAppContext, Pixels, Render, Size, Window, px,
    size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::scan::ScanPage;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::scan::{ScanView, Session};
use rizzy_deck::services::ScanSettings;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::Wanted;
use rizzy_deck::{app, mod_key};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const POPUP: Size<Pixels> = size(px(640.0), px(440.0));
const PAGE: Size<Pixels> = size(px(1000.0), px(720.0));

const TEXT: &str = "Meeting notes\n\nThe new layout is ready to be looked at. Please send\nyour rernarks? \
                    until Friday, so that there is time left\nto change something.\n\nWe meet again on \
                    Monday at 10:30 in room 4.";
const LINK: &str = "https://example.org/menu?table=12";
const RISKY: &str = "http://bank.example@evil.example/login";
const WIFI: &str = "WIFI:T:WPA;S:Guest network;P:correct horse battery;;";
const SETUP: &str = "otpauth://totp/Example:me?secret=JBSWY3DPEHPK3PXP&issuer=Example";

/// The name of the image, what is read, the codes in the picture, and the keys pressed.
const SHOTS: [(&str, Wanted, &[&str], &[&str]); 12] = [
    ("scan-text", Wanted::Text, &[LINK], &[]),
    ("scan-text-actions", Wanted::Text, &[], &[mod_key!("k")]),
    ("scan-text-edit", Wanted::Text, &[], &[mod_key!("e")]),
    ("scan-text-languages", Wanted::Text, &[], &[mod_key!("l")]),
    ("scan-link", Wanted::Code, &[LINK], &[]),
    ("scan-link-warning", Wanted::Code, &[RISKY], &[]),
    ("scan-wifi", Wanted::Code, &[WIFI], &[]),
    ("scan-wifi-shown", Wanted::Code, &[WIFI], &[mod_key!("r")]),
    ("scan-password-setup", Wanted::Code, &[SETUP], &[]),
    ("scan-codes", Wanted::Code, &[LINK, WIFI, "Shelf 7"], &[]),
    ("scan-no-code", Wanted::Code, &[], &[]),
    (
        "scan-lines",
        Wanted::Code,
        &["echo one\necho two"],
        &["shift-enter"],
    ),
];

fn main() -> Outcome {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    let headless = Headless::start(folder.path())?;
    headless.reader.install(&["en", "de", "uk"]);
    headless.reader.put_text(TEXT);
    let settings = headless.services.settings.clone();
    let look = |theme, accent| {
        settings.update::<Appearance>(|it| {
            (it.theme, it.accent, it.glass) = (theme, accent, false);
        })
    };
    look(Theme::Dark, Accent::Green)?;
    let languages = |tags: &[&str]| {
        let tags = tags.iter().map(ToString::to_string).collect();
        settings.update::<ScanSettings>(|scan| scan.languages = tags)
    };
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));

    for (name, wanted, codes, keys) in SHOTS {
        result(&mut cx, &out, name, wanted, codes, keys)?;
    }
    headless.reader.put_text("");
    result(&mut cx, &out, "scan-no-text", Wanted::Text, &[], &[])?;
    headless.reader.put_text(TEXT);

    languages(&[])?;
    page(&mut cx, &out, "scan-page-empty")?;
    languages(&["en", "uk", "ja"])?;
    page(&mut cx, &out, "scan-page")?;
    headless.reader.uninstall();
    page(&mut cx, &out, "scan-page-setup")?;
    headless.reader.install(&["en", "de", "uk"]);
    let window = open(&mut cx, PAGE, |window, cx| {
        let mut page = SettingsPage::new(window, cx);
        page.show_section("scan", window, cx);
        page
    })?;
    save(&mut cx, window, &out, "scan-settings")?;

    look(Theme::Light, Accent::Blue)?;
    cx.run_until_parked();
    result(&mut cx, &out, "scan-text-light", Wanted::Text, &[LINK], &[])?;
    let codes = &[LINK, WIFI];
    result(&mut cx, &out, "scan-codes-light", Wanted::Code, codes, &[])?;
    page(&mut cx, &out, "scan-page-light")
}

fn result(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    wanted: Wanted,
    codes: &[&str],
    keys: &[&str],
) -> Outcome {
    let picture = Picture::from_frame(&screens::with_codes(codes).frame)?;
    let languages = vec![Tag::new("en"), Tag::new("de")];
    let session = Session::new(wanted, picture, languages, None);
    let window = open(cx, POPUP, move |window, cx| {
        let view = ScanView::new(session, window, cx);
        view.focus(window, cx);
        view
    })?;
    for key in keys {
        cx.update_window(window, |_, window, cx| window.press(key, cx))?;
        draw(cx, window)?;
    }
    save(cx, window, out, name)
}

fn page(cx: &mut HeadlessAppContext, out: &Path, name: &str) -> Outcome {
    let window = open(cx, PAGE, |window, cx| {
        let mut page = ScanPage::new(window, cx);
        // Not those that this computer is set to.
        let suggested = ["en", "uk"].map(Tag::new).into();
        page.languages()
            .clone()
            .update(cx, |list, cx| list.suggest(suggested, cx));
        page.shown(true, window, cx);
        page
    })?;
    save(cx, window, out, name)
}

fn open<V: Render>(
    cx: &mut HeadlessAppContext,
    size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut gpui_kit::Context<V>) -> V + 'static,
) -> Outcome<AnyWindowHandle> {
    let window = cx.open_window(size, |window, cx| {
        let view = cx.new(|cx| build(window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    draw(cx, window.into())?;
    Ok(window.into())
}

fn draw(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Outcome {
    for _ in 0..8 {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx: &mut App| window.render_frame(cx))?;
        // The reader and the look at the engine are on threads of their own.
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn save(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path, name: &str) -> Outcome {
    draw(cx, window)?;
    let path = out.join(format!("{name}.png"));
    cx.capture_screenshot(window)?.save(&path)?;
    println!("{}", path.display());
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}
