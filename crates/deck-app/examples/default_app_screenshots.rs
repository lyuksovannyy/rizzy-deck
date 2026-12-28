//! Renders the setting that makes the application the default for pictures, videos and sounds to PNG files without
//! opening a window. The system is made up.
//!
//! ```sh
//! cargo run -p rizzy-deck --example default_app_screenshots -- docs/screenshots
//! ```

use deck_core::settings::{Appearance, Theme};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, HeadlessAppContext, Pixels, Size, px, size};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::system::associations::{AssociationError, Associations, Group, Share, Standing};
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(560.0));
const NARROW: Size<Pixels> = size(px(410.0), px(560.0));

struct Pretended;

impl Associations for Pretended {
    fn look(&self) -> Standing {
        Standing::Here([Share::All, Share::None, Share::Some])
    }

    fn make_default(&self, _: &[Group]) -> Result<(), AssociationError> {
        Ok(())
    }
}

fn main() -> Outcome {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    let mut headless = Headless::start(folder.path())?;
    headless.services.associations = Arc::new(Pretended);
    headless.services.settings.update::<Appearance>(|it| {
        (it.theme, it.glass) = (Theme::Dark, false);
    })?;
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));
    picture(&mut cx, WINDOW, true, &out, "settings-default-app")?;
    picture(&mut cx, NARROW, false, &out, "settings-default-app-narrow")?;
    Ok(())
}

/// The settings at the section of the viewer, with the menu of the button if wanted.
fn picture(
    cx: &mut HeadlessAppContext,
    size: Size<Pixels>,
    has_menu: bool,
    out: &Path,
    name: &str,
) -> Outcome {
    let entry = pages::find("settings").ok_or("no such page")?;
    let mut main = None;
    let window = cx.open_window(size, |window, cx| {
        let main = main.insert(cx.new(|cx| MainWindow::new(entry, window, cx)));
        let main = main.clone();
        cx.new(|cx| Root::new(main, window, cx))
    })?;
    let window: AnyWindowHandle = window.into();
    let show = |cx: &mut HeadlessAppContext| {
        for _ in 0..10 {
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(300));
            // For what other threads do.
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    show(cx);
    let main = main.ok_or("no window")?;
    cx.update_window(window, |_, window, cx| {
        let page = main.read(cx).current_view();
        if let Some(Ok(page)) = page.map(|page| page.downcast::<SettingsPage>()) {
            page.update(cx, |page, cx| page.show_section("viewer", window, cx));
        }
    })?;
    show(cx);
    if has_menu {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("default-app", cx);
        })?;
        show(cx);
    }
    cx.capture_screenshot(window)?
        .save(out.join(format!("{name}.png")))?;
    Ok(())
}
