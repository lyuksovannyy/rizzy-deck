//! Renders "Fix Keyboard Layout of a Text" and the settings of it to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example fix_layout_screenshots -- docs/screenshots
//! ```

use deck_core::settings::Appearance;
use deck_layout::testing::{ru, us};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, HeadlessAppContext, Window, px, size};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::{app, mod_key};
use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The name of the image, what is typed, and the keys after it.
const SHOTS: [(&str, &str, &[&str]); 5] = [
    ("fix-layout-empty", "", &[]),
    ("fix-layout", "ghbdtn vbh", &[]),
    ("fix-layout-actions", "ghbdtn vbh", &[mod_key!("k")]),
    ("fix-layout-unsure", "ghbdtn2", &["down"]),
    ("fix-layout-right", "hello world", &[]),
];

fn main() -> Result<(), Box<dyn Error>> {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    let headless = Headless::start(folder.path())?;
    headless.layouts.set_up(vec![us(), ru()]);
    (headless.services.settings).update::<Appearance>(|appearance| appearance.glass = false)?;
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));
    for (name, text, keys) in SHOTS {
        let window = cx.open_window(size(px(750.0), px(480.0)), |window, cx| {
            let view = cx.new(|cx| {
                let mut view = PaletteView::new(window, cx);
                view.set_query("fix keyboard layout of a text", window, cx);
                view.focus(window, cx);
                view
            });
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        let act = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                act(window, cx);
                window.render_frame(cx);
            })?;
            // The layouts are read on a thread.
            std::thread::sleep(Duration::from_millis(200));
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
        };
        act(&mut cx, &|window, cx| window.press("enter", cx))?;
        if !text.is_empty() {
            act(&mut cx, &|window, cx| window.input(text, cx))?;
        }
        for key in keys {
            act(&mut cx, &|window, cx| window.press(key, cx))?;
        }
        let path = out.join(format!("{name}.png"));
        cx.capture_screenshot(window.into())?.save(&path)?;
        println!("{}", path.display());
        cx.update_window(window.into(), |_, window, _| window.remove_window())?;
    }
    for (name, opens_apps) in [("fix-layout-settings", false), ("fix-layout-apps", true)] {
        let window = cx.open_window(size(px(1000.0), px(760.0)), |window, cx| {
            let page = cx.new(|cx| SettingsPage::new(window, cx));
            page.update(cx, |page, cx| {
                page.show_section("keyboard_layout", window, cx)
            });
            cx.new(|cx| Root::new(page, window, cx))
        })?;
        for step in 0..3 {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                if opens_apps && step == 1 {
                    window.click("edit-apps", cx);
                }
                window.render_frame(cx);
            })?;
            std::thread::sleep(Duration::from_millis(200));
            cx.run_until_parked();
        }
        let path = out.join(format!("{name}.png"));
        cx.capture_screenshot(window.into())?.save(&path)?;
        println!("{}", path.display());
        cx.update_window(window.into(), |_, window, _| window.remove_window())?;
    }
    Ok(())
}
