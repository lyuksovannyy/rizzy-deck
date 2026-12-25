//! The editor of one macro.

use super::edit::{self, Line};
use super::form::{ActionForm, FormChanged};
use super::history::History;
use super::list_field::{ListChanged, ListField, ListKind};
use super::look;
use super::look::Words as _;
use super::picker::{Choice, Picker, PickerEvent, picker_button};
use super::record::{RecordEvent, RecordPanel};
use crate::services::{BindingHealth, BindingId, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ROW_INSET, SectionHeader, Segmented, ShortcutField, ShortcutFieldEvent, icon};
use deck_hotkeys::BindingState;
use deck_macros::{
    Action, ActionKind, ActionPath, Issue, IssueKind, Macro, MacroEvent, MacroId, Outcome,
    PathSegment, Phase, RepeatCount, Severity, TriggerMode, WhileRunning, validate,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, spinner::Spinner};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How long the user has to change to the window that a test run is for, in seconds.
const COUNTDOWN: u32 = 3;
/// How far a block is indented, in design pixels.
const INDENT: f32 = 20.0;
const ROW: f32 = 36.0;

/// What the page has to do.
#[derive(Debug, Clone, PartialEq)]
pub enum EditorEvent {
    /// The macro is another now; save it.
    Changed {
        makro: Box<Macro>,
        /// Whether the user may still be typing.
        typing: bool,
    },
    /// The user wants a copy.
    Duplicate,
    /// The user wants it gone.
    Delete,
}

/// A test run.
enum Trial {
    None,
    Countdown { left: u32, _task: Task<()> },
    Running { id: MacroId, trace: Trace },
    Ended { text: SharedString, trace: Trace },
}

/// What a test run did so far.
#[derive(Default)]
struct Trace {
    step: Option<ActionPath>,
    done: BTreeSet<ActionPath>,
    errors: Vec<(Option<ActionPath>, SharedString)>,
}

/// An action on its way to another place.
struct Dragged(ActionPath);

/// What is at the pointer meanwhile.
pub(super) struct DragLabel(pub SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .px(u(ROW_INSET))
            .py(u(4.0))
            .rounded(px(radius::CONTROL))
            .bg(tokens.panel)
            .border_1()
            .border_color(tokens.outline)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.0.clone())
    }
}

/// Edits a macro.
pub struct MacroEditor {
    draft: Macro,
    history: History,
    issues: Vec<Issue>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    shortcut: Entity<ShortcutField>,
    allow: Entity<ListField>,
    deny: Entity<ListField>,
    /// How the system took the shortcut.
    health: Option<BindingHealth>,
    selected: Option<ActionPath>,
    form: Option<(ActionPath, Entity<ActionForm>)>,
    /// The list that a new action goes into, its place there, and the menu of actions.
    adding: Option<(ActionPath, usize, Entity<Picker>)>,
    recording: Option<Entity<RecordPanel>>,
    trial: Trial,
    actions_focus: FocusHandle,
    scroll: ScrollHandle,
    /// The action to bring into view with the next frame.
    reveal: Option<ActionPath>,
    /// Whether to bring the recording into view with the next frame.
    reveal_recording: bool,
    /// Whether the recording was still going on when it was last looked at.
    is_listening: bool,
}

impl EventEmitter<EditorEvent> for MacroEditor {}

