//! Starting the process.

use crate::assets::Assets;
use crate::cli::{Cli, HELP, RemoteCommand, files_of_urls};
use crate::ipc::{self, IpcError, Reached, Refusal};
use crate::services::viewer::ViewJob;
use crate::services::{Backends, Request, Services};
use crate::system::{activation, autostart, console, signals};
use crate::{
    bridge, builtin_keys, clipboard, commands, emoji, logging, pages, palette, scan, shell,
    startup, theme, ui, unused_keys,
};
use deck_core::flume::{self, Receiver};
use deck_core::paths::{HOME_ENV, Paths};
use deck_core::settings::{General, SettingsStore};
use gpui_kit::{App, AppContext as _, QuitMode};
use std::cell::Cell;
use std::ffi::OsString;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// What a wrong command line exits with, as is usual.
const USAGE: u8 = 2;

/// How long a start without a command waits for files on macOS, which hands them over in an event and not in the
/// command line. It is on its way when the application is asked what to do first.
const FILES_PATIENCE: Duration = Duration::from_millis(150);

/// When the process began.
pub(crate) static BEGUN: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Runs the program with these arguments, without the program's name.
pub fn main(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    LazyLock::force(&BEGUN);
    let args: Vec<OsString> = args.into_iter().collect();
    if !args.is_empty() {
        console::attach();
    }
    let cli = match Cli::parse(args) {
        Ok(cli) => cli,
        Err(error) => {
            eprintln!("rizzy-deck: {error}\nTry \"rizzy-deck --help\".");
            return ExitCode::from(USAGE);
        }
    };
    match cli {
        Cli::Help => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Cli::Version => {
            println!("rizzy-deck {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Cli::Run { minimized } => start(None, minimized),
        Cli::Send(command) => start(Some(command), false),
    }
}

/// Hands the command to the running instance, or becomes it.
fn start(command: Option<RemoteCommand>, minimized: bool) -> ExitCode {
    let paths = match Paths::resolve().and_then(|paths| paths.create_all().map(|()| paths)) {
        Ok(paths) => paths,
        Err(error) => return cannot_start(&command, startup::Problem::folders(&error)),
    };
    let message = || for_running_instance(command.clone(), minimized);
    let instance = match ipc::claim_or_send(&paths, message) {
        Ok(Reached::Alone(instance)) => instance,
        Ok(Reached::Answered) => return ExitCode::SUCCESS,
        Err(error @ (IpcError::Refused(_) | IpcError::TooLong)) => return fail(&error),
        Err(error @ IpcError::Lock { .. }) => {
            return cannot_start(&command, startup::Problem::folders(&error));
        }
        Err(error) => return cannot_start(&command, startup::Problem::no_answer(&error)),
    };
    if command
        .as_ref()
        .is_some_and(|command| !command.starts_app())
    {
        eprintln!("rizzy-deck is not running.");
        return ExitCode::SUCCESS;
    }

    console::detach();
    logging::init(&paths);
    log::info!("rizzy-deck {} starts", env!("CARGO_PKG_VERSION"));
    let settings = match SettingsStore::open(&paths) {
        Ok(settings) => settings,
        Err(error) => {
            // Going on with the defaults would overwrite the file with them.
            startup::show(startup::Problem::settings(&error), Some(instance));
            return ExitCode::FAILURE;
        }
    };
    let (services, requests) = Services::for_system(paths, settings);

    let remote = services.requests();
    let served = instance.serve(move |command| {
        let (reply, result) = flume::bounded(1);
        remote
            .send(Request::Remote(command, reply))
            .map_err(|_| Refusal::Quitting)?;
        match result.recv() {
            Ok(result) => result.map_err(Refusal::Failed),
            // Nobody carries out anything any more.
            Err(_) => Err(Refusal::Quitting),
        }
    });
    if let Err(error) = served {
        services.notify.error(
            "Commands from outside do not work",
            format!("{error}. Starting rizzy-deck again and \"rizzy-deck toggle-palette\" cannot reach this one; restart it to try again."),
        );
    }

    if let Err(error) = signals::quit_on_signals(services.requests()) {
        log::error!("settings may be lost when the process is told to end: {error}");
    }

    // After the instance, so that it goes before it: another process may start only when the devices
    // of this one are gone.
    let ending = Ending(services.clone());
    let application = gpui_kit::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::Explicit);
    // macOS starts no second process when the application is opened again, but asks this one.
    application.on_reopen(|cx| {
        if let Some(services) = cx.try_global::<Services>() {
            services.request(Request::ShowWindow);
        }
    });
    // Nor does it name the files in the command line when it opens some with the application.
    let (opened, files) = flume::unbounded();
    application.on_open_urls(move |urls| {
        // Fails when the application ends.
        let _ = opened.send(urls);
    });
    // A login item has the option, and then nobody waits for a file.
    let may_have_files = cfg!(target_os = "macos") && command.is_none() && !minimized;
    application.run(move |cx| {
        let first = first(command, minimized, &services.settings.get());
        install(services, requests, cx);
        let services = Services::global(cx).clone();
        let inside = EndingInside(Some(Ending(services.clone())));
        // Kept for as long as GPUI runs.
        std::mem::forget(cx.new(|_| inside));
        services.start_viewing(&mut Backends::viewing(&services));
        cx.on_app_quit(move |_| {
            // Not in the future, for which GPUI waits only a moment: recordings are completed here.
            end(&services);
            async {}
        })
        .detach();
        if may_have_files {
            shell::run_viewer_alone(start_rest, cx);
            wait_for_files(files, first, cx);
            return;
        }
        follow_files(files, cx);
        match first.extent() {
            Extent::Viewer => {
                log::info!("only the viewer starts");
                shell::run_viewer_alone(start_rest, cx);
            }
            Extent::Full => start_rest(cx),
        }
        match first {
            First::Command(command) => carry_out_first(command, cx),
            First::Window => Services::global(cx).request(Request::ShowWindow),
            First::Tray => shell::open_without_tray(cx),
        }
    });
    drop(ending);
    log::info!("rizzy-deck ends");
    drop(instance);
    ExitCode::SUCCESS
}

/// Shows the files that the system hands over, now and later. If none come with the start, it goes on with `first`;
/// until then only the viewer runs, and with files it stays at that.
fn wait_for_files(files: Receiver<Vec<String>>, first: First, cx: &mut App) {
    let have_come = follow_files(files, cx);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(FILES_PATIENCE).await;
        if have_come.get() {
            return;
        }
        cx.update(|cx| match first {
            First::Tray => shell::start_deck(cx),
            _ => Services::global(cx).request(Request::ShowWindow),
        });
    })
    .detach();
}

