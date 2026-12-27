//! The editor of one macro.

use super::edit::{self, Line};
use super::form::{ActionForm, FormChanged};
use super::list_field::{ListChanged, ListField, ListKind};
use super::look;
use super::look::Words as _;
use super::picker::{Choice, Picker, PickerEvent, picker_button};
use super::record::{RecordEvent, RecordPanel};
use super::{Redo, TestRun, Undo};
use crate::builtin_keys::{self, BuiltinKey, Where};
use crate::services::{BindingHealth, BindingId, Services, Shortcuts, Trial, sentence};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    ActionTooltip as _, DISABLED, EntryMenu as _, EntryMenus as _, History, Keycaps, MoreModifiers,
    ROW_INSET, SectionHeader, Segmented, ShortcutField, ShortcutFieldEvent, SteadyTooltip as _,
    Switch, does, icon,
};
use deck_core::shortcut::Shortcut;
use deck_hotkeys::BindingState;
use deck_macros::{
    Action, ActionKind, ActionPath, Issue, IssueKind, Macro, MacroEvent, MacroId, Outcome, OwnKeys,
    PathSegment, Phase, RepeatCount, Severity, ShortcutUse, TriggerMode, WhileRunning, validate,
};
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, spinner::Spinner};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How long the user has to change to the window that a test run is for, in seconds.
const COUNTDOWN: u32 = 3;
/// How long the result of a test run without errors is shown.
const SHOW_RESULT: Duration = Duration::from_secs(5);
/// The least time between two actions of a test run that are brought into view, so that a fast one
/// does not make the list jump about.
const FOLLOW_PAUSE: Duration = Duration::from_millis(250);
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
    /// The user chose something from the menu of the macro.
    Chosen(MacroAct),
    /// The user wants to see the list again.
    Back,
    /// The user wants every macro to stop.
    StopAll,
}

/// Something to do with a macro as a whole, from its menu or with a key in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroAct {
    /// Starts a test run, or stops it.
    TestRun,
    /// Turns it on or off.
    Toggle,
    /// Makes a copy.
    Duplicate,
    /// Moves it up in the list.
    MoveUp,
    /// Moves it down in the list.
    MoveDown,
    /// Deletes it.
    Delete,
}

/// A test run.
enum Test {
    None,
    Countdown {
        left: u32,
        _task: Task<()>,
    },
    Running {
        trial: Trial,
        trace: Trace,
        /// The action that was last brought into view.
        followed: Option<ActionPath>,
        /// Waits until the next one may be.
        pause: Option<Task<()>>,
    },
    Ended {
        text: SharedString,
        trace: Trace,
        /// Puts the result away after a while.
        _forget: Option<Task<()>>,
    },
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
    history: History<Macro>,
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
    test: Test,
    /// Whether the settings of the trigger are shown and not only their summary.
    shows_trigger: bool,
    /// Whether the editor has the whole page, and with it the way back to the list.
    pub(super) is_alone: bool,
    /// Whether any macro runs.
    pub(super) is_any_active: bool,
    /// Whether the macro can move up and down in the list.
    pub(super) can_move: (bool, bool),
    actions_focus: FocusHandle,
    /// Where the selected action is, for its menu.
    current_action: FocusHandle,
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
    /// An editor for this macro, with what was changed before.
    pub fn new(
        makro: Macro,
        history: History<Macro>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
                let shortcuts = &Services::global(cx).shortcuts;
                let more = shortcuts.starts_with_more_modifiers(*shortcut);
                this.change("", cx, |makro| {
                    makro.trigger.shortcut = *shortcut;
                    makro.trigger.more_modifiers = more;
                });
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
            cx.new(|cx| ListField::new(ListKind::Apps, label, empty, entries, window, cx).at_end())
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

        let actions_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        cx.on_release(|this, cx| this.stop_trial(cx)).detach();

        let is_new = makro.trigger.shortcut.is_none() && makro.press.is_empty();
        let mut this = Self {
            draft: makro,
            history,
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
            test: Test::None,
            shows_trigger: is_new,
            is_alone: false,
            is_any_active: false,
            can_move: (false, false),
            actions_focus,
            current_action: cx.focus_handle(),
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

    /// What is wrong with an action, or worth knowing about it, as it is shown.
    pub fn problems(&self, path: &ActionPath) -> Vec<String> {
        let issues = self.issues.iter();
        let ours = issues.filter(|issue| issue.path.as_ref() == Some(path));
        ours.map(|issue| look::issue_text(&issue.kind)).collect()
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

    /// Takes over what is typed but not confirmed, and ends what goes on. Returns the macro and
    /// its history: when the editor is dropped right after this, its events reach nobody.
    #[must_use]
    pub fn leave(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Macro, History<Macro>) {
        self.commit_form(window, cx);
        self.adding = None;
        self.recording = None;
        self.stop_trial(cx);
        self.test = Test::None;
        (self.draft.clone(), std::mem::take(&mut self.history))
    }

    /// Stops to listen to the keyboard, because the page is not on the screen anymore.
    pub fn hide(&mut self, cx: &mut Context<Self>) {
        let is_recording = |panel: &Entity<RecordPanel>| panel.read(cx).is_recording();
        if self.recording.as_ref().is_some_and(is_recording) {
            self.recording = None;
        }
        if let Some((_, form)) = &self.form {
            form.update(cx, |form, cx| form.stop_capture(cx));
        }
        cx.notify();
    }

    // Changes.

    /// Adds what is typed in the open form and not confirmed yet to the macro.
    fn commit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, form)) = &self.form else {
            return;
        };
        let path = path.clone();
        if let Some(action) = form.update(cx, |form, cx| form.commit(window, cx)) {
            self.change("", cx, |makro| {
                // The form goes with its action, so this is always there.
                let action = with_lists_of(makro, &path, action);
                let _ = edit::replace_with_release(makro, &path, action);
            });
        }
    }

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
        if matches!(self.test, Test::Ended { .. }) {
            self.test = Test::None;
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
        let services = Services::global(cx);
        let on = |keys| shortcuts_on(keys, &self.draft, &services.shortcuts);
        let draft = edit::without_disabled(&self.draft);
        self.issues = validate(&draft, Some(&services.commands), Some(&on));
        // The empty list says it already.
        self.issues
            .retain(|issue| issue.kind != IssueKind::NoActions);
        cx.notify();
    }