impl MacroEditor {
    /// An editor for this macro.
    pub fn new(makro: Macro, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Untitled macro")
                .default_value(makro.name.clone())
        });
        cx.subscribe(&name, |this, field, event, cx| {
            if matches!(event, InputEvent::Change) {
                let value = field.read(cx).value().to_string();
                this.change("name", cx, |makro| makro.name = value);
            }
        })
        .detach();
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Add a description")
                .default_value(makro.description.clone())
        });
        cx.subscribe(&description, |this, field, event, cx| {
            if matches!(event, InputEvent::Change) {
                let value = field.read(cx).value().to_string();
                this.change("description", cx, |makro| makro.description = value);
            }
        })
        .detach();

        let own = binding_of(&makro.id);
        let keys = makro.trigger.shortcut;
        let shortcut =
            cx.new(|cx| ShortcutField::new("this macro", keys, window, cx).belonging_to(own));
        cx.subscribe(&shortcut, |this, _, event, cx| {
            if let ShortcutFieldEvent::Changed(shortcut) = event {
                this.health = None;
                this.change("", cx, |makro| makro.trigger.shortcut = *shortcut);
            }
        })
        .detach();

        let (allowed, denied) = (&makro.target_apps.allow, &makro.target_apps.deny);
        let list = |label: &'static str,
                    empty: &'static str,
                    entries: &Vec<String>,
                    cx: &mut App,
                    window: &mut Window| {
            let entries = entries.clone();
            cx.new(|cx| ListField::new(ListKind::Apps, label, empty, entries, window, cx))
        };
        let allow = list("Works in", "Every app", allowed, cx, window);
        cx.subscribe(&allow, |this, _, ListChanged(apps), cx| {
            this.change("", cx, |makro| makro.target_apps.allow = apps.clone());
        })
        .detach();
        let deny = list("Never in", "No app", denied, cx, window);
        cx.subscribe(&deny, |this, _, ListChanged(apps), cx| {
            this.change("", cx, |makro| makro.target_apps.deny = apps.clone());
        })
        .detach();

        let mut this = Self {
            draft: makro,
            history: History::default(),
            issues: Vec::new(),
            name,
            description,
            shortcut,
            allow,
            deny,
            health: None,
            selected: None,
            form: None,
            adding: None,
            recording: None,
            trial: Trial::None,
            actions_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            reveal: None,
            reveal_recording: false,
            is_listening: false,
        };
        this.check(cx);
        this.follow_health(cx);
        this
    }

    /// The macro as it is now.
    pub fn draft(&self) -> &Macro {
        &self.draft
    }

    /// The action that is selected.
    pub fn selected(&self) -> Option<&ActionPath> {
        self.selected.as_ref()
    }

    /// The form of the action that is open.
    pub fn form(&self) -> Option<&Entity<ActionForm>> {
        self.form.as_ref().map(|(_, form)| form)
    }

    /// The recording that is going on or being trimmed.
    pub fn recording(&self) -> Option<&Entity<RecordPanel>> {
        self.recording.as_ref()
    }

    /// Puts the cursor into the name and selects it.
    pub fn focus_name(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |name, cx| {
            name.focus(window, cx);
            name.select_all(window, cx);
        });
    }

    /// Gives the keyboard to the list of actions.
    pub fn focus_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.actions_focus.focus(window, cx);
        if self.selected.is_none() {
            self.selected = self.paths().into_iter().next();
        }
        cx.notify();
    }

    // Changes.

    /// Changes the macro. `kind` names what is typed into; it is empty for everything else.
    fn change(&mut self, kind: &str, cx: &mut Context<Self>, change: impl FnOnce(&mut Macro)) {
        let before = self.draft.clone();
        change(&mut self.draft);
        if self.draft == before {
            return;
        }
        self.history.record(before, kind, Instant::now());
        self.after_change(!kind.is_empty(), cx);
    }

    fn after_change(&mut self, typing: bool, cx: &mut Context<Self>) {
        if matches!(self.trial, Trial::Ended { .. }) {
            self.trial = Trial::None;
        }
        self.check(cx);
        cx.emit(EditorEvent::Changed {
            makro: Box::new(self.draft.clone()),
            typing,
        });
        cx.notify();
    }

    /// Validates the macro again, such as after the commands have changed.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        let commands = &Services::global(cx).commands;
        self.issues = validate(&edit::without_disabled(&self.draft), Some(commands));
        // The empty list says it already.
        self.issues
            .retain(|issue| issue.kind != IssueKind::NoActions);
        cx.notify();
    }

    /// Looks up again how the system took the shortcut.
    pub fn follow_health(&mut self, cx: &mut Context<Self>) {
        let own = binding_of(&self.draft.id);
        let bindings = Services::global(cx).shortcuts.list();
        let health = bindings
            .into_iter()
            .find(|binding| binding.id == own)
            .filter(|binding| Some(binding.shortcut) == self.draft.trigger.shortcut)
            .map(|binding| binding.health);
        if self.health != health {
            self.health = health;
            cx.notify();
        }
    }

    /// Switches the macro on or off.
    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.change("", cx, |makro| makro.enabled = enabled);
    }

    /// Takes the last change back.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(earlier) = self.history.undo(&self.draft) {
            self.show(earlier, window, cx);
        }
    }

    /// Makes the change again that was taken back last.
    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(later) = self.history.redo(&self.draft) {
            self.show(later, window, cx);
        }
    }

    fn show(&mut self, makro: Macro, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = makro;
        for (field, text) in [
            (&self.name, &self.draft.name),
            (&self.description, &self.draft.description),
        ] {
            if field.read(cx).value() != text.as_str() {
                let text = text.clone();
                field.update(cx, |field, cx| field.set_value(text, window, cx));
            }
        }
        let shortcut = self.draft.trigger.shortcut;
        if self.shortcut.read(cx).value() != shortcut {
            self.health = None;
            self.shortcut
                .update(cx, |field, cx| field.set_value(shortcut, cx));
        }
        let apps = self.draft.target_apps.clone();
        self.allow
            .update(cx, |list, cx| list.set_entries(apps.allow, cx));
        self.deny
            .update(cx, |list, cx| list.set_entries(apps.deny, cx));
        self.adding = None;
        if let Some(path) = &self.selected
            && self.draft.action_at(path).is_none()
        {
            self.selected = None;
        }
        self.follow_form(window, cx);
        self.after_change(false, cx);
    }

    /// Brings the form to the action it is for, or closes it if that is another now.
    fn follow_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, form)) = &self.form else {
            return;
        };
        match self.action_at(path).cloned() {
            Some(action) if Some(path) == self.selected.as_ref() => {
                form.update(cx, |form, cx| form.set_action(action, window, cx));
            }
            _ => self.form = None,
        }
    }

    // Actions.

    /// The action at a path, also if it is disabled.
    fn action_at(&self, path: &ActionPath) -> Option<&Action> {
        let action = self.draft.action_at(path)?;
        Some(edit::disabled(action).unwrap_or(action))
    }

    fn phases(&self) -> Vec<Phase> {
        let has_release = self.draft.trigger.mode.has_release_phase();
        if has_release || !self.draft.release.is_empty() {
            vec![Phase::Press, Phase::Release]
        } else {
            vec![Phase::Press]
        }
    }

    /// The paths of all actions that are shown, from top to bottom.
    fn paths(&self) -> Vec<ActionPath> {
        let phases = self.phases().into_iter();
        let lines = phases.flat_map(|phase| edit::lines(&self.draft, phase));
        lines
            .filter_map(|line| match line {
                Line::Action { path, .. } => Some(path),
                _ => None,
            })
            .collect()
    }

    /// Selects an action, and opens its form or closes the one that is open.
    pub fn select(
        &mut self,
        path: Option<ActionPath>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.form = None;
        if open
            && let Some(path) = &path
            && let Some(action) = self.action_at(path).cloned()
            && ActionForm::has_fields(&action)
        {
            let owner = self.draft.id.clone();
            let form = cx.new(|cx| ActionForm::new(owner, action, window, cx));
            let place = path.clone();
            cx.subscribe(&form, move |this, _, event, cx| {
                let FormChanged { action, typed } = event.clone();
                let kind = if typed.is_empty() {
                    String::new()
                } else {
                    format!("{place}.{typed}")
                };
                let place = place.clone();
                this.change(&kind, cx, |makro| {
                    // The form goes with its action, so this is always there.
                    let _ = edit::replace(makro, &place, with_lists_of(makro, &place, action));
                });
            })
            .detach();
            self.form = Some((path.clone(), form));
        }
        self.reveal.clone_from(&path);
        self.selected = path;
        cx.notify();
    }

    /// Makes a change that moves actions. The change returns what to select then.
    fn rearrange(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Macro) -> Option<ActionPath>,
    ) {
        let was_open = self.form.is_some();
        let mut selected = None;
        self.change("", cx, |makro| {
            let mut changed = makro.clone();
            if let Some(path) = change(&mut changed) {
                *makro = changed;
                selected = Some(path);
            }
        });
        if let Some(path) = selected {
            let path = self.draft.action_at(&path).is_some().then_some(path);
            self.select(path, was_open, window, cx);
        }
    }

    /// Opens the menu of actions for a place in a list, or closes it.
    pub fn open_menu(
        &mut self,
        place: Option<(ActionPath, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.adding = place.map(|(list, index)| {
            let choices = action_choices();
            let picker = cx.new(|cx| Picker::new("Search actions", choices, window, cx));
            cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
                let Some((list, index, _)) = this.adding.take() else {
                    return;
                };
                if let PickerEvent::Chosen(id) = event
                    && let Some(kind) = ActionKind::all().find(|kind| kind.info().id == id)
                {
                    this.add(&list, index, vec![kind.template()], window, cx);
                }
                cx.notify();
            })
            .detach();
            (list, index, picker)
        });
        cx.notify();
    }

    /// Adds actions, and opens the first if it is the only one.
    fn add(
        &mut self,
        list: &ActionPath,
        index: usize,
        actions: Vec<Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_one = actions.len() == 1;
        let mut added = None;
        self.change("", cx, |makro| {
            added = edit::insert(makro, list, index, actions);
        });
        self.select(added, is_one, window, cx);
        self.actions_focus.focus(window, cx);
    }

    fn duplicate(&mut self, path: &ActionPath, window: &mut Window, cx: &mut Context<Self>) {
        self.rearrange(window, cx, |makro| {
            let action = makro.action_at(path)?.clone();
            let (list, index) = edit::split(path)?;
            edit::insert(makro, &list, index + 1, vec![action])
        });
    }

    fn toggle_enabled(&mut self, path: &ActionPath, window: &mut Window, cx: &mut Context<Self>) {
        self.rearrange(window, cx, |makro| {
            edit::toggle_enabled(makro, path)?;
            Some(path.clone())
        });
    }

    fn remove(&mut self, path: &ActionPath, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        self.rearrange(window, cx, |makro| {
            edit::remove(makro, path)?;
            Some(edit::after_removal(makro, path).unwrap_or_else(|| path.clone()))
        });
    }

    /// Carries out a key press in the list of actions. False if it means nothing there.
    fn press(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (key, held) = (keystroke.key.as_str(), &keystroke.modifiers);
        let paths = self.paths();
        let place = (self.selected.as_ref())
            .and_then(|selected| paths.iter().position(|path| path == selected));
        if !held.modified() {
            let to = match (key, place) {
                ("up", Some(place)) => Some(place.saturating_sub(1)),
                ("down", Some(place)) => Some((place + 1).min(paths.len() - 1)),
                ("up" | "down", None) | ("home", _) => Some(0),
                ("end", _) => Some(paths.len().saturating_sub(1)),
                _ => None,
            };
            if let Some(to) = to {
                self.select(paths.get(to).cloned(), false, window, cx);
                return true;
            }
            if key == "a" {
                let place = match &self.selected {
                    Some(path) => edit::split(path).map(|(list, index)| (list, index + 1)),
                    None => Some((ActionPath::root(Phase::Press), self.draft.press.len())),
                };
                self.open_menu(place, window, cx);
                return true;
            }
        }
        let Some(path) = self.selected.clone().filter(|_| place.is_some()) else {
            return false;
        };
        match key {
            "enter" if !held.modified() => {
                let open = self.form.is_none();
                self.select(Some(path), open, window, cx);
            }
            "escape" if !held.modified() && self.form.is_some() => {
                self.select(Some(path), false, window, cx);
            }
            "space" if !held.modified() => self.toggle_enabled(&path, window, cx),
            "delete" | "backspace" if !held.modified() => self.remove(&path, window, cx),
            "d" if held.secondary(cx) => self.duplicate(&path, window, cx),
            "up" | "down" if held.alt => {
                self.rearrange(window, cx, |makro| edit::step(makro, &path, key == "down"));
            }
            "left" if held.alt => {
                self.rearrange(window, cx, |makro| edit::leave(makro, &path));
            }
            "right" if held.alt => {
                self.rearrange(window, cx, |makro| edit::enter(makro, &path));
            }
            _ => return false,
        }
        true
    }

    // Recording.

    /// Starts to record actions for a list, or puts the recording away.
    pub fn toggle_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.recording.take().is_some() {
            return;
        }
        let has_actions = !self.draft.press.is_empty();
        let panel = cx.new(|cx| RecordPanel::new(has_actions, cx));
        cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
            this.recording = None;
            if let RecordEvent::Use { actions, replace } = event {
                let list = ActionPath::root(Phase::Press);
                let actions = actions.clone();
                let mut first = None;
                this.change("", cx, |makro| {
                    if *replace {
                        makro.press.clear();
                    }
                    first = edit::insert(makro, &list, makro.press.len(), actions);
                });
                this.select(first, false, window, cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe(&panel, |this, panel, cx| {
            // What was recorded takes more room than the recording did, with its buttons below.
            if this.is_listening && !panel.read(cx).is_recording() {
                this.is_listening = false;
                this.reveal_recording = true;
                cx.notify();
            }
        })
        .detach();
        self.is_listening = panel.read(cx).is_recording();
        self.reveal_recording = true;
        // Whatever has the keyboard would react to what is recorded in this window.
        panel.focus_handle(cx).focus(window, cx);
        self.recording = Some(panel);
    }

    // Test runs.

    /// Whether a test run is about to start or going on.
    pub fn is_testing(&self) -> bool {
        matches!(self.trial, Trial::Countdown { .. } | Trial::Running { .. })
    }

    /// Runs the macro once after a countdown, or stops that.
    pub fn toggle_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        match &self.trial {
            Trial::Countdown { .. } => self.trial = Trial::None,
            Trial::Running { id, .. } => {
                if let Ok(engine) = Services::global(cx).macros.engine() {
                    engine.stop(id.as_str());
                }
            }
            Trial::None | Trial::Ended { .. } => {
                let task = cx.spawn_in(window, async move |this, cx| {
                    for left in (0..COUNTDOWN).rev() {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let update = this.update(cx, |this, cx| {
                            if left == 0 {
                                this.start_test(cx);
                            } else if let Trial::Countdown { left: shown, .. } = &mut this.trial {
                                *shown = left;
                            }
                            cx.notify();
                        });
                        if update.is_err() {
                            return;
                        }
                    }
                });
                self.trial = Trial::Countdown {
                    left: COUNTDOWN,
                    _task: task,
                };
            }
        }
    }

    fn start_test(&mut self, cx: &mut Context<Self>) {
        self.trial = match Services::global(cx).macros.try_out(&self.draft) {
            Ok(id) => Trial::Running {
                id,
                trace: Trace::default(),
            },
            Err(error) => Trial::Ended {
                text: format!("The test did not start: {error}.").into(),
                trace: Trace::default(),
            },
        };
    }

    /// Follows the test run.
    pub fn on_engine_event(&mut self, event: &MacroEvent, cx: &mut Context<Self>) {
        let Trial::Running { id, trace } = &mut self.trial else {
            return;
        };
        if event.id() != id {
            return;
        }
        match event {
            MacroEvent::Step { path, .. } => {
                if let Some(last) = trace.step.replace(path.clone()) {
                    trace.done.insert(last);
                }
            }
            MacroEvent::Error { path, error, .. } => {
                let known = trace.errors.iter().any(|(known, _)| known == path);
                if !known {
                    let error = error.to_string().into();
                    trace.errors.push((path.clone(), error));
                }
            }
            MacroEvent::Finished { outcome, .. } => {
                let mut trace = std::mem::take(trace);
                trace.done.extend(trace.step.take());
                let text = match (outcome, trace.errors.len()) {
                    (Outcome::Completed, 0) => "The test ran through.",
                    (Outcome::Completed, _) => "The test ran through, with errors.",
                    (Outcome::Stopped | Outcome::Cancelled, _) => "The test was stopped.",
                };
                self.trial = Trial::Ended {
                    text: text.into(),
                    trace,
                };
            }
            MacroEvent::Started { .. } | MacroEvent::Skipped { .. } => {}
        }
        cx.notify();
    }

    fn trace(&self) -> Option<&Trace> {
        match &self.trial {
            Trial::Running { trace, .. } | Trial::Ended { trace, .. } => Some(trace),
            Trial::None | Trial::Countdown { .. } => None,
        }
    }

    // Drawing.

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens().clone();
        let editor = cx.weak_entity();
        let menu = Button::new("macro-menu")
            .ghost()
            .small()
            .icon(icon("ellipsis", 16.0, tokens.text_secondary))
            .accessibility_label("More")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let item = |label: &'static str, name: &'static str, event: EditorEvent| {
                    let editor = editor.clone();
                    PopupMenuItem::new(label)
                        .icon(crate::ui::icon(name, 14.0, tokens.text_secondary))
                        .on_click(move |_, _, cx| {
                            // Fails when the page is gone.
                            let _ = editor.update(cx, |_, cx| cx.emit(event.clone()));
                        })
                };
                menu.item(item("Duplicate macro", "copy", EditorEvent::Duplicate))
                    .item(item("Delete macro", "trash-2", EditorEvent::Delete).danger())
            });
        let tokens = cx.tokens().clone();
        let step = |id: &'static str, name: &'static str, label: &'static str, can: bool| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon(name, 16.0, tokens.text_secondary))
                .tooltip(label)
                .accessibility_label(label)
                .disabled(!can)
        };
        let (test_label, test_icon): (SharedString, _) = match &self.trial {
            Trial::Countdown { left, .. } => (format!("Starts in {left}").into(), "square"),
            Trial::Running { .. } => ("Stop".into(), "square"),
            Trial::None | Trial::Ended { .. } => ("Test run".into(), "play"),
        };
        let can_test = self.is_testing() || !self.draft.press.is_empty();
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(4.0))
            .px(u(8.0))
            .py(u(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(u(176.0))
                    .flex()
                    .flex_col()
                    .child(
                        Input::new(&self.name)
                            .id("macro-name")
                            .aria_label("Name")
                            .appearance(false)
                            .h(u(28.0))
                            .px(u(ROW_INSET))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(u(text::TITLE)),
                    )
                    .child(
                        Input::new(&self.description)
                            .id("macro-description")
                            .aria_label("Description")
                            .appearance(false)
                            .h(u(24.0))
                            .px(u(ROW_INSET))
                            .text_color(tokens.text_secondary)
                            .text_size(u(text::BODY)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .pl(u(4.0))
                    .pr(u(ROW_INSET))
                    .child(
                        step("undo", "undo-2", "Undo", self.history.can_undo())
                            .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
                    )
                    .child(
                        step("redo", "redo-2", "Redo", self.history.can_redo())
                            .on_click(cx.listener(|this, _, window, cx| this.redo(window, cx))),
                    )
                    .child(
                        Button::new("test-run")
                            .outline()
                            .small()
                            .icon(icon(test_icon, 12.0, tokens.text))
                            .words(test_label)
                            .disabled(!can_test)
                            .tooltip("Runs the macro once, 3 seconds after the click")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_test(window, cx);
                            })),
                    )
                    .child(menu)
                    .child(
                        div().ml(u(4.0)).child(
                            Switch::new("macro-enabled")
                                .small()
                                .checked(self.draft.enabled)
                                .accessibility_label("Enabled")
                                .on_click(cx.listener(|this, on: &bool, _, cx| {
                                    this.set_enabled(*on, cx);
                                })),
                        ),
                    ),
            )
    }

    /// A line about the test run.
    fn render_trial(&self, cx: &App) -> Option<AnyElement> {
        let tokens = cx.tokens();
        let (text, mark): (SharedString, AnyElement) = match &self.trial {
            Trial::None => return None,
            Trial::Countdown { left, .. } => (
                format!("Starts in {left}. Focus the window that should get the keys.").into(),
                icon("timer", 14.0, tokens.accent_text).into_any_element(),
            ),
            Trial::Running { trace, .. } => {
                let step = trace.step.as_ref().and_then(|path| self.action_at(path));
                let step = step.map(|action| look::summary(action, cx));
                (
                    step.unwrap_or_else(|| "Running".into()),
                    Spinner::new()
                        .small()
                        .color(tokens.accent_text)
                        .into_any_element(),
                )
            }
            Trial::Ended { text, trace } => {
                let (name, color) = if trace.errors.is_empty() {
                    ("check", tokens.accent_text)
                } else {
                    ("triangle-alert", tokens.danger)
                };
                (text.clone(), icon(name, 14.0, color).into_any_element())
            }
        };
        // Errors that belong to no action.
        let errors = self.trace().into_iter().flat_map(|trace| &trace.errors);
        let errors: Vec<_> = errors
            .filter(|(path, _)| path.is_none())
            .map(|(_, error)| div().text_color(tokens.danger).child(error.clone()))
            .collect();
        Some(
            div()
                .id("test-status")
                .role(Role::Status)
                .aria_label(text.clone())
                .test_support()
                .flex_none()
                .flex()
                .items_center()
                .gap(u(8.0))
                .px(u(8.0 + ROW_INSET))
                .py(u(8.0))
                .border_t_1()
                .border_color(tokens.separator)
                .text_color(tokens.text_secondary)
                .child(mark)
                .child(div().min_w_0().truncate().child(text))
                .children(errors)
                .into_any_element(),
        )
    }

    fn render_trigger(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mode = self.draft.trigger.mode;
        let editor = cx.weak_entity();
        let set_mode = move |mode: fn(usize) -> TriggerMode| {
            let editor = editor.clone();
            move |index: usize, _: &mut Window, cx: &mut App| {
                // Fails when the editor is gone.
                let _ = editor.update(cx, |this, cx| {
                    this.change("", cx, |makro| makro.trigger.mode = mode(index));
                });
            }
        };
        let modes = vec!["Once".into(), "While held".into(), "Toggle".into()];
        let selected = match mode {
            TriggerMode::Once { .. } => 0,
            TriggerMode::Hold { .. } => 1,
            TriggerMode::Toggle => 2,
        };
        let explained = match mode {
            TriggerMode::Once { .. } => "A press runs the actions once.",
            TriggerMode::Hold { .. } => {
                "Pressing runs the first list, letting go the second. Keys stay down in between."
            }
            TriggerMode::Toggle => "A press starts a loop, the next press ends it.",
        };
        let mut rows = vec![
            row(
                "Shortcut",
                self.shortcut_note(cx),
                self.shortcut.clone(),
                cx,
            ),
            row(
                "Runs",
                Some((explained.into(), false)),
                Segmented::new("mode", "Runs", modes, Some(selected)).on_change(set_mode(
                    |index| match index {
                        0 => TriggerMode::default(),
                        1 => TriggerMode::Hold { repeat: false },
                        _ => TriggerMode::Toggle,
                    },
                )),
                cx,
            ),
        ];
        match mode {
            TriggerMode::Once { while_running } => {
                let options = vec!["Ignored".into(), "Restarts it".into(), "Stops it".into()];
                let selected = match while_running {
                    WhileRunning::Ignore => 0,
                    WhileRunning::Restart => 1,
                    WhileRunning::Stop => 2,
                };
                let control =
                    Segmented::new("while-running", "Pressed again", options, Some(selected))
                        .on_change(set_mode(|index| TriggerMode::Once {
                            while_running: match index {
                                0 => WhileRunning::Ignore,
                                1 => WhileRunning::Restart,
                                _ => WhileRunning::Stop,
                            },
                        }));
                rows.push(row("Pressed again while it runs", None, control, cx));
            }
            TriggerMode::Hold { repeat } => {
                let control = Switch::new("repeat")
                    .small()
                    .checked(repeat)
                    .accessibility_label("Loop while held")
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let repeat = *on;
                        this.change("", cx, |makro| {
                            makro.trigger.mode = TriggerMode::Hold { repeat };
                        });
                    }));
                rows.push(row("Loop while held", None, control, cx));
            }
            TriggerMode::Toggle => {}
        }
        let control = Switch::new("pass-through")
            .small()
            .checked(self.draft.trigger.pass_through)
            .accessibility_label("Pass the keys on")
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                let on = *on;
                this.change("", cx, |makro| makro.trigger.pass_through = on);
            }));
        rows.push(row(
            "Pass the keys on",
            self.pass_through_note(),
            control,
            cx,
        ));
        rows
    }

    /// What to say about the shortcut, and whether it is a problem.
    fn shortcut_note(&self, cx: &App) -> Option<(SharedString, bool)> {
        let Some(_) = self.draft.trigger.shortcut else {
            let note = "Without one, run it from the palette or by a command.";
            return Some((note.into(), false));
        };
        if !self.draft.enabled {
            return Some(("Off while the macro is off.".into(), false));
        }
        let shortcuts = &Services::global(cx).shortcuts;
        if let Err(error) = shortcuts.system_status() {
            return Some((
                format!("Global shortcuts do not work. {error}").into(),
                true,
            ));
        }
        let health = self.health.as_ref()?;
        let text = health.text();
        let (text, is_problem) = match health {
            BindingHealth::Unknown => return None,
            BindingHealth::Conflict { .. } | BindingHealth::Refused(_) => (text, true),
            BindingHealth::System(status) => match status.state {
                BindingState::Active if text.is_empty() => ("Works.".into(), false),
                BindingState::Active => (text, false),
                BindingState::Starting if text.is_empty() => ("Being set up.".into(), false),
                BindingState::Starting | BindingState::WaitingForUser => (text, false),
                BindingState::Disabled | BindingState::Failed => (text, true),
            },
        };
        Some((text.into(), is_problem))
    }

    fn pass_through_note(&self) -> Option<(SharedString, bool)> {
        let note = "The focused app gets them, too.";
        match &self.health {
            Some(BindingHealth::System(status))
                if self.draft.trigger.pass_through
                    && status.state == BindingState::Active
                    && status.consumed =>
            {
                let note = "The desktop keeps these keys, so the app does not get them.";
                Some((note.into(), true))
            }
            _ => Some((note.into(), false)),
        }
    }

    fn render_action(
        &self,
        path: &ActionPath,
        depth: usize,
        action: &Action,
        enabled: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens().clone();
        let id = id_of(path);
        let is_selected = self.selected.as_ref() == Some(path);
        let form = self.form.as_ref().filter(|(open, _)| open == path);
        let form = form.map(|(_, form)| form.clone());
        let has_fields = ActionForm::has_fields(action);
        let summary = look::summary(action, cx);
        let trace = self.trace();
        let is_step = trace.is_some_and(|trace| trace.step.as_ref() == Some(path));
        let is_done = trace.is_some_and(|trace| trace.done.contains(path));
        let mut problems: Vec<(SharedString, bool)> = self
            .issues
            .iter()
            .filter(|issue| issue.path.as_ref() == Some(path))
            .map(|issue| {
                let text = sentence(&issue.kind.to_string());
                (text.into(), issue.severity() == Severity::Error)
            })
            .collect();
        if let Some(trace) = trace {
            let failed = trace.errors.iter();
            let failed = failed.filter(|(place, _)| place.as_ref() == Some(path));
            problems.extend(failed.map(|(_, error)| (sentence(error).into(), true)));
        }

        let (rest, hovered, pressed) = if is_step || (is_selected && focused) {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else if is_selected {
            (tokens.hovered, tokens.hovered, tokens.pressed)
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        let group = SharedString::from(format!("{id}-row"));
        let click = path.clone();
        let row = div()
            .id(SharedString::from(id.clone()))
            .role(Role::TreeItem)
            .aria_label(if enabled {
                summary.clone()
            } else {
                format!("{summary}, off").into()
            })
            .aria_level(depth + 1)
            .aria_selected(is_selected)
            .when(has_fields, |this| this.aria_expanded(form.is_some()))
            .test_support()
            .group(group.clone())
            .h(u(ROW))
            .flex()
            .items_center()
            .gap(u(8.0))
            .pl(u(ROW_INSET))
            .pr(u(4.0))
            .rounded(px(radius::CONTROL))
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .child(
                icon(
                    look::icon_of(action.kind()),
                    14.0,
                    if is_step {
                        tokens.accent_text
                    } else {
                        tokens.text_secondary
                    },
                )
                .flex_none(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(!enabled, |this| {
                        this.line_through().text_color(tokens.text_tertiary)
                    })
                    .when(matches!(action, Action::Comment { .. }), |this| {
                        this.text_color(tokens.text_secondary)
                    })
                    .child(summary.clone()),
            )
            .when(is_done, |this| {
                this.child(icon("check", 14.0, tokens.accent_text).flex_none())
            })
            .child(
                div()
                    .flex_none()
                    .when(!is_selected, |this| {
                        this.opacity(0.0)
                            .group_hover(group, |style| style.opacity(1.0))
                    })
                    .child(self.render_menu(path, enabled, cx)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.is_keyboard() {
                    return;
                }
                let is_open = this.form.as_ref().is_some_and(|(open, _)| *open == click);
                this.select(Some(click.clone()), !is_open, window, cx);
                this.actions_focus.focus(window, cx);
            }))
            .on_drag(Dragged(path.clone()), move |_, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| DragLabel(summary.clone()))
            });
        let to = path.clone();
        let is_open = form.is_some();
        let body = div()
            .flex_1()
            .min_w_0()
            .rounded(px(radius::CONTROL))
            .when(is_open, |this| this.bg(tokens.raised))
            .child(row)
            .children(problems.into_iter().map(|(text, is_error)| {
                let color = if is_error {
                    tokens.danger
                } else {
                    tokens.text_secondary
                };
                div()
                    .id(SharedString::from(format!("{id}-problem")))
                    .role(Role::Alert)
                    .aria_label(text.clone())
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(u(8.0))
                    .pl(u(ROW_INSET))
                    .pr(u(ROW_INSET))
                    .pb(u(8.0))
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(color)
                    .child(icon("triangle-alert", 14.0, color).flex_none())
                    .child(div().flex_1().min_w_0().child(text))
            }))
            .children(form.map(|form| {
                div()
                    .pl(u(ROW_INSET + 14.0 + 8.0))
                    .pr(u(ROW_INSET))
                    .pt(u(4.0))
                    .pb(u(12.0))
                    .child(form)
            }));
        self.drop_target(edit::split(&to), cx)
            .flex()
            .children(guides(depth, tokens.separator))
            .child(body)
            .into_any_element()
    }

    /// Something that an action can be dropped on, to go to this place of a list.
    fn drop_target(&self, place: Option<(ActionPath, usize)>, cx: &mut Context<Self>) -> Div {
        let accent = cx.tokens().accent;
        div()
            .flex_none()
            .border_t_2()
            .border_color(accent.opacity(0.0))
            .drag_over::<Dragged>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(move |this, Dragged(from), window, cx| {
                if let Some((list, index)) = &place {
                    let (from, list, index) = (from.clone(), list.clone(), *index);
                    this.rearrange(window, cx, |makro| {
                        edit::move_to(makro, &from, &list, index)
                    });
                }
            }))
    }

    fn render_menu(
        &self,
        path: &ActionPath,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        type Change = fn(&mut MacroEditor, &ActionPath, &mut Window, &mut Context<MacroEditor>);
        let tokens = cx.tokens().clone();
        let editor = cx.weak_entity();
        let path = path.clone();
        Button::new(SharedString::from(format!("{}-menu", id_of(&path))))
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(icon("ellipsis", 14.0, tokens.text_secondary))
            .accessibility_label("Change this action")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let item = |label: &'static str, name: &'static str, change: Change| {
                    let (editor, path) = (editor.clone(), path.clone());
                    PopupMenuItem::new(label)
                        .icon(crate::ui::icon(name, 14.0, tokens.text_secondary))
                        .on_click(move |_, window, cx| {
                            // Fails when the editor is gone.
                            let _ = editor.update(cx, |this, cx| change(this, &path, window, cx));
                        })
                };
                let toggle = if enabled {
                    item("Turn off", "eye-off", Self::toggle_enabled)
                } else {
                    item("Turn on", "eye", Self::toggle_enabled)
                };
                menu.item(item("Duplicate", "copy", Self::duplicate))
                    .item(toggle)
                    .item(item("Move up", "arrow-up", |this, path, window, cx| {
                        this.rearrange(window, cx, |makro| edit::step(makro, path, false));
                    }))
                    .item(item("Move down", "arrow-down", |this, path, window, cx| {
                        this.rearrange(window, cx, |makro| edit::step(makro, path, true));
                    }))
                    .separator()
                    .item(item("Delete", "trash-2", Self::remove).danger())
            })
    }

    fn render_end(
        &self,
        list: &ActionPath,
        index: usize,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens().clone();
        let id = format!("{}-add", id_of(list));
        let adding = self.adding.as_ref().filter(|(open, ..)| open == list);
        let picker = adding.map(|(_, _, picker)| picker.clone());
        let editor = cx.weak_entity();
        let place = (list.clone(), index);
        let button = Button::new(SharedString::from(id.clone()))
            .ghost()
            .small()
            .icon(icon("plus", 14.0, tokens.text_secondary))
            .words("Add action");
        let menu = picker_button(
            SharedString::from(format!("{id}-list")),
            button,
            picker,
            move |open, window, cx| {
                let place = open.then(|| place.clone());
                // Fails when the editor is gone.
                let _ = editor.update(cx, |this, cx| this.open_menu(place, window, cx));
            },
            cx,
        );
        self.drop_target(Some((list.clone(), index)), cx)
            .flex()
            .children(guides(depth, tokens.separator))
            .child(div().flex().items_center().h(u(ROW)).pl(u(4.0)).child(menu))
            .into_any_element()
    }

    /// The lines of a phase, and where the selected action is among them if it is to be shown.
    fn render_phase(
        &self,
        phase: Phase,
        focused: bool,
        lines: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for line in edit::lines(&self.draft, phase) {
            let element = match line {
                Line::Action {
                    path,
                    depth,
                    action,
                    enabled,
                } => {
                    if self.reveal.as_ref() == Some(&path) {
                        self.scroll.scroll_to_item(lines.len());
                    }
                    self.render_action(&path, depth, action, enabled, focused, cx)
                }
                Line::Branch { title, depth } => {
                    let tokens = cx.tokens();
                    div()
                        .flex_none()
                        .flex()
                        .children(guides(depth, tokens.separator))
                        .child(SectionHeader::new(title))
                        .into_any_element()
                }
                Line::End { list, index, depth } => self.render_end(&list, index, depth, cx),
            };
            lines.push(element);
        }
    }

    fn render_actions_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let title = if self.phases().len() == 1 {
            "Actions"
        } else {
            "When pressed"
        };
        let hint = "Arrows select, Enter opens, Alt and arrows move, Space turns off, A adds";
        div()
            .flex_none()
            .pt(u(16.0))
            .flex()
            .items_end()
            .child(div().flex_1().min_w_0().child(SectionHeader::new(title)))
            .child(
                Button::new("keys-hint")
                    .ghost()
                    .small()
                    .tab_stop(false)
                    .icon(icon("circle-question-mark", 14.0, tokens.text_tertiary))
                    .accessibility_label("Keys for this list")
                    .tooltip(hint),
            )
            .child(
                Button::new("record-actions")
                    .ghost()
                    .small()
                    .icon(icon("circle-dot", 14.0, tokens.text_secondary))
                    .words("Record")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_recording(window, cx)))
                    .disabled(self.recording.is_some()),
            )
            .into_any_element()
    }
}

