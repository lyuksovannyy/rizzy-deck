//! The commands of the application itself.
//!
//! Every feature registers its own in [`crate::pages::Page::install`]. A command's
//! `default_shortcut` is a global one, which works while other applications have the focus, so
//! only the palette has one here. Keys that work inside the windows are bound in
//! [`crate::shell`].

use crate::cli::SentPath;
use crate::pages;
use crate::services::viewer::ViewJob;
use crate::services::{Request, Services};
use deck_core::APP_NAME;
use deck_core::accent::Accent;
use deck_core::command::{Command, CommandError, Invocation, category};
use deck_core::flume::Sender;
use deck_core::platform::Platform;
use deck_core::settings::{Appearance, SettingsStore, Theme};
use serde::Deserialize;
use std::sync::Arc;

/// Opens the palette, or closes it.
pub const TOGGLE_PALETTE: &str = "palette.toggle";
/// Opens the main window.
pub const SHOW_WINDOW: &str = "window.show";
/// Closes every window.
pub const HIDE_WINDOWS: &str = "window.hide";
/// Opens the settings. Takes `{"id": "appearance.accent"}` to go to one.
pub const OPEN_SETTINGS: &str = "settings.open";
/// Lets the user choose files, and shows them in the viewer. Takes `{"path": "/home/you/a.png"}` to show that one.
pub const OPEN_FILE: &str = "viewer.open_file";
/// Ends the process.
pub const QUIT: &str = "app.quit";

/// The arguments of [`OPEN_SETTINGS`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct OpenSettings {
    id: Option<String>,
}

/// The arguments of [`OPEN_FILE`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct OpenFile {
    path: Option<SentPath>,
}

/// What [`OPEN_FILE`] asks for.
fn open_file(invocation: &Invocation) -> Result<Request, CommandError> {
    let args: OpenFile = match invocation.args.is_null() {
        true => OpenFile::default(),
        false => invocation.parse_args()?,
    };
    match args.path {
        None => Ok(Request::OpenFile),
        // One from somewhere else would mean another file here.
        Some(SentPath(path)) if !path.is_absolute() => {
            Err(invocation.invalid_args("path has to begin at the root of the disk"))
        }
        Some(SentPath(path)) => Ok(Request::View(ViewJob::of_files([path]))),
    }
}

