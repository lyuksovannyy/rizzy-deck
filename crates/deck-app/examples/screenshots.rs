//! Renders the interface to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example screenshots -- docs/screenshots
//! ```
//!
//! The windows are the application's own, over an empty in-memory settings store. The results of
//! "palette-calculation" and "palette-long" come from a small model in this file, because the
//! built-in one does not calculate and has short titles.
//!
//! Most images are of solid windows. Those named "glass" have the default look: the window is drawn
//! translucent, and what a desktop would put behind it (a white, a black and a busy picture,
//! blurred here as a compositor does) is added afterwards. The round corners, the outline and the
//! shadow belong to a window of a real desktop and are missing here; see "kwin-palette.png".

use deck_ai::AiSettings;
use deck_core::accent::Accent;
use deck_core::paths::Paths;
use deck_core::settings::{Appearance, Section, SettingsStore, Theme};
use deck_palette::PaletteSettings;
use deck_palette::engines::SearchEngine;
use deck_palette::settings::{Alias, QuickLink};
use deck_routing::RoutingConfig;
use gpui_kit::base::Root;
use gpui_kit::component::Theme as KitTheme;
use gpui_kit::{App, AppContext as _, Entity, HeadlessAppContext, Pixels, Render, Size, px, size};
use image::{Rgb, RgbImage};
use rizzy_deck::assets::Assets;
use rizzy_deck::palette::{
    Accessory, Action, EngineModel, Outcome, PaletteModel, PaletteView, Results, Row, RowIcon,
    RowKind, Section as Group, Updates,
};
use rizzy_deck::services::Services;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::theme::ActiveTokens as _;
use rizzy_deck::{app, mod_key, pages, palette};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PALETTE: Size<Pixels> = size(px(750.0), px(480.0));
const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const SMALLEST: Size<Pixels> = size(px(820.0), px(520.0));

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
        // The services add them when they start, which they do not here.
        services.register_section::<AiSettings>();
        services.register_section::<RoutingConfig>();
        app::install(services, requests, cx);
    });
    let wear = |cx: &mut HeadlessAppContext, look: Appearance| -> Result<(), Box<dyn Error>> {
        settings.set(&look)?;
        cx.run_until_parked();
        Ok(())
    };
    let look = |cx: &mut HeadlessAppContext, theme, accent| {
        wear(
            cx,
            Appearance {
                theme,
                accent,
                glass: false,
                ..Default::default()
            },
        )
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
    shoot_palette(
        &mut cx,
        &out,
        "palette-long",
        "long",
        &[mod_key!("k"), "down"],
    )?;
    cx.update(|cx| palette::set_model(EngineModel::new(Services::global(cx)), cx));
    shoot_page(&mut cx, &out, "main-window", "mixer")?;
    shoot_settings(&mut cx, &out, "settings-general", "general")?;
    shoot_lists(&mut cx, &out)?;
    shoot_settings(&mut cx, &out, "settings-calculator", "calculator")?;
    shoot_settings(&mut cx, &out, "settings-routing", RoutingConfig::NAME)?;
    shoot_settings(&mut cx, &out, "settings-recorder", "recorder")?;
    shoot_settings(&mut cx, &out, "settings-radial", "radial")?;
    shoot_settings(&mut cx, &out, "settings-ai", AiSettings::NAME)?;
    shoot_palette(&mut cx, &out, "palette-rates", "100 EUR to USD", &[])?;
    // Up from the first action goes to the last.
    shoot_palette(
        &mut cx,
        &out,
        "palette-quick-link",
        "https://docs.rs",
        &[mod_key!("k"), "up", "enter"],
    )?;

    look(&mut cx, Theme::Dark, Accent::Purple)?;
    shoot_settings(&mut cx, &out, "settings-appearance", Appearance::NAME)?;

    look(&mut cx, Theme::Light, Accent::Blue)?;
    shoot_settings(&mut cx, &out, "settings-appearance-light", Appearance::NAME)?;
    shoot_palette(&mut cx, &out, "palette-light", "op", &[])?;

    // The smallest window, and the largest interface in it.
    for percent in [100, 150, 200] {
        wear(
            &mut cx,
            Appearance {
                theme: Theme::Dark,
                glass: false,
                ui_scale: f64::from(percent) / 100.0,
                ..Default::default()
            },
        )?;
        let name = format!("settings-small-{percent}");
        shoot_settings_in(&mut cx, &out, &name, Appearance::NAME, SMALLEST)?;
    }

    // An accent that cannot be seen on the window as it is.
    let midnight = Accent::Custom("#101030".parse()?);
    look(&mut cx, Theme::Dark, midnight)?;
    shoot_palette(&mut cx, &out, "palette-dark-accent", "accent", &[])?;
    shoot_settings(&mut cx, &out, "settings-dark-accent", Appearance::NAME)?;

    for (theme, name) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        wear(
            &mut cx,
            Appearance {
                theme,
                ..Default::default()
            },
        )?;
        let palette = format!("glass-palette-{name}");
        let settings = format!("glass-settings-{name}");
        for ending in ["", ON_WHITE] {
            if ending == ON_WHITE {
                cx.update(whiten_window);
            }
            let name = format!("{palette}{ending}");
            shoot_palette(&mut cx, &out, &name, "accent", &["down"])?;
            let name = format!("{settings}{ending}");
            shoot_settings(&mut cx, &out, &name, Appearance::NAME)?;
        }
        for name in [palette, settings] {
            put_behind(&out, &name)?;
        }
    }
    println!("{}", out.display());
    Ok(())
}