/// Shows the files that the system asks for from now on. The result says whether it has.
fn follow_files(files: Receiver<Vec<String>>, cx: &App) -> Rc<Cell<bool>> {
    let have_come = Rc::new(Cell::new(false));
    let come = have_come.clone();
    bridge::deliver_to_app(files, cx, move |asked, cx| {
        for urls in asked {
            let files = files_of_urls(&urls);
            if !files.is_empty() {
                come.set(true);
                Services::global(cx).request(Request::View(ViewJob::of_files(files)));
            }
        }
    })
    .detach();
    have_come
}

/// Starts everything that the viewer does without: the devices, the shortcuts, the tray icon.
fn start_rest(cx: &mut App) {
    let services = Services::global(cx).clone();
    services.start_rest(Backends::system(&services));
    pages::shortcuts::greet(cx);
    shell::show_tray(cx);
    shell::show_overlay(cx);
    follow_autostart(cx);
}

/// Stops the services and saves the settings. The second time there is nothing to do.
fn end(services: &Services) {
    services.shutdown();
    services.save_settings();
}

/// Ends the services when it goes, which on the main thread happens after a panic, too. Otherwise
/// recordings would stay without an end, macros would hold their keys, and other programs would
/// keep the virtual devices.
///
/// On Windows and macOS a panic inside a callback of the system ends the process on the spot, so
/// this is not reached. The next start then removes the devices.
struct Ending(Services);

impl Drop for Ending {
    fn drop(&mut self) {
        if std::thread::panicking() {
            log::error!("the application crashed; ending the services");
        }
        end(&self.0);
    }
}

