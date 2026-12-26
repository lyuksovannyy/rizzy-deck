//! The clipboard history in the main window: the same list as in the popup, with tabs, bulk actions
//! and the file of pinned entries, and the settings of the feature.

mod settings;

use super::Page;
use crate::bridge;
use crate::clipboard::{HistoryView, Mode};
use crate::services::{
    BindingFailure, BindingHealth, BindingId, CLIPBOARD_CATEGORY, Notice, OPEN_HISTORY, PAUSES,
    Request, ServiceId, Services, history_shortcut, sentence,
};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, u};
use crate::ui::{Named as _, PageScaffold, Segmented, Weight, icon, page_action};
use deck_clipboard::{ClipboardError, Engine, HISTORY};
use deck_core::command::Command;
use deck_core::platform::Platform;
use deck_hotkeys::BindingState;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use settings::ClipboardSettingsView;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Below this width, in design pixels, the buttons of the header are icons.
const NARROW: f32 = 560.0;

/// What the file with the pinned entries is called unless the user names it.
const PINS_FILE: &str = "clipboard-pins.json";

/// The parts of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The entries.
    History,
    /// Everything about how they are kept and handed over.
    Settings,
}

const VIEWS: [View; 2] = [View::History, View::Settings];

/// The page's view.
pub struct ClipboardPage {
    view: View,
    history: Entity<HistoryView>,
    settings: Entity<ClipboardSettingsView>,
}

impl Page for ClipboardPage {
    const ID: &'static str = "clipboard";
    const TITLE: &'static str = "Clipboard";
    const ICON: &'static str = "clipboard-list";

    fn install(cx: &mut App) {
        let services = Services::global(cx);
        let requests = services.requests();
        services.commands.register(
            Command::new(OPEN_HISTORY, "Clipboard History")
                .with_category(CLIPBOARD_CATEGORY)
                .with_icon("clipboard-list")
                .with_subtitle("What you copied, above the other windows")
                .with_keywords(["clipboard", "copy", "paste", "history", "copyq"])
                .with_shortcut(history_shortcut()),
            Arc::new(move |_| {
                (requests.send(Request::ToggleClipboard))
                    .map_err(deck_core::command::CommandError::failed)
            }),
        );
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        bridge::deliver(services.changes(), cx, |_, changed, cx| {
            if changed.contains(&ServiceId::Clipboard) {
                cx.notify();
            }
        })
        .detach();
        // Whether the keys work.
        bridge::deliver(services.shortcuts.subscribe(), cx, |_, _, cx| cx.notify()).detach();
        let history = cx.new(|cx| HistoryView::new(Mode::Page, window, cx));
        // Whether recording is paused, and whether something is pinned.
        cx.observe(&history, |_, _, cx| cx.notify()).detach();
        Self {
            view: View::History,
            history,
            settings: cx.new(|cx| ClipboardSettingsView::new(window, cx)),
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        None
    }

    fn shown(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        if visible && self.view == View::History {
            let history = self.history.clone();
            // The list can take the keyboard once it was drawn.
            window.defer(cx, move |window, cx| {
                history.update(cx, |history, cx| history.focus(window, cx));
            });
        }
    }
}

/// Why the shortcut of the popup does not work, if it does not.
pub(crate) fn shortcut_problem(services: &Services) -> Option<BindingFailure> {
    let shortcuts = &services.shortcuts;
    let id = BindingId::Command(OPEN_HISTORY.into());
    let binding = shortcuts.list().into_iter().find(|it| it.id == id)?;
    let mut failure = match &binding.health {
        BindingHealth::Conflict { .. } | BindingHealth::Refused(_) => BindingFailure {
            reason: sentence(&binding.health.text()),
            fix: "Choose other keys.".to_owned(),
            desktop_settings: false,
        },
        // The system may not have heard of a change yet.
        BindingHealth::System(status)
            if status.state == BindingState::Failed && status.shortcut == binding.shortcut =>
        {
            BindingFailure::of(status, &shortcuts.system_status().ok()?)
        }
        BindingHealth::System(_) | BindingHealth::Unknown => return None,
    };
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if failure.desktop_settings && binding.shortcut == history_shortcut() && is_plasma(&desktop) {
        failure.fix = PLASMA.to_owned();
    }
    let keys = binding.shortcut.display_for(Platform::current());
    failure.reason = format!("{keys} does not open the history. {}", failure.reason);
    Some(failure)
}

/// What to do on KDE Plasma, where the default keys are taken.
const PLASMA: &str = "On KDE Plasma these keys belong to its own clipboard history, or to a clipboard \
                      manager such as CopyQ. Take them away from it in System Settings, under \
                      Keyboard, Shortcuts, and give them to Rizzy Deck on the same page. Or choose \
                      other keys here.";

fn is_plasma(desktop: &str) -> bool {
    desktop
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("kde"))
}

