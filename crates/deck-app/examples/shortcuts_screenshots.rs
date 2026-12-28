//! Renders the Shortcuts and Diagnostics pages, the welcome, and the window that says why the
//! application cannot start, to PNG files, without a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example shortcuts_screenshots -- docs/screenshots
//! ```
//!
//! The services run over the stand-ins of [`rizzy_deck::services::headless`]; what the system
//! says about the shortcuts is that of a Wayland desktop.

use deck_core::accent::Accent;
use deck_core::command::Command;
use deck_core::fs::FsError;
use deck_core::settings::{Appearance, SettingsError, Theme};
use deck_core::toml;
use deck_hotkeys::{
    BackendAttempt, BackendKind, BackendStatus, BindingState, HotkeyError, HotkeyStatus,
};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, Entity, HeadlessAppContext, Pixels, Size, Window, px, size};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::shortcuts::{ShortcutsPage, greet};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{Backends, Diagnostic, ServiceError, ServiceId};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::startup::{Problem, ProblemView};
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const SMALLEST: Size<Pixels> = size(px(820.0), px(1200.0));

/// Why macros and the keys of other programs cannot be recorded under Wayland.
const NO_KEYBOARD: &str = "Watching the keyboard and mouse is not available on this Linux system: \
                           only the desktop sees them, and it reports nothing but registered \
                           shortcuts";

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let out = PathBuf::from(args.next().unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    // One process has one application, and the states differ in what the services found.
    let Some(run) = args.next() else {
        let me = std::env::current_exe()?;
        for run in ["usual", "unavailable"] {
            let status = std::process::Command::new(&me)
                .arg(&out)
                .arg(run)
                .status()?;
            if !status.success() {
                return Err(format!("{run} failed").into());
            }
        }
        return Ok(());
    };
    let folder = tempfile::tempdir()?;
    let mut headless = Headless::prepare(folder.path())?;
    let is_usual = run == "usual";
    let mut backends = headless.backends();
    if !is_usual {
        backends = Backends {
            shortcuts: Some(Arc::new(|| {
                let error = ServiceError::unavailable(
                    ServiceId::Shortcuts,
                    "the connection to the desktop failed: no session bus",
                );
                Err(error.with_fix(
                    "Start Rizzy Deck from your desktop, or run \"systemctl --user start dbus\" \
                     and start it again",
                ))
            })),
            ..backends
        };
    }
    headless.run(backends)?;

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
    if is_usual {
        usual(&mut studio)
    } else {
        unavailable(&mut studio)
    }
}