/// What a process exits with after a panic of the main thread, as is usual.
const CRASHED: i32 = 101;

/// An [`Ending`] that GPUI owns, as an entity.
///
/// The one in [`start`] comes too late when a window is open: the panic takes GPUI down first, and
/// closing a window without the connection to the desktop crashes in the graphics driver
/// (gpui-fast 0.1.24 on Wayland). GPUI lets go of its entities before its windows, so this is the
/// place to end in order, and then to leave without closing them.
struct EndingInside(Option<Ending>);

impl Drop for EndingInside {
    fn drop(&mut self) {
        drop(self.0.take());
        if std::thread::panicking() {
            std::process::exit(CRASHED);
        }
    }
}

/// What a new process does once everything runs.
#[derive(Debug, PartialEq)]
enum First {
    Command(RemoteCommand),
    Window,
    /// Only the tray icon.
    Tray,
}

/// How much of the application runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extent {
    /// The windows with files, and nothing that the rest of the system would notice. Any other command makes it
    /// [`Self::Full`], and it ends with its last window otherwise.
    Viewer,
    Full,
}

impl First {
    fn extent(&self) -> Extent {
        match self {
            Self::Command(command) if !command.needs_deck() => Extent::Viewer,
            _ => Extent::Full,
        }
    }
}

fn first(command: Option<RemoteCommand>, minimized: bool, general: &General) -> First {
    match command {
        Some(command) => First::Command(command),
        None if minimized || general.start_minimized => First::Tray,
        None => First::Window,
    }
}

/// Carries out the command this process was started with. When that fails, the main window opens,
/// so that the process does not run unseen.
pub(crate) fn carry_out_first(command: RemoteCommand, cx: &mut App) {
    let (reply, result) = flume::bounded(1);
    Services::global(cx).request(Request::Remote(command, reply));
    cx.spawn(async move |cx| {
        if let Ok(Err(error)) = result.recv_async().await {
            log::error!("{error}");
            cx.update(|cx| Services::global(cx).request(Request::ShowWindow));
        }
    })
    .detach();
}

/// What to tell the instance that runs already.
fn for_running_instance(command: Option<RemoteCommand>, minimized: bool) -> RemoteCommand {
    match command {
        Some(RemoteCommand::Open { files, .. }) => RemoteCommand::Open {
            files,
            activation: activation::take_token(),
        },
        Some(command) => command,
        // Starting it in the tray again, as a restored session does, should not open its window. But the one that
        // runs may be the viewer alone.
        None if minimized => RemoteCommand::StartDeck,
        None => RemoteCommand::Show,
    }
}

/// Sets up everything but the tray icon and the windows. The Kit must not be initialized yet. The
/// UI tests and the screenshots start here, too.
pub fn install(services: Services, requests: Receiver<Request>, cx: &mut App) {
    theme::install_kit(cx);
    commands::register(&services);
    services.install(cx);
    unused_keys::install(cx);
    ui::tooltip::install(cx);
    builtin_keys::install(cx);
    theme::install(cx);
    palette::install(cx);
    clipboard::install(cx);
    scan::bind_keys(cx);
    emoji::install(cx);
    pages::install(cx);
    shell::install(requests, cx);
}

/// Makes the system start the application at login whenever the setting says so.
fn follow_autostart(cx: &mut App) {
    if std::env::var_os(HOME_ENV).is_some() {
        log::info!("not touching autostart, because {HOME_ENV} makes this a separate instance");
        return;
    }
    let settings = Services::global(cx).settings.clone();
    let changes = settings.subscribe();
    let apply = move |cx: &App| {
        let enable = settings.get::<General>().launch_at_login;
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = autostart::set_enabled(enable) {
                    log::error!("{error}");
                }
            })
            .detach();
    };
    apply(cx);
    bridge::deliver_to_app(changes, cx, move |changes, cx| {
        if changes.iter().any(|change| change.section == "general") {
            apply(cx);
        }
    })
    .detach();
}

