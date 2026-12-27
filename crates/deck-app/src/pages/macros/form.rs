//! The fields of one action, made from the catalog of `deck-macros`.

use super::look::Words as _;
use super::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::keys;
use crate::services::{Input as InputService, Recording, Services, sentence};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{Keycaps, Segmented, Switch, icon, number};
use crate::ui::{ListChanged, ListField, ListKind};
use deck_core::keys::{Key, Modifiers, MouseButton as Button_};
use deck_core::platform::Platform;
use deck_core::serde_json::{self, Value, json};
use deck_core::shortcut::{Shortcut, Trigger};
use deck_hotkeys::{HotkeyState, RawEvent};
use deck_macros::{Action, ActionKind, FieldInfo, FieldKind, MacroId, MoveTarget, RepeatCount};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::time::Duration;

/// How long the user has to put the pointer where it is wanted, in seconds.
const POINTER_COUNTDOWN: u32 = 3;
/// The width of the names of the fields, in design pixels.
const LABEL_WIDTH: f32 = 120.0;
/// Longer options than this do not fit next to each other everywhere.
const MAX_SEGMENTED: usize = 24;

/// The user changed the action.
#[derive(Debug, Clone, PartialEq)]
pub struct FormChanged {
    /// As it is now.
    pub action: Action,
    /// The field that was typed into, so that typing is one step to undo; empty for a click.
    pub typed: &'static str,
}

enum Control {
    /// Drawn from the action alone.
    Plain,
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
    List(Entity<ListField>),
}

struct Field {
    info: &'static FieldInfo,
    control: Control,
}

/// How long the window's own press of a key that was captured may come after the raw events said
/// that the key is up again.
const LATE_PRESS: Duration = Duration::from_millis(100);
/// How long to keep the window's presses back when the raw events never say that the key is up.
const LOST_RELEASE: Duration = Duration::from_secs(3);

/// Waits for a key, and then for its end: the raw events are faster than the window, whose press
/// would otherwise do something here.
struct Capture {
    /// The modifiers held so far.
    held: Vec<Key>,
    /// Whether the keys come from the whole system and those of the window do not count.
    is_global: bool,
    /// The key that was pressed. The window's presses are kept back until it is up again.
    taken: Option<Key>,
    /// Whether the window's press of it has come.
    is_seen: bool,
    is_up: bool,
    _keystrokes: Subscription,
    _blur: Subscription,
    _events: Option<Task<()>>,
    _end: Option<Task<()>>,
    _unread: Recording,
}

/// Edits one action.
pub struct ActionForm {
    /// The macro it belongs to.
    owner: MacroId,
    action: Action,
    fields: Vec<Field>,
    errors: HashMap<&'static str, SharedString>,
    picker: Option<(&'static str, Entity<Picker>)>,
    capture: Option<Capture>,
    /// Of the button that waits for a key.
    capture_focus: FocusHandle,
    /// The seconds left until the position of the pointer is read, and what counts them.
    pointer: Option<(u32, Task<()>)>,
    /// Whether the field for the arguments of a command is shown while it is empty.
    shows_arguments: bool,
}

impl EventEmitter<FormChanged> for ActionForm {}

impl ActionForm {
    /// A form for an action of the macro `owner`.
    pub fn new(
        owner: MacroId,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            owner,
            action,
            fields: Vec::new(),
            errors: HashMap::new(),
            picker: None,
            capture: None,
            capture_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            pointer: None,
            shows_arguments: false,
        };
        this.build(window, cx);
        this
    }

    /// Whether there is anything to edit.
    pub fn has_fields(action: &Action) -> bool {
        let fields = action.fields();
        fields.iter().any(|field| field.kind != FieldKind::Actions)
    }

    /// Whether it waits for a key.
    pub fn is_capturing(&self) -> bool {
        (self.capture.as_ref()).is_some_and(|capture| capture.taken.is_none())
    }

    /// Takes over what is typed but not confirmed yet, before the form goes away. Returns the
    /// action with it, without an event, or `None` if there is nothing of the kind.
    pub fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Action> {
        let mut action = None;
        for field in &self.fields {
            if let Control::List(list) = &field.control
                && let Some(entries) = list.update(cx, |list, cx| list.take_typed(window, cx))
            {
                let current = action.as_ref().unwrap_or(&self.action);
                action = current.with_field(field.info.key, json!(entries)).ok();
            }
        }
        if let Some(action) = &action {
            self.action.clone_from(action);
        }
        action
    }

