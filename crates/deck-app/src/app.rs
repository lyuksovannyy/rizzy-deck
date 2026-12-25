//! Starting the process.

use crate::assets::Assets;
use crate::cli::{Cli, HELP, RemoteCommand};
use crate::ipc::{self, IpcError};
use crate::services::{Backends, Request, Services};
use crate::system::{autostart, signals};
use crate::{bridge, commands, logging, pages, palette, shell, theme};
use deck_core::flume;
use deck_core::paths::{HOME_ENV, Paths};
use deck_core::settings::{General, SettingsStore};
use gpui_kit::{App, QuitMode};
use std::ffi::OsString;
use std::process::ExitCode;

/// What a wrong command line exits with, as is usual.
const USAGE: u8 = 2;

/// Runs the program with these arguments, without the program's name.
pub fn main(args: impl IntoIterator<Item = OsString>) -> ExitCode {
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
        Err(error) => return fail(&error),
    };
    let instance = match ipc::claim(&paths) {
        Ok(Some(instance)) => instance,
        Ok(None) => {
            let Some(command) = for_running_instance(command, minimized) else {
                return ExitCode::SUCCESS;
            };
            return match ipc::send(&paths, &command) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error @ IpcError::Refused(_)) => fail(&error),
                Err(error) => {
                    eprintln!("rizzy-deck is running but does not answer.");
                    fail(&error)
                }
            };
        }
        Err(error) => return fail(&error),
    };
    if command
        .as_ref()
        .is_some_and(|command| !command.starts_app())
    {
        eprintln!("rizzy-deck is not running.");
        return ExitCode::SUCCESS;
    }

    logging::init(&paths);
    log::info!("rizzy-deck {} starts", env!("CARGO_PKG_VERSION"));
    let settings = match SettingsStore::open(&paths) {
        Ok(settings) => settings,
        Err(error) => {
            // Going on with the defaults would overwrite the file with them.
            log::error!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let (services, requests) = Services::for_system(paths, settings);
    let ending = services.clone();

    let remote = services.requests();
    let served = instance.serve(move |command| {
        let (reply, result) = flume::bounded(1);
        remote
            .send(Request::Remote(command, reply))
            .map_err(|_| "rizzy-deck is quitting".to_owned())?;
        result
            .recv()
            .unwrap_or_else(|_| Err("rizzy-deck is quitting".to_owned()))
    });
    if let Err(error) = served {
        log::error!("other processes cannot control this one: {error}");
    }

    if let Err(error) = signals::quit_on_signals(services.requests()) {
        log::error!("settings may be lost when the process is told to end: {error}");
    }

    let application = gpui_kit::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::Explicit);
    // macOS starts no second process when the application is opened again, but asks this one.
    application.on_reopen(|cx| {
        if let Some(services) = cx.try_global::<Services>() {
            services.request(Request::ShowWindow);
        }
    });
    application.run(move |cx| {
        let first = first(command, minimized, &services.settings.get());
        install(services, requests, cx);
        let services = Services::global(cx).clone();
        services.start(Backends::system(&services));
        cx.on_app_quit(move |_| {
            // Not in the future, for which GPUI waits only a moment: recordings are completed here.
            services.shutdown();
            services.save_settings();
            async {}
        })
        .detach();
        shell::show_tray(cx);
        follow_autostart(cx);
        match first {
            First::Command(command) => carry_out_first(command, cx),
            First::Window => Services::global(cx).request(Request::ShowWindow),
            First::Tray => shell::open_without_tray(cx),
        }
    });
    // Does nothing after a usual end.
    ending.shutdown();
    log::info!("rizzy-deck ends");
    drop(instance);
    ExitCode::SUCCESS
}

/// What a new process does once everything runs.
#[derive(Debug, PartialEq)]
enum First {
    Command(RemoteCommand),
    Window,
    /// Only the tray icon.
    Tray,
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
fn for_running_instance(command: Option<RemoteCommand>, minimized: bool) -> Option<RemoteCommand> {
    // Starting it in the tray again, as a restored session does, should not open its window.
    command.or((!minimized).then_some(RemoteCommand::Show))
}

/// Sets up everything but the tray icon and the windows. The Kit must not be initialized yet. The
/// UI tests and the screenshots start here, too.
pub fn install(services: Services, requests: flume::Receiver<Request>, cx: &mut App) {
    gpui_kit::init(cx);
    commands::register(&services);
    services.install(cx);
    theme::install(cx);
    palette::install(cx);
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
    fn a_second_start_shows_the_window_unless_minimized() {
        assert_eq!(for_running_instance(None, false), Some(RemoteCommand::Show));
        assert_eq!(for_running_instance(None, true), None);
        assert_eq!(
            for_running_instance(Some(RemoteCommand::Hide), false),
            Some(RemoteCommand::Hide)
        );
    }
}