/// Tells the user why there is no application. A command that would not have started one only says
/// so where it was typed.
fn cannot_start(command: &Option<RemoteCommand>, problem: startup::Problem) -> ExitCode {
    if command.as_ref().is_none_or(RemoteCommand::starts_app) {
        startup::show(problem, None);
    } else {
        eprintln!("rizzy-deck: {}: {}", problem.title, problem.text);
    }
    ExitCode::FAILURE
}

fn fail(error: &dyn std::error::Error) -> ExitCode {
    eprintln!("rizzy-deck: {error}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_with_the_window_unless_told_otherwise() {
        let general = General::default();
        assert_eq!(first(None, false, &general), First::Window);
        assert_eq!(first(None, true, &general), First::Tray);
        let minimized = General {
            start_minimized: true,
            ..general
        };
        assert_eq!(first(None, false, &minimized), First::Tray);
        // Asking for the palette opens it even so.
        let toggle = RemoteCommand::TogglePalette;
        assert_eq!(
            first(Some(toggle.clone()), false, &minimized),
            First::Command(toggle)
        );
    }

    #[test]
    fn files_need_only_the_viewer() {
        let general = General::default();
        let extent = |command: Option<RemoteCommand>| first(command, false, &general).extent();
        let open = RemoteCommand::Open {
            files: Vec::new(),
            activation: None,
        };
        assert_eq!(extent(Some(open)), Extent::Viewer);
        assert_eq!(extent(None), Extent::Full);
        assert_eq!(first(None, true, &general).extent(), Extent::Full);
        for command in [
            RemoteCommand::Show,
            RemoteCommand::TogglePalette,
            RemoteCommand::Settings { id: None },
            RemoteCommand::Invoke {
                id: "a.b".into(),
                args: Default::default(),
            },
        ] {
            assert_eq!(extent(Some(command)), Extent::Full);
        }
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    fn files_that_come_with_the_start_need_only_the_viewer(cx: &mut gpui_kit::TestAppContext) {
        use crate::services::headless::Headless;

        let folder = tempfile::tempdir().unwrap();
        for (urls, first, starts_rest) in [
            (
                vec!["file:///nowhere/a%20b.png".to_owned()],
                First::Window,
                false,
            ),
            (vec!["https://example.com/a.png".into()], First::Tray, true),
            (Vec::new(), First::Window, true),
        ] {
            let app = Headless::prepare(folder.path()).unwrap();
            let mut cx = cx.new_app();
            cx.executor().allow_parking();
            app.install(&mut cx);
            let rest = Rc::new(Cell::new(false));
            let has_started = rest.clone();
            let (opened, files) = flume::unbounded();
            cx.update(|cx| {
                shell::run_viewer_alone(move |_| rest.set(true), cx);
                wait_for_files(files, first, cx);
            });
            opened.send(urls).unwrap();
            cx.run_until_parked();
            assert!(!has_started.get());
            cx.executor().advance_clock(FILES_PATIENCE);
            cx.run_until_parked();
            assert_eq!(has_started.get(), starts_rest);
            cx.update(App::shutdown);
        }
    }

    #[test]
    fn a_crash_ends_the_services_and_saves_the_settings() {
        use crate::services::ServiceError;
        use crate::services::headless::Headless;

        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let services = app.services.clone();
        let crash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ending = Ending(services.clone());
            let change = |general: &mut General| general.start_minimized = true;
            services.settings.update(change).unwrap();
            panic!("on purpose");
        }));
        assert!(crash.is_err());
        assert!(matches!(
            app.services.audio.mixer().map(drop),
            Err(ServiceError::Stopped(_))
        ));
        let stored = SettingsStore::open(&Paths::with_root(folder.path())).unwrap();
        stored.register::<General>();
        assert!(stored.get::<General>().start_minimized);
    }

    #[test]
    fn a_second_start_shows_the_window_unless_minimized() {
        assert_eq!(for_running_instance(None, false), RemoteCommand::Show);
        assert_eq!(for_running_instance(None, true), RemoteCommand::StartDeck);
        assert_eq!(
            for_running_instance(Some(RemoteCommand::Hide), false),
            RemoteCommand::Hide
        );
    }
}