    /// Shows the action as it was changed elsewhere.
    pub fn set_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.action != action {
            self.action = action;
            self.errors.clear();
            self.sync(window, cx);
            cx.notify();
        }
    }

    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.action.fields();
        self.fields = fields
            .into_iter()
            .filter(|info| info.kind != FieldKind::Actions)
            .map(|info| {
                let control = self.control(info, window, cx);
                Field { info, control }
            })
            .collect();
    }

    fn control(
        &self,
        info: &'static FieldInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Control {
        let text = self.text_of(info);
        let key = info.key;
        let list = |kind, empty: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let entries = as_texts(self.action.field(key));
            let field = cx.new(|cx| ListField::new(kind, info.title, empty, entries, window, cx));
            cx.subscribe_in(&field, window, move |this, _, event, window, cx| {
                let ListChanged(entries) = event;
                this.apply(key, json!(entries), "", window, cx);
            })
            .detach();
            Control::List(field)
        };
        match info.kind {
            FieldKind::Integer { .. } | FieldKind::Number { .. } | FieldKind::RepeatCount => {
                let field = cx.new(|cx| InputState::new(window, cx).default_value(text));
                Self::watch(&field, info, window, cx);
                Control::Line(field)
            }
            FieldKind::Program | FieldKind::Url | FieldKind::Text { multiline: false } => {
                let placeholder = match info.kind {
                    FieldKind::Program => "firefox",
                    FieldKind::Url => "https://",
                    _ => "",
                };
                let field = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(text)
                });
                Self::watch(&field, info, window, cx);
                Control::Line(field)
            }
            FieldKind::Text { multiline: true } | FieldKind::Json => {
                let placeholder = if info.kind == FieldKind::Json {
                    "{ }"
                } else {
                    ""
                };
                let area = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 8)
                        .placeholder(placeholder)
                        .default_value(text)
                });
                cx.subscribe_in(&area, window, move |this, area, event, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = area.read(cx).value();
                        this.type_text(info, &text, window, cx);
                    }
                })
                .detach();
                Control::Area(area)
            }
            FieldKind::TextList => list(ListKind::Texts, "", window, cx),
            FieldKind::AppList => list(ListKind::Apps, "", window, cx),
            FieldKind::MicRuleList => list(ListKind::MicRules, "", window, cx),
            FieldKind::Key
            | FieldKind::Modifiers
            | FieldKind::MouseButton
            | FieldKind::Toggle
            | FieldKind::Choice { .. }
            | FieldKind::Command
            | FieldKind::Actions => Control::Plain,
        }
    }

    fn watch(
        field: &Entity<InputState>,
        info: &'static FieldInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(field, window, move |this, field, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                let text = field.read(cx).value();
                this.type_text(info, &text, window, cx);
            }
        })
        .detach();
    }

    /// What a text field shows for the value of the action.
    fn text_of(&self, info: &FieldInfo) -> String {
        match self.action.field(info.key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) if info.kind == FieldKind::RepeatCount => {
                // Until stopped; the number is hidden.
                drop(text);
                String::new()
            }
            Some(Value::String(text)) => text,
            Some(Value::Number(value)) => {
                let factor = if is_percent(info) { 100.0 } else { 1.0 };
                let value = value.as_f64().map(|value| number(value * factor));
                value.unwrap_or_default()
            }
            Some(value) if info.kind == FieldKind::Json => {
                serde_json::to_string_pretty(&value).unwrap_or_default()
            }
            Some(_) => String::new(),
        }
    }

    fn type_text(
        &mut self,
        info: &'static FieldInfo,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match parse(info, text) {
            // Not what the user typed, but a value that came from the action.
            Ok(value) if self.action.field(info.key).unwrap_or_default() == value => {
                if self.errors.remove(info.key).is_some() {
                    cx.notify();
                }
            }
            Ok(value) => self.apply(info.key, value, info.key, window, cx),
            Err(error) => {
                self.errors.insert(info.key, error.into());
                cx.notify();
            }
        }
    }

    fn apply(
        &mut self,
        key: &'static str,
        value: Value,
        typed: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.action.with_field(key, value) {
            Ok(action) => {
                self.errors.remove(key);
                self.change(action, typed, window, cx);
            }
            Err(error) => {
                self.errors.insert(key, error.to_string().into());
                cx.notify();
            }
        }
    }

    fn change(
        &mut self,
        action: Action,
        typed: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.action != action {
            self.action = action.clone();
            self.sync(window, cx);
            cx.emit(FormChanged { action, typed });
        }
        cx.notify();
    }

    /// Brings the text fields to the values of the action. One that says the same in other words,
    /// such as "7." for 7, stays as it is.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.action.fields();
        let mut wanted = fields.iter().filter(|info| info.kind != FieldKind::Actions);
        let same = self.fields.iter().all(|field| {
            wanted
                .next()
                .is_some_and(|wanted| std::ptr::eq(*wanted, field.info))
        }) && wanted.next().is_none();
        if !same {
            self.build(window, cx);
            return;
        }
        for field in &self.fields {
            let value = self.action.field(field.info.key).unwrap_or_default();
            let says_so = |text: &str| parse(field.info, text).is_ok_and(|typed| typed == value);
            match &field.control {
                Control::Plain => {}
                Control::Line(state) => {
                    if !says_so(&state.read(cx).value()) {
                        let text = self.text_of(field.info);
                        state.update(cx, |state, cx| state.set_value(text, window, cx));
                    }
                }
                Control::Area(state) => {
                    if !says_so(&state.read(cx).value()) {
                        let text = self.text_of(field.info);
                        state.update(cx, |state, cx| state.set_value(text, window, cx));
                    }
                }
                Control::List(list) => {
                    let entries = as_texts(Some(value));
                    list.update(cx, |list, cx| list.set_entries(entries, cx));
                }
            }
        }
    }

    // Keys.

    /// Takes the next key press for the action.
    pub fn start_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.errors.remove("key");
        let form = cx.weak_entity();
        let handle = window.window_handle();
        let keystrokes = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == handle {
                cx.stop_propagation();
                // Fails only while the window is being closed.
                let _ = form.update(cx, |form, cx| {
                    form.capture_keystroke(&event.keystroke, window, cx);
                });
            }
        });
        self.capture_focus.focus(window, cx);
        let blur = cx.on_blur(&self.capture_focus, window, |form, _, cx| {
            form.stop_capture(cx);
        });
        // The whole system's keys tell the left Shift from the right one, and those that the
        // desktop takes come, too.
        let events = Services::global(cx).shortcuts.raw_events();
        let events = match events {
            Ok(events) => Some(cx.spawn_in(window, async move |form, cx| {
                while let Ok(event) = events.recv_async().await {
                    let update = form.update_in(cx, |form, window, cx| {
                        form.capture_raw(&event, window, cx);
                    });
                    if update.is_err() {
                        break;
                    }
                }
            })),
            Err(error) => {
                log::info!("the key is read in the window: {error}");
                None
            }
        };
        self.capture = Some(Capture {
            held: Vec::new(),
            is_global: events.is_some(),
            taken: None,
            is_seen: false,
            is_up: false,
            _keystrokes: keystrokes,
            _blur: blur,
            _events: events,
            _end: None,
            _unread: Services::global(cx).typing.recording(),
        });
        cx.notify();
    }

    /// Ends the capture after a while, whatever happens.
    fn end_capture_after(&mut self, time: Duration, cx: &mut Context<Self>) {
        if let Some(capture) = &mut self.capture {
            capture._end = Some(cx.spawn(async move |form, cx| {
                cx.background_executor().timer(time).await;
                // Fails when the form is gone.
                let _ = form.update(cx, |form, cx| form.stop_capture(cx));
            }));
        }
    }

    /// Stops waiting for a key.
    pub fn stop_capture(&mut self, cx: &mut Context<Self>) {
        self.capture = None;
        cx.notify();
    }

    fn capture_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        if capture.is_global {
            capture.is_seen = true;
            if capture.taken.is_some() && capture.is_up {
                self.stop_capture(cx);
            }
            return;
        }
        // A window cannot tell whose keyboard a key is from.
        if Services::global(cx).shortcuts.are_keys_ours() {
            self.errors.insert(
                "key",
                "A macro is pressing keys. Stop it to record a key.".into(),
            );
            cx.notify();
            return;
        }
        self.errors.remove("key");
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            self.stop_capture(cx);
        } else if let Some(shortcut) = keys::shortcut_of(keystroke)
            && let Trigger::Key(key) = shortcut.trigger
        {
            // The window's press was the one that is taken.
            self.stop_capture(cx);
            self.captured(key, shortcut.modifiers, window, cx);
        }
    }

    fn capture_raw(&mut self, event: &RawEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(capture), Trigger::Key(key)) = (&mut self.capture, event.input) else {
            return;
        };
        if let Some(taken) = capture.taken {
            if key == taken && event.state == HotkeyState::Released {
                capture.is_up = true;
                if capture.is_seen {
                    self.stop_capture(cx);
                } else {
                    self.end_capture_after(LATE_PRESS, cx);
                }
            }
            return;
        }
        let modifiers = |held: &[Key]| {
            let held = held.iter().filter_map(|key| key.as_modifier());
            held.fold(Modifiers::NONE, Modifiers::union)
        };
        match event.state {
            HotkeyState::Pressed if key.as_modifier().is_some() => capture.held.push(key),
            HotkeyState::Pressed => {
                let modifiers = modifiers(&capture.held);
                capture.taken = Some(key);
                self.end_capture_after(LOST_RELEASE, cx);
                cx.notify();
                if key != Key::Escape || !modifiers.is_empty() {
                    self.captured(key, modifiers, window, cx);
                }
            }
            // A modifier that was pressed for itself.
            HotkeyState::Released if capture.held.contains(&key) => {
                capture.held.retain(|held| *held != key);
                let modifiers = modifiers(&capture.held);
                self.stop_capture(cx);
                self.captured(key, modifiers, window, cx);
            }
            HotkeyState::Released => {}
        }
    }

    fn captured(
        &mut self,
        key: Key,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = match &self.action {
            Action::KeyTap { hold_ms, .. } => Action::KeyTap {
                key,
                modifiers,
                hold_ms: *hold_ms,
            },
            Action::KeyDown { .. } => Action::KeyDown { key },
            Action::KeyUp { .. } => Action::KeyUp { key },
            _ => return,
        };
        self.change(action, "", window, cx);
    }

    // Lists.

    /// Opens the list for a field, or closes it.
    pub fn open_picker(
        &mut self,
        key: &'static str,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picker = None;
        cx.notify();
        if !open {
            return;
        }
        let (label, choices) = if key == "command" {
            ("Search commands", self.commands(cx))
        } else {
            ("Search keys", all_keys())
        };
        let picker = cx.new(|cx| Picker::new(label, choices, window, cx));
        cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
            this.picker = None;
            if let PickerEvent::Chosen(id) = event {
                this.apply(key, json!(id), "", window, cx);
            }
            cx.notify();
        })
        .detach();
        self.picker = Some((key, picker));
    }

    fn commands(&self, cx: &App) -> Vec<Choice> {
        let own = format!("macros.run.{}", self.owner);
        let mut commands = Services::global(cx).commands.list();
        // One that runs itself would never end.
        commands.retain(|command| command.id.as_str() != own);
        commands.sort_by(|a, b| {
            let name = |text: &str| (text.is_empty(), text.to_lowercase());
            (name(&a.category), &a.title).cmp(&(name(&b.category), &b.title))
        });
        let choice = |command: deck_core::command::Command| Choice {
            id: command.id.to_string(),
            title: command.title.into(),
            detail: command.subtitle.into(),
            icon: command.icon.unwrap_or_else(|| "terminal".into()).into(),
            section: if command.category.is_empty() {
                "Other".into()
            } else {
                command.category.into()
            },
            ..Default::default()
        };
        commands.into_iter().map(choice).collect()
    }

    fn picker_for(&self, key: &str) -> Option<Entity<Picker>> {
        let (open, picker) = self.picker.as_ref()?;
        (*open == key).then(|| picker.clone())
    }

    // The pointer.

    /// Reads the position of the pointer after a few seconds, in which the user puts it there.
    pub fn capture_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pointer.take().is_some() {
            cx.notify();
            return;
        }
        self.errors.remove("mode");
        let task = cx.spawn_in(window, async move |this, cx| {
            for left in (1..POINTER_COUNTDOWN).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let update = this.update(cx, |this, cx| {
                    if let Some((seconds, _)) = &mut this.pointer {
                        *seconds = left;
                    }
                    cx.notify();
                });
                if update.is_err() {
                    return;
                }
            }
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let Ok((input, is_fraction)) = this.read_with(cx, |this, cx| {
                let is_fraction =
                    matches!(this.action, Action::MouseMove(MoveTarget::Fraction { .. }));
                (Services::global(cx).input.clone(), is_fraction)
            }) else {
                return;
            };
            let place = cx
                .background_spawn(async move { pointer(&input, is_fraction) })
                .await;
            // Fails when the form was closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| {
                this.pointer = None;
                match place {
                    Ok(target) => this.change(Action::MouseMove(target), "", window, cx),
                    Err(error) => {
                        this.errors.insert("mode", error.into());
                    }
                }
                cx.notify();
            });
        });
        self.pointer = Some((POINTER_COUNTDOWN, task));
        cx.notify();
    }

    fn browse(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = answer.await;
            // Fails when the form was closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        this.apply(key, json!(path.to_string_lossy()), "", window, cx);
                    }
                }
                Ok(Err(error)) => {
                    let error = format!("There is no file dialog: {error}. Type the path instead.");
                    this.errors.insert(key, error.into());
                    cx.notify();
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    // Drawing.

    fn render_field(&self, field: &Field, cx: &mut Context<Self>) -> AnyElement {
        let info = field.info;
        let key = info.key;
        let tokens = cx.tokens().clone();
        let value = self.action.field(key);
        match (&info.kind, &field.control) {
            (FieldKind::RepeatCount, Control::Line(state)) => {
                let is_endless = value.as_ref().is_some_and(Value::is_string);
                let options = vec!["Times".into(), "Until stopped".into()];
                let form = cx.weak_entity();
                row_of([
                    Segmented::new("count-kind", info.title, options, Some(is_endless.into()))
                        .on_change(move |index, window, cx| {
                            let value = if index == 1 {
                                json!("forever")
                            } else {
                                json!(2)
                            };
                            // Fails when the form is gone.
                            let _ = form.update(cx, |form, cx| {
                                form.apply(key, value, "", window, cx);
                            });
                        })
                        .into_any_element(),
                    if is_endless {
                        div().into_any_element()
                    } else {
                        number_field(info, state, "", cx).into_any_element()
                    },
                ])
            }
            (FieldKind::Integer { unit, .. }, Control::Line(state)) => {
                number_field(info, state, unit, cx).into_any_element()
            }
            (FieldKind::Number { .. }, Control::Line(state)) => {
                let unit = if is_percent(info) { "%" } else { "" };
                number_field(info, state, unit, cx).into_any_element()
            }
            (_, Control::Line(state)) => div()
                .flex()
                .gap(u(8.0))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(state)
                            .text_size(u(text::BODY))
                            .id(key)
                            .small()
                            .aria_label(info.title),
                    ),
                )
                .when(info.kind == FieldKind::Program, |this| {
                    this.child(
                        Button::new("browse")
                            .outline()
                            .small()
                            .words("Browse\u{2026}")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.browse(key, window, cx);
                            })),
                    )
                })
                .into_any_element(),
            (_, Control::Area(state)) => div()
                .id(key)
                .test_support()
                .child(
                    Textarea::new(state)
                        .text_size(u(text::BODY))
                        .small()
                        .aria_label(info.title),
                )
                .into_any_element(),
            (_, Control::List(list)) => list.clone().into_any_element(),
            (FieldKind::Key, _) => self.render_key(value, cx),
            (FieldKind::Modifiers, _) => {
                let held: Modifiers = value
                    .and_then(|value| serde_json::from_value(value).ok())
                    .unwrap_or_default();
                let all = [
                    Modifiers::CTRL,
                    Modifiers::SHIFT,
                    Modifiers::ALT,
                    Modifiers::META,
                ];
                row_of(all.map(|modifier| {
                    let label = modifier.display_for(Platform::current());
                    let is_on = held.contains(modifier);
                    let text = if is_on {
                        tokens.text
                    } else {
                        tokens.text_secondary
                    };
                    Button::new(SharedString::from(label.clone()))
                        .outline()
                        .small()
                        .words(label)
                        .text_color(text)
                        .selected(is_on)
                        // The Kit's own difference is a shade of gray.
                        .when(is_on, |this| {
                            this.bg(tokens.selected).border_color(tokens.accent)
                        })
                        .toggled(is_on)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let mut held = held;
                            held.set(modifier, !is_on);
                            let value = if held.is_empty() {
                                Value::Null
                            } else {
                                json!(held)
                            };
                            this.apply(key, value, "", window, cx);
                        }))
                        .into_any_element()
                }))
            }
            (FieldKind::MouseButton, _) => {
                let current: Option<Button_> =
                    value.and_then(|value| serde_json::from_value(value).ok());
                let options = (1..=9).filter_map(Button_::from_number);
                let options = options.map(|button| (json!(button), button_label(button).into()));
                let label = current.map(button_label).unwrap_or_default();
                self.render_menu(info, label.into(), options.collect(), cx)
            }
            (FieldKind::Toggle, _) => Switch::new(key)
                .checked(value.as_ref().and_then(Value::as_bool).unwrap_or_default())
                .accessibility_label(info.title)
                .on_click(cx.listener(move |this, on: &bool, window, cx| {
                    this.apply(key, json!(on), "", window, cx);
                }))
                .into_any_element(),
            (FieldKind::Choice { options }, _) => {
                let selected = value.as_ref().and_then(|value| {
                    let value = value.as_str()?;
                    options.iter().position(|(option, _)| *option == value)
                });
                let length: usize = options.iter().map(|(_, label)| label.len()).sum();
                if length <= MAX_SEGMENTED {
                    let labels = options.iter().map(|(_, label)| (*label).into()).collect();
                    let form = cx.weak_entity();
                    let options = *options;
                    div()
                        .flex()
                        .child(Segmented::new(key, info.title, labels, selected).on_change(
                            move |index, window, cx| {
                                let value = json!(options[index].0);
                                // Fails when the form is gone.
                                let _ = form.update(cx, |form, cx| {
                                    form.apply(key, value, "", window, cx);
                                });
                            },
                        ))
                        .into_any_element()
                } else {
                    let label = selected.map_or("", |index| option_label(options[index]));
                    let options = options.iter();
                    let options =
                        options.map(|option| (json!(option.0), option_label(*option).into()));
                    let menu = self.render_menu(info, label.into(), options.collect(), cx);
                    if self.action.kind() == ActionKind::MouseMove {
                        row_of([menu, self.render_pointer(cx)])
                    } else {
                        menu
                    }
                }
            }
            (FieldKind::Command, _) => {
                let id = value.as_ref().and_then(Value::as_str).unwrap_or_default();
                let label = match Services::global(cx).commands.get(id) {
                    Some(command) => command.title,
                    None if id.is_empty() => "Choose a command".to_owned(),
                    None => "Unknown command".to_owned(),
                };
                let button = Button::new("choose-command")
                    .outline()
                    .small()
                    .words(label)
                    .dropdown_caret(true);
                div()
                    .flex()
                    .child(self.picker_button(key, button, cx))
                    .into_any_element()
            }
            _ => div()
                .text_color(tokens.text_tertiary)
                .child("This version cannot edit it here.")
                .into_any_element(),
        }
    }

    fn picker_button(
        &self,
        key: &'static str,
        button: Button,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let form = cx.weak_entity();
        picker_button(
            SharedString::from(format!("{key}-list")),
            button,
            self.picker_for(key),
            move |open, window, cx| {
                // Fails when the form is gone.
                let _ = form.update(cx, |form, cx| form.open_picker(key, open, window, cx));
            },
            cx,
        )
    }

    fn render_key(&self, value: Option<Value>, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens().clone();
        let key: Option<Key> = value.and_then(|value| serde_json::from_value(value).ok());
        let is_capturing = self.is_capturing();
        let capture = div()
            .id("capture-key")
            .role(Role::Button)
            .aria_label(match key {
                Some(key) => format!("Key: {}. Press to record another one", key.label()),
                None => "Record a key".to_owned(),
            })
            .test_support()
            .track_focus(&self.capture_focus)
            .tab_index(0)
            .h(u(28.0))
            .min_w(u(120.0))
            .px(u(8.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(crate::theme::radius::CONTROL))
            .border_1()
            .border_color(if is_capturing {
                tokens.accent
            } else {
                tokens.outline
            })
            .text_color(tokens.text_secondary)
            .when(!is_capturing, |this| {
                this.hover(|style| style.bg(tokens.pressed))
                    .active(|style| style.bg(tokens.selected))
                    .focus_visible(|style| style.border_color(tokens.accent))
            })
            .map(|this| match key {
                _ if is_capturing => this.child("Press a key\u{2026}"),
                Some(key) => this.child(Keycaps::new(Shortcut::new(Modifiers::NONE, key))),
                None => this.child("Record a key"),
            })
            .on_click(cx.listener(|this, _, window, cx| {
                if this.is_capturing() {
                    this.stop_capture(cx);
                } else {
                    this.start_capture(window, cx);
                }
            }));
        let list = Button::new("choose-key")
            .ghost()
            .small()
            .words("From a list")
            .dropdown_caret(true);
        let list = self.picker_button("key", list, cx).into_any_element();
        // The window hears of a modifier only together with another key.
        let is_limited = (self.capture.as_ref()).is_some_and(|capture| !capture.is_global);
        let hint = is_limited.then(|| {
            div()
                .text_size(u(text::SMALL))
                .text_color(tokens.text_tertiary)
                .child("Choose a modifier key, such as Shift, from the list.")
                .into_any_element()
        });
        row_of([capture.into_any_element(), list].into_iter().chain(hint))
    }

    fn render_menu(
        &self,
        info: &'static FieldInfo,
        label: SharedString,
        options: Vec<(Value, SharedString)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let form = cx.weak_entity();
        let key = info.key;
        let current = label.clone();
        let menu = Button::new(key)
            .outline()
            .small()
            .words(label.clone())
            .accessibility_label(format!("{}: {label}", info.title))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                options.iter().fold(menu, |menu, (value, label)| {
                    let (form, value) = (form.clone(), value.clone());
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(*label == current)
                            .on_click(move |_, window, cx| {
                                // Fails when the form is gone.
                                let _ = form.update(cx, |form, cx| {
                                    form.apply(key, value.clone(), "", window, cx);
                                });
                            }),
                    )
                })
            });
        div().flex().child(menu).into_any_element()
    }

    /// Whether the command that is chosen is known to have no arguments.
    fn takes_nothing(&self) -> bool {
        let Action::InvokeCommand(invocation) = &self.action else {
            return false;
        };
        let id = invocation.command.as_str();
        id.is_empty()
            || id == "macros.stop_all"
            || ["macros.run.", "appearance.", "palette.", "window.", "app."]
                .iter()
                .any(|prefix| id.starts_with(prefix))
            || (id.ends_with(".open") && id != crate::commands::OPEN_SETTINGS)
    }

    fn render_add_arguments(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = Button::new("add-arguments")
            .ghost()
            .small()
            .icon(icon("plus", 14.0, cx.tokens().text_secondary))
            .words("Add arguments")
            .on_click(cx.listener(|this, _, window, cx| {
                this.shows_arguments = true;
                let field = this.fields.iter().find_map(|field| match &field.control {
                    Control::Area(area) if field.info.kind == FieldKind::Json => Some(area.clone()),
                    _ => None,
                });
                if let Some(field) = field {
                    // It is drawn first.
                    window.defer(cx, move |window, cx| {
                        field.update(cx, |field, cx| field.focus(window, cx));
                    });
                }
                cx.notify();
            }));
        div().flex().child(button).into_any_element()
    }

    fn render_pointer(&self, cx: &mut Context<Self>) -> AnyElement {
        if matches!(self.action, Action::MouseMove(MoveTarget::Relative { .. })) {
            return div().into_any_element();
        }
        if let Some((seconds, _)) = &self.pointer {
            let text = format!("Move the pointer there. Reading in {seconds}");
            return row_of([
                div()
                    .id("pointer-status")
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .test_support()
                    .text_color(cx.tokens().text_secondary)
                    .child(text)
                    .into_any_element(),
                Button::new("cancel-pointer")
                    .outline()
                    .small()
                    .words("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| this.capture_pointer(window, cx)))
                    .into_any_element(),
            ]);
        }
        Button::new("capture-pointer")
            .outline()
            .small()
            .icon(icon("crosshair", 14.0, cx.tokens().text_secondary))
            .words("Use the pointer\u{2019}s position")
            .tooltip("Reads the position 3 seconds after the click")
            .on_click(cx.listener(|this, _, window, cx| this.capture_pointer(window, cx)))
            .into_any_element()
    }

    /// The name of the field, its control, and what there is to say about it.
    fn render_row(
        &self,
        title: SharedString,
        description: SharedString,
        key: &'static str,
        control: AnyElement,
        cx: &App,
    ) -> Div {
        let tokens = cx.tokens();
        div()
            .flex()
            .flex_wrap()
            .gap_x(u(12.0))
            .gap_y(u(4.0))
            .child(
                div()
                    .w(u(LABEL_WIDTH))
                    .flex_none()
                    .line_height(u(28.0))
                    .text_color(tokens.text_secondary)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(u(200.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .min_h(u(28.0))
                    .gap(u(4.0))
                    .child(control)
                    .when_some(self.errors.get(key).cloned(), |this, error| {
                        this.child(
                            div()
                                .id(SharedString::from(format!("{key}-error")))
                                .role(Role::Alert)
                                .aria_label(error.clone())
                                .test_support()
                                .text_size(u(text::SMALL))
                                .text_color(tokens.danger)
                                .child(error),
                        )
                    })
                    .when(!description.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(u(text::SMALL))
                                .line_height(u(16.0))
                                .text_color(tokens.text_tertiary)
                                .child(description),
                        )
                    }),
            )
    }
}

