//! Renders the Extensions page to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example screenshots_extensions -- docs/screenshots
//! ```
//!
//! The extension host is the real one, over a folder that is thrown away. What is installed there
//! are the example in `extensions/examples` and a few extensions made up here for a state each.

use deck_core::accent::Accent;
use deck_core::command::Invocation;
use deck_core::serde_json::{Value, json};
use deck_core::settings::{Appearance, Theme};
use deck_ext::{ExtensionHost, Target};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, Focusable as _, HeadlessAppContext, Pixels,
    Render, Size, Window, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::extensions::ExtensionsPage;
use rizzy_deck::palette::{PaletteView, SubView};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const NARROW: Size<Pixels> = size(px(406.0), px(720.0));
const PALETTE: Size<Pixels> = size(px(750.0), px(480.0));

fn main() -> Result {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    // Native Shell sends to the first GPUI application of a process, so the one with pages that
    // run comes first.
    populated(&out)?;
    empty(&out)?;
    unavailable(&out)?;
    println!("{}", out.display());
    Ok(())
}

/// An application over the services of `app`, and where to put its pictures.
struct Studio<'a> {
    cx: HeadlessAppContext,
    app: &'a Headless,
    out: &'a Path,
}

impl<'a> Studio<'a> {
    fn new(app: &'a Headless, out: &'a Path) -> Result<Self> {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.allow_parking();
        let (services, requests) = (app.services.clone(), app.requests.clone());
        cx.update(|cx| app::install(services, requests, cx));
        let mut studio = Self { cx, app, out };
        studio.wear(Theme::Dark, Accent::Green, 1.0)?;
        Ok(studio)
    }

    fn wear(&mut self, theme: Theme, accent: Accent, ui_scale: f64) -> Result {
        self.app.services.settings.set(&Appearance {
            theme,
            accent,
            ui_scale,
            glass: false,
            ..Default::default()
        })?;
        self.wait();
        Ok(())
    }

    /// Lets threads and extensions do their work.
    fn wait(&mut self) {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(20));
            self.cx.run_until_parked();
        }
    }

    fn window<V: Render>(
        &mut self,
        size: Size<Pixels>,
        build: impl FnOnce(&mut Window, &mut gpui_kit::Context<V>) -> V + 'static,
    ) -> Result<(Entity<V>, AnyWindowHandle)> {
        let mut view = None;
        let window = self.cx.open_window(size, |window, cx| {
            let entity = cx.new(|cx| build(window, cx));
            view = Some(entity.clone());
            cx.new(|cx| Root::new(entity, window, cx))
        })?;
        Ok((view.ok_or("the window has no view")?, window.into()))
    }

    fn page(&mut self, size: Size<Pixels>) -> Result<(Entity<ExtensionsPage>, AnyWindowHandle)> {
        let entry = pages::find("extensions").ok_or("no such page")?;
        let (main, window) =
            self.window(size, move |window, cx| MainWindow::new(entry, window, cx))?;
        let page = self.cx.update(|cx| main.read(cx).current_view());
        let page = page
            .and_then(|page| page.downcast().ok())
            .ok_or("no page")?;
        // A page hands on its focus only in a window that is active.
        self.act(window, |window, _| window.activate_window())?;
        Ok((page, window))
    }

    fn act(
        &mut self,
        window: AnyWindowHandle,
        action: impl FnOnce(&mut Window, &mut App),
    ) -> Result {
        self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            action(window, cx);
            window.render_frame(cx);
        })?;
        self.wait();
        Ok(())
    }

    fn shoot(&mut self, window: AnyWindowHandle, name: &str) -> Result {
        for _ in 0..3 {
            // Animations go by this clock.
            self.cx.advance_clock(Duration::from_millis(300));
            self.wait();
            self.cx
                .update_window(window, |_, window, cx| window.render_frame(cx))?;
        }
        self.save(window, name)
    }

    /// Saves what is on the screen now.
    fn save(&mut self, window: AnyWindowHandle, name: &str) -> Result {
        let image = self.cx.capture_screenshot(window)?;
        image.save(self.out.join(format!("extensions-{name}.png")))?;
        Ok(())
    }

    fn close(&mut self, window: AnyWindowHandle) -> Result {
        self.cx
            .update_window(window, |_, window, _| window.remove_window())?;
        self.cx.run_until_parked();
        Ok(())
    }
}

/// A folder with a plain name, because pages show it. It is the same for every run, so that the pictures are.
fn plain_folder() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("rizzy-deck")
        .rand_bytes(0)
        .tempdir()
}