/// Registers the commands.
pub fn register(services: &Services) {
    (services.layouts).register(&services.commands, services.requests());
    let request = |command: Command, request: fn() -> Request| {
        let requests = services.requests();
        services.commands.register(
            command,
            Arc::new(move |_| {
                send(&requests, request());
                Ok(())
            }),
        );
    };
    request(
        Command::new(TOGGLE_PALETTE, "Toggle Palette")
            .with_category(category::APP)
            .with_icon("command")
            .with_shortcut(palette_shortcut()),
        || Request::TogglePalette,
    );
    request(
        Command::new(SHOW_WINDOW, "Open Main Window")
            .with_category(category::APP)
            .with_icon("app-window")
            .with_keywords(["show", "rizzy-deck", APP_NAME]),
        || Request::ShowWindow,
    );
    request(
        Command::new(HIDE_WINDOWS, "Hide All Windows")
            .with_category(category::APP)
            .with_icon("eye-off")
            .with_keywords(["close", "tray", "minimize"]),
        || Request::HideAll,
    );
    request(
        Command::new(QUIT, format!("Quit {APP_NAME}"))
            .with_category(category::APP)
            .with_icon("power")
            .with_keywords(["exit", "close"]),
        || Request::Quit,
    );

    let requests = services.requests();
    services.commands.register(
        Command::new(OPEN_FILE, "Open File\u{2026}")
            .with_category(category::APP)
            .with_subtitle("Shows a picture, video or sound in a window of its own")
            .with_icon("image")
            .with_keywords([
                "picture", "photo", "image", "gif", "video", "film", "sound", "music", "viewer",
                "view",
            ]),
        Arc::new(move |invocation: &Invocation| {
            send(&requests, open_file(invocation)?);
            Ok(())
        }),
    );

    let requests = services.requests();
    services.commands.register(
        Command::new(OPEN_SETTINGS, "Open Settings")
            .with_category(category::APP)
            .with_icon("settings")
            .with_keywords(["preferences", "options"]),
        Arc::new(move |invocation: &Invocation| {
            let args: OpenSettings = if invocation.args.is_null() {
                OpenSettings::default()
            } else {
                invocation.parse_args()?
            };
            send(&requests, Request::OpenSetting(args.id));
            Ok(())
        }),
    );
    for page in pages::all() {
        let id = format!("{}.open", page.id);
        if id == OPEN_SETTINGS {
            continue;
        }
        let requests = services.requests();
        services.commands.register(
            Command::new(id, format!("Open {}", page.title))
                .with_category(category::APP)
                .with_icon(page.icon)
                .with_keywords(words(page.id).iter().copied()),
            Arc::new(move |_| {
                send(&requests, Request::OpenPage(page.id.to_owned()));
                Ok(())
            }),
        );
    }

    let appearance = |command: Command, change: fn(&mut Appearance)| {
        let settings = services.settings.clone();
        services.commands.register(
            command.with_category(category::APPEARANCE),
            Arc::new(move |_| update(&settings, change)),
        );
    };
    let accent_words = ["color", "colour", "theme", "highlight"];
    appearance(
        Command::new("appearance.accent.next", "Next Accent Color")
            .with_icon("swatch-book")
            .with_keywords(accent_words),
        |appearance| appearance.accent = neighbor(appearance.accent, 1),
    );
    appearance(
        Command::new("appearance.accent.previous", "Previous Accent Color")
            .with_icon("swatch-book")
            .with_keywords(accent_words),
        |appearance| appearance.accent = neighbor(appearance.accent, -1),
    );
    appearance(
        Command::new("appearance.theme.system", "Use System Theme")
            .with_icon("sun-moon")
            .with_keywords(["dark mode", "light mode", "automatic"]),
        |appearance| appearance.theme = Theme::System,
    );
    appearance(
        Command::new("appearance.theme.dark", "Use Dark Theme")
            .with_icon("moon")
            .with_keywords(["dark mode", "night"]),
        |appearance| appearance.theme = Theme::Dark,
    );
    appearance(
        Command::new("appearance.theme.light", "Use Light Theme")
            .with_icon("sun")
            .with_keywords(["light mode", "day"]),
        |appearance| appearance.theme = Theme::Light,
    );
    appearance(
        Command::new("appearance.glass.toggle", "Toggle Translucent Window")
            .with_icon("blend")
            .with_keywords(["glass", "blur", "transparency"]),
        |appearance| appearance.glass = !appearance.glass,
    );
}

/// The keys that open the palette from anywhere. KDE has its own launcher on Alt+Space, and GNOME
/// the window menu.
fn palette_shortcut() -> deck_core::shortcut::Shortcut {
    use deck_core::keys::{Key, Modifiers};
    let modifiers = match Platform::current() {
        Platform::Linux => Modifiers::CTRL | Modifiers::ALT,
        Platform::Windows | Platform::MacOs => Modifiers::ALT,
    };
    deck_core::shortcut::Shortcut::new(modifiers, Key::Space)
}

/// More words to find the command of a page by.
fn words(page: &str) -> &'static [&'static str] {
    match page {
        "diagnostics" => &["problems", "errors", "help", "health", "troubleshoot"],
        "recorder" => &["studio", "scenes"],
        "media" => &["recordings", "videos", "replays", "player", "recent files"],
        "app_router" => &[
            "routes",
            "applications",
            "rules",
            "devices",
            "virtual audio",
        ],
        "voice_changer" => &["voice", "robot", "pitch"],
        "scan" => &["ocr", "text recognition", "languages", "qr"],
        _ => &[],
    }
}