impl Focusable for MacroEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.actions_focus.clone()
    }
}

impl Render for MacroEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.actions_focus.contains_focused(window, cx);
        let header = |title: &'static str| {
            div()
                .flex_none()
                .pt(u(16.0))
                .child(SectionHeader::new(title))
                .into_any_element()
        };
        let mut lines = vec![SectionHeader::new("Trigger").into_any_element()];
        lines.extend(self.render_trigger(cx));
        lines.push(header("Apps"));
        lines.push(row("Works in", None, self.allow.clone(), cx));
        lines.push(row("Never in", None, self.deny.clone(), cx));
        lines.push(self.render_actions_header(cx));
        let tokens = cx.tokens().clone();
        // What is wrong with the macro as a whole.
        for issue in self.issues.iter().filter(|issue| issue.path.is_none()) {
            let text = SharedString::from(sentence(&issue.kind.to_string()));
            let color = match issue.severity() {
                Severity::Error => tokens.danger,
                Severity::Warning => tokens.text_secondary,
            };
            lines.push(
                div()
                    .id(SharedString::from(format!("issue-{}", lines.len())))
                    .role(Role::Alert)
                    .aria_label(text.clone())
                    .test_support()
                    .flex_none()
                    .flex()
                    .gap(u(8.0))
                    .px(u(ROW_INSET))
                    .pb(u(4.0))
                    .text_color(color)
                    .child(icon("triangle-alert", 14.0, color).flex_none().mt(u(2.0)))
                    .child(div().flex_1().min_w_0().child(text))
                    .into_any_element(),
            );
        }
        if let Some(recording) = &self.recording {
            if self.reveal_recording {
                self.scroll.scroll_to_item(lines.len());
            }
            lines.push(
                div()
                    .flex_none()
                    .pb(u(8.0))
                    .child(recording.clone())
                    .into_any_element(),
            );
        }
        if self.draft.press.is_empty() && self.recording.is_none() {
            lines.push(
                div()
                    .flex_none()
                    .px(u(ROW_INSET))
                    .py(u(4.0))
                    .line_height(u(20.0))
                    .text_color(tokens.text_secondary)
                    .child(
                        "No actions yet. Add them one by one, or record your keyboard and mouse.",
                    )
                    .into_any_element(),
            );
        }
        for phase in self.phases() {
            if phase == Phase::Release {
                lines.push(header("When released"));
            }
            self.render_phase(phase, focused, &mut lines, cx);
        }
        self.reveal = None;
        self.reveal_recording = false;

        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.render_header(cx))
            .children(self.render_trial(cx))
            .child(div().h(px(1.0)).flex_none().bg(tokens.separator))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("macro-actions")
                            .role(Role::Tree)
                            .aria_label("Actions")
                            .test_support()
                            .track_focus(&self.actions_focus)
                            .tab_index(0)
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(u(8.0))
                            .pt(u(8.0))
                            .pb(u(24.0))
                            .flex()
                            .flex_col()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if this.actions_focus.is_focused(window)
                                    && this.press(&event.keystroke, window, cx)
                                {
                                    cx.stop_propagation();
                                }
                            }))
                            .children(lines),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

