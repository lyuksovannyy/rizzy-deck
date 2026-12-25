//! What the user sees when the application cannot start: a small window with the reason, since most
//! start it from a launcher or at login, where nobody reads the error output.

use crate::assets::Assets;
use crate::cli::RemoteCommand;
use crate::ipc::Instance;
use crate::pages::shortcuts::labeled;
use crate::services::{Services, sentence};
use crate::shell::APP_ID;
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::EmptyState;
use crate::{bridge, logging};
use deck_core::flume;
use deck_core::paths::Paths;
use deck_core::settings::SettingsStore;
use gpui_kit::base::Root;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;

/// The size of the window, in design pixels.
const SIZE: (f32, f32) = (520.0, 320.0);

/// Why the application does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What went wrong, in a few words.
    pub title: String,
    /// The error and what to do about it, as whole sentences.
    pub text: String,
}

impl Problem {
    /// The settings file is there but cannot be read.
    pub fn settings(error: &dyn std::error::Error) -> Self {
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
            "rizzy-deck cannot use its folders",
            error,
            "Make room on the disk or allow writing there, then try again.",
        )
    }

    /// Another process has the lock but does not react.
    pub fn no_answer(error: &dyn std::error::Error) -> Self {
        Self::new(
            "rizzy-deck is running but does not answer",
            error,
            "End the running rizzy-deck in your system's process list, then try again.",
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
/// meantime. Without a display there is only the log and the error output.
pub(crate) fn show(problem: Problem, instance: Option<Instance>) {
    log::error!("{}: {}", problem.title, problem.text);
    if !logging::is_installed() {
        eprintln!("rizzy-deck: {}: {}", problem.title, problem.text);
    }
    let (asked, commands) = flume::unbounded();
    if let Some(instance) = &instance {
        let refusal = format!("{}. {}", problem.title, problem.text);
        let served = instance.serve(move |command| {
            let answered = matches!(command, RemoteCommand::Quit | RemoteCommand::Show);
            // Fails only while the process ends.
            let _ = asked.send(command);
            if answered {
                Ok(())
            } else {
                Err(refusal.clone())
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
            cx.set_app_identity(APP_ID, "rizzy-deck");
            let opened = cx.open_window(options(cx), |window, cx| {
                window.set_window_title("rizzy-deck");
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

/// What the window needs: the theme, over default settings that are never written.
pub fn install(cx: &mut App) {
    gpui_kit::init(cx);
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
                    .child(div().text_color(tokens.text_secondary).child("rizzy-deck")),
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
        let window = cx.open_window(size(px(520.0), px(320.0)), |window, cx| {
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