fn populated(out: &Path) -> Result {
    let folder = plain_folder()?;
    let app = Headless::start(folder.path())?;
    let host = app.services.extensions.host()?;
    let sources = folder.path().join("sources");
    // The review shows where an extension is from, so not from a folder of whoever runs this.
    let example = sources.join("color-tools-tsx");
    std::fs::create_dir_all(&example)?;
    let original =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions/examples/color-tools-tsx");
    for file in std::fs::read_dir(original)? {
        let file = file?;
        if file.file_type()?.is_file() {
            std::fs::copy(file.path(), example.join(file.file_name()))?;
        }
    }
    host.install(&example, false)?;
    host.enable("color-tools-tsx")?;
    install_samples(&host, &sources)?;
    let mut studio = Studio::new(&app, out)?;

    let (page, window) = studio.page(WINDOW)?;
    studio.shoot(window, "list")?;
    // Color Tools as a page, and what a change of the accent does to it while it runs.
    studio.act(window, |window, cx| window.click("open-main", cx))?;
    studio.shoot(window, "page")?;
    studio.wear(Theme::Dark, Accent::Purple, 1.0)?;
    studio.shoot(window, "page-accent")?;
    studio.act(window, |window, cx| window.press("alt-left", cx))?;
    studio.shoot(window, "list-accent")?;
    studio.wear(Theme::Light, Accent::Blue, 1.0)?;
    studio.shoot(window, "light")?;
    studio.wear(Theme::Dark, Accent::Green, 1.0)?;

    let select = |studio: &mut Studio, row: &'static str| {
        studio.act(window, move |window, cx| window.click(row, cx))
    };
    select(&mut studio, "extension-color-tools-tsx")?;
    studio.shoot(window, "installed")?;
    studio.act(window, |window, cx| window.click("uninstall", cx))?;
    studio.shoot(window, "uninstall")?;
    studio.wear(Theme::Light, Accent::Yellow, 1.0)?;
    studio.shoot(window, "uninstall-light")?;
    studio.wear(Theme::Dark, Accent::Green, 1.0)?;
    studio.act(window, |window, cx| window.press("escape", cx))?;
    select(&mut studio, "extension-timers")?;
    studio.shoot(window, "settings")?;
    select(&mut studio, "extension-standup-notes")?;
    studio.shoot(window, "broken")?;
    select(&mut studio, "extension-team-chat")?;
    studio.shoot(window, "needs-approval")?;
    studio.act(window, |window, cx| window.click("review", cx))?;
    studio.shoot(window, "review")?;
    studio.wear(Theme::Light, Accent::Yellow, 1.0)?;
    studio.shoot(window, "review-light")?;
    studio.wear(Theme::Dark, Accent::Green, 1.0)?;
    studio.act(window, |window, cx| window.press("escape", cx))?;
    let nothing = sources.join("holiday-photos");
    std::fs::create_dir_all(&nothing)?;
    // Not the folder of whoever runs this.
    let inspected = page.clone();
    studio.act(window, move |window, cx| {
        inspected.update(cx, |page, cx| page.inspect_folder(nothing, window, cx));
    })?;
    studio.shoot(window, "not-installed")?;
    studio.act(window, |window, cx| {
        window.click("dismiss-not-installed", cx)
    })?;

    let (inspected, timers) = (page.clone(), sources.join("timers"));
    studio.act(window, move |window, cx| {
        inspected.update(cx, |page, cx| page.inspect_folder(timers, window, cx));
    })?;
    studio.shoot(window, "replace")?;
    studio.act(window, |window, cx| window.press("escape", cx))?;

    // It throws until it is stopped.
    app.services
        .commands
        .invoke(&Invocation::new("ext.weather.refresh"))?;
    select(&mut studio, "extension-weather")?;
    studio.shoot(window, "resting")?;
    for (id, name) in [("main", "page-warning"), ("map", "page-error")] {
        let page = page.clone();
        studio.act(window, move |window, cx| {
            page.update(cx, |page, cx| {
                page.open(Target::page("weather", id), window, cx)
            });
        })?;
        studio.shoot(window, name)?;
    }
    host.disable("weather")?;
    studio.wait();
    studio.shoot(window, "page-off")?;
    host.enable("weather")?;
    studio.act(window, |window, cx| window.press("alt-left", cx))?;
    select(&mut studio, "developer")?;
    studio.shoot(window, "developer")?;
    studio.close(window)?;

    let (page, window) = studio.page(NARROW)?;
    studio.shoot(window, "narrow-list")?;
    studio.act(window, |window, cx| window.press("enter", cx))?;
    studio.shoot(window, "narrow-detail")?;
    studio.act(window, |window, cx| window.click("open-main", cx))?;
    studio.shoot(window, "narrow-page")?;
    studio.act(window, |window, cx| window.press("alt-left", cx))?;
    let folder = example.clone();
    host.uninstall("color-tools-tsx", false)?;
    studio.act(window, move |window, cx| {
        page.update(cx, |page, cx| page.inspect_folder(folder, window, cx));
    })?;
    studio.shoot(window, "narrow-review")?;
    // A frame before the installation runs.
    studio.cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("accept", cx);
        window.render_frame(cx);
    })?;
    studio.save(window, "narrow-installing")?;
    studio.wait();
    studio.act(window, |window, cx| window.click("open-main", cx))?;
    studio.act(window, |window, cx| window.press("alt-left", cx))?;
    studio.close(window)?;

    // Names and lists longer than their places.
    let name = "A Remarkably Long Extension Name That Will Not Fit";
    for index in 0..12 {
        let id = format!("station-{index:02}");
        let title = format!("Station {index:02}");
        let (name, version) = match index {
            3 => (name, "10.12.133-beta.12"),
            _ => (title.as_str(), "1.0.0"),
        };
        add_sample(
            &host,
            &sources,
            &id,
            r#"import { mount, Text } from "nsh"; mount(() => <Text>Hello</Text>);"#,
            json!({
                "manifest_version": 1, "id": id, "name": name, "version": version,
                "author": "Jonas", "description": "One more station.", "icon": "radio",
                "entry": "App.tsx", "pages": [{ "id": "main", "title": "Departures" }]
            }),
        )?;
        host.enable(&id)?;
    }
    let (page, window) = studio.page(WINDOW)?;
    studio.act(window, |window, cx| {
        window.click("extension-station-03", cx);
    })?;
    for _ in 0..9 {
        studio.act(window, |window, cx| window.press("down", cx))?;
    }
    studio.shoot(window, "long-list")?;
    studio.close(window)?;
    drop(page);
    let (page, window) = studio.page(NARROW)?;
    studio.act(window, move |window, cx| {
        page.update(cx, |page, cx| {
            page.open(Target::page("station-03", "main"), window, cx)
        });
    })?;
    studio.shoot(window, "narrow-long-name")?;
    studio.close(window)?;

    // The largest interface in the window it opens with.
    studio.wear(Theme::Dark, Accent::Green, 1.5)?;
    let (page, window) = studio.page(WINDOW)?;
    studio.act(window, |window, cx| window.press("enter", cx))?;
    studio.shoot(window, "scale-150")?;
    studio.act(window, |window, cx| window.click("open-main", cx))?;
    studio.shoot(window, "scale-150-page")?;
    for (id, name) in [
        ("main", "scale-150-page-warning"),
        ("map", "scale-150-page-error"),
    ] {
        let page = page.clone();
        studio.act(window, move |window, cx| {
            page.update(cx, |page, cx| {
                page.open(Target::page("weather", id), window, cx)
            });
        })?;
        studio.shoot(window, name)?;
    }
    studio.close(window)?;
    studio.wear(Theme::Dark, Accent::Green, 1.0)?;

    for (query, name) in [
        ("color tools", "palette-page"),
        ("#ff8800", "palette-answers"),
    ] {
        let (view, window) = studio.window(PALETTE, PaletteView::new)?;
        studio.act(window, |window, cx| {
            view.update(cx, |view, cx| {
                view.focus(window, cx);
                view.set_query(query, window, cx);
            });
        })?;
        studio.shoot(window, name)?;
        studio.close(window)?;
    }
    let (view, window) = studio.window(PALETTE, PaletteView::new)?;
    let host = host.clone();
    studio.act(window, |window, cx| {
        let target = Target::panel("color-tools", "convert");
        let surface = cx.new(|cx| deck_ext::ExtensionSurface::new(host, target, window, cx));
        let panel = SubView {
            title: surface.read(cx).title(),
            focus: Some(surface.focus_handle(cx)),
            view: surface.into(),
        };
        view.update(cx, |view, cx| view.push(panel, window, cx));
    })?;
    studio.shoot(window, "palette-panel")?;
    studio.close(window)
}

