//! Color Tools in a GPUI Kit window.
//!
//! ```sh
//! cargo run -p deck-ext --example extension_window                     # the one in Rust
//! cargo run -p deck-ext --features tsx --example extension_window -- --tsx
//! ```
//!
//! | Argument | |
//! |---|---|
//! | `--tsx` | Installs and shows the TSX twin from `extensions/examples` |
//! | `--panel` | Shows the palette panel instead of the page |
//! | `--broken` | Shows a page that fails, to see the error state (needs `tsx`) |
//! | `--shaky` | Shows a page that goes on after an error, to see the warning (needs `tsx`) |
//! | `--light` | Light appearance |
//! | `--seconds <n>` | Closes after `n` seconds |
//! | `--screenshot <dir>` | Draws offscreen and writes a PNG for two accents (Linux and macOS) |
//!
//! Everything it stores goes to a temporary directory.

use std::path::Path;
use std::time::Duration;

use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_core::command::CommandRegistry;
use deck_core::paths::Paths;
use deck_ext::{ExtensionHost, ExtensionSurface, HostEvent, Target, color_tools};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::*;

type Failure = Box<dyn std::error::Error>;

const SIZE: (f32, f32) = (760., 720.);

const SHAKY: &str = r#"
import { mount, View } from "nsh";
import { DeckField, DeckSection } from "deck/ui";
mount(() => (
  <View class="p-6">
    <DeckSection title="Draft"><DeckField value="What was typed stays" label="Draft" /></DeckSection>
  </View>
));
setTimeout(() => { throw new Error("the feed at https://example.com/a/long/address answered with something that is not a list"); }, 50);
"#;

#[derive(Clone)]
struct Options {
    target: Target,
    mode: ThemeMode,
    seconds: Option<u64>,
    screenshots: Option<std::path::PathBuf>,
}

fn main() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    let (mut tsx, mut panel) = (false, false);
    let mut options = Options {
        target: Target::page("color-tools", "main"),
        mode: ThemeMode::Dark,
        seconds: None,
        screenshots: None,
    };
    // The id and the code of an extension that fails.
    let mut failing = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tsx" => tsx = true,
            "--panel" => panel = true,
            "--broken" => failing = Some(("broken", "throw new Error(\"nothing works\");")),
            "--shaky" => failing = Some(("shaky", SHAKY)),
            "--light" => options.mode = ThemeMode::Light,
            "--seconds" => options.seconds = Some(args.next().ok_or("--seconds <n>")?.parse()?),
            "--screenshot" => {
                options.screenshots = Some(args.next().ok_or("--screenshot <dir>")?.into());
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }

    let root = tempfile::tempdir()?;
    let host = ExtensionHost::new(
        &Paths::with_root(root.path()),
        CommandRegistry::new(),
        &[color_tools::BUILT_IN],
    )?;
    if tsx {
        let folder =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions/examples/color-tools-tsx");
        let manifest = host.install(&folder, false)?;
        println!("{} asks to:", manifest.name);
        for line in manifest.capabilities.describe() {
            println!("  - {line}");
        }
        host.enable(&manifest.id)?;
        options.target.extension.clone_from(&manifest.id);
    }
    if let Some((id, code)) = failing {
        let folder = root.path().join(id);
        std::fs::create_dir(&folder)?;
        let manifest = serde_json::json!({
            "manifest_version": 1, "id": id, "name": id, "version": "1.0.0",
            "entry": "App.tsx", "pages": [{ "id": "main", "title": "Failing" }]
        });
        std::fs::write(folder.join("manifest.json"), manifest.to_string())?;
        std::fs::write(folder.join("App.tsx"), code)?;
        host.install(&folder, false)?;
        host.enable(id)?;
        options.target.extension = id.to_owned();
    }
    if panel {
        options.target = Target::panel(options.target.extension, "convert");
    }

    match options.screenshots.clone() {
        Some(dir) => screenshots(&host, &options, &dir),
        None => {
            open(host, options);
            Ok(())
        }
    }
}

