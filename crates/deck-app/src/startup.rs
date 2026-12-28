//! What the user sees when the application cannot start: a small window with the reason, since most
//! start it from a launcher or at login, where nobody reads the error output.

use crate::assets::Assets;
use crate::cli::RemoteCommand;
use crate::ipc::{Instance, Refusal};
use crate::pages::shortcuts::labeled;
use crate::services::{Services, sentence};
use crate::shell::APP_ID;
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::EmptyState;
use crate::{bridge, logging};
use deck_core::paths::Paths;
use deck_core::settings::{SettingsError, SettingsStore};
use deck_core::{APP_NAME, flume};
use gpui_kit::base::Root;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use std::ffi::OsString;

/// The size of the window, in design pixels.
const SIZE: (f32, f32) = (520.0, 360.0);

/// Why the application does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What went wrong, in a few words.
    pub title: String,
    /// The error and what to do about it, as whole sentences.
    pub text: String,
}

impl Problem {
    /// The settings file is there but cannot be used.
    pub fn settings(error: &SettingsError) -> Self {
        if matches!(error, SettingsError::Damaged { .. }) {
            return Self::new(
                "The settings file is damaged",
                error,
                "Your settings are still in that file and were not changed. Repair it, or allow \
                 writing to its folder: Rizzy Deck then keeps it under another name and starts \
                 with the defaults.",
            );
        }
        Self::new(
            "The settings cannot be read",
            error,
            "Your settings are still in that file and were not changed. Make the file readable, \
             then try again.",
        )
    }

    /// The folders of the application cannot be used.
    pub fn folders(error: &dyn std::error::Error) -> Self {
        Self::new(
            "Rizzy Deck cannot use its folders",
            error,
            "Make room on the disk or allow writing there, then try again.",
        )
    }

    /// Another process has the lock but does not react.
    pub fn no_answer(error: &dyn std::error::Error) -> Self {
        Self::new(
            "Rizzy Deck is running but does not answer",
            error,
            "End the running Rizzy Deck in your system's process list, then try again.",
        )
    }

    fn new(title: &str, error: &dyn std::error::Error, advice: &str) -> Self {
        Self {
            title: title.to_owned(),
            text: format!("{} {advice}", sentence(&error.to_string())),
        }
    }
}

/// Shows the problem until the user closes the window. `instance` answers other processes in the
/// meantime. Without a display there is only the log and the error output, and it returns at once.
pub(crate) fn show(problem: Problem, instance: Option<Instance>) {
    log::error!("{}: {}", problem.title, problem.text);
    if !logging::is_installed() {
        eprintln!("rizzy-deck: {}: {}", problem.title, problem.text);
    }
    if !has_display(|name| std::env::var_os(name)) {
        log::info!("there is no display to show this on");
        return;
    }
    let (asked, commands) = flume::unbounded();
    if let Some(instance) = &instance {
        let refusal = format!("{}. {}", problem.title, problem.text);
        let served = instance.serve(move |command| {
            let answered = matches!(
                command,
                RemoteCommand::Quit | RemoteCommand::Show | RemoteCommand::StartDeck
            );
            // Fails only while the process ends.
            let _ = asked.send(command);
            if answered {
                Ok(())
            } else {
                Err(Refusal::Failed(refusal.clone()))
            }
        });
        if let Err(error) = served {
            log::error!("other processes cannot control this one: {error}");
        }
    }
    gpui_kit::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            install(cx);
            cx.set_app_identity(APP_ID, APP_NAME);
            let opened = cx.open_window(options(cx), |window, cx| {
                window.set_window_title(APP_NAME);
                let view = cx.new(|cx| ProblemView::new(problem, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            });
            cx.spawn(async move |cx| {
                let opened = opened.await;
                cx.update(|cx| match opened {
                    Ok(window) => {
                        cx.activate(true);
                        bridge::deliver_to_app(commands, cx, move |commands, cx| {
                            if commands.contains(&RemoteCommand::Quit) {
                                cx.quit();
                                return;
                            }
                            // Fails when the window is closing.
                            let _ = window.update(cx, |_, window, _| window.activate_window());
                        })
                        .detach();
                    }
                    Err(error) => {
                        log::error!("the window with the problem did not open: {error:#}");
                        cx.quit();
                    }
                });
            })
            .detach();
        });
}

