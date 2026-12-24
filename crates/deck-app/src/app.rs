//! Starting the process.

use crate::assets::Assets;
use crate::cli::{Cli, HELP, RemoteCommand};
use crate::ipc::{self, IpcError};
use crate::services::{Request, Services};
use crate::system::autostart;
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
            return match ipc::send(&paths, &command.unwrap_or(RemoteCommand::Show)) {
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
    let (services, requests) = Services::new(paths, settings);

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

    gpui_kit::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            let first = first_request(command, minimized, &services.settings.get());
            install(services, requests, cx);
            shell::show_tray(cx);
            follow_autostart(cx);
            if let Some(request) = first {
                Services::global(cx).request(request);
            }
        });
    log::info!("rizzy-deck ends");
    drop(instance);
    ExitCode::SUCCESS
}

/// What to do once everything runs.
fn first_request(
    command: Option<RemoteCommand>,
    minimized: bool,
    general: &General,
) -> Option<Request> {
    match command {
        Some(command) => {
            // Nobody waits for this answer.
            let (reply, _) = flume::bounded(1);
            Some(Request::Remote(command, reply))
        }
        None if minimized || general.start_minimized => None,
        None => Some(Request::ShowWindow),
    }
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
        assert!(matches!(
            first_request(None, false, &general),
            Some(Request::ShowWindow)
        ));
        assert!(first_request(None, true, &general).is_none());
        let minimized = General {
            start_minimized: true,
            ..general
        };
        assert!(first_request(None, false, &minimized).is_none());
        // Asking for the palette opens it even so.
        assert!(matches!(
            first_request(Some(RemoteCommand::TogglePalette), false, &minimized),
            Some(Request::Remote(RemoteCommand::TogglePalette, _))
        ));
    }
}