    /// Looks up again how the system took the shortcut.
    pub fn follow_health(&mut self, cx: &mut Context<Self>) {
        // Its actions may press the keys of any shortcut.
        self.check(cx);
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
        self.commit_form(window, cx);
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
                    let action = with_lists_of(makro, &place, action);
                    let _ = edit::replace_with_release(makro, &place, action);
                });
            })
            .detach();
            self.form = Some((path.clone(), form));
        }
        self.reveal.clone_from(&path);
        self.selected = path;
        cx.notify();
    }

    /// Whether the form that is open is that of this action. After a right click on another one it is
    /// not that of the selected action.
    fn is_form_of(&self, path: Option<&ActionPath>) -> bool {
        self.form.as_ref().is_some_and(|(of, _)| Some(of) == path)
    }

    /// Selects the action below the pointer, whose menu opens then. A form that is open stays: without
    /// it, what is below it would move.
    fn right_click(&mut self, path: &ActionPath, window: &mut Window, cx: &mut Context<Self>) {
        self.actions_focus.focus(window, cx);
        self.selected = Some(path.clone());
        cx.notify();
    }

    /// Makes a change that moves actions. The change returns what to select then.
    fn rearrange(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Macro) -> Option<ActionPath>,
    ) {
        self.commit_form(window, cx);
        let was_open = self.is_form_of(self.selected.as_ref());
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
                    this.add(
                        &list,
                        index,
                        edit::with_release(kind.template()),
                        window,
                        cx,
                    );
                }
                cx.notify();
            })
            .detach();
            (list, index, picker)
        });
        cx.notify();
    }

    /// Adds what was chosen, and opens the first of it.
    fn add(
        &mut self,
        list: &ActionPath,
        index: usize,
        actions: Vec<Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_form(window, cx);
        let mut added = None;
        self.change("", cx, |makro| {
            added = edit::insert(makro, list, index, actions);
        });
        self.select(added, true, window, cx);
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
                let open = !self.is_form_of(Some(&path));
                self.select(Some(path), open, window, cx);
            }
            "escape" if !held.modified() && self.form.is_some() => {
                self.select(Some(path), false, window, cx);
            }
            "space" if !held.modified() => self.toggle_enabled(&path, window, cx),
            "delete" | "backspace" if !held.modified() => self.remove(&path, window, cx),
            _ if builtin_keys::DUPLICATE_ACTION.pressed(keystroke) => {
                self.duplicate(&path, window, cx)
            }
            _ if builtin_keys::MOVE_ACTION_UP.pressed(keystroke) => {
                self.rearrange(window, cx, |makro| edit::step(makro, &path, false));
            }
            _ if builtin_keys::MOVE_ACTION_DOWN.pressed(keystroke) => {
                self.rearrange(window, cx, |makro| edit::step(makro, &path, true));
            }
            _ if builtin_keys::LEAVE_BLOCK.pressed(keystroke) => {
                self.rearrange(window, cx, |makro| edit::leave(makro, &path));
            }
            _ if builtin_keys::ENTER_BLOCK.pressed(keystroke) => {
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
        let panel = cx.new(|cx| RecordPanel::new(has_actions, window, cx));
        cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
            this.recording = None;
            if let RecordEvent::Use { actions, replace } = event {
                this.commit_form(window, cx);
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
            // The panel had the keyboard, and undo needs it on the page.
            this.actions_focus.focus(window, cx);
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
        matches!(self.test, Test::Countdown { .. } | Test::Running { .. })
    }

    /// Runs the macro once after a countdown, or stops that.
    pub fn toggle_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        match &self.test {
            Test::Countdown { .. } => self.test = Test::None,
            Test::Running { .. } => self.stop_trial(cx),
            Test::None if self.draft.press.is_empty() => {}
            Test::None | Test::Ended { .. } => {
                // The status takes its place.
                if self.description.focus_handle(cx).is_focused(window) {
                    self.actions_focus.focus(window, cx);
                }
                let task = cx.spawn(async move |this, cx| {
                    for left in (0..COUNTDOWN).rev() {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let update = this.update(cx, |this, cx| {
                            if left == 0 {
                                this.start_test(cx);
                            } else if let Test::Countdown { left: shown, .. } = &mut this.test {
                                *shown = left;
                            }
                            cx.notify();
                        });
                        if update.is_err() {
                            return;
                        }
                    }
                });
                self.test = Test::Countdown {
                    left: COUNTDOWN,
                    _task: task,
                };
            }
        }
    }

    /// Ends the test run if there is one. That waits for the keys to come up, which is not for the
    /// main thread.
    fn stop_trial(&self, cx: &App) {
        if let Test::Running { trial, .. } = &self.test {
            let trial = trial.clone();
            cx.background_spawn(async move { trial.stop() }).detach();
        }
    }

    fn start_test(&mut self, cx: &mut Context<Self>) {
        let trial = Services::global(cx).macros.trial(&self.draft);
        let running = trial.clone();
        let started = cx.background_spawn(async move { running.run() });
        let id = trial.id().clone();
        cx.spawn(async move |this, cx| {
            let text = match started.await {
                Ok(true) => return,
                Ok(false) => "The test was stopped.".to_owned(),
                Err(error) => sentence(&format!("The test did not start: {error}")),
            };
            // Fails when the editor is gone.
            let _ = this.update(cx, |this, cx| {
                if matches!(&this.test, Test::Running { trial, .. } if *trial.id() == id) {
                    this.test = Test::Ended {
                        text: text.into(),
                        trace: Trace::default(),
                        _forget: None,
                    };
                    cx.notify();
                }
            });
        })
        .detach();
        self.test = Test::Running {
            trial,
            trace: Trace::default(),
            followed: None,
            pause: None,
        };
    }

    /// Follows the test run.
    pub fn on_engine_event(&mut self, event: &MacroEvent, cx: &mut Context<Self>) {
        let Test::Running { trial, trace, .. } = &mut self.test else {
            return;
        };
        if event.id() != trial.id() {
            return;
        }
        match event {
            MacroEvent::Step { path, .. } => {
                if let Some(last) = trace.step.replace(path.clone()) {
                    trace.done.insert(last);
                }
                self.follow_step(cx);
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
                let forget = trace.errors.is_empty().then(|| {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(SHOW_RESULT).await;
                        // Fails when the editor is gone.
                        let _ = this.update(cx, |this, cx| this.close_test(cx));
                    })
                });
                self.test = Test::Ended {
                    text: text.into(),
                    trace,
                    _forget: forget,
                };
            }
            MacroEvent::Started { .. } | MacroEvent::Skipped { .. } => {}
        }
        cx.notify();
    }

    /// Brings the current step into view, or after a pause if another one was only just.
    fn follow_step(&mut self, cx: &mut Context<Self>) {
        let Test::Running {
            trace,
            followed,
            pause,
            ..
        } = &mut self.test
        else {
            return;
        };
        if pause.is_some() || trace.step == *followed {
            return;
        }
        followed.clone_from(&trace.step);
        self.reveal.clone_from(&trace.step);
        *pause = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FOLLOW_PAUSE).await;
            // Fails when the editor is gone.
            let _ = this.update(cx, |this, cx| {
                if let Test::Running { pause, .. } = &mut this.test {
                    // It is this task, which has nothing left to do.
                    if let Some(task) = pause.take() {
                        task.detach();
                    }
                }
                this.follow_step(cx);
            });
        }));
        cx.notify();
    }

    /// Puts the result of the last test run away.
    fn close_test(&mut self, cx: &mut Context<Self>) {
        if matches!(self.test, Test::Ended { .. }) {
            self.test = Test::None;
            cx.notify();
        }
    }

    fn trace(&self) -> Option<&Trace> {
        match &self.test {
            Test::Running { trace, .. } | Test::Ended { trace, .. } => Some(trace),
            Test::None | Test::Countdown { .. } => None,
        }
    }

    // Drawing.

    /// What can be done with the macro as a whole: for the button at the top, and for a right click
    /// on the macro in the list, where `in_list` adds the keys that do the same there.
    pub(super) fn macro_menu(
        &self,
        menu: PopupMenu,
        can_move: (bool, bool),
        in_list: bool,
        this: &WeakEntity<Self>,
    ) -> PopupMenu {
        let item = |label, name, keys: &BuiltinKey, act: MacroAct, can: bool| {
            let editor = this.clone();
            let keys = if in_list { keys.keys } else { "" };
            let is_danger = act == MacroAct::Delete;
            look::menu_item(label, name, keys, is_danger, can).on_click(move |_, _, cx| {
                // Fails when the editor is gone.
                let _ = editor.update(cx, |_, cx| cx.emit(EditorEvent::Chosen(act)));
            })
        };
        let (test, play) = self.test_words();
        let (switch, eye) = if self.draft.enabled {
            ("Turn off", "eye-off")
        } else {
            ("Turn on", "eye")
        };
        let (up, down) = can_move;
        use MacroAct::{Delete, Duplicate, MoveDown, MoveUp, TestRun, Toggle};
        use builtin_keys as keys;
        menu.item(item(
            test,
            play,
            &keys::TEST_MACRO,
            TestRun,
            self.can_test(),
        ))
        .item(item(switch, eye, &keys::TOGGLE_MACRO, Toggle, true))
        .separator()
        .item(item(
            "Duplicate macro",
            "copy",
            &keys::DUPLICATE_MACRO,
            Duplicate,
            true,
        ))
        .item(item(
            "Move up",
            "arrow-up",
            &keys::MOVE_MACRO_UP,
            MoveUp,
            up,
        ))
        .item(item(
            "Move down",
            "arrow-down",
            &keys::MOVE_MACRO_DOWN,
            MoveDown,
            down,
        ))
        .separator()
        .item(item(
            "Delete macro",
            "trash",
            &keys::DELETE_MACRO,
            Delete,
            true,
        ))
    }

    /// What a click on the button for test runs does now, and its icon.
    fn test_words(&self) -> (&'static str, &'static str) {
        match &self.test {
            Test::Countdown { .. } => ("Cancel", "x"),
            Test::Running { .. } => ("Stop", "square"),
            Test::None | Test::Ended { .. } => ("Test run", "play"),
        }
    }

    /// Whether there is something to run, or to stop.
    fn can_test(&self) -> bool {
        self.is_testing() || !self.draft.press.is_empty()
    }

    /// The buttons and the switch of the macro.
    fn render_controls(&self, cx: &mut Context<Self>) -> Div {
        let tokens = cx.tokens().clone();
        let editor = cx.weak_entity();
        let menu = Button::new("macro-menu")
            .ghost()
            .small()
            .icon(icon("ellipsis", 16.0, tokens.text_secondary))
            .accessibility_label("More")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let Some(this) = editor.upgrade() else {
                    return menu;
                };
                let this = this.read(cx);
                this.macro_menu(menu, this.can_move, false, &editor)
            });
        let step = |id: &'static str,
                    name: &'static str,
                    label: &'static str,
                    action: &dyn gpui_kit::Action,
                    can: bool| {
            let strength = if can { 1.0 } else { DISABLED };
            Button::new(id)
                .ghost()
                .small()
                .icon(icon(name, 16.0, tokens.text_secondary.opacity(strength)))
                .tooltip_with_keys(label, action, "Macros", cx)
                .accessibility_label(label)
                .disabled(!can)
        };
        let (test_label, test_icon) = self.test_words();
        let can_test = self.can_test();
        let strength = if can_test { 1.0 } else { DISABLED };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .when(self.is_alone && self.is_any_active, |this| {
                this.child(
                    Button::new("stop-all")
                        .ghost()
                        .small()
                        .icon(icon("circle-stop", 16.0, tokens.danger))
                        .accessibility_label("Stop all macros")
                        .tooltip("Stop all macros")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::StopAll))),
                )
            })
            .child(
                step("undo", "undo-2", "Undo", &Undo, self.history.can_undo())
                    .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
            )
            .child(
                step("redo", "redo-2", "Redo", &Redo, self.history.can_redo())
                    .on_click(cx.listener(|this, _, window, cx| this.redo(window, cx))),
            )
            .child(
                Button::new("test-run")
                    .outline()
                    .small()
                    .min_w(u(88.0))
                    .icon(icon(test_icon, 12.0, tokens.text.opacity(strength)))
                    .words(test_label)
                    .disabled(!can_test)
                    .tooltip_with_keys(
                        "Runs the macro once, 3 seconds after the click",
                        &TestRun,
                        "Macros",
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_test(window, cx);
                    })),
            )
            .child(menu)
            .child(
                div().ml(u(4.0)).child(
                    Switch::new("macro-enabled")
                        .checked(self.draft.enabled)
                        .accessibility_label("Enabled")
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.set_enabled(*on, cx);
                        })),
                ),
            )
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens().clone();
        // Quiet like a title, until the pointer or the keyboard is there.
        let field =
            |state: &Entity<InputState>, id: &'static str, label: &'static str, cx: &App| {
                let is_focused = state.focus_handle(cx).is_focused(window);
                let hovered = tokens.hovered;
                let input = Input::new(state)
                    .id(id)
                    .aria_label(label)
                    .appearance(false)
                    // Its own height is fixed, and the usual one is too much.
                    .small()
                    // With the border, its text starts where that of the rows does.
                    .px(u(ROW_INSET - 1.0));
                let place = div()
                    .id(SharedString::from(format!("{id}-field")))
                    .test_support()
                    .flex()
                    .items_center()
                    .rounded(px(radius::CONTROL))
                    .border_1()
                    .border_color(tokens.accent.opacity(if is_focused { 1.0 } else { 0.0 }))
                    .when(!is_focused, |this| {
                        this.hover(move |style| style.bg(hovered))
                    });
                (place, input)
            };
        let (name_place, name) = field(&self.name, "macro-name", "Name", cx);
        let size = if self.is_alone {
            text::TITLE
        } else {
            text::BODY
        };
        let texts = div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                name_place
                    .h(u(28.0))
                    .child(name.font_weight(FontWeight::SEMIBOLD).text_size(u(size))),
            )
            .child(self.render_test(cx).unwrap_or_else(|| {
                let (place, input) =
                    field(&self.description, "macro-description", "Description", cx);
                place
                    .h(u(28.0))
                    .child(
                        input
                            .text_color(tokens.text_secondary)
                            .text_size(u(text::BODY)),
                    )
                    .into_any_element()
            }));
        let controls = self.render_controls(cx).pr(u(ROW_INSET));
        let header = div().flex_none().px(u(8.0)).py(u(8.0));
        if self.is_alone {
            let bar = div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(u(4.0))
                .pb(u(4.0))
                .child(
                    div().flex_1().flex().child(
                        Button::new("back")
                            .ghost()
                            .small()
                            .icon(icon("chevron-left", 16.0, tokens.text_secondary))
                            .words("Macros")
                            .accessibility_label("Back to the list of macros")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Back))),
                    ),
                )
                .child(controls);
            header.child(bar).child(texts).into_any_element()
        } else {
            header
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(texts.flex_1())
                .child(controls)
                .into_any_element()
        }
    }

    /// How the test run goes, in the place of the description.
    fn render_test(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tokens = cx.tokens().clone();
        let (text, mark): (SharedString, AnyElement) = match &self.test {
            Test::None => return None,
            Test::Countdown { left, .. } => (
                format!("Starts in {left}. Focus its window now.").into(),
                icon("timer", 14.0, tokens.accent_text).into_any_element(),
            ),
            Test::Running { trace, .. } => {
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
            Test::Ended { text, trace, .. } => {
                let (name, color) = if trace.errors.is_empty() {
                    ("check", tokens.accent_text)
                } else {
                    ("triangle-alert", tokens.danger)
                };
                // Errors that belong to no action are shown nowhere else.
                let errors = trace.errors.iter().filter(|(path, _)| path.is_none());
                let mut text = text.to_string();
                for (_, error) in errors {
                    text = format!("{text} {}", sentence(error));
                }
                (text.into(), icon(name, 14.0, color).into_any_element())
            }
        };
        let is_over = matches!(self.test, Test::Ended { .. });
        let full = text.clone();
        Some(
            div()
                .id("test-status")
                .role(Role::Status)
                .aria_label(text.clone())
                .test_support()
                .h(u(28.0))
                .flex()
                .items_center()
                .gap(u(8.0))
                .pl(u(ROW_INSET))
                .text_color(tokens.text_secondary)
                .child(mark)
                .child(
                    div()
                        .id("test-text")
                        .min_w_0()
                        .truncate()
                        .child(text)
                        .steady_tooltip(move |window, cx| {
                            Tooltip::new(full.clone()).build(window, cx)
                        }),
                )
                .when(is_over, |this| {
                    this.child(
                        Button::new("close-test")
                            .ghost()
                            .xsmall()
                            .icon(icon("x", 12.0, tokens.text_secondary))
                            .accessibility_label("Close")
                            .on_click(cx.listener(|this, _, _, cx| this.close_test(cx))),
                    )
                })
                .into_any_element(),
        )
    }

    /// When the macro runs, in a line. A click shows the settings.
    fn render_summary(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens().clone();
        let is_open = self.shows_trigger;
        let mode = mode_text(self.draft.trigger.mode);
        let apps = super::apps_text(&self.draft.target_apps);
        let (caps, keys) = match self.draft.trigger.shortcut {
            Some(shortcut) => (Some(Keycaps::new(shortcut)), shortcut.to_string()),
            None => (None, "No shortcut".to_owned()),
        };
        let rest = match &apps {
            Some(apps) => format!("{mode} \u{b7} {apps}"),
            None => mode.to_owned(),
        };
        let label = format!("Trigger: {keys}, {rest}");
        div()
            .id("trigger-summary")
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(is_open)
            .test_support()
            .tab_index(0)
            .flex_none()
            .min_h(u(ROW))
            .flex()
            .items_center()
            .gap(u(8.0))
            .px(u(ROW_INSET - 1.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .hover(|style| style.bg(tokens.hovered))
            .active(|style| style.bg(tokens.pressed))
            .child(
                icon(
                    if is_open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    14.0,
                    tokens.text_secondary,
                )
                .flex_none(),
            )
            .child(match caps {
                Some(caps) => caps.into_any_element(),
                None => div().flex_none().child(keys).into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text_secondary)
                    .child(rest),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.shows_trigger = !this.shows_trigger;
                cx.notify();
            }))
            .into_any_element()
    }

    /// The settings of the trigger and the apps.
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
                "Runs \u{201c}When pressed\u{201d} while you hold the keys and \u{201c}When \
                 released\u{201d} when you let go."
            }
            TriggerMode::Toggle => "A press starts a loop, the next press ends it.",
        };
        let mut rows = vec![row(
            "Shortcut",
            self.shortcut_note(cx),
            self.shortcut.clone(),
            cx,
        )];
        rows.extend(self.render_more_modifiers(cx));
        rows.push(row(
            "Runs",
            Some((explained.into(), false)),
            Segmented::new("mode", "Runs", modes, Some(selected)).on_change(set_mode(|index| {
                match index {
                    0 => TriggerMode::default(),
                    1 => TriggerMode::Hold { repeat: false },
                    _ => TriggerMode::Toggle,
                }
            })),
            cx,
        ));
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
            .checked(self.draft.trigger.pass_through)
            .accessibility_label("Pass the keys on")
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                let on = *on;
                this.change("", cx, |makro| makro.trigger.pass_through = on);
            }));
        rows.push(row(
            "Pass the keys on",
            self.pass_through_note(cx),
            control,
            cx,
        ));
        rows.push(row("Works in", None, self.allow.clone(), cx));
        rows.push(row("Never in", None, self.deny.clone(), cx));
        let separator = cx.tokens().separator;
        let mut lines = Vec::with_capacity(rows.len() * 2);
        for (index, row) in rows.into_iter().enumerate() {
            if index > 0 {
                let line = div().flex_none().h(px(1.0)).mx(u(ROW_INSET)).bg(separator);
                lines.push(line.into_any_element());
            }
            lines.push(row);
        }
        lines
    }

    /// The option of the shortcut to work with more modifiers held.
    fn render_more_modifiers(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let trigger = self.draft.trigger;
        let (own, is_on) = (binding_of(&self.draft.id), trigger.more_modifiers);
        let more = if matches!(trigger.mode, TriggerMode::Hold { .. }) {
            let passes_keys = Some(trigger.pass_through);
            MoreModifiers::of_held(&own, trigger.shortcut, is_on, passes_keys, cx)
        } else {
            MoreModifiers::of(&own, trigger.shortcut, is_on, cx)
        };
        let more = more?.on_change(cx.listener(|this, on: &bool, _, cx| {
            let on = *on;
            this.change("", cx, |makro| makro.trigger.more_modifiers = on);
        }));
        let row = div().flex_none().px(u(ROW_INSET)).py(u(12.0)).child(more);
        Some(row.into_any_element())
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

    fn pass_through_note(&self, cx: &App) -> Option<(SharedString, bool)> {
        let is_on = self.draft.trigger.pass_through;
        let is_kept = match &self.health {
            Some(BindingHealth::System(status)) => {
                is_on && status.state == BindingState::Active && status.consumed
            }
            _ => false,
        };
        // On Wayland this is so before the shortcut is in use, too.
        if is_kept || Services::global(cx).shortcuts.always_keeps_keys() {
            let note = "The desktop keeps these keys, so the app does not get them.";
            return Some((note.into(), is_on));
        }
        Some(("The focused app gets them, too.".into(), false))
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
        // The background of these is lighter, and the faintest text would be lost on it.
        let quiet = |is_marked: bool| {
            if is_marked {
                tokens.text_secondary
            } else {
                tokens.text_tertiary
            }
        };
        let trace = self.trace();
        let is_step = trace.is_some_and(|trace| trace.step.as_ref() == Some(path));
        let is_done = trace.is_some_and(|trace| trace.done.contains(path));
        let mut problems: Vec<(SharedString, Hsla)> = self
            .issues
            .iter()
            .filter(|issue| issue.path.as_ref() == Some(path))
            .map(|issue| {
                let text = look::issue_text(&issue.kind);
                let color = match (&issue.kind, issue.severity()) {
                    (_, Severity::Error) => tokens.danger,
                    (IssueKind::OwnShortcut(found), _)
                        if !matches!(found.effect, OwnKeys::Pass | OwnKeys::TriggerPass) =>
                    {
                        tokens.warning
                    }
                    (_, Severity::Warning) => tokens.text_secondary,
                };
                (text.into(), color)
            })
            .collect();
        if let Some(trace) = trace {
            let failed = trace.errors.iter();
            let failed = failed.filter(|(place, _)| place.as_ref() == Some(path));
            problems.extend(failed.map(|(_, error)| (sentence(error).into(), tokens.danger)));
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
                        this.line_through()
                            .text_color(quiet(is_selected || is_step))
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
                    .child(self.render_menu(path, cx)),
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
            })
            .entry_menu_of(
                cx.weak_entity(),
                is_selected.then_some(&self.current_action),
                {
                    let path = path.clone();
                    move |this, window, cx| this.right_click(&path, window, cx)
                },
                {
                    let path = path.clone();
                    move |this, menu, _, cx| action_menu(this, menu, &path, cx)
                },
            );
        let is_open = form.is_some();
        let body = div()
            .flex_1()
            .min_w_0()
            .mb(px(2.0))
            .rounded(px(radius::CONTROL))
            .when(is_open, |this| this.bg(tokens.raised))
            .child(row)
            .children(problems.into_iter().map(|(text, color)| {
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
        let is_wanted = self.reveal.as_ref() == Some(path);
        let line = self.line(&id, depth, body, edit::split(path), cx);
        if is_wanted {
            line.on_prepaint(self.revealing()).into_any_element()
        } else {
            line.into_any_element()
        }
    }

    /// What brings an element into view once its place is known. The scroll handle can only do this
    /// for its own children, and the actions are one level deeper.
    fn revealing(&self) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static {
        let scroll = self.scroll.clone();
        move |bounds, window, cx| {
            window.defer(cx, move |window, _| {
                let space = u(8.0).to_pixels(window.rem_size());
                let view = scroll.bounds();
                let above = view.top() + space - bounds.top();
                let below = bounds.bottom() + space - view.bottom();
                let by = if above > px(0.0) {
                    above
                } else if below > px(0.0) {
                    // Not so far that its beginning goes.
                    -below.min(-above)
                } else {
                    return;
                };
                let mut offset = scroll.offset();
                offset.y = (offset.y + by).min(px(0.0));
                scroll.set_offset(offset);
                window.refresh();
            });
        }
    }

    /// A line of the list of actions, on which one can be dropped to go to this place of a list.
    fn line(
        &self,
        id: &str,
        depth: usize,
        content: impl IntoElement,
        place: Option<(ActionPath, usize)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let tokens = cx.tokens();
        let (accent, separator) = (tokens.accent, tokens.separator);
        let group = SharedString::from(format!("{id}-drop"));
        div()
            .group(group.clone())
            .relative()
            .flex_none()
            .flex()
            .children(guides(depth, separator))
            .child(content)
            .child(drop_mark::<Dragged>(group, INDENT * depth as f32, accent))
            .on_drop(cx.listener(move |this, Dragged(from), window, cx| {
                if let Some((list, index)) = &place {
                    let (from, list, index) = (from.clone(), list.clone(), *index);
                    this.rearrange(window, cx, |makro| {
                        edit::move_to(makro, &from, &list, index)
                    });
                }
            }))
    }

    fn render_menu(&self, path: &ActionPath, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens().clone();
        let editor = cx.weak_entity();
        let path = path.clone();
        Button::new(SharedString::from(format!("{}-menu", id_of(&path))))
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(icon("ellipsis", 14.0, tokens.text_secondary))
            .accessibility_label("Change this action")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                match editor.upgrade() {
                    Some(editor) => action_menu(&editor, menu, &path, cx),
                    None => menu,
                }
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
            .px(u(8.0))
            .accessibility_label("Add action")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .text_size(u(text::BODY))
                    .child(icon("plus", 14.0, tokens.text_secondary))
                    .child("Add action"),
            );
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
        // Its icon is below those of the actions.
        let content = div()
            .flex()
            .items_center()
            .h(u(ROW))
            .pl(u(ROW_INSET - 8.0))
            .child(menu);
        self.line(&id, depth, content, Some((list.clone(), index)), cx)
            .into_any_element()
    }

    /// The lines of a phase.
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
                } => self.render_action(&path, depth, action, enabled, focused, cx),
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
        let strength = if self.recording.is_some() {
            DISABLED
        } else {
            1.0
        };
        div()
            .flex_none()
            .pt(u(16.0))
            .flex()
            .items_end()
            // The text of the last button ends where that of the rows does.
            .pr(u(4.0))
            .child(div().flex_1().min_w_0().child(SectionHeader::new(title)))
            .child(
                Popover::new("keys")
                    .anchor(Anchor::TopRight)
                    .trigger(
                        Button::new("keys-hint")
                            .ghost()
                            .small()
                            .icon(icon("circle-question-mark", 14.0, tokens.text_secondary))
                            .accessibility_label("Keyboard shortcuts")
                            .tooltip("Keyboard shortcuts"),
                    )
                    .content(|_, window, cx| render_keys(window, cx)),
            )
            .child(
                Button::new("record-actions")
                    .ghost()
                    .small()
                    .icon(icon(
                        "circle-dot",
                        14.0,
                        tokens.text_secondary.opacity(strength),
                    ))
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
        // Coming with Tab, the arrow keys need a place to start from.
        if self.selected.is_none()
            && self.actions_focus.is_focused(window)
            && window.last_input_was_keyboard()
        {
            self.selected = self.paths().into_iter().next();
        }
        let tokens = cx.tokens().clone();
        let mut lines = vec![self.render_summary(cx)];
        if self.shows_trigger {
            lines.extend(self.render_trigger(cx));
        } else if let Some((text, true)) = self.shortcut_note(cx) {
            lines.push(problem("trigger-problem", text, tokens.danger));
        }
        lines.push(self.render_actions_header(cx));
        // What is wrong with the macro as a whole.
        for issue in self.issues.iter().filter(|issue| issue.path.is_none()) {
            let color = match issue.severity() {
                Severity::Error => tokens.danger,
                Severity::Warning => tokens.text_secondary,
            };
            let id = format!("issue-{}", lines.len());
            lines.push(problem(id, look::issue_text(&issue.kind).into(), color));
        }
        if let Some(recording) = &self.recording {
            let place = div().flex_none().relative().pb(u(8.0));
            let place = place.child(recording.clone());
            lines.push(if self.reveal_recording {
                place.on_prepaint(self.revealing()).into_any_element()
            } else {
                place.into_any_element()
            });
        }
        let is_empty = self.paths().is_empty();
        if self.draft.press.is_empty() && self.recording.is_none() {
            let hint = if Services::global(cx).shortcuts.can_capture() {
                "No actions yet. Add them one by one, or record your keyboard and mouse."
            } else {
                "No actions yet. Add them one by one."
            };
            lines.push(
                div()
                    .id("no-actions")
                    .role(Role::Label)
                    .aria_label(hint)
                    .test_support()
                    .flex_none()
                    .px(u(ROW_INSET))
                    .py(u(4.0))
                    .line_height(u(20.0))
                    .text_color(tokens.text_secondary)
                    .child(hint)
                    .into_any_element(),
            );
        }
        let mut actions = Vec::new();
        for phase in self.phases() {
            if phase == Phase::Release {
                actions.push(
                    div()
                        .flex_none()
                        .pt(u(16.0))
                        .child(SectionHeader::new("When released"))
                        .into_any_element(),
                );
            }
            self.render_phase(phase, focused, &mut actions, cx);
        }
        self.reveal = None;
        self.reveal_recording = false;
        // Without actions there is nothing to do here with the keyboard but to add one, and the
        // button for that comes next.
        let focus = self.actions_focus.clone().tab_stop(!is_empty);
        let actions = div()
            .id("macro-actions")
            .role(Role::Tree)
            .aria_label("Actions")
            .test_support()
            .track_focus(&focus)
            .entry_menus(&self.current_action)
            .flex_none()
            .flex()
            .flex_col()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            // The selected action shows where the keyboard is, if there is one.
            .when(self.selected.is_none(), |this| {
                this.focus_visible(|style| style.border_color(tokens.accent))
            })
            // The border takes no room.
            .m(px(-1.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.actions_focus.is_focused(window) && this.press(&event.keystroke, window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .children(actions);

        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.render_header(window, cx))
            .child(div().h(px(1.0)).flex_none().bg(tokens.separator))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("macro-content")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(u(8.0))
                            .pt(u(8.0))
                            .pb(u(24.0))
                            .flex()
                            .flex_col()
                            .children(lines)
                            .child(actions),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

/// What can be done with an action, for its button and for a right click on it.
fn action_menu(
    editor: &Entity<MacroEditor>,
    menu: PopupMenu,
    path: &ActionPath,
    cx: &App,
) -> PopupMenu {
    type Change = fn(&mut MacroEditor, &ActionPath, &mut Window, &mut Context<MacroEditor>);
    let lines = edit::lines(&editor.read(cx).draft, path.phase);
    let enabled = lines.into_iter().find_map(|line| match line {
        Line::Action {
            path: of, enabled, ..
        } if of == *path => Some(enabled),
        _ => None,
    });
    let Some(enabled) = enabled else {
        return menu;
    };
    let item = |label: &'static str, name: &'static str, keys: &'static str, change: Change| {
        let path = path.clone();
        let item = look::menu_item(label, name, keys, label == "Delete", true);
        does(editor, item, move |this, window, cx| {
            change(this, &path, window, cx);
        })
    };
    let toggle = if enabled {
        item("Turn off", "eye-off", "Space", MacroEditor::toggle_enabled)
    } else {
        item("Turn on", "eye", "Space", MacroEditor::toggle_enabled)
    };
    let up: Change = |this, path, window, cx| {
        this.rearrange(window, cx, |makro| edit::step(makro, path, false));
    };
    let down: Change = |this, path, window, cx| {
        this.rearrange(window, cx, |makro| edit::step(makro, path, true));
    };
    menu.item(item(
        "Duplicate",
        "copy",
        builtin_keys::DUPLICATE_ACTION.keys,
        MacroEditor::duplicate,
    ))
    .item(toggle)
    .item(item(
        "Move up",
        "arrow-up",
        builtin_keys::MOVE_ACTION_UP.keys,
        up,
    ))
    .item(item(
        "Move down",
        "arrow-down",
        builtin_keys::MOVE_ACTION_DOWN.keys,
        down,
    ))
    .separator()
    .item(item("Delete", "trash", "Delete", MacroEditor::remove))
}

/// How a macro is run, in a word or two.
pub(super) fn mode_text(mode: TriggerMode) -> &'static str {
    match mode {
        TriggerMode::Once { .. } => "Once",
        TriggerMode::Hold { .. } => "While held",
        TriggerMode::Toggle => "Toggle",
    }
}

/// A line about something that is wrong.
fn problem(id: impl Into<SharedString>, text: SharedString, color: Hsla) -> AnyElement {
    div()
        .id(id.into())
        .role(Role::Alert)
        .aria_label(text.clone())
        .test_support()
        .flex_none()
        .flex()
        .gap(u(8.0))
        .px(u(ROW_INSET))
        .py(u(4.0))
        .line_height(u(20.0))
        .text_color(color)
        .child(icon("triangle-alert", 14.0, color).flex_none().mt(u(3.0)))
        .child(div().flex_1().min_w_0().child(text))
        .into_any_element()
}

/// The line that shows where something of the type `T` goes when it is dropped on the element with
/// this group. It takes no room, so that nothing moves.
pub(super) fn drop_mark<T: 'static>(group: SharedString, left: f32, accent: Hsla) -> Div {
    div()
        .absolute()
        .top(px(-2.0))
        .h(px(2.0))
        .left(u(left))
        .right_0()
        .rounded_full()
        .group_drag_over::<T>(group, move |style| style.bg(accent))
}

/// What the keys do in the two lists. Those that a shortcut of the user has are left out.
fn render_keys(window: &Window, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let line = |text: &'static str, keys: Vec<&'static str>| {
        div()
            .id(text)
            .test_support()
            .flex_none()
            .h(u(28.0))
            .flex()
            .items_center()
            .gap(u(24.0))
            .child(div().flex_1().whitespace_nowrap().child(text))
            .child(
                div()
                    .flex()
                    .gap(u(8.0))
                    .children(keys.into_iter().map(Keycaps::parse)),
            )
    };
    // Keys with the same title share a line.
    let lines = |place: Where| {
        let mut lines: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
        for key in builtin_keys::ALL.iter().filter(|key| key.place == place) {
            if builtin_keys::are_replaced(key.keys, cx) {
                continue;
            }
            match lines.iter_mut().find(|(title, _)| *title == key.title) {
                Some((_, keys)) => keys.push(key.keys),
                None => lines.push((key.title, vec![key.keys])),
            }
        }
        lines.into_iter().map(|(title, keys)| line(title, keys))
    };
    let title = |text: &'static str| {
        div()
            .flex_none()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(tokens.text_tertiary)
            .child(text)
    };
    let list = |id: &'static str| div().id(id).test_support().flex().flex_col();
    div()
        .id("keys-list")
        .test_support()
        // In a small window it scrolls.
        .max_h(window.viewport_size().height * 0.55)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .text_size(u(text::BODY))
        .text_color(tokens.text)
        .child(title("Actions"))
        .child(
            list("keys-of-actions")
                .flex_none()
                .child(line("Select", vec!["Up", "Down"]))
                .children(lines(Where::MacroActions)),
        )
        .child(div().flex_none().h(u(8.0)))
        .child(title("List of macros"))
        .child(
            list("keys-of-macros")
                .flex_none()
                .children(lines(Where::MacroList)),
        )
}