impl Render for ActionForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows: Vec<Div> = Vec::new();
        let random = match &self.action {
            Action::Delay { ms, max_ms } => Some((*ms, max_ms.is_some())),
            _ => None,
        };
        if let Some((least, is_random)) = random {
            let form = cx.weak_entity();
            let options = vec!["Fixed".into(), "Random".into()];
            let control = Segmented::new("length", "Length", options, Some(is_random.into()))
                .on_change(move |index, window, cx| {
                    let most = json!((least * 2).max(least + 50));
                    let value = if index == 1 { most } else { Value::Null };
                    // Fails when the form is gone.
                    let _ = form.update(cx, |form, cx| {
                        form.apply("max_ms", value, "", window, cx);
                    });
                });
            let control = div().flex().child(control).into_any_element();
            rows.push(self.render_row("Length".into(), "".into(), "length", control, cx));
        }
        for field in &self.fields {
            let info = field.info;
            let (mut title, mut description) = (info.title, description_of(info));
            if let Some((_, is_random)) = random {
                description = "";
                match (info.key, is_random) {
                    ("max_ms", false) => continue,
                    ("ms", true) => title = "At least",
                    _ => {}
                }
            }
            if info.kind == FieldKind::Json && self.action.field(info.key).is_none() {
                if self.takes_nothing() {
                    continue;
                }
                if !self.shows_arguments && !self.errors.contains_key(info.key) {
                    let button = self.render_add_arguments(cx);
                    rows.push(self.render_row("".into(), "".into(), info.key, button, cx));
                    continue;
                }
            }
            let control = self.render_field(field, cx);
            rows.push(self.render_row(title.into(), description.into(), info.key, control, cx));
        }
        div()
            .id("action-form")
            .role(Role::Group)
            .aria_label(self.action.kind().info().title)
            .flex()
            .flex_col()
            .gap(u(8.0))
            .children(rows)
    }
}