impl ClipboardPage {
    /// The list of the page.
    pub fn history(&self) -> &Entity<HistoryView> {
        &self.history
    }

    /// Shows another part of the page.
    pub fn open(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    /// Asks for a file, and writes the pinned entries of all tabs into it.
    fn export(&mut self, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        let Ok(engine) = services.clipboard.engine() else {
            return;
        };
        let folder = std::env::home_dir().unwrap_or_default();
        let answer = cx.prompt_for_new_path(&folder, Some(PINS_FILE));
        cx.spawn(async move |_, cx| {
            let file = match answer.await {
                Ok(Ok(Some(file))) => file,
                Ok(Err(error)) => return no_dialog(&services, &error),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
            };
            let done = cx.background_spawn(async move { export_pins(&engine, &file) });
            match done.await {
                Ok(count) => {
                    let title = format!("Exported {}", entries(count));
                    let notice = "Anyone who has the file can read them.";
                    services.notify.success(title, notice);
                }
                Err(error) => services.notify.error("Nothing was exported", error),
            }
        })
        .detach();
    }

    /// Asks for a file, and pins its entries.
    fn import(&mut self, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        let Ok(engine) = services.clipboard.engine() else {
            return;
        };
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |_, cx| {
            let paths: Vec<PathBuf> = match answer.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(error)) => return no_dialog(&services, &error),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
            };
            let Some(file) = paths.into_iter().next() else {
                return;
            };
            let done = cx.background_spawn(async move { engine.import(&file) });
            match done.await {
                Ok(0) => {
                    let text = "Every entry of the file is there already.";
                    services.notify.show(Notice::new(
                        crate::services::Level::Info,
                        "Nothing new",
                        text,
                    ));
                }
                Ok(count) => {
                    let title = format!("Imported {}", entries(count));
                    let text = "They are pinned in the default tab.";
                    services.notify.success(title, text);
                }
                Err(error) => services.notify.error("Nothing was imported", error),
            }
        })
        .detach();
    }

    /// Why the shortcut does not work, and what helps.
    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let failure = shortcut_problem(Services::global(cx))?;
        let tokens = cx.tokens();
        let label = SharedString::from(failure.reason.clone());
        Some(
            div()
                .id("shortcut-notice")
                .role(Role::Alert)
                .aria_label(label.clone())
                .test_support()
                .flex_none()
                .flex()
                .items_start()
                .gap(u(12.0))
                .px(u(20.0))
                .py(u(8.0))
                .border_b_1()
                .border_color(tokens.separator)
                .line_height(u(20.0))
                .child(
                    icon("triangle-alert", 16.0, tokens.warning)
                        .flex_none()
                        .mt(u(2.0)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(u(8.0))
                        .child(
                            div().child(label).child(
                                div()
                                    .text_color(tokens.text_secondary)
                                    .child(SharedString::from(failure.fix)),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(u(8.0))
                                .when(failure.desktop_settings, |this| {
                                    this.child(
                                        Button::new("desktop-shortcuts")
                                            .outline()
                                            .small()
                                            .named("Desktop settings")
                                            .on_click(|_, _, cx| open_desktop_settings(cx)),
                                    )
                                })
                                .when(self.view != View::Settings, |this| {
                                    this.child(
                                        Button::new("other-keys")
                                            .outline()
                                            .small()
                                            .named("Choose other keys")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.open(View::Settings, cx);
                                            })),
                                    )
                                }),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn open_desktop_settings(cx: &mut App) {
    let services = Services::global(cx).clone();
    cx.background_spawn(async move {
        if let Err(error) = services.shortcuts.open_desktop_settings() {
            services.notify.error("The settings did not open", error);
        }
    })
    .detach();
}

/// The pinned entries of all tabs.
fn export_pins(engine: &Engine, file: &Path) -> Result<usize, ClipboardError> {
    let snapshot = engine.snapshot();
    let pinned = snapshot.tabs.iter().flat_map(|tab| &tab.pinned);
    let ids: Vec<_> = pinned.map(|entry| entry.id).collect();
    engine.export(file, &ids)
}

fn no_dialog(services: &Services, error: &dyn std::fmt::Display) {
    log::warn!("no file dialog: {error}");
    let text = "The file dialog could not be opened.";
    services.notify.warning("Choose a file", text);
}

/// "1 entry", "3 entries".
fn entries(count: usize) -> String {
    match count {
        1 => "1 entry".to_owned(),
        count => format!("{count} entries"),
    }
}

/// The button that pauses recording for a while, or goes on with it.
fn pause_button(compact: bool, cx: &App) -> AnyElement {
    let services = Services::global(cx).clone();
    let engine = services.clipboard.engine().ok();
    let is_paused = engine
        .as_ref()
        .is_some_and(|engine| engine.status().paused.is_some());
    let report = move |result: Result<(), ClipboardError>| {
        if let Err(error) = result {
            services.notify.error("The clipboard history", error);
        }
    };
    if is_paused {
        return page_action("resume", "Resume", Some("play"), Weight::Main, compact, cx)
            .on_click(move |_, _, _| {
                if let Some(engine) = &engine {
                    report(engine.resume());
                }
            })
            .into_any_element();
    }
    page_action("pause", "Pause", Some("pause"), Weight::Side, compact, cx)
        .dropdown_menu(move |menu, _, _| {
            PAUSES.iter().fold(menu, |menu, (title, time)| {
                let (engine, report, time) = (engine.clone(), report.clone(), *time);
                menu.item(PopupMenuItem::new(*title).on_click(move |_, _, _| {
                    if let Some(engine) = &engine {
                        report(engine.pause(time));
                    }
                }))
            })
        })
        .into_any_element()
}

impl Render for ClipboardPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = page_width(window) < NARROW;
        let snapshot = Services::global(cx).clipboard.engine().ok();
        let snapshot = snapshot.map(|engine| engine.snapshot());
        let runs = snapshot.is_some();
        let has_pins =
            snapshot.is_some_and(|snapshot| snapshot.tabs.iter().any(|tab| !tab.pinned.is_empty()));
        let view = cx.weak_entity();
        let titles = VIEWS.map(|view| match view {
            View::History => "History".into(),
            View::Settings => "Settings".into(),
        });
        let chosen = VIEWS.iter().position(|view| *view == self.view);
        let views = Segmented::new("clipboard-views", "View", titles.into(), chosen).on_change(
            move |index, _, cx| {
                // Fails only while the window is being closed.
                let _ = view.update(cx, |this, cx| this.open(VIEWS[index], cx));
            },
        );
        let side = |id, title, icon, cx: &App| {
            page_action(id, title, Some(icon), Weight::Side, compact, cx)
        };
        PageScaffold::new(Self::TITLE)
            .when(runs && self.view == View::History, |this| {
                this.action(
                    side("import-pins", "Import", "file-down", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.import(cx))),
                )
                .when(has_pins, |this| {
                    this.action(
                        side("export-pins", "Export pinned", "file-up", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                    )
                })
            })
            .when(runs, |this| this.action(pause_button(compact, cx)))
            .views(views)
            .content(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .children(self.render_notice(cx))
                    .child(div().flex_1().min_h_0().map(|this| match self.view {
                        View::History => this.child(self.history.clone()),
                        View::Settings => this.child(self.settings.clone()),
                    })),
            )
    }
}

/// Removes everything of the default tab for good, after asking.
fn ask_to_clear(pinned: bool, window: &mut Window, cx: &mut App) {
    let (title, text, ok) = match pinned {
        false => (
            "Clear the history?",
            "Every entry that is not pinned is deleted. Your own tabs stay.",
            "Clear history",
        ),
        true => (
            "Delete everything?",
            "The whole history is deleted, with the pinned entries and what is in your own tabs.",
            "Delete everything",
        ),
    };
    crate::ui::confirm(title, text, ok, window, cx, move |_, cx| {
        if let Ok(engine) = Services::global(cx).clipboard.engine() {
            engine.clear((!pinned).then_some(HISTORY), pinned);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::is_plasma;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn plasma_is_known_by_its_name() {
        assert!(is_plasma("KDE"));
        assert!(is_plasma("something:kde"));
        assert!(!is_plasma("GNOME"));
        assert!(!is_plasma(""));
    }
}
