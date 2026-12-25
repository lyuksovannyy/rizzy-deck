//! Renders the Macros page to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example macro_screenshots -- docs/screenshots
//! ```
//!
//! The services are the real ones over stand-ins for the devices, in a folder of their own, so what
//! the images show is what the page does.

use deck_core::accent::Accent;
use deck_core::command::Invocation;
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::settings::{Appearance, Theme};
use deck_core::shortcut::Trigger;
use deck_macros::{
    Action, ActionPath, AppFilter, Macro, MacroId, MoveTarget, PathSegment, Phase, RepeatCount,
    TriggerMode,
};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, Entity, HeadlessAppContext, Pixels, Size, Window, px, size};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::macros::MacrosPage;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Failure = Box<dyn Error>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const TALL: Size<Pixels> = size(px(1080.0), px(1040.0));
const NARROW_TALL: Size<Pixels> = size(px(820.0), px(1600.0));
/// The smallest window, which at the largest interface scale leaves the page 350 design pixels.
const SMALLEST: Size<Pixels> = size(px(820.0), px(520.0));

fn main() -> Result<(), Failure> {
    let out = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .unwrap_or_else(|| "docs/screenshots".into()),
    );
    std::fs::create_dir_all(&out)?;

    let mut stage = Stage::new(&out, |_| Ok(()))?;
    stage.shoot("macros-empty", WINDOW, |_, _, _| {})?;
    for makro in library() {
        stage.app.services.macros.save(makro)?;
    }
    stage.wait();
    stage.shoot("macros", TALL, |page, window, cx| {
        select(page, "burst", 1, window, cx);
    })?;
    let shown = stage.open(WINDOW)?;
    stage.act(&shown, |page, window, cx| {
        open(page, "hello", window, cx);
        window.render_frame(cx);
        window.click("press-add", cx);
    })?;
    // The search field has the keyboard by now.
    stage.act(&shown, |_, window, cx| window.input("wa", cx))?;
    stage.save(shown, "macros-add-action")?;
    stage.shoot("macros-problems", TALL, |page, window, cx| {
        open(page, "mute", window, cx);
        let editor = page.read(cx).editor().cloned();
        if let Some(editor) = editor {
            editor.update(cx, |editor, cx| {
                let path = ActionPath::top(Phase::Press, 0);
                editor.select(Some(path), true, window, cx);
            });
        }
    })?;
    stage.shoot("macros-key", TALL, |page, window, cx| {
        open(page, "keys", window, cx);
        if let Some(editor) = page.read(cx).editor().cloned() {
            editor.update(cx, |editor, cx| {
                editor.select(Some(ActionPath::top(Phase::Press, 0)), true, window, cx);
            });
        }
    })?;
    stage.shoot("macros-trigger", TALL, |page, window, cx| {
        open(page, "burst", window, cx);
        window.render_frame(cx);
        window.click("trigger-summary", cx);
    })?;
    let shown = stage.open(WINDOW)?;
    stage.act(&shown, |page, window, cx| {
        open(page, "hello", window, cx);
        window.render_frame(cx);
        window.click("macro-name", cx);
    })?;
    // Tab shows where the keyboard is.
    stage.act(&shown, |_, window, cx| window.press("shift-tab", cx))?;
    stage.act(&shown, |_, window, cx| window.press("tab", cx))?;
    stage.save(shown, "macros-name")?;
    let shown = stage.open(WINDOW)?;
    stage.act(&shown, |page, window, cx| {
        open(page, "hello", window, cx);
        window.render_frame(cx);
        window.click("keys-hint", cx);
    })?;
    stage.save(shown, "macros-keys-list")?;
    stage.record("macros-record")?;
    stage.wear(Appearance {
        accent: Accent::Orange,
        glass: false,
        ..Default::default()
    })?;
    stage.running("macros-orange")?;
    stage.wear(Appearance {
        theme: Theme::Light,
        glass: false,
        ..Default::default()
    })?;
    stage.shoot("macros-light", WINDOW, |page, window, cx| {
        select(page, "burst", 1, window, cx);
    })?;
    stage.wear(Appearance {
        glass: false,
        ui_scale: 2.0,
        ..Default::default()
    })?;
    stage.shoot("macros-narrow", SMALLEST, |_, _, _| {})?;
    stage.shoot("macros-narrow-editor", SMALLEST, |page, window, cx| {
        open(page, "burst", window, cx);
    })?;
    stage.shoot("macros-narrow-keys", SMALLEST, |page, window, cx| {
        open(page, "burst", window, cx);
        window.render_frame(cx);
        window.click("keys-hint", cx);
    })?;
    stage.shoot("macros-narrow-form", NARROW_TALL, |page, window, cx| {
        open(page, "keys", window, cx);
        if let Some(editor) = page.read(cx).editor().cloned() {
            editor.update(cx, |editor, cx| {
                editor.select(Some(ActionPath::top(Phase::Press, 0)), true, window, cx);
            });
        }
    })?;
    stage.wear(Appearance {
        glass: false,
        ..Default::default()
    })?;
    for makro in more() {
        stage.app.services.macros.save(makro)?;
    }
    stage.wait();
    stage.shoot("macros-many", WINDOW, |page, window, cx| {
        open(page, "m04", window, cx);
    })?;
    drop(stage);

    // A file where the folder with the macros should be.
    // A plain name, because the page shows it.
    let plain = tempfile::Builder::new()
        .prefix("rizzy-deck")
        .rand_bytes(0)
        .tempdir()?;
    let mut stage = Stage::at(plain, &out, |folder| {
        let place = folder.join("data").join("macros");
        std::fs::create_dir_all(place.parent().ok_or("no folder")?)?;
        Ok(std::fs::write(place, "in the way")?)
    })?;
    stage.shoot("macros-unavailable", WINDOW, |_, _, _| {})?;
    println!("{}", out.display());
    Ok(())
}

