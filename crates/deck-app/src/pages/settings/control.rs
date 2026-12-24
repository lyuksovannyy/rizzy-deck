//! The control for one setting.

use super::appearance;
use super::shortcut::{Recorded, Recorder, read};
use crate::services::Services;
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::{Segmented, icon, number};
use deck_core::accent::Accent;
use deck_core::settings::{Appearance, SettingDescriptor, SettingKind};
use deck_core::shortcut::Shortcut;
use deck_core::toml::Value;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// How long typing must pause before a text takes effect. Enter and leaving the field do it at
/// once.
const TYPING_PAUSE: Duration = Duration::from_millis(600);
/// A slider with more steps than this cannot be set precisely, so a number field is shown.
const MAX_SLIDER_STEPS: f64 = 400.0;
/// More options than this do not fit next to each other.
const MAX_SEGMENTS: usize = 4;
/// The width of text fields and sliders, in design pixels.
const WIDTH: f32 = 240.0;

/// Edits one setting, whatever its kind.
///
/// Changes go to the store at once. The control reads the store each time it is drawn, so it also
/// follows changes made elsewhere; whoever owns it redraws it when the store changes.
pub struct SettingControl {
    setting: SettingDescriptor,
    kind: Kind,
    focus: FocusHandle,
    /// The value the widget shows. The widgets that keep their own state are updated when the
    /// store has another one.
    shown: Option<Value>,
    /// Something typed that the store does not have, because it is not finished or not valid.
    draft: bool,
    error: Option<SharedString>,
    /// Puts the draft into the store after a pause.
    typing: Option<Task<()>>,
}

enum Kind {
    Toggle,
    Text(Entity<InputState>),
    Path(Entity<InputState>),
    Slider(Entity<SliderState>),
    Number(Entity<InputState>),
    Segments,
    Select(Entity<SelectState<Vec<Choice>>>),
    Shortcut(Recorder),
    Color(Entity<ColorPickerState>),
    List(Entity<InputState>),
    Theme,
    Accent(Entity<ColorPickerState>),
}

/// An option of a drop-down, by its index in the descriptor.
#[derive(Clone)]
struct Choice {
    index: usize,
    label: SharedString,
}

impl SearchableListItem for Choice {
    type Value = usize;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &usize {
        &self.index
    }
}

impl SettingControl {
    /// The control for this setting.
    pub fn new(setting: SettingDescriptor, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let value = Services::global(cx).settings.get_value(&setting.id);
        let kind = Self::build(&setting, value.as_ref(), window, cx);
        // Closing the window right after typing must not lose the text.
        cx.on_release(|this, cx| this.commit_draft(cx)).detach();
        Self {
            setting,
            kind,
            focus: cx.focus_handle(),
            shown: value,
            draft: false,
            error: None,
            typing: None,
        }
    }

