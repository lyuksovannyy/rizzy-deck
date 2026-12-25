//! Global shortcuts: which keys do what, from any application; and what does not work.
//!
//! The page has two views. **Shortcuts** lists every command with its keys, then the shortcuts that
//! macros, sounds and voices have, which are set on their own pages. **Diagnostics** lists what
//! [`Diagnostics`](crate::services::Diagnostics) knows of every service; [`Indicator`] leads there
//! from the sidebar, and the command [`OPEN_DIAGNOSTICS`] from anywhere. [`Welcome`] greets new
//! users in the main window.

mod editor;
mod guide;
mod health;
mod problems;
mod system;
mod welcome;

pub use problems::Indicator;
pub(crate) use problems::open_file;
pub(crate) use welcome::{Done as WelcomeDone, close as close_welcome, is_due as welcome_is_due};
pub use welcome::{Welcome, WelcomeSettings, greet};

use super::Page;
use crate::bridge;
use crate::commands::PAGE_CATEGORY;
use crate::mod_key;
use crate::services::{
    BindingFailure, BindingHealth, BindingId, BindingInfo, Diagnostic, Keybindings, Level, Notice,
    Request, ServiceError, ServiceId, Services, Severity,
};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EmptyState, ICON_GAP, Keycaps, PageScaffold, ROW_INSET, Segmented, ShortcutField, icon,
};
use deck_core::command::{Command, CommandId, Invocation};
use deck_core::paths::HOME_ENV;
use deck_core::platform::Platform;
use deck_core::settings::Section as _;
use deck_core::shortcut::Shortcut;
use deck_hotkeys::{BindingState, HotkeyStatus};
use deck_palette::PaletteSettings;
use editor::{Editor, EditorEvent};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use guide::{Advice, labeled};
use problems::{header, header_link};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use system::{Remedy, Situation, State};

/// The command that opens the Diagnostics view.
pub const OPEN_DIAGNOSTICS: &str = "diagnostics.open";

/// The width of the page, in design pixels, below which the controls take less room.
const NARROW_BELOW: f32 = 480.0;

actions!(
    shortcuts,
    [
        /// Puts the cursor in the search field.
        Search,
        /// Goes to the shortcut below.
        NextShortcut,
        /// Goes to the shortcut above.
        PreviousShortcut,
    ]
);

/// What the page shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    /// The shortcuts.
    #[default]
    Shortcuts,
    /// What does not work.
    Diagnostics,
}

/// The view that was asked for before the page existed to show it.
#[derive(Default)]
struct Target(Option<View>);

impl Global for Target {}

/// The view that the page shows, for the sidebar.
#[derive(Default)]
struct Shown(View);

impl Global for Shown {}

/// Opens the page at the Diagnostics view.
pub fn open_diagnostics(cx: &mut App) {
    cx.set_global(Target(Some(View::Diagnostics)));
    Services::global(cx).request(Request::OpenPage(ShortcutsPage::ID.into()));
}

/// What was last heard of the shortcuts service, which may have to ask the system.
struct Snapshot {
    health: HashMap<BindingId, BindingHealth>,
    /// The bindings of features, in the order of the service.
    owned: Vec<BindingInfo>,
    status: Result<HotkeyStatus, ServiceError>,
}

/// The page's view.
pub struct ShortcutsPage {
    view: View,
    search: Entity<InputState>,
    only_bound: bool,
    commands: Vec<(Command, Option<Shortcut>)>,
    editors: HashMap<CommandId, Entity<Editor>>,
    snapshot: Option<Snapshot>,
    problems: Vec<Diagnostic>,
    /// Whether the panel about the system is unfolded; until the user decides, when nothing works.
    unfolded: Option<bool>,
    /// Asks whether to reset everything, and has the keyboard then.
    resetting: Option<FocusHandle>,
    /// Why the desktop's settings did not open.
    remedy_error: Option<SharedString>,
    /// The rows with a field in the order shown, with their index in the scrolled list.
    shown: Vec<(CommandId, usize)>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    looking: Option<Task<()>>,
    _follow: Vec<Task<()>>,
}