/// Shows a macro.
fn open(page: &Entity<MacrosPage>, id: &str, window: &mut Window, cx: &mut App) {
    page.update(cx, |page, cx| page.open(&MacroId::new(id), window, cx));
}

/// Shows a macro with an action of the press phase open.
fn select(page: &Entity<MacrosPage>, id: &str, action: usize, window: &mut Window, cx: &mut App) {
    open(page, id, window, cx);
    if let Some(editor) = page.read(cx).editor().cloned() {
        editor.update(cx, |editor, cx| {
            let path = ActionPath {
                phase: Phase::Press,
                segments: vec![PathSegment::Index(action), PathSegment::Index(0)],
            };
            editor.select(Some(path), true, window, cx);
            editor.focus_actions(window, cx);
        });
    }
}

/// Macros of someone who has some.
fn library() -> Vec<Macro> {
    let makro = |id: &str, name: &str, keys: &str, mode| {
        let mut makro = Macro::new(name);
        makro.id = MacroId::new(id);
        makro.trigger.shortcut = keys.parse().ok();
        makro.trigger.mode = mode;
        makro
    };
    let tap = |key| Action::KeyTap {
        key,
        modifiers: Modifiers::NONE,
        hold_ms: None,
    };
    let wait = |ms, max_ms| Action::Delay { ms, max_ms };

    let mut burst = makro("burst", "Farm loop", "Ctrl+Alt+F6", TriggerMode::Toggle);
    burst.description = "Clicks through the harvest, then sells".into();
    burst.target_apps = AppFilter {
        allow: vec!["factorio".into(), "stardew*".into()],
        deny: Vec::new(),
    };
    burst.press = vec![
        Action::MouseMove(MoveTarget::Fraction {
            x: 0.5,
            y: 0.4,
            offset_x: 0,
            offset_y: 0,
        }),
        Action::Repeat {
            count: RepeatCount::Times(12),
            actions: vec![
                Action::Delay {
                    ms: 80,
                    max_ms: Some(140),
                },
                Action::MouseClick {
                    button: MouseButton::Left,
                    count: 1,
                },
            ],
        },
        Action::IfFocused {
            apps: vec!["factorio".into()],
            then: vec![tap(Key::E), wait(200, None)],
            otherwise: vec![Action::Repeat {
                count: RepeatCount::Times(0),
                actions: vec![Action::TypeText {
                    text: "/sell all".into(),
                    interval_ms: 0,
                }],
            }],
        },
    ];
    burst.release = vec![tap(Key::Escape)];

    let mut talk = makro(
        "talk",
        "Push to talk",
        "F13",
        TriggerMode::Hold { repeat: false },
    );
    talk.press = vec![Action::MicMute {
        state: deck_macros::MicMute::Off,
    }];
    talk.release = vec![Action::MicMute {
        state: deck_macros::MicMute::On,
    }];

    let once = TriggerMode::default();
    let mut hello = makro("hello", "Sign a message", "Ctrl+Shift+F9", once);
    hello.press = vec![
        Action::TypeText {
            text: "Best regards".into(),
            interval_ms: 0,
        },
        tap(Key::Enter),
    ];
    hello.target_apps.deny = vec!["konsole".into()];

    let mut mute = makro("mute", "Streaming desk", "Mouse5", once);
    mute.trigger.shortcut = "Ctrl+F10".parse().ok();
    mute.press = vec![
        Action::MicRules(
            deck_macros::MicRules::parse(["discord", "!obs", "!all"], 0.8).unwrap_or_default(),
        ),
        Action::InvokeCommand(Invocation::new("recorder.show_scene")),
        Action::KeyDown {
            key: Key::ShiftLeft,
        },
        Action::OpenUrl {
            url: "example".into(),
        },
    ];
    mute.enabled = false;

    let mut keys = makro("keys", "Copy and paste", "F14", once);
    let modifiers = Modifiers::CTRL;
    keys.press = vec![
        Action::KeyTap {
            key: Key::C,
            modifiers,
            hold_ms: None,
        },
        wait(120, None),
        Action::KeyTap {
            key: Key::V,
            modifiers,
            hold_ms: None,
        },
    ];
    vec![burst, talk, hello, mute, keys]
}

