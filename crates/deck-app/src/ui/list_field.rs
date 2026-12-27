//! A field for a list of names: applications, rules for the microphone, arguments of a program.

use super::apps;
use super::picker::{Choice, Picker, PickerEvent, picker_button};
use super::{EntryMenu as _, Named as _, icon, menu_item};
use crate::services::Services;
use crate::theme::{ActiveTokens as _, radius, text, u};

use deck_core::flume;
use deck_input::FocusedWindow;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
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
    /// Whether it stands at the right end of a row.
    at_end: bool,
}

impl EventEmitter<ListChanged> for ListField {}

const EVERYONE_ELSE: &str = "Everyone else";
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
        cx.subscribe_in(&typed, window, |this, _, event, window, cx| {
            // Leaving the field takes the text as well, which would be lost otherwise.
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                && this.take_typed(window, cx).is_some()
            {
                this.changed(cx);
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
            at_end: false,
        }
    }

    /// Aligns it with the right end of the row it is in.
    #[must_use]
    pub fn at_end(mut self) -> Self {
        self.at_end = true;
        self
    }

    /// Adds what is typed and not added yet. Returns the entries then, without an event, or `None`
    /// if nothing was typed.
    pub fn take_typed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<String>> {
        let text = self.typed.read(cx).value().to_string();
        if text.is_empty() {
            return None;
        }
        self.typed
            .update(cx, |typed, cx| typed.set_value("", window, cx));
        self.entries.push(text);
        cx.notify();
        Some(self.entries.clone())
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
        let note = match self.kind {
            ListKind::MicRules => {
                "Or type a process name. \u{201c}!\u{201d} in front silences it, as in pushie."
            }
            _ => "Or type a process name. * stands for any text.",
        };
        let picker = cx.new(|cx| {
            Picker::new("Search apps", first.clone(), window, cx)
                .with_free_text("Add")
                .with_note(Some(note.into()))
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
                list.set_choices(first.into_iter().chain(found.choices).collect(), cx);
                if let Some(problem) = found.problem {
                    let problem = crate::services::sentence(&problem);
                    list.set_note(format!("Open windows are not listed. {problem} {note}"), cx);
                }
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
                title: EVERYONE_ELSE.into(),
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

    /// What can be done with an entry, as its buttons do it.
    fn entry_menu(&self, menu: PopupMenu, index: usize, cx: &Context<Self>) -> PopupMenu {
        let Some(entry) = self.entries.get(index) else {
            return menu;
        };
        let act = |act: fn(&mut Self, usize, &mut Context<Self>)| {
            // Another change may have moved it meanwhile.
            let (list, entry) = (cx.weak_entity(), entry.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                // Fails when the field is gone.
                let _ = list.update(cx, |list, cx| {
                    if let Some(index) = list.entries.iter().position(|it| *it == entry) {
                        act(list, index, cx);
                    }
                });
            }
        };
        let flip = (self.kind == ListKind::MicRules).then(|| {
            let (icon, _, words) = rule_words(entry);
            menu_item(words, icon, "", false, true).on_click(act(Self::flip))
        });
        let remove = menu_item("Remove", "x", "", false, true).on_click(act(Self::remove));
        flip.into_iter().chain([remove]).fold(menu, PopupMenu::item)
    }

    fn render_entry(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens().clone();
        let entry = self.entries[index].clone();
        let is_silent = entry.starts_with('!');
        let rule = entry.clone();
        let list = cx.weak_entity();
        let name = SharedString::from(match (self.kind, bare(&entry)) {
            (ListKind::MicRules, "all") => EVERYONE_ELSE.to_owned(),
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
            .child(div().min_w_0().truncate().child(name.clone()))
            .when(self.kind == ListKind::MicRules, |this| {
                let (icon_name, label, tooltip) = rule_words(&rule);
                let (color, text_color) = if is_silent {
                    (tokens.text_secondary, tokens.text_secondary)
                } else {
                    (tokens.accent_text, tokens.accent_text)
                };
                this.child(
                    Button::new(("flip", index))
                        .ghost()
                        .xsmall()
                        .icon(icon(icon_name, 12.0, color))
                        .text_color(text_color)
                        .named(label)
                        .accessibility_label(format!("{name}: {label}. {tooltip}"))
                        .tooltip(tooltip)
                        .on_click(cx.listener(move |this, _, _, cx| this.flip(index, cx))),
                )
            })
            .child(
                Button::new(("remove", index))
                    .ghost()
                    .xsmall()
                    .icon(icon("x", 12.0, tokens.text_secondary))
                    .accessibility_label(format!("Remove {name}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.remove(index, cx))),
            )
            .entry_menu(
                None,
                |_, _| {},
                move |menu, _, cx| {
                    // Fails when the field is gone, and then nothing opens.
                    match list.upgrade() {
                        Some(list) => list.update(cx, |list, cx| list.entry_menu(menu, index, cx)),
                        None => menu,
                    }
                },
            )
    }
}

/// The icon of a rule for the microphone, what it says, and what turning it around does.
fn rule_words(entry: &str) -> (&'static str, &'static str, &'static str) {
    match (entry.starts_with('!'), bare(entry) == "all") {
        (true, true) => ("mic-off", "Silent", "Let everyone else hear you"),
        (true, false) => ("mic-off", "Silent", "Let this app hear you"),
        (false, true) => ("mic", "Hears you", "Silence everyone else"),
        (false, false) => ("mic", "Hears you", "Silence this app"),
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
                        .named("Cancel")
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
                    .named("Add app")
                    // Its text ends where the row does.
                    .mr(u(if self.at_end { -4.0 } else { 0.0 }))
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
                    .when(self.at_end, |this| this.justify_end())
                    .items_center()
                    .gap(u(4.0))
                    .when(is_empty && !self.empty.is_empty(), |this| {
                        this.child(
                            div()
                                .mr(u(4.0))
                                .text_color(tokens.text_secondary)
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