fn binding_of(id: &MacroId) -> BindingId {
    BindingId::Owned {
        owner: "macros".into(),
        id: id.to_string(),
    }
}

/// A name with an explanation, and a control that goes below them where there is no room.
fn row(
    title: &'static str,
    note: Option<(SharedString, bool)>,
    control: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    div()
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(u(16.0))
        .gap_y(u(4.0))
        .min_h(u(40.0))
        .px(u(ROW_INSET))
        .py(u(6.0))
        .child(
            div()
                .flex_1()
                .min_w(u(168.0))
                .flex()
                .flex_col()
                .line_height(u(20.0))
                .child(title)
                .children(note.map(|(note, is_problem)| {
                    div()
                        .id(SharedString::from(format!("{title}-note")))
                        .role(Role::Label)
                        .aria_label(note.clone())
                        .test_support()
                        .text_size(u(text::SMALL))
                        .line_height(u(16.0))
                        .text_color(if is_problem {
                            tokens.danger
                        } else {
                            tokens.text_tertiary
                        })
                        .child(note)
                })),
        )
        .child(div().max_w_full().child(control))
        .into_any_element()
}

/// The lines that show how deep in blocks something is.
fn guides(depth: usize, color: Hsla) -> impl Iterator<Item = Div> {
    (0..depth).map(move |_| {
        div()
            .w(u(INDENT))
            .flex_none()
            .flex()
            .justify_end()
            .pr(u(6.0))
            .child(div().w(px(1.0)).h_full().bg(color))
    })
}