fn usual(studio: &mut Studio) -> Result<()> {
    let services = studio.headless.services.clone();
    services.commands.register(
        Command::new("recorder.mark", "Mark this moment").with_category("Recorder"),
        Arc::new(|_: &_| Ok(())),
    );
    let shortcuts = &services.shortcuts;
    let voices = shortcuts.owner("voices");
    voices.register("robot", "Ctrl+Alt+R".parse()?, "Robot voice")?;
    voices.register("talk", "Ctrl+Alt+T".parse()?, "Push to talk")?;
    let macros = shortcuts.owner("macros");
    macros.register("desk", "Ctrl+Alt+D".parse()?, "Macro: Tidy the desk")?;
    let bind = |id: &str, keys: &str| {
        let refuse = rizzy_deck::services::OnConflict::Refuse;
        shortcuts.bind(&id.into(), keys.parse().ok(), refuse)
    };
    bind("recorder.mark", "Ctrl+F10")?;
    bind("recorder.toggle", "Ctrl+F9")?;
    bind("microphone.toggle_mute", "Ctrl+Alt+M")?;
    bind("mixer.open", "Ctrl+Alt+X")?;
    // These do something in the windows of the application, which the rows say.
    bind("soundboard.stop_all", "F2")?;
    voices.register("robot", "Ctrl+N".parse()?, "Robot voice")?;
    studio.headless.keys.report(wayland);
    let plain = |_: &Entity<ShortcutsPage>, _: &mut Window, _: &mut App| {};

    for problem in services.diagnostics.list() {
        services.diagnostics.clear(problem.service, &problem.key);
    }
    studio.page("shortcuts-populated", WINDOW, plain)?;
    let unfold = |page: &Entity<ShortcutsPage>, _: &mut Window, cx: &mut App| {
        page.update(cx, |page, cx| page.unfold(true, cx));
    };
    studio.page("shortcuts-system", WINDOW, unfold)?;
    studio.page("shortcuts-bound", WINDOW, |page, _, cx| {
        page.update(cx, |page, cx| page.show_only_bound(true, cx));
    })?;
    bind("recorder.mark", "F13")?;
    studio.page("shortcuts-more-modifiers", WINDOW, |page, window, cx| {
        page.update(cx, |page, cx| page.show_only_bound(true, cx));
        window.render_frame(cx);
        window.within("command-recorder.mark").click("options", cx);
    })?;
    bind("recorder.mark", "Ctrl+F10")?;
    studio.page("shortcuts-empty", WINDOW, |_, window, cx| {
        window.press(rizzy_deck::mod_key!("f"), cx);
        window.input("coffee", cx);
    })?;
    studio.diagnostics("diagnostics-none", WINDOW)?;
    studio.recording(
        "shortcuts-conflict",
        WINDOW,
        "microphone.mute",
        Some("Ctrl+Alt+M"),
    )?;
    studio.recording(
        "shortcuts-recording",
        WINDOW,
        "microphone.toggle_mute",
        None,
    )?;

    studio.headless.keys.report(|status| {
        wayland(status);
        for binding in &mut status.bindings {
            match binding.id.as_str() {
                "command:palette.toggle" => binding.state = BindingState::WaitingForUser,
                "command:recorder.toggle" => {
                    binding.keys = vec!["Meta+Shift+R".parse().unwrap()];
                    binding.effective_text = Some("Meta+Shift+R".into());
                }
                "command:mixer.open" => {
                    binding.state = BindingState::Failed;
                    binding.attempts = failed(
                        BackendKind::Portal,
                        "The desktop gave it no keys: you did not allow it, or something else has \
                         them. You can still set them in the desktop's shortcut settings, under \
                         Rizzy Deck.",
                    );
                }
                _ => {}
            }
        }
    });
    report_problems(&services.diagnostics);
    studio.page("shortcuts-health", WINDOW, |page, _, cx| {
        page.update(cx, |page, cx| page.show_only_bound(true, cx));
    })?;
    studio.diagnostics("diagnostics", WINDOW)?;
    studio.wear(Theme::Dark, Accent::Purple, 1.0)?;
    studio.page("shortcuts-purple", WINDOW, unfold)?;
    studio.wear(Theme::Light, Accent::Blue, 1.0)?;
    studio.page("shortcuts-light", WINDOW, unfold)?;
    studio.diagnostics("diagnostics-light", WINDOW)?;

    studio.wear(Theme::Dark, Accent::Green, 2.0)?;
    studio.page("shortcuts-narrow", SMALLEST, plain)?;
    studio.page("shortcuts-narrow-list", SMALLEST, |page, _, cx| {
        page.update(cx, |page, cx| {
            page.show_only_bound(true, cx);
            page.unfold(false, cx);
        });
    })?;
    studio.page("shortcuts-narrow-replaced", SMALLEST, |page, window, cx| {
        page.update(cx, |page, cx| {
            page.show_only_bound(true, cx);
            page.unfold(false, cx);
        });
        window.press(rizzy_deck::mod_key!("f"), cx);
        window.input("robot v", cx);
    })?;
    studio.diagnostics("diagnostics-narrow", SMALLEST)?;
    let mark = "recorder.mark";
    let replace = rizzy_deck::services::OnConflict::Refuse;
    let long = "Meta+Ctrl+Alt+Shift+Backspace".parse().ok();
    services.commands.register(
        Command::new(
            mark,
            "Start or stop recording the microphone and the selected window",
        )
        .with_category("Recorder"),
        Arc::new(|_: &_| Ok(())),
    );
    shortcuts.bind(&mark.into(), long, replace)?;
    macros.register(
        "desk",
        "Meta+Ctrl+Alt+Shift+PageDown".parse()?,
        "Macro: Tidy the desk and close everything that is still open",
    )?;
    studio.page("shortcuts-narrow-long", SMALLEST, |page, window, cx| {
        page.update(cx, |page, cx| page.show_only_bound(true, cx));
        window.press(rizzy_deck::mod_key!("f"), cx);
        window.input("backspace", cx);
    })?;
    studio.recording(
        "shortcuts-narrow-conflict",
        SMALLEST,
        mark,
        Some("Ctrl+Alt+M"),
    )?;

    studio.cx.update(greet);
    studio.welcome("shortcuts-welcome-narrow", SMALLEST)?;
    studio.wear(Theme::Dark, Accent::Green, 1.0)?;
    studio.welcome("shortcuts-welcome-problems", WINDOW)?;
    for service in [ServiceId::Capture, ServiceId::VirtualCamera] {
        let error = ServiceError::unavailable(service, "no session bus");
        services.diagnostics.report_failure(&error);
    }
    studio.welcome("shortcuts-welcome-small", size(px(820.0), px(520.0)))?;
    for problem in services.diagnostics.list() {
        services.diagnostics.clear(problem.service, &problem.key);
    }
    studio.headless.keys.report(wayland);
    studio.welcome("shortcuts-welcome", WINDOW)
}