/// Whether a window can be seen, which GPUI does not tell: without a display server it opens
/// windows that nobody sees, and so nobody could close this one. The conditions are its own.
#[cfg(target_os = "linux")]
fn has_display(variable: impl Fn(&str) -> Option<OsString>) -> bool {
    let is_set = |name| variable(name).is_some_and(|value| !value.is_empty());
    variable("GPUI_HEADLESS").is_none() && (is_set("WAYLAND_DISPLAY") || is_set("DISPLAY"))
}

/// Windows and macOS have no such mode.
#[cfg(not(target_os = "linux"))]
fn has_display(_: impl Fn(&str) -> Option<OsString>) -> bool {
    true
}

/// What the window needs: the theme, over default settings that are never written.
pub fn install(cx: &mut App) {
    theme::install_kit(cx);
    let nowhere = Paths::with_root(std::env::temp_dir().join("rizzy-deck-without-settings"));
    let (services, _) = Services::new(nowhere, SettingsStore::in_memory());
    services.install(cx);
    theme::install(cx);
}

fn options(cx: &App) -> WindowOptions {
    let size = theme::window_size(SIZE, cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size, cx)),
        window_min_size: Some(size),
        window_background: theme::window_background(cx),
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

/// The content of the window.
pub struct ProblemView {
    problem: Problem,
    focus: FocusHandle,
}

impl ProblemView {
    /// A view of the problem, with the keyboard on "Try again".
    pub fn new(problem: Problem, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self { problem, focus }
    }
}

impl Render for ProblemView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let buttons = div()
            .flex()
            .gap(u(8.0))
            .child(labeled(Button::new("quit").outline(), "Quit").on_click(|_, _, cx| cx.quit()))
            .child(
                labeled(Button::new("retry").primary(), "Try again")
                    .track_focus(&self.focus)
                    .on_click(|_, _, cx| cx.restart()),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(
                TitleBar::new()
                    .bg(tokens.window.opacity(0.0))
                    .border_color(tokens.separator)
                    .child(div().text_color(tokens.text_secondary).child(APP_NAME)),
            )
            .child(
                div()
                    .id("startup-problem")
                    .role(Role::Alert)
                    .aria_label(format!("{}. {}", self.problem.title, self.problem.text))
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .child(
                        EmptyState::new(
                            "circle-alert",
                            self.problem.title.clone(),
                            self.problem.text.clone(),
                        )
                        .action(buttons),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own, which would find itself in its output.
    use core::prelude::v1::test;
    use gpui_kit::test::TestWindowExt as _;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_display_is_what_gpui_would_connect_to() {
        let has = |set: &[(&str, &str)]| {
            has_display(|name| {
                let found = set.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| value.into())
            })
        };
        assert!(has(&[("WAYLAND_DISPLAY", "wayland-0")]));
        assert!(has(&[("WAYLAND_DISPLAY", ""), ("DISPLAY", ":0")]));
        assert!(!has(&[]));
        assert!(!has(&[("WAYLAND_DISPLAY", ""), ("DISPLAY", "")]));
        assert!(!has(&[("DISPLAY", ":0"), ("GPUI_HEADLESS", "1")]));
    }

    #[test]
    fn a_damaged_file_is_not_called_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        std::fs::write(&file, "x = [").unwrap();
        let damage = deck_core::fs::load_toml::<deck_core::toml::Table>(&file).unwrap_err();
        let problem = Problem::settings(&SettingsError::Damaged {
            damage: Box::new(damage),
            source: std::io::ErrorKind::PermissionDenied.into(),
        });
        assert_eq!(problem.title, "The settings file is damaged");
        let text = &problem.text;
        assert!(
            text.contains(&format!("{} is not valid", file.display())),
            "{text}"
        );
        assert!(text.contains("allow writing to its folder"), "{text}");
        assert!(!text.contains("readable"), "{text}");
    }

    #[gpui_kit::test]
    fn the_window_says_which_file_and_why(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        paths.create_all().unwrap();
        // A folder cannot be read as a file, whoever runs the test.
        std::fs::create_dir(paths.settings_file()).unwrap();
        let error = SettingsStore::open(&paths).unwrap_err();
        let problem = Problem::settings(&error);
        assert!(problem.text.contains("settings.toml"), "{problem:?}");

        cx.update(install);
        let window = cx.open_window(size(px(520.0), px(360.0)), |window, cx| {
            let view = cx.new(|cx| ProblemView::new(problem.clone(), window, cx));
            Root::new(view, window, cx)
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let label = window.find("startup-problem").label().map(str::to_owned);
            assert!(label.unwrap().contains(&problem.text));
            assert_eq!(window.find("retry").focused(), Some(true));
            window.find("quit");
        })
        .unwrap();
    }
}