/// The menu of actions.
fn action_choices() -> Vec<Choice> {
    let mut kinds: Vec<_> = ActionKind::all().map(ActionKind::info).collect();
    // The catalog has them together, apart from a few.
    kinds.sort_by_key(|info| info.category as usize);
    let choice = |info: &deck_macros::ActionInfo| Choice {
        id: info.id.into(),
        title: info.title.into(),
        detail: info.description.into(),
        icon: look::icon_of(info.kind).into(),
        section: info.category.title().into(),
    };
    kinds.into_iter().map(choice).collect()
}

/// The new action with the lists that the old one has inside, which no form edits.
fn with_lists_of(makro: &Macro, path: &ActionPath, new: Action) -> Action {
    let old = makro.action_at(path);
    let old = old.map(|old| edit::disabled(old).unwrap_or(old));
    match (new, old) {
        (Action::Repeat { count, .. }, Some(Action::Repeat { actions, .. })) => Action::Repeat {
            // 0 is how a disabled action is stored.
            count: match count {
                RepeatCount::Times(0) => RepeatCount::Times(1),
                count => count,
            },
            actions: actions.clone(),
        },
        (
            Action::IfFocused { apps, .. },
            Some(Action::IfFocused {
                then, otherwise, ..
            }),
        ) => Action::IfFocused {
            apps,
            then: then.clone(),
            otherwise: otherwise.clone(),
        },
        (new, _) => new,
    }
}

/// The id of an element: "press.1.then.0".
fn id_of(path: &ActionPath) -> String {
    let mut id = String::from(match path.phase {
        Phase::Press => "press",
        Phase::Release => "release",
    });
    for segment in &path.segments {
        id.push('.');
        match segment {
            PathSegment::Index(index) => id.push_str(&index.to_string()),
            PathSegment::Then => id.push_str("then"),
            PathSegment::Otherwise => id.push_str("else"),
        }
    }
    id
}

/// `text` with a capital and a full stop.
pub(super) fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut text: String = first.to_uppercase().chain(chars).collect();
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}
