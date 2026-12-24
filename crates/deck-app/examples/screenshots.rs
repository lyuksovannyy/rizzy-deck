//! Renders the interface to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example screenshots -- docs/screenshots
//! ```
//!
//! The windows are the application's own, over an empty in-memory settings store. The results of
//! "palette-calculation" come from a small model in this file, because the built-in one does not
//! calculate.

use deck_core::accent::Accent;
use deck_core::paths::Paths;
use deck_core::settings::{Appearance, Section, SettingsStore, Theme};
use gpui_kit::base::Root;
use gpui_kit::{App, AppContext as _, Entity, HeadlessAppContext, Pixels, Render, Size, px, size};
use rizzy_deck::assets::Assets;
use rizzy_deck::palette::{
    Accessory, Action, BuiltinModel, Outcome, PaletteModel, PaletteView, Results, Row, RowIcon,
    RowKind, Section as Group, Updates,
};
use rizzy_deck::services::Services;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, mod_key, pages, palette};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PALETTE: Size<Pixels> = size(px(750.0), px(480.0));
const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));

fn main() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .unwrap_or_else(|| "docs/screenshots".into()),
    );
    std::fs::create_dir_all(&out)?;

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    // Native Shell runs its engine on a thread of its own.
    cx.allow_parking();
    let settings = SettingsStore::in_memory();
    cx.update(|cx| {
        let (services, requests) = Services::new(Paths::with_root("/nowhere"), settings.clone());
        app::install(services, requests, cx);
    });
    let look = |cx: &mut HeadlessAppContext, theme, accent| -> Result<(), Box<dyn Error>> {
        settings.set(&Appearance {
            theme,
            accent,
            glass: false,
            ..Default::default()
        })?;
        cx.run_until_parked();
        Ok(())
    };

    look(&mut cx, Theme::Dark, Accent::Green)?;
    shoot_palette(&mut cx, &out, "palette-empty", "", &[])?;
    shoot_palette(&mut cx, &out, "palette-results", "accent", &["down"])?;
    shoot_palette(
        &mut cx,
        &out,
        "palette-actions",
        "glass",
        &[mod_key!("k"), "down"],
    )?;
    shoot_palette(
        &mut cx,
        &out,
        "palette-details",
        "accent color",
        &[mod_key!("d")],
    )?;
    shoot_palette(&mut cx, &out, "palette-no-results", "zzzz", &[])?;
    cx.update(|cx| palette::set_model(Calculator, cx));
    shoot_palette(&mut cx, &out, "palette-calculation", "26.2 mi to km", &[])?;
    cx.update(|cx| palette::set_model(BuiltinModel, cx));
    shoot_page(&mut cx, &out, "main-window", "mixer")?;
    shoot_page(&mut cx, &out, "extensions", "extensions")?;
    shoot_settings(&mut cx, &out, "settings-general", "general")?;

    look(&mut cx, Theme::Dark, Accent::Purple)?;
    shoot_settings(&mut cx, &out, "settings-appearance", Appearance::NAME)?;

    look(&mut cx, Theme::Light, Accent::Blue)?;
    shoot_settings(&mut cx, &out, "settings-appearance-light", Appearance::NAME)?;
    shoot_palette(&mut cx, &out, "palette-light", "op", &[])?;
    Ok(())
}

/// Opens a palette, types and presses keys, and saves what it looks like then.
fn shoot_palette(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    query: &str,
    keys: &[&'static str],
) -> Result<(), Box<dyn Error>> {
    shoot(
        cx,
        out,
        name,
        PALETTE,
        PaletteView::new,
        |view, window, cx| {
            view.update(cx, |view, cx| {
                view.focus(window, cx);
                view.set_query(query, window, cx);
            });
        },
        keys,
    )
}

fn shoot_page(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    page: &'static str,
) -> Result<(), Box<dyn Error>> {
    let entry = pages::find(page).ok_or("no such page")?;
    shoot(
        cx,
        out,
        name,
        WINDOW,
        move |window, cx| MainWindow::new(entry, window, cx),
        |_, _, _| {},
        &[],
    )
}

fn shoot_settings(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    section: &'static str,
) -> Result<(), Box<dyn Error>> {
    let entry = pages::find("settings").ok_or("no settings page")?;
    shoot(
        cx,
        out,
        name,
        WINDOW,
        move |window, cx| MainWindow::new(entry, window, cx),
        move |view, window, cx| {
            let page = view.read(cx).current_view();
            if let Some(Ok(page)) =
                page.map(|page| page.downcast::<pages::settings::SettingsPage>())
            {
                page.update(cx, |page, cx| page.show_section(section, window, cx));
            }
        },
        &[],
    )
}

fn shoot<V: Render>(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    build: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::Context<V>) -> V + 'static,
    prepare: impl FnOnce(&Entity<V>, &mut gpui_kit::Window, &mut App),
    keys: &[&'static str],
) -> Result<(), Box<dyn Error>> {
    use gpui_kit::test::TestWindowExt as _;
    let mut entity = None;
    let window = cx.open_window(size, |window, cx| {
        let view = cx.new(|cx| build(window, cx));
        entity = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    let entity = entity.ok_or("the window has no view")?;
    let handle = window.into();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        prepare(&entity, window, cx);
        window.render_frame(cx);
    })?;
    cx.run_until_parked();
    for key in keys {
        cx.update_window(handle, |_, window, cx| window.press(key, cx))?;
        cx.run_until_parked();
    }
    // Lets the example extension draw.
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))?;
    }
    let image = cx.capture_screenshot(handle)?;
    let path = out.join(format!("{name}.png"));
    image.save(&path)?;
    println!("{}", path.display());
    cx.update_window(handle, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}

/// Shows how a calculation looks.
struct Calculator;

impl PaletteModel for Calculator {
    fn search(&mut self, query: &str, _: Updates, _: &mut App) -> Results {
        let copy = Action::new("copy", "Copy Answer");
        Results {
            sections: vec![
                Group {
                    title: "Calculator".into(),
                    rows: vec![Row {
                        kind: RowKind::Calculation {
                            input: query.to_owned().into(),
                            input_label: "Miles".into(),
                            output: "42.16 km".into(),
                            output_label: "Kilometers".into(),
                        },
                        ..Row::new("answer", "42.16 km", copy.clone())
                    }],
                },
                Group {
                    title: "Search the Web".into(),
                    rows: ["DuckDuckGo", "Wikipedia"]
                        .into_iter()
                        .map(|engine| Row {
                            icon: RowIcon::Named("globe".into()),
                            accessory: Accessory::Text("Web".into()),
                            ..Row::new(
                                engine,
                                format!("Search {engine} for \u{201c}{query}\u{201d}"),
                                Action::new("open", "Open in Browser"),
                            )
                        })
                        .collect(),
                },
            ],
            loading: false,
        }
    }

    fn activate(&mut self, _: &str, _: &str, _: &mut gpui_kit::Window, _: &mut App) -> Outcome {
        Outcome::Hide
    }
}