/// What to say about a field: what the catalog says, in the words and units of this form.
fn description_of(info: &FieldInfo) -> &'static str {
    match (info.kind, info.key) {
        (FieldKind::MicRuleList, _) => {
            "Everyone hears you unless a rule silences them. Click \u{201c}Hears you\u{201d} or \
             \u{201c}Silent\u{201d} to change a rule."
        }
        (FieldKind::Json, _) => {
            "Extra values for the command, written as JSON, for example {\"id\": \"intro\"}"
        }
        (_, "volume") => "100 is unchanged.",
        (_, "x") if is_percent(info) => "0 is left, 100 is right.",
        (_, "y") if is_percent(info) => "0 is top, 100 is bottom.",
        _ => info.description,
    }
}

fn option_label((value, label): (&'static str, &'static str)) -> &'static str {
    match value {
        "fraction" => "Percent of the display",
        _ => label,
    }
}

/// Whether the action has a part of something, which people know as a percentage.
fn is_percent(info: &FieldInfo) -> bool {
    matches!(info.kind, FieldKind::Number { min, max, .. } if min == 0.0 && max <= 2.0)
}

/// Controls next to each other, and below where there is no room.
fn row_of(controls: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(u(8.0))
        .children(controls)
        .into_any_element()
}

fn number_field(
    info: &'static FieldInfo,
    state: &Entity<InputState>,
    unit: &'static str,
    cx: &App,
) -> impl IntoElement + use<> {
    let unit_color = cx.tokens().text_tertiary;
    div().w(u(112.0)).child(
        Input::new(state)
            .id(info.key)
            .text_size(u(text::BODY))
            .small()
            .aria_label(info.title)
            .when(!unit.is_empty(), |this| {
                let label = div().text_size(u(text::BODY)).text_color(unit_color);
                this.suffix(label.child(unit))
            }),
    )
}

