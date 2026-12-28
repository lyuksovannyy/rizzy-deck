//! Renders the conversion of money in the palette and its settings to PNG files without opening a window.
//! The rates are made up, and nothing is asked over the network.
//!
//! ```sh
//! cargo run -p rizzy-deck --example currency_screenshots -- docs/screenshots
//! ```

use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, HeadlessAppContext, MouseButton, Pixels, Render, Size,
    Window, point, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::CurrencySettings;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, mod_key};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const PALETTE: Size<Pixels> = size(px(750.0), px(480.0));
const WINDOW: Size<Pixels> = size(px(1080.0), px(1000.0));
const NARROW: Size<Pixels> = size(px(520.0), px(1160.0));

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
    let currencies = |list: &[&str], may_download| {
        let list = list.iter().map(ToString::to_string).collect();
        settings.update::<CurrencySettings>(|it| {
            (it.currencies, it.download_rates) = (list, may_download);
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

    palette(&mut cx, &out, "currency-off", "10 USD", &[])?;
    let usual = ["EUR", "USD", "UAH", "RUB", "ETH", "USDT"];
    currencies(&usual, true)?;
    palette(&mut cx, &out, "currency-results", "10,3 USD", &[])?;
    palette(
        &mut cx,
        &out,
        "currency-actions",
        "10,3 USD",
        &[mod_key!("k")],
    )?;
    currencies(&["USD", "EUR", "BTC"], true)?;
    palette(&mut cx, &out, "currency-completions", "10 dol", &[])?;
    currencies(&usual, true)?;
    page(&mut cx, &out, "currency-settings", WINDOW)?;
    page(&mut cx, &out, "currency-settings-narrow", NARROW)?;
    dragging(&mut cx, &out, "currency-settings-drag")?;
    look(Theme::Light, Accent::Blue)?;
    cx.run_until_parked();
    palette(&mut cx, &out, "currency-light", "25 canadian dollar", &[])?;
    page(&mut cx, &out, "currency-settings-light", WINDOW)?;

    look(Theme::Dark, Accent::Green)?;
    cx.run_until_parked();
    currencies(&["USD", "QNT", "BTC"], true)?;
    headless.rates.go_offline();
    headless.rate_clock.wait(3 * 24 * 3600);
    palette(&mut cx, &out, "currency-old", "10 EUR", &[])?;
    page(&mut cx, &out, "currency-settings-offline", WINDOW)
}

fn palette(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    text: &str,
    keys: &[&str],
) -> Outcome {
    let mut palette = None;
    let window = open(cx, PALETTE, |window, cx| {
        let view = PaletteView::new(window, cx);
        view.focus(window, cx);
        palette = Some(cx.entity());
        view
    })?;
    let palette = palette.ok_or("no palette")?;
    cx.update_window(window, |_, window, cx| {
        palette.update(cx, |view, cx| view.set_query(text, window, cx));
    })?;
    settle(cx, window)?;
    for key in keys {
        cx.update_window(window, |_, window, cx| window.press(key, cx))?;
        cx.run_until_parked();
    }
    save(cx, window, &out.join(format!("{name}.png")))
}

fn page(cx: &mut HeadlessAppContext, out: &Path, name: &str, size: Size<Pixels>) -> Outcome {
    let window = settings(cx, size)?;
    save(cx, window, &out.join(format!("{name}.png")))
}

/// The list while its last currency but one is on the way up.
fn dragging(cx: &mut HeadlessAppContext, out: &Path, name: &str) -> Outcome {
    let window = settings(cx, WINDOW)?;
    let from = cx.update_window(window, |_, window, cx| {
        let row = |index: usize| window.find(("currency-row", index)).bounds();
        let (from, to) = (row(4).center(), row(1));
        let to = point(to.center().x, to.top() + to.size.height * 0.25);
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        for at in [from + point(px(0.0), px(-9.0)), to] {
            window.pointer_move(at, Some(MouseButton::Left), cx);
        }
        from
    })?;
    let path = out.join(format!("{name}.png"));
    capture(cx, window, &path)?;
    // Let go where it was, or the next windows show what is dragged, too.
    cx.update_window(window, |_, window, cx| {
        window.pointer_move(from, Some(MouseButton::Left), cx);
        window.pointer_up(from, MouseButton::Left, cx);
    })?;
    close(cx, window)
}

/// A window with the settings of currency conversion.
fn settings(cx: &mut HeadlessAppContext, size: Size<Pixels>) -> Outcome<AnyWindowHandle> {
    let entry = pages::find("settings").ok_or("no settings page")?;
    let mut main = None;
    let window = open(cx, size, |window, cx| {
        main = Some(cx.entity());
        MainWindow::new(entry, window, cx)
    })?;
    let main = main.ok_or("no window")?;
    cx.update_window(window, |_, window, cx| {
        let page = main.read(cx).current_view();
        if let Some(Ok(page)) = page.map(|page| page.downcast::<SettingsPage>()) {
            page.update(cx, |page, cx| page.show_section("currency", window, cx));
        }
    })?;
    settle(cx, window)?;
    Ok(window)
}

fn open<V: Render>(
    cx: &mut HeadlessAppContext,
    size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut gpui_kit::Context<V>) -> V,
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

fn save(cx: &mut HeadlessAppContext, window: AnyWindowHandle, path: &Path) -> Outcome {
    capture(cx, window, path)?;
    close(cx, window)
}

fn capture(cx: &mut HeadlessAppContext, window: AnyWindowHandle, path: &Path) -> Outcome {
    settle(cx, window)?;
    cx.capture_screenshot(window)?.save(path)?;
    println!("{}", path.display());
    Ok(())
}

fn close(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Outcome {
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}
