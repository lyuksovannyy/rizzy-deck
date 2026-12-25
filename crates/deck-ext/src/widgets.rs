//! The UI set `deck/ui`: Native Shell components with the app's look, for extensions in Rust and
//! in TSX.
//!
//! ```tsx
//! import { Deck, DeckButton, DeckSection } from "deck/ui";
//! ```
//!
//! Every color comes from the design tokens the app sets, so the components follow its theme and
//! the user's accent while they are on the screen. Sizes are on a 4 px grid, with 13 px text.
//!
//! The components' own documentation is written for TSX, where props and events are in camel case;
//! `extensions/types/deck-ui.d.ts` in the repository has their TypeScript declarations.

use nsh_core::JsonValue;
use nsh_core::element::{AdaptiveColor, JsError, input};
use nsh_core::prelude::*;

use crate::api::client;

/// The keyboard's focus ring, for everything that can be pressed.
const FOCUS: &str = "focus-visible:ring-2 focus-visible:ring-ring/60";

pub(crate) fn class(names: &str) -> Option<SharedString> {
    Some(names.to_owned().into())
}

fn classes(parts: &[&str]) -> Option<SharedString> {
    class(&parts.join(" "))
}

/// Which look a [`DeckButton`] has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum DeckButtonVariant {
    /// The one main action of a view, in the accent color.
    Primary,
    /// Any other action.
    #[default]
    Secondary,
    /// An action beside content, with no background until the pointer is on it.
    Ghost,
}

/// The props of [`DeckButton`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct DeckButtonProps {
    /// The text.
    #[prop(default)]
    pub label: Prop<SharedString>,
    /// `"primary"`, `"secondary"` (the default) or `"ghost"`.
    #[prop(default)]
    pub variant: Prop<DeckButtonVariant>,
    /// Takes no presses and is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
}

/// The events of [`DeckButton`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum DeckButtonEvent {
    /// It was pressed.
    Press,
}

/// A button 32 px high, as high as a [`DeckField`].
#[component]
pub fn DeckButton(props: DeckButtonProps, cx: Scope<DeckButtonEvent>) -> impl IntoElement {
    let look = move || match props.variant.get() {
        DeckButtonVariant::Primary => "bg-primary hover:bg-primary/90 active:bg-primary/80",
        DeckButtonVariant::Secondary => {
            "bg-secondary border-border hover:bg-muted active:bg-muted/80"
        }
        DeckButtonVariant::Ghost => "hover:bg-muted active:bg-muted/80",
    };
    let ink = move || match props.variant.get() {
        DeckButtonVariant::Primary => "text-[13px] font-medium text-primary-foreground",
        DeckButtonVariant::Secondary => "text-[13px] font-medium text-secondary-foreground",
        DeckButtonVariant::Ghost => "text-[13px] font-medium text-foreground",
    };
    nsh_base::button()
        .disabled(props.disabled)
        .app_class(move || {
            classes(&[
                "h-8 px-3 flex-row items-center justify-center rounded-md border \
                 border-transparent disabled:opacity-50",
                look(),
                FOCUS,
            ])
        })
        .on_press(move || cx.emit(DeckButtonEvent::Press))
        .child(text(props.label).app_class(move || class(ink())))
}

/// The props of [`DeckField`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct DeckFieldProps {
    /// The text. The app owns it: pass back what `onChange` gives.
    #[prop(default)]
    pub value: Prop<SharedString>,
    /// What it shows while it is empty.
    #[prop(default)]
    pub placeholder: Prop<SharedString>,
    /// What screen readers call it.
    #[prop(default)]
    pub label: Prop<SharedString>,
    /// In the monospaced font.
    #[prop(default)]
    pub mono: Prop<bool>,
    /// The text is not what it should be.
    #[prop(default)]
    pub invalid: Prop<bool>,
    /// Takes the keyboard when it appears.
    #[prop(default)]
    pub auto_focus: Prop<bool>,
}

/// The events of [`DeckField`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum DeckFieldEvent {
    /// The text changed.
    #[args(value)]
    Change(SharedString),
    /// Return was pressed.
    #[args(value)]
    Submit(SharedString),
}

/// A text field 32 px high.
#[component]
pub fn DeckField(props: DeckFieldProps, cx: Scope<DeckFieldEvent>) -> impl IntoElement {
    input()
        .value(move || props.value.get().to_string())
        .placeholder(move || props.placeholder.get().to_string())
        .placeholder_color(move || {
            let color = nsh_base::theme().muted_foreground;
            if dark() { color.dark } else { color.light }
        })
        .auto_focus(props.auto_focus)
        .label(props.label)
        .app_class(move || {
            classes(&[
                "h-8 px-3 rounded-md border bg-background/40 text-[13px] text-foreground \
                 focus:border-ring",
                if props.mono.get() { "font-mono" } else { "" },
                if props.invalid.get() {
                    "border-destructive"
                } else {
                    "border-input"
                },
            ])
        })
        .on_change(move |value: &str| cx.emit(DeckFieldEvent::Change(value.to_owned().into())))
        .on_submit(move |value: &str| cx.emit(DeckFieldEvent::Submit(value.to_owned().into())))
}

/// The props of [`DeckSection`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct DeckSectionProps {
    /// The heading.
    #[prop(default)]
    pub title: Prop<SharedString>,
    /// Its rows.
    pub children: Prop<Children>,
}