/// The shortcuts of ours that `keys` belong to when this macro presses them, and what becomes of the
/// keys.
fn shortcuts_on(keys: Shortcut, draft: &Macro, shortcuts: &Shortcuts) -> Vec<ShortcutUse> {
    let own = binding_of(&draft.id);
    let (ours, others): (Vec<_>, Vec<_>) =
        (shortcuts.uses_of(keys).into_iter()).partition(|found| found.id == own);
    let mut found: Vec<_> = (others.into_iter())
        .filter(|other| other.is_exact)
        .map(|other| ShortcutUse {
            keys,
            title: other.title,
            effect: match other.effect.reaches_app {
                true => OwnKeys::Pass,
                false => OwnKeys::Kept,
            },
        })
        .collect();
    let Some(asked) = draft.trigger.shortcut.filter(|_| draft.enabled) else {
        return found;
    };
    let is_further = |keys: Shortcut| {
        draft.trigger.more_modifiers && asked.with_more_modifiers().contains(&keys)
    };
    // The keys of a change are not known to the system yet. After that, only those count that it has,
    // which can be others, or none.
    let own = if shortcuts.is_unanswered(&own, asked) {
        let effect = shortcuts.own_keys();
        effect
            .filter(|_| asked.trigger == keys.trigger)
            .map(|effect| (effect, asked == keys || is_further(keys)))
    } else {
        ours.first().map(|own| (own.effect, own.is_exact))
    };
    if let Some((effect, is_exact)) = own {
        let is_held = matches!(draft.trigger.mode, TriggerMode::Hold { .. });
        // This ends every shortcut with the key, whatever its modifiers are.
        let ends_hold = is_held && effect.ends_hold;
        let effect = match (effect.reaches_app, ends_hold) {
            (true, true) => Some(OwnKeys::TriggerEndsHold),
            (false, true) => Some(OwnKeys::TriggerKeptEndsHold),
            (false, false) if is_exact => Some(OwnKeys::TriggerKept),
            (true, false) if is_exact => Some(OwnKeys::TriggerPass),
            _ => None,
        };
        found.extend(effect.map(|effect| ShortcutUse {
            keys: match effect {
                OwnKeys::TriggerEndsHold | OwnKeys::TriggerKeptEndsHold => {
                    Shortcut::new(deck_core::keys::Modifiers::NONE, keys.trigger)
                }
                _ => keys,
            },
            title: draft.name.clone(),
            effect,
        }));
    }
    found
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
        .justify_end()
        .gap_x(u(24.0))
        .gap_y(u(8.0))
        .px(u(ROW_INSET))
        .py(u(12.0))
        .child(
            div()
                .flex_1()
                .min_w(u(200.0))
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
                        .text_color(if is_problem {
                            tokens.danger
                        } else {
                            tokens.text_secondary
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
        title: look::title_of(info.kind).into(),
        detail: look::detail_of(info.kind).into(),
        icon: look::icon_of(info.kind).into(),
        section: info.category.title().into(),
        ..Default::default()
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