fn button_label(button: Button_) -> String {
    match button {
        Button_::Left => "Left".into(),
        Button_::Right => "Right".into(),
        Button_::Middle => "Middle".into(),
        Button_::Back => "Back".into(),
        Button_::Forward => "Forward".into(),
        Button_::Other(number) => format!("Button {number}"),
    }
}

fn as_texts(value: Option<Value>) -> Vec<String> {
    value
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

/// The value that a typed text stands for.
fn parse(info: &FieldInfo, text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    let is_empty = trimmed.is_empty();
    match info.kind {
        FieldKind::Integer { min, max, unit } => {
            if is_empty && info.optional {
                return Ok(Value::Null);
            }
            let limits = format!("Enter a whole number from {min} to {max} {unit}");
            let value: i64 = trimmed.parse().map_err(|_| sentence(&limits))?;
            (min..=max)
                .contains(&value)
                .then(|| json!(value))
                .ok_or_else(|| sentence(&limits))
        }
        FieldKind::Number { min, max, .. } if is_percent(info) => {
            let limits = format!("Enter a percentage from {} to {}", min * 100.0, max * 100.0);
            let value: f64 = (trimmed
                .trim_end_matches('%')
                .trim_end()
                .replace(',', ".")
                .parse())
            .map_err(|_| sentence(&limits))?;
            // Without the noise of a division by 100.
            let value = (value * 10_000.0).round() / 1_000_000.0;
            (min..=max)
                .contains(&value)
                .then(|| json!(value))
                .ok_or_else(|| sentence(&limits))
        }
        FieldKind::Number { min, max, .. } => {
            let limits = format!("Enter a number from {} to {}", number(min), number(max));
            let value: f64 = (trimmed.replace(',', ".").parse()).map_err(|_| sentence(&limits))?;
            (min..=max)
                .contains(&value)
                .then(|| json!(value))
                .ok_or_else(|| sentence(&limits))
        }
        FieldKind::RepeatCount => match trimmed.parse::<u32>() {
            // 0 is how a disabled action is stored.
            Ok(times) if times > 0 => Ok(json!(RepeatCount::Times(times))),
            _ if is_empty => Err("Enter how many times.".into()),
            _ => Err("Enter a whole number above 0.".into()),
        },
        FieldKind::Json if is_empty => Ok(Value::Null),
        FieldKind::Json => serde_json::from_str(trimmed)
            .map_err(|error| format!("This is not valid JSON: {error}.")),
        _ if is_empty && info.optional => Ok(Value::Null),
        _ => Ok(json!(text)),
    }
}

/// Every key, by where it is.
fn all_keys() -> Vec<Choice> {
    let mut keys: Vec<Choice> = Key::all()
        .map(|key| Choice {
            id: key.name().into(),
            title: key.label().into(),
            detail: if key.label() == key.name() {
                SharedString::default()
            } else {
                key.name().into()
            },
            icon: SharedString::default(),
            section: section_of(key).into(),
            ..Default::default()
        })
        .collect();
    let mut sections: Vec<SharedString> = Vec::new();
    for key in &keys {
        if !sections.contains(&key.section) {
            sections.push(key.section.clone());
        }
    }
    keys.sort_by_key(|key| sections.iter().position(|section| *section == key.section));
    keys
}

fn section_of(key: Key) -> &'static str {
    let name = key.name();
    let is_function = name
        .strip_prefix('F')
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|digit| digit.is_ascii_digit()));
    if key.as_modifier().is_some() {
        "Modifiers"
    } else if is_function {
        "Function keys"
    } else if name.starts_with("Numpad") {
        "Numeric keypad"
    } else if key.is_typing() {
        "Letters, digits and signs"
    } else {
        "Other keys"
    }
}