impl Page for ShortcutsPage {
    const ID: &'static str = "shortcuts";
    const TITLE: &'static str = "Shortcuts";
    const ICON: &'static str = "keyboard";

    fn install(cx: &mut App) {
        cx.default_global::<Target>();
        cx.default_global::<Shown>();
        // Those of the inner context beat the keys of a text field.
        for context in ["Shortcuts", "Shortcuts > Input"] {
            cx.bind_keys([
                KeyBinding::new(mod_key!("f"), Search, Some(context)),
                KeyBinding::new("down", NextShortcut, Some(context)),
                KeyBinding::new("up", PreviousShortcut, Some(context)),
            ]);
        }
        let services = Services::global(cx).clone();
        services.register_section::<WelcomeSettings>();
        // A handler has no access to GPUI, so the message goes over a channel of its own.
        let (asked, requests) = deck_core::flume::unbounded();
        bridge::deliver_to_app(requests, cx, |_: Vec<()>, cx| open_diagnostics(cx)).detach();
        services.commands.register(
            Command::new(OPEN_DIAGNOSTICS, "Open Diagnostics")
                .with_category(PAGE_CATEGORY)
                .with_icon("stethoscope")
                .with_keywords(["problems", "errors", "help", "health", "troubleshoot"]),
            Arc::new(move |_: &Invocation| {
                // Fails only while quitting.
                let _ = asked.send(());
                Ok(())
            }),
        );
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts\u{2026}"));
        cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.scroll.set_offset(point(px(0.0), px(0.0)));
                cx.notify();
            }
        })
        .detach();
        cx.observe_global_in::<Target>(window, |this, _, cx| this.go_to_target(cx))
            .detach();
        let follow = vec![
            bridge::deliver(
                services.shortcuts.subscribe(),
                cx,
                |this: &mut Self, _, cx| this.look(cx),
            ),
            bridge::deliver(
                services.settings.subscribe(),
                cx,
                |this: &mut Self, changes: Vec<_>, cx| {
                    let ours = [Keybindings::NAME, PaletteSettings::NAME];
                    let is_ours = |change: &deck_core::settings::SettingsChange| {
                        ours.contains(&change.section.as_str())
                    };
                    if changes.iter().any(is_ours) {
                        this.look(cx);
                    }
                },
            ),
            bridge::deliver(
                services.commands.subscribe(),
                cx,
                |this: &mut Self, _, cx| this.look(cx),
            ),
            bridge::deliver(services.changes(), cx, |this: &mut Self, changed, cx| {
                if changed.contains(&ServiceId::Shortcuts) {
                    this.look(cx);
                }
            }),
            bridge::deliver(
                services.diagnostics.subscribe(),
                cx,
                |this: &mut Self, _, cx| {
                    this.problems = Services::global(cx).diagnostics.list();
                    cx.notify();
                },
            ),
        ];
        let mut this = Self {
            view: View::default(),
            search,
            only_bound: false,
            commands: Vec::new(),
            editors: HashMap::new(),
            snapshot: None,
            problems: services.diagnostics.list(),
            unfolded: None,
            resetting: None,
            remedy_error: None,
            shown: Vec::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            looking: None,
            _follow: follow,
        };
        cx.set_global(Shown(this.view));
        this.look(cx);
        this.go_to_target(cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        if visible {
            // The user may have come back from allowing something, which nothing announces.
            self.look(cx);
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl ShortcutsPage {
    /// The view shown.
    pub fn view(&self) -> View {
        self.view
    }

    /// Changes the view.
    pub fn show(&mut self, view: View, cx: &mut Context<Self>) {
        if self.view != view {
            self.view = view;
            cx.set_global(Shown(view));
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        }
    }

    /// Unfolds or folds the panel about this system.
    pub fn unfold(&mut self, unfolded: bool, cx: &mut Context<Self>) {
        self.unfolded = Some(unfolded);
        cx.notify();
    }

    /// Shows the commands without a shortcut, or leaves them out.
    pub fn show_only_bound(&mut self, only_bound: bool, cx: &mut Context<Self>) {
        self.only_bound = only_bound;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    /// Whether the system has been asked how the shortcuts are doing.
    pub fn is_ready(&self) -> bool {
        self.snapshot.is_some()
    }

    fn go_to_target(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = cx.try_global::<Target>().and_then(|target| target.0) {
            cx.set_global(Target(None));
            self.show(view, cx);
        }
    }

    /// Reads the shortcuts again: at once what the user chose, and in the background how that is
    /// doing.
    fn look(&mut self, cx: &mut Context<Self>) {
        let shortcuts = Services::global(cx).shortcuts.clone();
        let mut chosen = HashMap::new();
        self.commands = (shortcuts.commands().into_iter())
            .map(|(command, shortcut, is_chosen)| {
                chosen.insert(command.id.clone(), is_chosen);
                (command, shortcut)
            })
            .collect();
        self.editors.retain(|id, _| chosen.contains_key(id));
        for (command, shortcut) in &self.commands {
            if let Some(editor) = self.editors.get(&command.id) {
                let note = self.note(&command.id, *shortcut);
                let is_chosen = chosen[&command.id];
                let title = SharedString::from(command.title.clone());
                editor.update(cx, |editor, cx| {
                    editor.sync(Some(title), *shortcut, is_chosen, note, cx);
                });
            }
        }
        let found = cx.background_spawn(async move {
            let status = shortcuts.system_status();
            let (commands, owned) = (shortcuts.list().into_iter())
                .partition::<Vec<_>, _>(|info| matches!(info.id, BindingId::Command(_)));
            Snapshot {
                health: (commands.into_iter())
                    .map(|info| (info.id, info.health))
                    .collect(),
                owned,
                status,
            }
        });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let snapshot = found.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.snapshot = Some(snapshot);
                this.update_notes(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn update_notes(&mut self, cx: &mut Context<Self>) {
        for (command, shortcut) in &self.commands {
            if let Some(editor) = self.editors.get(&command.id) {
                let note = self.note(&command.id, *shortcut);
                editor.update(cx, |editor, cx| {
                    let is_chosen = editor.is_chosen();
                    editor.sync(None, *shortcut, is_chosen, note, cx);
                });
            }
        }
    }

    fn note(&self, id: &CommandId, shortcut: Option<Shortcut>) -> Option<health::Note> {
        let snapshot = self.snapshot.as_ref()?;
        let health = snapshot.health.get(&BindingId::Command(id.clone()))?;
        health::note(health, shortcut?, snapshot.status.as_ref().ok())
    }

    /// The row of a command, made when it is first needed.
    fn editor(
        &mut self,
        command: &Command,
        shortcut: Option<Shortcut>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        if let Some(editor) = self.editors.get(&command.id) {
            return editor.clone();
        }
        let note = self.note(&command.id, shortcut);
        let id = command.id.clone();
        let is_chosen = (Services::global(cx).shortcuts.commands().iter())
            .any(|(command, _, is_chosen)| command.id == id && *is_chosen);
        let title = command.title.clone();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(id.clone(), title, shortcut, window, cx);
            editor.sync(None, shortcut, is_chosen, note, cx);
            editor
        });
        cx.subscribe(&editor, move |this, _, event, cx| match event {
            EditorEvent::Focused | EditorEvent::Grown => {
                if let Some((_, index)) = this.shown.iter().find(|(shown, _)| *shown == id) {
                    // It takes effect after the next layout, which has the new height of the row.
                    this.scroll.scroll_to_item(*index);
                    cx.notify();
                }
            }
            // The row may be here only because it had the keyboard.
            EditorEvent::Left => cx.notify(),
        })
        .detach();
        self.editors.insert(command.id.clone(), editor.clone());
        editor
    }

    /// Goes to the row of a command, wherever the page is now.
    fn go_to_command(&mut self, id: &CommandId, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.commands.iter().find(|(command, _)| command.id == *id);
        let Some((command, shortcut)) = found.cloned() else {
            return;
        };
        self.show(View::Shortcuts, cx);
        self.only_bound = false;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        let editor = self.editor(&command, shortcut, window, cx);
        editor.focus_handle(cx).focus(window, cx);
    }

    /// Moves the keyboard from field to field, and between the first one and the search field.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::Shortcuts {
            cx.propagate();
            return;
        }
        let in_search = self.search.focus_handle(cx).contains_focused(window, cx);
        let current = self.shown.iter().position(|(id, _)| {
            let editor = self.editors.get(id);
            editor.is_some_and(|editor| editor.read(cx).has_focus(window, cx))
        });
        let on_page = self.focus.is_focused(window);
        let next = match current {
            Some(0) if by < 0 => {
                self.search
                    .update(cx, |search, cx| search.focus(window, cx));
                return;
            }
            Some(index) => index.saturating_add_signed(by).min(self.shown.len() - 1),
            None if (in_search || on_page) && by > 0 => 0,
            None => {
                // Another control may want the key.
                cx.propagate();
                return;
            }
        };
        let editor = (self.shown.get(next)).and_then(|(id, _)| self.editors.get(id));
        if let Some(editor) = editor {
            editor.focus_handle(cx).focus(window, cx);
        }
    }

    fn reset_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.resetting = None;
        self.focus.focus(window, cx);
        let services = Services::global(cx);
        let notice = match services.shortcuts.reset_all() {
            Ok(left) if left.is_empty() => Notice::new(Level::Success, "Shortcuts reset", ""),
            Ok(left) => {
                let names: Vec<_> = (left.iter())
                    .map(|(command, holder)| {
                        format!(
                            "{} has no shortcut now, because {} uses {}.",
                            command.title,
                            holder.title,
                            holder.shortcut.display_for(Platform::current())
                        )
                    })
                    .collect();
                Notice::new(Level::Warning, "Shortcuts reset", names.join(" "))
            }
            Err(error) => Notice::new(
                Level::Error,
                "The shortcuts were not reset",
                error.to_string(),
            ),
        };
        services.notify.show(notice);
        cx.notify();
    }

    fn remedy(&mut self, remedy: Remedy, cx: &mut Context<Self>) {
        self.remedy_error = None;
        let services = Services::global(cx).clone();
        let opened = cx.background_spawn(async move {
            match remedy {
                Remedy::DesktopSettings => (services.shortcuts.open_desktop_settings())
                    .map_err(|error| crate::services::sentence(&error.to_string())),
                Remedy::InputMonitoring => (services.finder.opener())
                    .open_url(system::INPUT_MONITORING)
                    .map_err(|error| crate::services::sentence(&error.to_string())),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.remedy_error =
                    (result.err()).map(|why| format!("The settings did not open. {why}").into());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The panel about this system: a line that unfolds, or what keeps the service from running.
    fn render_system(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let snapshot = self.snapshot.as_ref()?;
        let status = match &snapshot.status {
            Ok(status) => status,
            Err(error) => {
                if let Some(problem) = problems::from_failure(error) {
                    let row = problems::row(&problem, false, Vec::new(), window, cx);
                    return Some(section("unavailable", row, cx).into_any_element());
                }
                let tokens = cx.tokens();
                let (text, _) = system::explain_failure(error);
                let line = div()
                    .flex()
                    .items_start()
                    .gap(u(ICON_GAP))
                    .px(u(ROW_INSET))
                    .py(u(10.0))
                    .line_height(u(20.0))
                    .text_color(tokens.text_secondary)
                    .child(div().flex_none().pt(u(2.0)).child(icon(
                        "info",
                        16.0,
                        tokens.text_tertiary,
                    )))
                    .child(div().flex_1().min_w_0().child(text));
                return Some(section("unavailable", line, cx).into_any_element());
            }
        };
        let separate = std::env::var_os(HOME_ENV).is_some();
        let situation = system::explain(status, separate);
        let unfolded = self.unfolded.unwrap_or(situation.broken);
        Some(self.render_situation(situation, unfolded, cx))
    }

    fn render_situation(
        &self,
        situation: Situation,
        unfolded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let foldable = !situation.parts.is_empty();
        let (hovered, pressed, ring) = (tokens.hovered, tokens.pressed, tokens.accent);
        let summary = SharedString::from(situation.summary);
        let line = div()
            .id("system")
            .role(Role::Button)
            .aria_label(format!("How shortcuts work here. {summary}"))
            .aria_expanded(unfolded)
            .test_support()
            .flex()
            .items_start()
            .gap(u(ICON_GAP))
            // With the border, as high and as far in as the rows below.
            .px(u(ROW_INSET - 1.0))
            .py(u(9.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(ring.opacity(0.0))
            .line_height(u(20.0))
            .child(div().flex_none().pt(u(2.0)).child(icon(
                if situation.urgent {
                    "triangle-alert"
                } else {
                    "info"
                },
                16.0,
                if situation.urgent {
                    tokens.text_secondary
                } else {
                    tokens.text_tertiary
                },
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(if situation.urgent {
                        tokens.text
                    } else {
                        tokens.text_secondary
                    })
                    .child(summary),
            )
            .when(foldable, |this| {
                this.tab_index(0)
                    .hover(|style| style.bg(hovered))
                    .active(|style| style.bg(pressed))
                    .focus_visible(|style| style.border_color(ring))
                    .on_click(cx.listener(move |this, _, _, cx| this.unfold(!unfolded, cx)))
                    .child(div().flex_none().pt(u(2.0)).child(icon(
                        if unfolded {
                            "chevron-up"
                        } else {
                            "chevron-down"
                        },
                        16.0,
                        tokens.text_tertiary,
                    )))
            });
        let parts = situation.parts.into_iter().map(|part| {
            let tokens = cx.tokens();
            let state = part.state.label();
            let color = match part.state {
                State::On => tokens.accent_text,
                State::Waiting => tokens.text_secondary,
                State::Off => tokens.text_tertiary,
            };
            let error = (part.remedy.is_some())
                .then(|| self.remedy_error.clone())
                .flatten();
            let danger = tokens.danger;
            div()
                .id(part.title)
                .role(Role::ListItem)
                .aria_label(format!("{}: {state}", part.title))
                .test_support()
                .flex()
                .flex_col()
                .gap(u(4.0))
                // Under the text of the line above.
                .pl(u(ROW_INSET + 16.0 + ICON_GAP))
                .pr(u(ROW_INSET))
                .py(u(8.0))
                .line_height(u(20.0))
                .child(
                    div()
                        .flex()
                        .gap(u(8.0))
                        .child(part.title)
                        .child(div().text_color(color).child(state)),
                )
                .child(Advice::new(
                    SharedString::from(format!("advice-{}", part.title)),
                    &part.text,
                ))
                .children(part.remedy.map(|remedy| {
                    div().flex().pt(u(4.0)).child(
                        labeled(Button::new("remedy").outline().small(), remedy.label())
                            .on_click(cx.listener(move |this, _, _, cx| this.remedy(remedy, cx))),
                    )
                }))
                .children(error.map(|error| {
                    div()
                        .id("remedy-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .test_support()
                        .text_color(danger)
                        .child(error)
                }))
        });
        let parts: Vec<_> = if unfolded {
            parts.collect()
        } else {
            Vec::new()
        };
        let content = div()
            .when(unfolded, |this| this.pb(u(8.0)))
            .child(line)
            .children(parts);
        section("system-panel", content, cx).into_any_element()
    }

    fn render_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let only_bound = self.only_bound;
        let mut commands: Vec<(Command, Option<Shortcut>)> = (self.commands.iter())
            .filter(|(command, shortcut)| {
                let fits =
                    (shortcut.is_some() || !only_bound) && matches(command, *shortcut, &query);
                // A row that was just changed stays while it has the keyboard, which would be lost
                // with it.
                fits || (self.editors.get(&command.id))
                    .is_some_and(|editor| editor.read(cx).has_focus(window, cx))
            })
            .cloned()
            .collect();
        // The registry has them by id, which puts related ones next to each other already.
        commands.sort_by_key(|(command, _)| category(command).to_lowercase());
        let owned: Vec<BindingInfo> = (self.snapshot.iter())
            .flat_map(|snapshot| &snapshot.owned)
            .filter(|info| contains(&owned_text(info), &query))
            .cloned()
            .collect();

        self.shown.clear();
        if commands.is_empty() && owned.is_empty() {
            return self.render_nothing(&query, cx);
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        if query.is_empty() {
            rows.extend(self.render_system(window, cx));
        }
        let mut last = None;
        for (command, shortcut) in commands {
            let group = category(&command).to_owned();
            if last.as_ref() != Some(&group) {
                let spaced = !rows.is_empty();
                rows.push(header(group.clone(), None::<Button>, spaced).into_any_element());
                last = Some(group);
            }
            let editor = self.editor(&command, shortcut, window, cx);
            self.shown.push((command.id, rows.len()));
            rows.push(div().child(editor).into_any_element());
        }
        let mut last = None;
        for info in owned {
            let BindingId::Owned { owner, id } = &info.id else {
                continue;
            };
            if last.as_ref() != Some(owner) {
                rows.push(owner_header(owner, !rows.is_empty()).into_any_element());
                last = Some(owner.clone());
            }
            let system =
                (self.snapshot.as_ref()).and_then(|snapshot| snapshot.status.as_ref().ok());
            let row = owned_row(&info, system, format!("owned-{owner}-{id}"), window, cx);
            rows.push(row.into_any_element());
        }
        self.scrolled("shortcuts-list", rows)
    }

    fn render_nothing(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        if query.is_empty() {
            return EmptyState::new(
                Self::ICON,
                "Nothing has a shortcut",
                "Show all commands, then click \u{201c}Record shortcut\u{201d} next to one and \
                 press the keys.",
            )
            .action(
                labeled(Button::new("show-all").outline(), "Show all commands")
                    .on_click(cx.listener(|this, _, _, cx| this.show_only_bound(false, cx))),
            )
            .into_any_element();
        }
        let typed = self.search.read(cx).value().trim().to_owned();
        let place = if self.only_bound {
            " among the commands with a shortcut"
        } else {
            ""
        };
        EmptyState::new(
            "search-x",
            "No shortcuts found",
            format!("Nothing matches \u{201c}{typed}\u{201d}{place}."),
        )
        .action(
            labeled(Button::new("clear-search").outline(), "Clear search").on_click(cx.listener(
                |this, _, window, cx| {
                    this.search.update(cx, |search, cx| {
                        search.set_value("", window, cx);
                        search.focus(window, cx);
                    });
                    this.show_only_bound(false, cx);
                },
            )),
        )
        .into_any_element()
    }

    fn render_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.problems.is_empty() {
            return EmptyState::new(
                "circle-check",
                "No problems found",
                "When something is missing, such as a permission or a program, it is listed here \
                 with the way to fix it.",
            )
            .into_any_element();
        }
        let page = cx.weak_entity();
        let show = move |id: &CommandId, window: &mut Window, cx: &mut App| {
            // Fails only while the window is being closed.
            let _ = page.update(cx, |page, cx| page.go_to_command(id, window, cx));
        };
        // Those that the user can set in the desktop's settings.
        let refused: HashSet<String> = (self.snapshot.iter())
            .filter_map(|snapshot| snapshot.status.as_ref().ok())
            .flat_map(|system| {
                let failed = (system.bindings.iter()).filter(|it| it.state == BindingState::Failed);
                failed.filter(|binding| BindingFailure::of(binding, system).desktop_settings)
            })
            .map(|binding| binding.id.clone())
            .collect();
        let rows = problems::render_list(self.problems.clone(), &refused, show, window, cx);
        self.scrolled("diagnostics-list", rows)
    }

    fn scrolled(&self, id: &'static str, rows: Vec<AnyElement>) -> AnyElement {
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id(id)
                    .role(Role::List)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(8.0))
                    .pt(u(4.0))
                    .pb(u(16.0))
                    .children(rows),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    fn render_toolbar(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let serious = (self.problems.iter())
            .filter(|problem| problem.severity >= Severity::Warning)
            .count();
        let diagnostics = match serious {
            0 => "Diagnostics".to_owned(),
            count => format!("Diagnostics ({count})"),
        };
        let page = cx.entity();
        let views = Segmented::new(
            "views",
            "View",
            vec!["Shortcuts".into(), diagnostics.into()],
            Some(self.view as usize),
        )
        .on_change(move |index, _, cx| {
            let view = if index == 0 {
                View::Shortcuts
            } else {
                View::Diagnostics
            };
            page.update(cx, |page, cx| page.show(view, cx));
        });
        let tools = match self.view {
            View::Shortcuts => {
                let any_chosen = Services::global(cx)
                    .shortcuts
                    .commands()
                    .iter()
                    .any(|(_, _, is_chosen)| *is_chosen);
                let only_bound = Checkbox::new("only-bound")
                    .label("Only with a shortcut")
                    .text_size(u(text::BODY))
                    .checked(self.only_bound)
                    .on_change(cx.listener(|this, on: &bool, window, cx| {
                        // A click leaves the keyboard where it is, and a row that has it would stay
                        // whether or not it has a shortcut.
                        let mut editors = this.editors.values();
                        if editors.any(|editor| editor.read(cx).has_focus(window, cx)) {
                            this.focus.focus(window, cx);
                        }
                        this.show_only_bound(*on, cx);
                    }));
                let reset = labeled(Button::new("reset-all").ghost().small(), "Reset all")
                    .disabled(!any_chosen)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let focus = cx.focus_handle();
                        focus.focus(window, cx);
                        this.resetting = Some(focus);
                        cx.notify();
                    }));
                vec![only_bound.into_any_element(), reset.into_any_element()]
            }
            View::Diagnostics if self.problems.is_empty() => Vec::new(),
            View::Diagnostics => {
                let problems = self.problems.clone();
                let copy = labeled(Button::new("copy-report").ghost().small(), "Copy all")
                    .on_click(move |_, _, cx| {
                        let report = problems::report(&problems);
                        cx.write_to_clipboard(ClipboardItem::new_string(report));
                        Services::global(cx).notify.info("Diagnostics copied", "");
                    });
                vec![copy.into_any_element()]
            }
        };
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(12.0))
            .gap_y(u(8.0))
            .child(views)
            .child(
                div()
                    .flex()
                    .flex_grow_1()
                    .items_center()
                    .gap(u(12.0))
                    .map(|this| {
                        // On a line of their own they take all of it.
                        if narrow && self.view == View::Shortcuts {
                            this.justify_between()
                        } else {
                            this.justify_end()
                        }
                    })
                    .children(tools),
            )
    }

    fn render_reset(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let focus = self.resetting.as_ref()?;
        let question = editor::question(
            "reset-question",
            "Give every command its default shortcut again? Shortcuts of macros, sounds and \
             voices stay."
                .into(),
            cx,
        )
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.keep(window, cx);
            }
        }))
        .child(
            div()
                .flex()
                .flex_none()
                .gap(u(8.0))
                .child(
                    labeled(Button::new("keep").ghost().small(), "Cancel")
                        .track_focus(focus)
                        .on_click(cx.listener(|this, _, window, cx| this.keep(window, cx))),
                )
                .child(
                    labeled(Button::new("confirm-reset").primary().small(), "Reset all").on_click(
                        cx.listener(|this, _, window, cx| {
                            this.reset_all(window, cx);
                        }),
                    ),
                ),
        );
        let question = question.bg(cx.tokens().raised);
        Some(div().flex_none().px(u(8.0)).pt(u(8.0)).child(question))
    }

    fn keep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.resetting = None;
        self.focus.focus(window, cx);
        cx.notify();
    }
}

