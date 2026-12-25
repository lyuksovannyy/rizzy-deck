//! A field for a list of names: applications, rules for the microphone, arguments of a program.

use super::apps;
use super::look::Words as _;
use super::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::services::Services;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::icon;
use deck_core::flume;
use deck_input::FocusedWindow;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// What the list is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    /// Names of applications.
    Apps,
    /// Names of applications, with "!" in front of those that get silence, and "all".
    MicRules,
    /// Any texts, in their order.
    Texts,
}

/// The list was changed by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListChanged(pub Vec<String>);

/// Shows the entries with a way to remove each, and one to add more.
pub struct ListField {
    kind: ListKind,
    label: SharedString,
    /// What it says while there are none.
    empty: SharedString,
    entries: Vec<String>,
    typed: Entity<InputState>,
    picker: Option<Entity<Picker>>,
    /// Waits for the user to change to the application meant.
    waiting: Option<Task<()>>,
    problem: Option<SharedString>,
}

impl EventEmitter<ListChanged> for ListField {}

const NEXT_WINDOW: &str = "\u{0}next window";

impl ListField {
    /// A field with these entries. `empty` says what no entry means.
    pub fn new(
        kind: ListKind,
        label: impl Into<SharedString>,
        empty: impl Into<SharedString>,
        entries: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let typed = cx.new(|cx| InputState::new(window, cx).placeholder("Add, then press Enter"));
        cx.subscribe_in(&typed, window, |this, typed, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = typed.read(cx).value().to_string();
                if !text.is_empty() {
                    typed.update(cx, |typed, cx| typed.set_value("", window, cx));
                    this.entries.push(text);
                    this.changed(cx);
                }
            }
        })
        .detach();
        Self {
            kind,
            label: label.into(),
            empty: empty.into(),
            entries,
            typed,
            picker: None,
            waiting: None,
            problem: None,
        }
    }

    /// Shows other entries, without an event.
    pub fn set_entries(&mut self, entries: Vec<String>, cx: &mut Context<Self>) {
        if self.entries != entries {
            self.entries = entries;
            cx.notify();
        }
    }

    /// Whether it waits for the next window.
    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(ListChanged(self.entries.clone()));
        cx.notify();
    }

    fn add(&mut self, entry: String, cx: &mut Context<Self>) {
        let entry = entry.trim().to_owned();
        let is_known = |known: &String| bare(known).eq_ignore_ascii_case(bare(&entry));
        if entry.is_empty() || self.entries.iter().any(is_known) {
            return;
        }
        // The rule for everyone else reads best at the end.
        let place = if bare(&entry) == "all" {
            self.entries.len()
        } else {
            let mut entries = self.entries.iter();
            entries
                .position(|known| bare(known) == "all")
                .unwrap_or(self.entries.len())
        };
        self.entries.insert(place, entry);
        self.changed(cx);
    }

    fn remove(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.entries.len() {
            self.entries.remove(index);
            self.changed(cx);
        }
    }

    /// Turns a rule for the microphone around.
    fn flip(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries.get_mut(index) {
            *entry = match entry.strip_prefix('!') {
                Some(name) => name.to_owned(),
                None => format!("!{entry}"),
            };
            self.changed(cx);
        }
    }

    /// Opens the list of applications, or closes it.
    pub fn open_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if !open {
            self.picker = None;
            return;
        }
        self.problem = None;
        let first = self.fixed_choices();
        let picker = cx.new(|cx| {
            Picker::new("Search apps", first.clone(), window, cx)
                .with_free_text("Add")
                .with_note(Some(
                    "Or type a process name. * stands for any text.".into(),
                ))
        });
        cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            this.picker = None;
            cx.notify();
            match event {
                PickerEvent::Chosen(id) if id == NEXT_WINDOW => this.wait_for_window(window, cx),
                PickerEvent::Chosen(id) => this.add(id.clone(), cx),
                PickerEvent::Closed => {}
            }
        })
        .detach();
        let services = Services::global(cx).clone();
        let found = cx.background_spawn(async move { apps::running(&services) });
        let list = picker.downgrade();
        cx.spawn(async move |_, cx| {
            let found = found.await;
            // Fails when the list was closed meanwhile.
            let _ = list.update(cx, |list, cx| {
                list.set_choices(first.into_iter().chain(found).collect(), cx);
            });
        })
        .detach();
        self.picker = Some(picker);
    }

    fn fixed_choices(&self) -> Vec<Choice> {
        let mut choices = vec![Choice {
            id: NEXT_WINDOW.into(),
            title: "The next window I focus".into(),
            icon: "crosshair".into(),
            ..Default::default()
        }];
        if self.kind == ListKind::MicRules {
            choices.push(Choice {
                id: "all".into(),
                title: "Everyone else".into(),
                detail: "all".into(),
                icon: "users".into(),
                ..Default::default()
            });
        }
        choices
    }

    /// Takes the application whose window the user changes to.
    fn wait_for_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = &Services::global(cx).input;
        if let Err(error) = input.focused_window() {
            self.problem = Some(error.to_string().into());
            return;
        }
        let events = input.subscribe_focus();
        self.waiting = Some(cx.spawn_in(window, async move |this, cx| {
            let found = next_window(&events).await;
            // Fails when the field is gone.
            let _ = this.update(cx, |this, cx| {
                this.waiting = None;
                if let Some(name) = found {
                    this.add(name, cx);
                }
                cx.notify();
            });
        }));
    }

    fn render_entry(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens().clone();
        let entry = self.entries[index].clone();
        let is_silent = entry.starts_with('!');
        let name = SharedString::from(match (self.kind, bare(&entry)) {
            (ListKind::MicRules, "all") => "Everyone else".to_owned(),
            (ListKind::MicRules, name) => name.to_owned(),
            _ => entry.clone(),
        });
        div()
            .id(("entry", index))
            .test_support()
            .aria_label(entry)
            .h(u(24.0))
            .max_w_full()
            .flex()
            .items_center()
            .gap(u(4.0))
            .pl(u(8.0))
            .rounded(px(radius::SMALL))
            .bg(tokens.keycap)
            .when(self.kind == ListKind::MicRules, |this| {
                let (name, label, color) = if is_silent {
                    ("mic-off", "gets silence", tokens.text_tertiary)
                } else {
                    ("mic", "hears you", tokens.accent_text)
                };
                this.pl(u(2.0)).child(
                    Button::new(("flip", index))
                        .ghost()
                        .xsmall()
                        .icon(icon(name, 12.0, color))
                        .words(label)
                        .tooltip("Change")
                        .on_click(cx.listener(move |this, _, _, cx| this.flip(index, cx))),
                )
            })
            .child(div().min_w_0().truncate().child(name.clone()))
            .child(
                Button::new(("remove", index))
                    .ghost()
                    .xsmall()
                    .icon(icon("x", 12.0, tokens.text_secondary))
                    .accessibility_label(format!("Remove {name}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.remove(index, cx))),
            )
    }
}

/// An entry without the mark of a rule.
fn bare(entry: &str) -> &str {
    entry.trim_start_matches('!')
}

/// The application of the next window that gets the focus and is not ours.
async fn next_window(events: &flume::Receiver<Option<FocusedWindow>>) -> Option<String> {
    loop {
        let window = events.recv_async().await.ok()?;
        if let Some(window) = window.filter(|window| !apps::is_own(window))
            && let Some(name) = apps::name_of(&window)
        {
            return Some(name);
        }
    }
}

impl Render for ListField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens().clone();
        let entries: Vec<_> = (0..self.entries.len())
            .map(|index| self.render_entry(index, cx))
            .collect();
        let is_empty = entries.is_empty();
        let list = cx.weak_entity();
        let add = match self.kind {
            ListKind::Texts => div()
                .w(u(176.0))
                .child(
                    Input::new(&self.typed)
                        .text_size(u(text::BODY))
                        .id("add")
                        .small()
                        .aria_label(format!("Add to {}", self.label)),
                )
                .into_any_element(),
            _ if self.is_waiting() => div()
                .flex()
                .items_center()
                .gap(u(8.0))
                .text_color(tokens.accent_text)
                .child("Focus the window you mean\u{2026}")
                .child(
                    Button::new("stop-waiting")
                        .ghost()
                        .xsmall()
                        .words("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.waiting = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            _ => picker_button(
                "apps",
                Button::new("add")
                    .ghost()
                    .xsmall()
                    .icon(icon("plus", 12.0, tokens.text_secondary))
                    .words("Add app")
                    .accessibility_label(format!("Add an app to {}", self.label)),
                self.picker.clone(),
                move |open, window, cx| {
                    // Fails when the field is gone.
                    let _ = list.update(cx, |list, cx| list.open_picker(open, window, cx));
                },
                cx,
            )
            .into_any_element(),
        };
        div()
            .id(self.label.clone())
            .role(Role::Group)
            .aria_label(self.label.clone())
            .min_w_0()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .child(
                div()
                    .min_h(u(24.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(4.0))
                    .when(is_empty && !self.empty.is_empty(), |this| {
                        this.child(
                            div()
                                .mr(u(4.0))
                                .text_color(tokens.text_tertiary)
                                .child(self.empty.clone()),
                        )
                    })
                    .children(entries)
                    .child(add),
            )
            .children(self.problem.clone().map(|problem| {
                div()
                    .id("problem")
                    .role(Role::Alert)
                    .text_size(u(text::SMALL))
                    .text_color(tokens.danger)
                    .child(problem)
            }))
    }
}