fn send(requests: &Sender<Request>, request: Request) {
    if requests.send(request).is_err() {
        log::warn!("a command ran after the application had quit");
    }
}

fn update(settings: &SettingsStore, change: fn(&mut Appearance)) -> Result<(), CommandError> {
    settings
        .update::<Appearance>(change)
        .map_err(CommandError::failed)
}

/// The preset `by` places from this one; a custom color counts as the place before the first.
fn neighbor(accent: Accent, by: isize) -> Accent {
    let presets = Accent::presets();
    let next = match presets.iter().position(|preset| *preset == accent) {
        Some(index) => index as isize + by,
        None if by > 0 => 0,
        None => -1,
    };
    presets[next.rem_euclid(presets.len() as isize) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{Assets, icon_path};
    use deck_core::paths::Paths;
    use deck_core::serde_json::json;
    use gpui_kit::AssetSource as _;

    fn services() -> (Services, deck_core::flume::Receiver<Request>) {
        let (services, requests) =
            Services::new(Paths::with_root("/nowhere"), SettingsStore::in_memory());
        register(&services);
        (services, requests)
    }

    #[test]
    fn commands_are_well_formed_and_have_icons() {
        let (services, _requests) = services();
        let commands = services.commands.list();
        assert!(commands.len() > pages::all().len());
        for command in commands {
            assert!(command.id.is_well_formed(), "{}", command.id);
            let icon = command.icon.unwrap();
            assert!(Assets.load(&icon_path(&icon)).unwrap().is_some(), "{icon}");
            if let Some(shortcut) = command.default_shortcut {
                assert_eq!(shortcut.is_valid_global(), Ok(()));
            }
        }
    }

    #[test]
    fn settings_open_takes_a_setting() {
        let (services, requests) = services();
        let open = |args| {
            services
                .commands
                .invoke(&Invocation::with_args(OPEN_SETTINGS, args))
        };
        open(json!({"id": "appearance.accent"})).unwrap();
        assert!(matches!(
            requests.try_recv(),
            Ok(Request::OpenSetting(Some(id))) if id == "appearance.accent"
        ));
        services
            .commands
            .invoke(&Invocation::new(OPEN_SETTINGS))
            .unwrap();
        assert!(matches!(
            requests.try_recv(),
            Ok(Request::OpenSetting(None))
        ));
        assert!(matches!(
            open(json!({"name": 1})),
            Err(CommandError::InvalidArgs { .. })
        ));
    }

    #[test]
    fn a_file_is_chosen_or_given() {
        let (services, requests) = services();
        let open = |args| {
            services
                .commands
                .invoke(&Invocation::with_args(OPEN_FILE, args))
        };
        open(json!(null)).unwrap();
        assert!(matches!(requests.try_recv(), Ok(Request::OpenFile)));
        let file = std::env::temp_dir().join("a.png");
        open(json!({ "path": file })).unwrap();
        let Ok(Request::View(job)) = requests.try_recv() else {
            panic!("no viewer");
        };
        assert_eq!(job.items[0].source.file(), Some(&*file));
        assert!(open(json!({"path": "a.png"})).is_err());
        assert!(open(json!({"file": "/a.png"})).is_err());
    }

    #[test]
    fn accents_go_around() {
        let (services, _requests) = services();
        let accent = || services.settings.get::<Appearance>().accent;
        let count = Accent::presets().len();
        for _ in 0..count {
            services
                .commands
                .invoke(&Invocation::new("appearance.accent.next"))
                .unwrap();
        }
        assert_eq!(accent(), Accent::Green);
        services
            .commands
            .invoke(&Invocation::new("appearance.accent.previous"))
            .unwrap();
        assert_eq!(accent(), Accent::presets()[count - 1]);
        let custom = Accent::Custom(deck_core::color::Rgb::WHITE);
        assert_eq!(neighbor(custom, 1), Accent::presets()[0]);
        assert_eq!(neighbor(custom, -1), Accent::presets()[count - 1]);
    }
}