fn unavailable(studio: &mut Studio) -> Result<()> {
    studio.page("shortcuts-unavailable", WINDOW, |_, _, _| {})?;
    let refused = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let file = "/home/you/.config/rizzy-deck/settings.toml";
    let unreadable = FsError::Read {
        path: file.into(),
        source: refused(),
    };
    studio.problem("startup-problem", &unreadable.into())?;
    let damage = toml::from_str::<toml::Table>("x = [").unwrap_err();
    let damaged = SettingsError::Damaged {
        damage: Box::new(FsError::ParseToml {
            path: file.into(),
            line: Some(1),
            source: Box::new(damage),
        }),
        source: refused(),
    };
    studio.problem("startup-damaged", &damaged)
}

/// What a Wayland desktop reports.
fn wayland(status: &mut HotkeyStatus) {
    status.backends = vec![BackendStatus {
        backend: BackendKind::Portal,
        available: true,
        message: "Registers keys with the desktop, which takes no mouse buttons.".into(),
    }];
    status.capture_problem = Some(NO_KEYBOARD.to_owned());
    for binding in &mut status.bindings {
        binding.backend = Some(BackendKind::Portal);
    }
}

fn failed(backend: BackendKind, message: &str) -> Vec<BackendAttempt> {
    vec![BackendAttempt {
        backend,
        state: BindingState::Failed,
        message: message.into(),
    }]
}

/// Problems as the back ends word them.
fn report_problems(diagnostics: &rizzy_deck::services::Diagnostics) {
    diagnostics.report_failure(
        &ServiceError::unavailable(ServiceId::Input, "no permission for /dev/uinput").with_fix(
            "Allow it for the person at this computer with: echo 'KERNEL==\"uinput\", \
             TAG+=\"uaccess\"' | sudo tee /etc/udev/rules.d/60-rizzy-deck-uinput.rules && sudo \
             udevadm control --reload && sudo udevadm trigger --action=add /dev/uinput . Then \
             start Rizzy Deck again",
        ),
    );
    diagnostics.report(Diagnostic::warning(
        ServiceId::Recorder,
        "ffmpeg",
        "ffmpeg was not found. Install it with your package manager, for example `sudo pacman -S \
         ffmpeg`, `sudo apt install ffmpeg` or `sudo dnf install ffmpeg`",
    ));
}

struct Studio {
    cx: HeadlessAppContext,
    headless: Headless,
    out: PathBuf,
}