/// Ends the name of an image that [`put_behind`] uses up.
const ON_WHITE: &str = "-on-white";

/// Draws windows as if they stood in front of white. The renderer draws them in front of black.
fn whiten_window(cx: &mut App) {
    let window = gpui_kit::Rgba::from(cx.tokens().window);
    let blend = |channel: f32| channel * window.a + 1.0 - window.a;
    let whitened = gpui_kit::Rgba {
        r: blend(window.r),
        g: blend(window.g),
        b: blend(window.b),
        a: 1.0,
    };
    KitTheme::update(cx, |theme| theme.colors.background = whitened.into());
}

/// Puts white, a busy picture and black behind a translucent window. How much of it shows is told
/// by the difference between the images of the window in front of white and in front of black.
fn put_behind(out: &Path, name: &str) -> Result<(), Box<dyn Error>> {
    let path = out.join(format!("{name}.png"));
    let white_path = out.join(format!("{name}{ON_WHITE}.png"));
    let mut window = image::open(&path)?.into_rgb8();
    let on_white = image::open(&white_path)?.into_rgb8();
    std::fs::remove_file(white_path)?;
    let (width, height) = window.dimensions();
    let busy = image::imageops::blur(&RgbImage::from_fn(width, height, busy), 24.0);
    for (x, y, pixel) in window.enumerate_pixels_mut() {
        // Slanted thirds.
        let place = (x as f32 + y as f32 * 0.25) / (width as f32 + height as f32 * 0.25);
        let behind = match place {
            ..0.33 => Rgb([255; 3]),
            0.33..0.67 => *busy.get_pixel(x, y),
            _ => Rgb([0; 3]),
        };
        let white = on_white.get_pixel(x, y);
        for channel in 0..3 {
            let black = f32::from(pixel[channel]);
            let shows = (f32::from(white[channel]) - black).max(0.0) / 255.0;
            pixel[channel] = (black + shows * f32::from(behind[channel])).round() as u8;
        }
    }
    window.save(&path)?;
    Ok(())
}

/// Something like a desktop full of windows and pictures.
fn busy(x: u32, y: u32) -> Rgb<u8> {
    let cell = (x / 90 + y / 70 * 7) % 11;
    let line = y % 22 < 8 && x % 90 > 12;
    match (cell, line) {
        (0 | 5, true) => Rgb([30, 30, 34]),
        (0 | 5, false) => Rgb([250, 250, 250]),
        (1 | 8, _) => Rgb([230, 90, 40]),
        (2 | 9, _) => Rgb([30, 120, 220]),
        (3, _) => Rgb([20, 20, 24]),
        (4 | 10, _) => Rgb([90, 190, 90]),
        (6, true) => Rgb([240, 240, 240]),
        (6, false) => Rgb([40, 44, 52]),
        _ => Rgb([240, 200, 60]),
    }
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
    shoot_settings_in(cx, out, name, section, WINDOW)
}