/// Enough macros to scroll, with a long name and many keys among them.
fn more() -> Vec<Macro> {
    let names = [
        "Accept the next trade",
        "Boss timer",
        "Clear the chat",
        "Deafen on Discord",
        "Every window on the left monitor, then the browser",
        "Fish until stopped",
        "Go to the office scene",
        "Heal the party",
        "Inventory",
        "Jump and shoot",
        "Kick off the stream",
        "Lights",
        "Mark this moment",
    ];
    let named = |(index, name): (usize, &str)| {
        let mut makro = Macro::new(name);
        makro.id = MacroId::new(format!("m{index:02}"));
        let keys = match index {
            4 => "Ctrl+Alt+Shift+Meta+F12".to_owned(),
            2 => String::new(),
            _ => format!("Alt+F{}", index + 1),
        };
        makro.trigger.shortcut = keys.parse().ok();
        if index == 5 {
            makro.trigger.mode = TriggerMode::Toggle;
        }
        if index == 4 {
            makro.target_apps.allow = vec!["firefox".into(), "code".into()];
        }
        makro.enabled = index != 7;
        makro.press = vec![Action::Delay {
            ms: 50,
            max_ms: None,
        }];
        makro
    };
    names.into_iter().enumerate().map(named).collect()
}

struct Stage {
    cx: HeadlessAppContext,
    app: Headless,
    out: PathBuf,
    _folder: tempfile::TempDir,
}

impl Stage {
    fn new(
        out: &Path,
        prepare: impl FnOnce(&Path) -> Result<(), Failure>,
    ) -> Result<Self, Failure> {
        Self::at(tempfile::tempdir()?, out, prepare)
    }