/// Where the pointer is on the main display.
fn pointer(input: &InputService, is_fraction: bool) -> Result<MoveTarget, String> {
    let (x, y) = input.pointer().map_err(|error| error.to_string())?;
    if !is_fraction {
        return Ok(MoveTarget::Absolute { x, y });
    }
    let displays = deck_input::displays().map_err(|error| error.to_string())?;
    let display = (displays.iter().find(|display| display.primary))
        .or(displays.first())
        .ok_or("There is no display.")?;
    let part = |place: i32, length: f64| {
        let part = f64::from(place) / length.max(1.0);
        (part.clamp(0.0, 1.0) * 10_000.0).round() / 10_000.0
    };
    Ok(MoveTarget::Fraction {
        x: part(x, display.rect.width),
        y: part(y, display.rect.height),
        offset_x: 0,
        offset_y: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn field(kind: ActionKind, key: &str) -> &'static FieldInfo {
        let fields = kind.info().fields.iter();
        fields.clone().find(|field| field.key == key).unwrap()
    }

    #[test]
    fn typed_numbers_have_limits() {
        let wait = field(ActionKind::Delay, "ms");
        assert_eq!(parse(wait, " 250 "), Ok(json!(250)));
        assert!(parse(wait, "").is_err());
        assert!(parse(wait, "-1").unwrap_err().contains("0 to 86400000 ms."));
        assert_eq!(
            parse(field(ActionKind::Delay, "max_ms"), ""),
            Ok(Value::Null)
        );
        let volume = field(ActionKind::MicRules, "volume");
        assert_eq!(parse(volume, "55"), Ok(json!(0.55)));
        assert_eq!(parse(volume, "12,5 %"), Ok(json!(0.125)));
        assert!(parse(volume, "nan").is_err() && parse(volume, "201").is_err());
        let notches = field(ActionKind::Scroll, "dy");
        assert_eq!(parse(notches, "-0,5"), Ok(json!(-0.5)));
        let times = field(ActionKind::Repeat, "count");
        assert!(parse(times, "0").is_err());
        assert_eq!(parse(times, "3"), Ok(json!(3)));
    }

    #[test]
    fn arguments_are_json() {
        let args = field(ActionKind::InvokeCommand, "args");
        assert_eq!(parse(args, " "), Ok(Value::Null));
        assert_eq!(parse(args, "{\"a\": 1}"), Ok(json!({ "a": 1 })));
        assert!(parse(args, "{a").is_err());
    }

    #[test]
    fn every_key_is_listed_once_by_the_name_that_is_stored() {
        let keys = all_keys();
        assert_eq!(keys.len(), Key::all().len());
        for key in &keys {
            let key: Key = serde_json::from_value(json!(key.id)).unwrap();
            assert!(!section_of(key).is_empty());
        }
        let mut seen = Vec::new();
        for key in &keys {
            if seen.last() != Some(&&key.section) {
                assert!(!seen.contains(&&key.section), "{} is split", key.section);
                seen.push(&key.section);
            }
        }
    }

    #[test]
    fn every_field_of_the_catalog_can_be_read_back() {
        for kind in ActionKind::all() {
            let action = kind.template();
            for info in action.fields() {
                let Some(value) = action.field(info.key) else {
                    assert!(info.optional, "{kind:?} {}", info.key);
                    continue;
                };
                assert!(action.with_field(info.key, value).is_ok());
            }
        }
    }
}