/// The editors of the palette's lists, with some entries in them.
fn shoot_lists(cx: &mut HeadlessAppContext, out: &Path) -> Result<(), Box<dyn Error>> {
    use gpui_kit::test::TestWindowExt as _;
    let settings = cx.update(|cx| Services::global(cx).settings.clone());
    let link = |name: &str, target: &str, keyword: &str| QuickLink {
        name: name.into(),
        target: target.into(),
        keyword: keyword.into(),
        ..QuickLink::default()
    };
    let before = settings.get::<PaletteSettings>();
    settings.update::<PaletteSettings>(|palette| {
        let wiki = "https://wiki.archlinux.org/index.php?search={query}";
        palette.engines = vec![SearchEngine::new("arch-wiki", "Arch Wiki", "aw", wiki)];
        palette.disabled_engines = vec!["bing".into(), "startpage".into()];
        palette.quick_links = vec![
            link("Rust documentation", "https://docs.rs/{query}", "rs"),
            link("Recordings", "~/Videos/recordings", ""),
        ];
        palette.aliases = vec![Alias {
            alias: "set".into(),
            item: "command:settings.open".into(),
        }];
    })?;
    let entry = pages::find("settings").ok_or("no settings page")?;
    shoot(
        cx,
        out,
        "settings-palette-lists",
        size(px(1080.0), px(2520.0)),
        move |window, cx| MainWindow::new(entry, window, cx),
        |view, window, cx| {
            let page = view.read(cx).current_view();
            if let Some(Ok(page)) =
                page.map(|page| page.downcast::<pages::settings::SettingsPage>())
            {
                page.update(cx, |page, cx| {
                    page.show_section(PaletteSettings::NAME, window, cx);
                });
            }
            window.render_frame(cx);
            window.click("edit-Rust documentation", cx);
        },
        &[],
    )?;
    settings.set(&before)?;
    Ok(())
}

fn shoot_settings_in(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    section: &'static str,
    size: Size<Pixels>,
) -> Result<(), Box<dyn Error>> {
    let entry = pages::find("settings").ok_or("no settings page")?;
    shoot(
        cx,
        out,
        name,
        size,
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
    // Lets what other threads do arrive.
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))?;
    }
    let image = cx.capture_screenshot(handle)?;
    let path = out.join(format!("{name}.png"));
    image.save(&path)?;
    cx.update_window(handle, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}

/// Shows how a calculation looks.
struct Calculator;

impl PaletteModel for Calculator {
    fn search(&mut self, query: &str, _: Updates, _: &mut App) -> Results {
        if query == "long" {
            return long_rows();
        }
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
            nothing: None,
        }
    }

    fn activate(&mut self, _: &str, _: &str, _: &mut gpui_kit::Window, _: &mut App) -> Outcome {
        Outcome::Hide
    }
}

/// Texts that do not fit, in every place that has one.
fn long_rows() -> Results {
    let title = "Quarterly review recording with the whole team, second take";
    let path = "/home/someone/Videos/Recordings/2026/December/quarterly-review-take-2.mkv";
    let subtitle = "Recorded yesterday from three sources at 60 frames per second";
    let open = || Action::new("open", "Open");
    let row = |id: &'static str, title: &str| Row::new(id, title.to_owned(), open());
    Results {
        sections: vec![Group {
            title: "Recordings".into(),
            rows: vec![
                Row {
                    subtitle: subtitle.into(),
                    accessory: Accessory::Text(path.into()),
                    actions: vec![
                        open(),
                        Action::new(
                            "copy",
                            "Copy the full path of the recording to the clipboard",
                        )
                        .with_shortcut("Mod+Shift+C"),
                        Action::new("delete", "Delete Recording").destructive(),
                    ],
                    ..row("all", title)
                },
                Row {
                    accessory: Accessory::Text(path.into()),
                    ..row("no-subtitle", title)
                },
                Row {
                    subtitle: subtitle.into(),
                    ..row("no-accessory", "Quarterly review")
                },
                Row {
                    subtitle: subtitle.into(),
                    accessory: Accessory::Text("Video".into()),
                    ..row("fits", "Standup")
                },
                row("title", &format!("{title}, {title}")),
            ],
        }],
        loading: false,
        nothing: None,
    }
}