/// What is said about the system, with a line below that sets it apart from the shortcuts.
fn section(id: &'static str, content: impl IntoElement, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .text_size(u(text::BODY))
        .child(content)
        .child(
            div()
                .h(px(1.0))
                .mt(u(4.0))
                .mx(u(ROW_INSET))
                .bg(cx.tokens().separator),
        )
}

/// What the group of a command is called here.
fn category(command: &Command) -> &str {
    match command.category.as_str() {
        "" => "Other",
        PAGE_CATEGORY => "Open a page",
        category => category,
    }
}

/// Whether every word of the lowercase `query` occurs in `text`.
fn contains(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

fn matches(command: &Command, shortcut: Option<Shortcut>, query: &str) -> bool {
    let keys = shortcut.map(|shortcut| shortcut.display_for(Platform::current()));
    let text = format!(
        "{} {} {} {}",
        command.title,
        category(command),
        command.keywords.join(" "),
        keys.unwrap_or_default()
    );
    contains(&text, query)
}

fn owned_text(info: &BindingInfo) -> String {
    let place = match &info.id {
        BindingId::Owned { owner, .. } => owner_title(owner),
        BindingId::Command(_) => String::new(),
    };
    let keys = info.shortcut.display_for(Platform::current());
    format!("{} {place} {keys}", info.title)
}

/// What the group of a feature's shortcuts is called.
fn owner_title(owner: &str) -> String {
    match editor::home(owner) {
        Some(page) => page.title.to_owned(),
        None => format!("Set by {owner}"),
    }
}

fn owner_header(owner: &str, spaced: bool) -> impl IntoElement {
    let link = editor::home(owner).map(|page| {
        header_link(
            format!("edit-{owner}"),
            format!("Edit in {}", page.title),
            move |cx| Services::global(cx).request(Request::OpenPage(page.id.into())),
        )
    });
    header(owner_title(owner), link, spaced)
}

/// A shortcut that is set on another page.
fn owned_row(
    info: &BindingInfo,
    system: Option<&HotkeyStatus>,
    id: String,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let note = health::note(&info.health, info.shortcut, system);
    // Under the keys in the fields above.
    let keys = div()
        .pr(u(ShortcutField::INSET))
        .child(Keycaps::new(info.shortcut));
    editor::line(
        info.title.clone().into(),
        SharedString::default(),
        note,
        keys,
        window,
        cx,
    )
    .id(SharedString::from(id))
    .role(Role::ListItem)
    .aria_label(format!("{}: {}", info.title, info.shortcut))
    .test_support()
}

/// Whether the page has little room beside a shortcut field.
fn is_narrow(window: &Window) -> bool {
    page_width(window) < NARROW_BELOW
}

impl Render for ShortcutsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = is_narrow(window);
        let (color, hint) = (cx.tokens().text, cx.tokens().text_tertiary);
        let content = match self.view {
            View::Shortcuts => self.render_shortcuts(window, cx),
            View::Diagnostics => {
                self.shown.clear();
                self.render_diagnostics(window, cx)
            }
        };
        let search = (self.view == View::Shortcuts).then(|| {
            div().w(u(240.0)).min_w(u(120.0)).child(
                Input::new(&self.search)
                    .id("shortcuts-search")
                    .aria_label("Search shortcuts")
                    .cleanable(true)
                    .text_size(u(text::BODY))
                    .prefix(icon("search", 14.0, hint)),
            )
        });
        let reset = (self.view == View::Shortcuts)
            .then(|| self.render_reset(cx))
            .flatten();
        let title = match self.view {
            View::Shortcuts => Self::TITLE,
            View::Diagnostics => "Diagnostics",
        };
        let scaffold = PageScaffold::new(title)
            .toolbar(self.render_toolbar(narrow, cx))
            .content(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .children(reset)
                    .child(div().flex_1().min_h_0().child(content)),
            );
        div()
            .key_context("Shortcuts")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.show(View::Shortcuts, cx);
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &NextShortcut, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousShortcut, window, cx| {
                this.step(-1, window, cx);
            }))
            .size_full()
            .text_size(u(text::BODY))
            .text_color(color)
            .child(match search {
                Some(search) => scaffold.action(search),
                None => scaffold,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn finds_a_command_by_its_words_and_its_keys() {
        let command = Command::new("recorder.toggle", "Start Recording")
            .with_category("Recorder")
            .with_keywords(["capture"]);
        let keys = "Ctrl+F9".parse().ok();
        for query in ["record", "capt", "f9", "recorder start", ""] {
            assert!(matches(&command, keys, query), "{query}");
        }
        assert!(!matches(&command, None, "f9"));
    }

    #[test]
    fn owners_lead_to_their_pages() {
        assert_eq!(owner_title("macros"), "Macros");
        assert_eq!(owner_title("voices"), "Mixer");
        assert_eq!(owner_title("someone"), "Set by someone");
    }
}