    fn build(
        setting: &SettingDescriptor,
        value: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Kind {
        match setting.id.as_str() {
            "appearance.theme" => return Kind::Theme,
            "appearance.accent" => return Kind::Accent(Self::color_picker(value, window, cx)),
            _ => {}
        }
        match &setting.kind {
            SettingKind::Toggle => Kind::Toggle,
            SettingKind::Text => Kind::Text(Self::text_field(value, false, "", window, cx)),
            SettingKind::Secret => Kind::Text(Self::text_field(value, true, "Not set", window, cx)),
            SettingKind::Path { directory } => {
                let placeholder = if *directory {
                    "Choose a folder"
                } else {
                    "Choose a file"
                };
                Kind::Path(Self::text_field(value, false, placeholder, window, cx))
            }
            SettingKind::Number { min, max, step, .. } => {
                let current = value.and_then(as_number).unwrap_or(*min);
                if (max - min) / step <= MAX_SLIDER_STEPS {
                    let slider = cx.new(|_| {
                        SliderState::new()
                            .min(*min as f32)
                            .max(*max as f32)
                            .step(*step as f32)
                            .default_value(current as f32)
                    });
                    cx.subscribe(&slider, |this, _, event, cx| match event {
                        // Resizing the slider under the pointer would make it run away.
                        SliderEvent::Change(_) if this.setting.id == "appearance.ui_scale" => {
                            cx.notify();
                        }
                        SliderEvent::Change(value) | SliderEvent::Release(value) => {
                            this.commit_number(f64::from(value.start()), cx);
                        }
                    })
                    .detach();
                    Kind::Slider(slider)
                } else {
                    let (min, max, step) = (*min, *max, *step);
                    let field = cx.new(|cx| {
                        InputState::new(window, cx)
                            .default_value(number(current))
                            .min(min)
                            .max(max)
                            .step(step)
                    });
                    Self::watch(&field, window, cx);
                    Kind::Number(field)
                }
            }
            SettingKind::Choice { options } if options.len() <= MAX_SEGMENTS => Kind::Segments,
            SettingKind::Choice { options } => {
                let selected = option_index(options, value);
                let items = options
                    .iter()
                    .enumerate()
                    .map(|(index, (_, label))| Choice {
                        index,
                        label: label.clone().into(),
                    })
                    .collect::<Vec<_>>();
                let select =
                    cx.new(|cx| SelectState::new(items, selected.map(IndexPath::new), window, cx));
                cx.subscribe(&select, |this, _, event, cx| {
                    if let SelectEvent::Confirm(Some(index)) = event {
                        this.choose(*index, cx);
                    }
                })
                .detach();
                Kind::Select(select)
            }
            SettingKind::Shortcut => Kind::Shortcut(Recorder::new(cx)),
            SettingKind::Color => Kind::Color(Self::color_picker(value, window, cx)),
            SettingKind::List => {
                let field = cx.new(|cx| InputState::new(window, cx).placeholder("Add an entry"));
                cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.add_item(window, cx);
                    }
                })
                .detach();
                Kind::List(field)
            }
        }
    }

    fn text_field(
        value: Option<&Value>,
        secret: bool,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let text = value.and_then(Value::as_str).unwrap_or_default().to_owned();
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(text)
                .masked(secret)
        });
        Self::watch(&field, window, cx);
        field
    }

    /// Puts what is typed into the store: at once on Enter and when the field loses the focus,
    /// else after a pause.
    fn watch(field: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(field, window, |this, field, event, _, cx| match event {
            InputEvent::Change => {
                let typed = field.read(cx).value();
                if this.shown.as_ref().map(as_text).as_deref() == Some(&*typed) {
                    return;
                }
                this.draft = true;
                this.typing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TYPING_PAUSE).await;
                    // Fails when the control is gone, which commits by itself.
                    let _ = this.update(cx, |this, cx| {
                        this.commit_draft(cx);
                        cx.notify();
                    });
                }));
            }
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                this.commit_draft(cx);
                cx.notify();
            }
            InputEvent::Focus => {}
        })
        .detach();
    }

    fn color_picker(
        value: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ColorPickerState> {
        let color = as_accent(value).map(|accent| theme::color(accent.color(cx.tokens().dark)));
        let picker = cx.new(|cx| {
            let state = ColorPickerState::new(window, cx);
            match color {
                Some(color) => state.default_value(color),
                None => state,
            }
        });
        cx.subscribe(&picker, |this, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                let picked = theme::to_rgb(*color);
                let current = as_accent(this.value(cx).as_ref());
                // The picker also reports the color it was given.
                if current.map(|accent| accent.color(cx.tokens().dark)) != Some(picked) {
                    this.commit(picked.to_hex(), cx);
                }
            }
        })
        .detach();
        picker
    }

    /// What is wrong with the last value entered.
    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    /// Gives the control the keyboard.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.kind {
            Kind::Text(field) | Kind::Path(field) | Kind::Number(field) | Kind::List(field) => {
                field.update(cx, |field, cx| field.focus(window, cx));
            }
            Kind::Select(select) => {
                select.update(cx, |select, cx| select.focus(window, cx));
            }
            Kind::Shortcut(recorder) => recorder.focus_handle().focus(window, cx),
            _ => self.focus.focus(window, cx),
        }
    }

    fn value(&self, cx: &App) -> Option<Value> {
        Services::global(cx).settings.get_value(&self.setting.id)
    }

    /// Stores a value, or says why it cannot be.
    pub(super) fn commit(&mut self, value: impl Into<Value>, cx: &mut Context<Self>) {
        self.store(value.into(), cx);
        cx.notify();
    }

    fn store(&mut self, value: Value, cx: &App) {
        self.typing = None;
        let settings = &Services::global(cx).settings;
        if settings.get_value(&self.setting.id).as_ref() == Some(&value) {
            self.draft = false;
            self.error = None;
            return;
        }
        match settings.set_value(&self.setting.id, value.clone()) {
            Ok(()) => {
                self.shown = settings.get_value(&self.setting.id);
                self.draft = false;
                self.error = None;
            }
            Err(error) => {
                use deck_core::settings::SettingsError;
                // The row already says which setting it is.
                let reason = match error {
                    SettingsError::InvalidValue { reason, .. } => reason,
                    other => other.to_string(),
                };
                self.draft = true;
                self.error = Some(reason.into());
            }
        }
    }

    fn commit_draft(&mut self, cx: &App) {
        if !self.draft {
            return;
        }
        match &self.kind {
            Kind::Text(field) | Kind::Path(field) => {
                let text = field.read(cx).value().to_string();
                self.store(text.into(), cx);
            }
            Kind::Number(field) => match field.read(cx).value().trim().parse::<f64>() {
                Ok(number) if number.is_finite() => {
                    let value = self.number_value(number, cx);
                    self.store(value, cx);
                }
                _ => {
                    self.typing = None;
                    self.error = Some("Enter a number.".into());
                }
            },
            _ => {}
        }
    }

    fn commit_number(&mut self, number: f64, cx: &mut Context<Self>) {
        let value = self.number_value(number, cx);
        self.commit(value, cx);
    }

    /// A number as the field stores it: rounded to a step, and whole if the field is.
    fn number_value(&self, number: f64, cx: &App) -> Value {
        let whole = matches!(self.value(cx), Some(Value::Integer(_)));
        let number = match &self.setting.kind {
            // The sliders count in single precision.
            SettingKind::Number { min, max, step, .. } if *step > 0.0 => {
                let stepped = min + ((number - min) / step).round() * step;
                let clean = (stepped * 1e6).round() / 1e6;
                if (*min..=*max).contains(&number) {
                    clean.clamp(*min, *max)
                } else {
                    // The store explains the limits.
                    number
                }
            }
            _ => number,
        };
        if whole {
            Value::Integer(number.round() as i64)
        } else {
            Value::Float(number)
        }
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        if let SettingKind::Choice { options } = &self.setting.kind
            && let Some((value, _)) = options.get(index)
        {
            self.commit(value.clone(), cx);
        }
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.typing = None;
        self.draft = false;
        self.error = None;
        if let Err(error) = Services::global(cx).settings.reset_value(&self.setting.id) {
            self.error = Some(error.to_string().into());
        }
        cx.notify();
    }

    pub(super) fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        if let Kind::Shortcut(recorder) = &mut self.kind {
            recorder.start(window, cx);
        }
    }

    pub(super) fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if let Kind::Shortcut(recorder) = &mut self.kind {
            recorder.stop();
        }
        cx.notify();
    }

    pub(super) fn record_keystroke(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        match read(keystroke) {
            Recorded::Nothing => return,
            Recorded::Cancel => {}
            Recorded::Clear => self.commit("", cx),
            Recorded::Shortcut(shortcut) => self.commit(shortcut.to_string(), cx),
        }
        self.stop_recording(cx);
    }

    fn items(&self, cx: &App) -> Vec<Value> {
        match self.value(cx) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        }
    }

    fn add_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Kind::List(field) = &self.kind else {
            return;
        };
        let field = field.clone();
        let text = field.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let mut items = self.items(cx);
        items.push(text.into());
        self.commit(items, cx);
        if self.error.is_none() {
            field.update(cx, |field, cx| field.set_value("", window, cx));
        }
    }

    fn remove_item(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut items = self.items(cx);
        if index < items.len() {
            items.remove(index);
            self.commit(items, cx);
        }
    }

    /// Opens the system's file dialog, at the end of which the path chosen is stored.
    fn browse(&mut self, directory: bool, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        this.commit(path.to_string_lossy().into_owned(), cx);
                    }
                }
                Ok(Err(error)) => {
                    log::warn!("no file dialog: {error}");
                    this.error = Some("The file dialog could not be opened.".into());
                    cx.notify();
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Shows a value of the store in the widgets that keep their own state.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.value(cx);
        if self.draft || value == self.shown {
            return;
        }
        self.shown.clone_from(&value);
        match &self.kind {
            Kind::Text(field) | Kind::Path(field) | Kind::Number(field) => {
                let text = value.as_ref().map(as_text).unwrap_or_default();
                field.update(cx, |field, cx| field.set_value(text, window, cx));
            }
            Kind::Slider(slider) => {
                if let Some(number) = value.as_ref().and_then(as_number) {
                    slider.update(cx, |slider, cx| {
                        slider.set_value(number as f32, window, cx);
                    });
                }
            }
            Kind::Select(select) => {
                if let SettingKind::Choice { options } = &self.setting.kind {
                    let index = option_index(options, value.as_ref()).map(IndexPath::new);
                    select.update(cx, |select, cx| {
                        select.set_selected_index(index, window, cx);
                    });
                }
            }
            Kind::Color(picker) | Kind::Accent(picker) => {
                if let Some(accent) = as_accent(value.as_ref()) {
                    let color = theme::color(accent.color(cx.tokens().dark));
                    picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
                }
            }
            Kind::Toggle | Kind::Segments | Kind::Shortcut(_) | Kind::List(_) | Kind::Theme => {}
        }
    }

    fn render_kind(&self, value: Option<&Value>, cx: &mut Context<Self>) -> AnyElement {
        let title = SharedString::from(self.setting.title.clone());
        let id = SharedString::from(self.setting.id.clone());
        let tokens = cx.tokens();
        match &self.kind {
            Kind::Toggle => Switch::new(id)
                .checked(value.and_then(Value::as_bool).unwrap_or_default())
                .accessibility_label(title)
                .on_change(cx.listener(|this, on: &bool, _, cx| this.commit(*on, cx)))
                .into_any_element(),
            Kind::Text(field) => div()
                .w(u(WIDTH))
                .child(
                    Input::new(field)
                        .id(id)
                        .aria_label(title)
                        .text_size(u(text::BODY))
                        .when(self.setting.kind == SettingKind::Secret, Input::mask_toggle),
                )
                .into_any_element(),
            Kind::Path(field) => {
                let directory = self.setting.kind == SettingKind::Path { directory: true };
                div()
                    .w(u(WIDTH))
                    .flex()
                    .gap(u(4.0))
                    .child(
                        Input::new(field)
                            .id(id)
                            .aria_label(title)
                            .text_size(u(text::BODY)),
                    )
                    .child(
                        Button::new("browse")
                            .outline()
                            .icon(icon("folder-open", 16.0, tokens.text_secondary))
                            .tooltip(if directory {
                                "Choose a folder"
                            } else {
                                "Choose a file"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.browse(directory, cx);
                            })),
                    )
                    .into_any_element()
            }
            Kind::Slider(slider) => {
                let shown = f64::from(slider.read(cx).value().start());
                div()
                    .w(u(WIDTH))
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(slider).accessibility_label(title)),
                    )
                    .child(
                        div()
                            .w(u(56.0))
                            .flex_none()
                            .text_right()
                            .text_color(tokens.text_secondary)
                            .child(self.number_label(shown)),
                    )
                    .into_any_element()
            }
            Kind::Number(field) => {
                let unit = match &self.setting.kind {
                    SettingKind::Number { unit, .. } if !unit.is_empty() => {
                        Some(SharedString::from(unit.clone()))
                    }
                    _ => None,
                };
                div()
                    .w(u(WIDTH - 72.0))
                    .child(
                        NumberInput::new(field)
                            .accessibility_label(title)
                            .text_size(u(text::BODY))
                            .when_some(unit, |this, unit| {
                                this.suffix(div().text_color(tokens.text_tertiary).child(unit))
                            }),
                    )
                    .into_any_element()
            }
            Kind::Segments => {
                let SettingKind::Choice { options } = &self.setting.kind else {
                    return div().into_any_element();
                };
                let selected = option_index(options, value);
                let labels = options
                    .iter()
                    .map(|(_, label)| label.clone().into())
                    .collect();
                let this = cx.entity();
                Segmented::new(id, title, labels, selected)
                    .on_change(move |index, _, cx| {
                        this.update(cx, |this, cx| this.choose(index, cx));
                    })
                    .into_any_element()
            }
            Kind::Select(select) => div()
                .w(u(WIDTH))
                .child(
                    Select::new(select)
                        .id(id)
                        .accessibility_label(title)
                        .text_size(u(text::BODY)),
                )
                .into_any_element(),
            Kind::Shortcut(recorder) => {
                let shortcut = value
                    .and_then(Value::as_str)
                    .and_then(|text| text.parse::<Shortcut>().ok());
                recorder.render(&title, shortcut, cx)
            }
            Kind::Color(picker) => ColorPicker::new(picker)
                .small()
                .anchor(Anchor::TopRight)
                .accessibility_label(title)
                .into_any_element(),
            Kind::List(field) => {
                let items = self.items(cx);
                let tokens = cx.tokens();
                div()
                    .w(u(WIDTH))
                    .flex()
                    .flex_col()
                    .gap(u(2.0))
                    .children(items.iter().enumerate().map(|(index, item)| {
                        let text = SharedString::from(as_text(item));
                        div()
                            .flex()
                            .items_center()
                            .gap(u(4.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .pl(u(12.0))
                                    .child(text.clone()),
                            )
                            .child(
                                Button::new(("remove", index))
                                    .ghost()
                                    .small()
                                    .icon(icon("x", 14.0, tokens.text_secondary))
                                    .accessibility_label(format!("Remove {text}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_item(index, cx);
                                    })),
                            )
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(u(4.0))
                            .child(
                                Input::new(field)
                                    .id(id)
                                    .aria_label(title)
                                    .text_size(u(text::BODY)),
                            )
                            .child(
                                Button::new("add")
                                    .outline()
                                    .icon(icon("plus", 16.0, tokens.text_secondary))
                                    .tooltip("Add")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_item(window, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            Kind::Theme => {
                let appearance = Services::global(cx).settings.get::<Appearance>();
                appearance::theme_picker(&appearance, &self.focus, cx)
            }
            Kind::Accent(picker) => {
                let appearance = Services::global(cx).settings.get::<Appearance>();
                appearance::accent_picker(&appearance, picker, &self.focus, cx)
            }
        }
    }

    /// The number next to a slider. A share of one reads better in percent.
    fn number_label(&self, value: f64) -> String {
        match &self.setting.kind {
            SettingKind::Number { min, max, unit, .. }
                if unit.is_empty() && *min >= 0.0 && *max <= 2.0 =>
            {
                format!("{:.0} %", value * 100.0)
            }
            SettingKind::Number { unit, .. } => {
                format!("{} {unit}", number(value)).trim_end().to_owned()
            }
            _ => number(value),
        }
    }
}

fn as_number(value: &Value) -> Option<f64> {
    value
        .as_float()
        .or_else(|| value.as_integer().map(|n| n as f64))
}

/// A value as a text field shows it.
fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => as_number(value).map_or_else(|| value.to_string(), number),
    }
}

fn as_accent(value: Option<&Value>) -> Option<Accent> {
    value?.as_str()?.parse().ok()
}

/// The option with this value. A whole number may be stored as either kind of number.
fn option_index(options: &[(Value, String)], value: Option<&Value>) -> Option<usize> {
    let value = value?;
    options.iter().position(|(option, _)| {
        option == value || as_number(option).is_some_and(|n| Some(n) == as_number(value))
    })
}

impl Render for SettingControl {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let value = self.value(cx);
        if !self.draft && value != self.shown {
            // The widgets are views of their own and must not change while this one is drawn.
            cx.defer_in(window, |this, window, cx| {
                this.sync(window, cx);
                cx.notify();
            });
        }
        let changed = Services::global(cx).is_default(&self.setting.id) == Some(false);
        let control = self.render_kind(value.as_ref(), cx);
        let color = cx.tokens().text_secondary;
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .when(changed || self.draft && self.error.is_some(), |this| {
                this.child(
                    Button::new(SharedString::from(format!("reset-{}", self.setting.id)))
                        .ghost()
                        .small()
                        .icon(icon("rotate-ccw", 14.0, color))
                        .tooltip("Reset to default")
                        .accessibility_label(format!("Reset {} to default", self.setting.title))
                        .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                )
            })
            .child(control)
    }
}