/// A heading and what belongs to it.
#[component]
pub fn DeckSection(props: DeckSectionProps) -> impl IntoElement {
    view()
        .app_class(class("gap-1"))
        .child(
            text(props.title)
                .app_class(class("px-2 text-[11px] font-medium text-muted-foreground")),
        )
        .children_each(props.children, |child, _| child.into_element())
}

/// The props of [`DeckRow`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct DeckRowProps {
    /// The text at the start.
    #[prop(default)]
    pub title: Prop<SharedString>,
    /// The text at the end, in the monospaced font.
    #[prop(default)]
    pub value: Prop<SharedString>,
    /// What pressing it does ("Copy"), shown while the pointer or the keyboard is on it.
    #[prop(default)]
    pub action: Prop<SharedString>,
    /// Takes no presses and is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
}

/// The events of [`DeckRow`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum DeckRowEvent {
    /// It was pressed.
    Press,
}

/// A list row that does something when it is pressed.
#[component]
pub fn DeckRow(props: DeckRowProps, cx: Scope<DeckRowEvent>) -> impl IntoElement {
    nsh_base::button()
        .disabled(props.disabled)
        .accessibility_label(move || {
            let parts = [props.action.get(), props.title.get(), props.value.get()];
            let label: Vec<_> = parts
                .iter()
                .filter(|p| !p.is_empty())
                .map(|p| &**p)
                .collect();
            Some(SharedString::from(label.join(" ")))
        })
        .app_class(classes(&[
            "group h-8 px-2 gap-3 flex-row items-center rounded-md hover:bg-muted/60 \
             active:bg-muted disabled:opacity-50",
            FOCUS,
        ]))
        .on_press(move || cx.emit(DeckRowEvent::Press))
        .child(text(props.title).app_class(class("w-20 text-[13px] text-muted-foreground")))
        .child(
            text(props.value)
                .number_of_lines(1)
                .app_class(class("flex-1 text-[13px] font-mono text-foreground")),
        )
        .child(text(props.action).app_class(class(
            "text-[11px] text-muted-foreground opacity-0 group-hover:opacity-100 \
             group-focus-visible:opacity-100",
        )))
}

/// The props of [`DeckSwitch`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct DeckSwitchProps {
    /// What it turns on.
    #[prop(default)]
    pub label: Prop<SharedString>,
    /// On or off. The app owns it: pass back what `onChange` gives.
    #[prop(default)]
    pub checked: Prop<bool>,
    /// Takes no presses and is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
}

/// The events of [`DeckSwitch`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum DeckSwitchEvent {
    /// It was pressed; the value it asks for.
    #[args(checked)]
    Change(bool),
}

/// A labelled switch, in a row.
#[component]
pub fn DeckSwitch(props: DeckSwitchProps, cx: Scope<DeckSwitchEvent>) -> impl IntoElement {
    nsh_base::switch()
        .checked(props.checked)
        .disabled(props.disabled)
        .accessibility_label(move || Some(props.label.get()))
        .app_class(classes(&[
            "h-8 px-2 gap-3 flex-row-reverse items-center justify-between rounded-md \
             hover:bg-muted/60 disabled:opacity-50",
            FOCUS,
        ]))
        .track_class(class(
            "w-7 h-4 p-0.5 rounded-full bg-muted border border-border justify-center \
             checked:bg-primary checked:border-primary transition-colors duration-150 \
             motion-reduce:transition-none",
        ))
        .thumb_class(class(
            "size-3 rounded-full bg-muted-foreground checked:bg-primary-foreground \
             checked:translate-x-2.5 transition-transform duration-150 \
             motion-reduce:transition-none",
        ))
        .on_change(move |on: &bool| cx.emit(DeckSwitchEvent::Change(*on)))
        .child(text(props.label).app_class(class("text-[13px] text-foreground")))
}

/// The props of [`DeckSwatch`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct DeckSwatchProps {
    /// The color, as CSS writes it.
    pub color: Prop<nsh_core::Color>,
    /// What screen readers call it.
    #[prop(default)]
    pub label: Prop<SharedString>,
    /// Marked as the current one.
    #[prop(default)]
    pub selected: Prop<bool>,
}

/// The events of [`DeckSwatch`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum DeckSwatchEvent {
    /// It was pressed.
    Press,
}

/// A color to pick, 24 px.
#[component]
pub fn DeckSwatch(props: DeckSwatchProps, cx: Scope<DeckSwatchEvent>) -> impl IntoElement {
    nsh_base::button()
        .selected(props.selected)
        .accessibility_label(move || Some(props.label.get()))
        .bg(move || AdaptiveColor::from(props.color.get()))
        .app_class(classes(&[
            "size-6 rounded-md border border-border selected:ring-2 selected:ring-foreground \
             hover:opacity-90 active:opacity-80",
            FOCUS,
        ]))
        .on_press(move || cx.emit(DeckSwatchEvent::Press))
}

/// The app's host API: `await Deck.call("settings.get", { key: "uppercase" })`.
#[module]
pub struct Deck;

#[module]
impl Deck {
    /// Calls a method of the host API and gives its result. It rejects with an error whose `code`
    /// is `"denied"`, `"invalid"`, `"not_found"`, `"version"`, `"rate_limited"`, `"unavailable"`
    /// or `"failed"`.
    pub async fn call(method: String, params: Option<JsonValue>) -> Result<JsonValue, JsError> {
        client::call(&method, params.unwrap_or_default())
            .await
            .map_err(|error| {
                let code = match serde_json::to_value(error.code) {
                    Ok(JsonValue::String(code)) => code,
                    _ => String::new(),
                };
                JsError::Error(error.message).with_code(&code)
            })
    }
}