fn empty(out: &Path) -> Result {
    let folder = plain_folder()?;
    let mut app = Headless::prepare(folder.path())?;
    let mut backends = app.backends();
    backends.extensions = Some(Vec::new());
    app.run(backends)?;
    let mut studio = Studio::new(&app, out)?;
    let (_, window) = studio.page(WINDOW)?;
    studio.shoot(window, "empty")?;
    studio.close(window)
}

fn unavailable(out: &Path) -> Result {
    let folder = plain_folder()?;
    let mut app = Headless::prepare(folder.path())?;
    // A file is in the way of the folder.
    std::fs::write(app.services.paths.data_dir.join("extensions"), "")?;
    let backends = app.backends();
    app.run(backends)?;
    let mut studio = Studio::new(&app, out)?;
    let (_, window) = studio.page(WINDOW)?;
    studio.shoot(window, "unavailable")?;
    studio.close(window)
}

fn add_sample(
    host: &ExtensionHost,
    sources: &Path,
    id: &str,
    code: &str,
    manifest: Value,
) -> Result {
    let folder = sources.join(id);
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("manifest.json"), manifest.to_string())?;
    std::fs::write(folder.join("App.tsx"), code)?;
    host.install(&folder, true)?;
    Ok(())
}

/// One extension for each state.
fn install_samples(host: &ExtensionHost, sources: &Path) -> Result {
    let hello = r#"import { mount, Text } from "nsh"; mount(() => <Text>Hello</Text>);"#;
    let add = |id: &str, code: &str, manifest: Value| add_sample(host, sources, id, code, manifest);
    add(
        "timers",
        hello,
        json!({
            "manifest_version": 1, "id": "timers", "name": "Timers", "version": "2.3.1",
            "author": "Ana Ruiz", "description": "Countdowns that tell you when time is up.",
            "icon": "timer", "entry": "App.tsx",
            "capabilities": { "notifications": true, "commands": ["macros.stop_all", "microphone.toggle_mute"] },
            "pages": [{ "id": "main", "title": "Timers", "icon": "timer" }],
            "commands": [{ "id": "start", "title": "Start a Timer", "icon": "play",
                           "shortcut": "Ctrl+Alt+T" }],
            "settings": [
                { "key": "minutes", "title": "Length", "description": "In minutes.",
                  "type": "number", "min": 1, "max": 60, "default": 25 },
                { "key": "sound", "title": "Sound", "type": "choice", "default": "bell",
                  "options": [{ "value": "bell", "label": "Bell" },
                              { "value": "wood", "label": "Wood block" },
                              { "value": "none", "label": "None" }] },
                { "key": "color", "title": "Color", "type": "color", "default": "#f59e0b" },
                { "key": "message", "title": "Message", "type": "text", "default": "Time is up" },
                { "key": "names", "title": "Presets", "type": "list",
                  "default": ["Tea", "Stand-up"] }
            ]
        }),
    )?;
    host.enable("timers")?;

    let chat = |version: &str, capabilities: Value| {
        json!({
            "manifest_version": 1, "id": "team-chat", "name": "Team Chat", "version": version,
            "author": "Northwind", "description": "Unread messages and quick replies.",
            "icon": "messages-square", "entry": "App.tsx", "capabilities": capabilities,
            "pages": [{ "id": "main", "title": "Messages", "icon": "messages-square" }]
        })
    };
    add(
        "team-chat",
        hello,
        chat("1.4.0", json!({ "notifications": true })),
    )?;
    host.enable("team-chat")?;
    let more = json!({ "notifications": true, "network": ["api.example.com"],
                       "open_url": ["https"], "clipboard": true });
    add("team-chat", hello, chat("1.5.0", more))?;

    add(
        "weather",
        r#"import { host, mount, Text, View } from "nsh";
           const surface = host.params.surface;
           if (surface.id === "map") throw new Error("no tiles for this region");
           if (surface.kind === "background") {
             host.on("deck.command", () => {
               setInterval(() => { throw new Error("the station did not answer"); }, 1);
             });
           } else {
             setTimeout(() => { throw new Error("the forecast for tomorrow is missing"); }, 20);
           }
           mount(() => (
             <View style={{ padding: 20 }}><Text>Partly cloudy, 14 degrees</Text></View>
           ));"#,
        json!({
            "manifest_version": 1, "id": "weather", "name": "Weather", "version": "0.4.0",
            "author": "Jonas", "description": "The forecast for where you are.",
            "icon": "cloud-sun", "entry": "App.tsx",
            "pages": [{ "id": "main", "title": "Forecast", "icon": "cloud-sun" },
                      { "id": "map", "title": "Rain map", "icon": "map" }],
            "commands": [{ "id": "refresh", "title": "Refresh the Forecast",
                           "icon": "refresh-cw" }]
        }),
    )?;
    host.enable("weather")?;

    let broken = host.directory().join("standup-notes");
    std::fs::create_dir_all(&broken)?;
    std::fs::write(
        broken.join("manifest.json"),
        r#"{ "manifest_version": 1, "id": "standup-notes", "name": "Stand-up Notes",
             "version": "1.0", "entry": "App.tsx" }"#,
    )?;
    host.reload()?;
    Ok(())
}