impl Studio {
    /// The window of an application that cannot start.
    fn problem(&mut self, name: &str, error: &SettingsError) -> Result<()> {
        let bounds = size(px(520.0), px(360.0));
        let window = self.cx.open_window(bounds, |window, cx| {
            let view = cx.new(|cx| ProblemView::new(Problem::settings(error), window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        self.shoot(name, window.into())
    }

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

    fn open(
        &mut self,
        size: Size<Pixels>,
    ) -> Result<(Entity<MainWindow>, gpui_kit::AnyWindowHandle)> {
        self.open_at("shortcuts", size)
    }

    fn open_at(
        &mut self,
        page: &str,
        size: Size<Pixels>,
    ) -> Result<(Entity<MainWindow>, gpui_kit::AnyWindowHandle)> {
        let entry = pages::find(page).ok_or("no such page")?;
        let mut main = None;
        let window = self.cx.open_window(size, |window, cx| {
            let view = cx.new(|cx| MainWindow::new(entry, window, cx));
            main = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        self.settle();
        Ok((main.ok_or("the window has no view")?, window.into()))
    }

    fn page(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        prepare: impl FnOnce(&Entity<ShortcutsPage>, &mut Window, &mut App),
    ) -> Result<()> {
        let (main, window) = self.open(size)?;
        self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let view = main.read(cx).current_view();
            if let Some(Ok(page)) = view.map(|view| view.downcast::<ShortcutsPage>()) {
                prepare(&page, window, cx);
            }
            window.render_frame(cx);
        })?;
        self.shoot(name, window)
    }

    fn diagnostics(&mut self, name: &str, size: Size<Pixels>) -> Result<()> {
        let (_, window) = self.open_at("diagnostics", size)?;
        self.shoot(name, window)
    }

    fn welcome(&mut self, name: &str, size: Size<Pixels>) -> Result<()> {
        let (_, window) = self.open(size)?;
        self.shoot(name, window)
    }

    /// The page while a shortcut for `command` is recorded, or after these keys were pressed, which
    /// another command has.
    fn recording(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        command: &str,
        taken: Option<&str>,
    ) -> Result<()> {
        let (_, window) = self.open(size)?;
        let row = format!("command-{command}");
        self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.within(row.clone()).find("record");
            // From the search field, since a row below the edge cannot be clicked.
            window.press(rizzy_deck::mod_key!("f"), cx);
            // More steps than there are commands.
            for step in 0.. {
                if window.within(row.clone()).find("record").focused() == Some(true) {
                    break;
                }
                assert!(step < 2000, "{row} cannot be reached with the keyboard");
                window.press("down", cx);
                window.render_frame(cx);
            }
            window.press("enter", cx);
        })?;
        // Under Wayland the window records the keys itself.
        if let Some(taken) = taken
            && !self.headless.services.shortcuts.can_capture()
        {
            let keys = taken.to_lowercase().replace('+', "-");
            self.cx
                .update_window(window, |_, window, cx| window.press(&keys, cx))?;
        }
        for _ in 0..100 {
            let Some(taken) = taken else { break };
            if !self.headless.services.shortcuts.can_capture() {
                break;
            }
            let taken: std::result::Result<_, HotkeyError> = Ok(taken.parse()?);
            if self.headless.keys.finish_capture(taken) {
                break;
            }
            self.settle();
        }
        self.settle();
        self.shoot(name, window)
    }

    fn shoot(&mut self, name: &str, window: gpui_kit::AnyWindowHandle) -> Result<()> {
        self.settle();
        // Animations advance with the frames.
        for _ in 0..12 {
            self.cx
                .update_window(window, |_, window, cx| window.render_frame(cx))?;
            std::thread::sleep(Duration::from_millis(16));
            self.cx.advance_clock(Duration::from_millis(50));
        }
        self.save(name, window)?;
        self.cx
            .update_window(window, |_, window, _| window.remove_window())?;
        self.settle();
        Ok(())
    }

    fn save(&mut self, name: &str, window: gpui_kit::AnyWindowHandle) -> Result<()> {
        let path: &Path = &self.out.join(format!("{name}.png"));
        self.cx.capture_screenshot(window)?.save(path)?;
        println!("{}", path.display());
        Ok(())
    }
}