fn open(host: ExtensionHost, options: Options) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            wear(Accent::default(), options.mode, cx);
            let seconds = options.seconds;
            let window = WindowOptions {
                window_bounds: Some(WindowBounds::centered(
                    None,
                    size(px(SIZE.0), px(SIZE.1)),
                    cx,
                )),
                ..WindowOptions::default()
            };
            let opening = gpui_kit::open_window(window, cx, |window, cx| {
                cx.new(|cx| Shell::new(host, options, window, cx))
            });
            cx.spawn(async move |cx| {
                match opening.await {
                    Ok((_, shell)) => {
                        let Some(seconds) = seconds else { return };
                        cx.background_executor()
                            .timer(Duration::from_secs(seconds))
                            .await;
                        cx.update(|cx| {
                            let surface = shell.read(cx).surface.read(cx);
                            println!(
                                "after {seconds} s: running: {}, error: {:?}",
                                surface.is_running(),
                                surface.error()
                            );
                        });
                    }
                    Err(error) => eprintln!("no window: {error}"),
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

/// The app's part of the theme: the accent, 13 px text and 8 px corners.
fn wear(accent: Accent, mode: ThemeMode, cx: &mut App) {
    let hsla = |color: Rgb| Hsla::from(rgb(color.to_u32()));
    let palette = accent.palette(mode.is_dark());
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(8.);
        theme.font_size = px(13.);
        theme.colors.primary = hsla(palette.base);
        theme.colors.primary_hover = hsla(palette.hover);
        theme.colors.primary_active = hsla(palette.active);
        theme.colors.primary_foreground = hsla(palette.on_accent);
        theme.colors.ring = hsla(palette.base);
        // Kit's primary button has colors of its own.
        theme.colors.button_primary = hsla(palette.base);
        theme.colors.button_primary_hover = hsla(palette.hover);
        theme.colors.button_primary_active = hsla(palette.active);
        theme.colors.button_primary_foreground = hsla(palette.on_accent);
    });
}

/// A window with a title row over the extension.
struct Shell {
    surface: Entity<ExtensionSurface>,
    mode: ThemeMode,
    accent: usize,
    _events: Task<()>,
}

impl Shell {
    fn new(
        host: ExtensionHost,
        options: Options,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let events = host.events();
        let events = cx.spawn(async move |_, cx| {
            while let Ok(event) = events.recv_async().await {
                match event {
                    HostEvent::OpenUrl { url, .. } => cx.update(|cx| cx.open_url(&url)),
                    HostEvent::Copy { text, .. } => {
                        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
                    }
                    event => println!("{event:?}"),
                }
            }
        });
        let surface = cx.new(|cx| ExtensionSurface::new(host, options.target, window, cx));
        surface.focus_handle(cx).focus(window, cx);
        Self {
            surface,
            mode: options.mode,
            accent: 0,
            _events: events,
        }
    }

    fn next_accent(&mut self, cx: &mut Context<Self>) {
        let presets = Accent::presets();
        self.accent = (self.accent + 1) % presets.len();
        wear(presets[self.accent], self.mode, cx);
        cx.notify();
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(
                div()
                    .h(px(44.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.surface.read(cx).title()),
                    )
                    .child(
                        Button::new("accent")
                            .ghost()
                            .small()
                            .label(Accent::presets()[self.accent].title())
                            .on_click(cx.listener(|this, _, _, cx| this.next_accent(cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.surface.clone()))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn screenshots(_: &ExtensionHost, _: &Options, _: &Path) -> Result<(), Failure> {
    Err("GPUI has no offscreen renderer on this system".into())
}

/// Draws the window offscreen with one accent, changes it, and draws again: the running extension
/// has to follow.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn screenshots(host: &ExtensionHost, options: &Options, dir: &Path) -> Result<(), Failure> {
    use gpui_kit::test::TestWindowExt;
    use std::sync::Arc;

    std::fs::create_dir_all(dir)?;
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);
    let mode = options.mode;
    cx.update(|cx| wear(Accent::default(), mode, cx));
    let shell = std::rc::Rc::new(std::cell::RefCell::new(None));
    let opened = shell.clone();
    let opening = cx.update(|cx| {
        let window = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(SIZE.0), px(SIZE.1)),
            })),
            focus: false,
            show: false,
            ..WindowOptions::default()
        };
        let (host, options) = (host.clone(), options.clone());
        let opening = gpui_kit::open_window(window, cx, |window, cx| {
            cx.new(|cx| Shell::new(host, options, window, cx))
        });
        cx.spawn(async move |_| *opened.borrow_mut() = Some(opening.await))
    });
    cx.run_until_parked();
    drop(opening);
    let (window, shell) = shell
        .borrow_mut()
        .take()
        .ok_or("the window did not open")??;

    let name = format!(
        "deck-ext-{}-{}{}",
        options.target.extension,
        options.target.id,
        if mode.is_dark() { "" } else { "-light" }
    );
    for accent in ["green", "next-accent"] {
        // The extension's engine runs on a thread of its own, in real time.
        for _ in 0..60 {
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
            std::thread::sleep(Duration::from_millis(16));
        }
        let path = dir.join(format!("{name}-{accent}.png"));
        cx.capture_screenshot(window)?.save(&path)?;
        println!("{}", path.display());
        cx.update(|cx| shell.update(cx, |shell, cx| shell.next_accent(cx)));
    }
    Ok(())
}