    fn at(
        folder: tempfile::TempDir,
        out: &Path,
        prepare: impl FnOnce(&Path) -> Result<(), Failure>,
    ) -> Result<Self, Failure> {
        prepare(folder.path())?;
        let mut app = Headless::prepare(folder.path())?;
        app.services.settings.set(&Appearance {
            glass: false,
            ..Default::default()
        })?;
        let backends = app.backends();
        app.run(backends)?;
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        // The main thread waits for those of the services.
        cx.allow_parking();
        let (services, requests) = (app.services.clone(), app.requests.clone());
        cx.update(|cx| app::install(services, requests, cx));
        Ok(Self {
            cx,
            app,
            out: out.to_owned(),
            _folder: folder,
        })
    }

    fn wear(&mut self, look: Appearance) -> Result<(), Failure> {
        self.app.services.settings.set(&look)?;
        self.wait();
        Ok(())
    }

    /// Lets the services and the page come to rest.
    fn wait(&mut self) {
        for _ in 0..15 {
            std::thread::sleep(Duration::from_millis(20));
            self.cx.run_until_parked();
        }
    }

    fn open(&mut self, size: Size<Pixels>) -> Result<Shown, Failure> {
        let entry = pages::find("macros").ok_or("no such page")?;
        let mut main = None;
        let window = self.cx.open_window(size, |window, cx| {
            let view = cx.new(|cx| MainWindow::new(entry, window, cx));
            main = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        let main = main.ok_or("the window has no view")?;
        self.wait();
        let page = self
            .cx
            .update(|cx| main.read(cx).current_view())
            .and_then(|view| view.downcast::<MacrosPage>().ok())
            .ok_or("the window shows another page")?;
        Ok(Shown {
            window: window.into(),
            page,
        })
    }

    fn act(
        &mut self,
        shown: &Shown,
        act: impl FnOnce(&Entity<MacrosPage>, &mut Window, &mut App),
    ) -> Result<(), Failure> {
        self.cx.update_window(shown.window, |_, window, cx| {
            window.render_frame(cx);
            act(&shown.page, window, cx);
            window.render_frame(cx);
        })?;
        self.wait();
        Ok(())
    }

    fn save(&mut self, shown: Shown, name: &str) -> Result<(), Failure> {
        for _ in 0..3 {
            self.wait();
            self.act(&shown, |_, _, _| {})?;
        }
        let image = self.cx.capture_screenshot(shown.window)?;
        image.save(self.out.join(format!("{name}.png")))?;
        self.cx
            .update_window(shown.window, |_, window, _| window.remove_window())?;
        self.wait();
        Ok(())
    }

    fn shoot(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        prepare: impl FnOnce(&Entity<MacrosPage>, &mut Window, &mut App),
    ) -> Result<(), Failure> {
        let shown = self.open(size)?;
        self.act(&shown, prepare)?;
        self.save(shown, name)
    }

    /// Records some keys and shows them before they are used.
    fn record(&mut self, name: &str) -> Result<(), Failure> {
        let shown = self.open(TALL)?;
        self.act(&shown, |page, window, cx| {
            open(page, "hello", window, cx);
            window.render_frame(cx);
            window.click("record-actions", cx);
        })?;
        for key in [Key::H, Key::I, Key::Enter] {
            for down in [true, false] {
                self.app.keys.raw(Trigger::Key(key), down);
                std::thread::sleep(Duration::from_millis(60));
            }
        }
        self.app.keys.raw(Trigger::Key(Key::Escape), true);
        self.wait();
        self.save(shown, name)
    }

    /// Shows a macro that is held and another one after a test run.
    fn running(&mut self, name: &str) -> Result<(), Failure> {
        let shown = self.open(WINDOW)?;
        self.app.keys.press("macros:talk");
        self.act(&shown, |page, window, cx| {
            open(page, "hello", window, cx);
            window.render_frame(cx);
            window.click("test-run", cx);
        })?;
        for _ in 0..3 {
            self.cx.advance_clock(Duration::from_secs(1));
            self.wait();
        }
        self.save(shown, name)?;
        self.app.keys.release("macros:talk");
        Ok(())
    }
}

struct Shown {
    window: gpui_kit::AnyWindowHandle,
    page: Entity<MacrosPage>,
}
