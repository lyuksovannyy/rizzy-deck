//! The row of a command: its shortcut, how that is doing, and what to do when the keys are taken.

use super::guide::labeled;
use super::health::{Note, Tone};
use super::is_narrow;
use crate::pages::{self, PageEntry};
use crate::services::{BindError, BindingId, OnConflict, Request, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ROW_INSET, ShortcutField, ShortcutFieldEvent, icon};
use deck_core::command::CommandId;
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The page where the shortcuts of an owner are set. Owners are named after their page, except for
/// the voices, which belong to the mixer.
pub(super) fn home(owner: &str) -> Option<&'static PageEntry> {
    pages::find(owner).or_else(|| match owner {
        "voices" | "voice" | "effects" | "audio" | "routing" => pages::find("mixer"),
        _ => None,
    })
}

/// What an [`Editor`] tells the page.
pub(super) enum EditorEvent {
    /// Its field got the keyboard.
    Focused,
}

/// What the user wanted when the keys turned out to be taken.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wish {
    Bind,
    Reset,
}

/// Asks what to do about keys that something else has.
struct Conflict {
    shortcut: Shortcut,
    by: BindingId,
    title: String,
    wish: Wish,
    focus: FocusHandle,
}

/// Edits the shortcut of one command.
pub(super) struct Editor {
    command: CommandId,
    title: SharedString,
    description: SharedString,
    field: Entity<ShortcutField>,
    note: Option<Note>,
    /// Whether the user chose the shortcut, so that there is something to reset.
    chosen: bool,
    conflict: Option<Conflict>,
    error: Option<SharedString>,
    _focus: Subscription,
}

impl EventEmitter<EditorEvent> for Editor {}

impl Editor {
    pub fn new(
        command: CommandId,
        title: impl Into<SharedString>,
        value: Option<Shortcut>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = title.into();
        let field = cx.new(|cx| {
            ShortcutField::new(title.clone(), value, window, cx)
                .belonging_to(BindingId::Command(command.clone()))
                .without_error()
                .quiet()
                .stops_when_taken()
        });
        cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            ShortcutFieldEvent::Changed(shortcut) => {
                this.bind(*shortcut, OnConflict::Refuse, window, cx);
            }
            ShortcutFieldEvent::Taken { shortcut, by } => {
                let (by, title) = (by.id.clone(), by.title.clone());
                this.ask(*shortcut, by, title, Wish::Bind, window, cx);
            }
        })
        .detach();
        cx.observe(&field, |this, field, cx| {
            if field.read(cx).is_recording() {
                this.conflict = None;
                this.error = None;
            }
            cx.notify();
        })
        .detach();
        let focus = cx.on_focus(&field.focus_handle(cx), window, |_, _, cx| {
            cx.emit(EditorEvent::Focused);
        });
        Self {
            command,
            title,
            description: SharedString::default(),
            field,
            note: None,
            chosen: false,
            conflict: None,
            error: None,
            _focus: focus,
        }
    }

    /// Says below the title what the command is for.
    pub fn with_description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = description.into();
        self
    }

    /// Shows what the service has now.
    pub fn sync(
        &mut self,
        title: Option<SharedString>,
        value: Option<Shortcut>,
        chosen: bool,
        note: Option<Note>,
        cx: &mut Context<Self>,
    ) {
        if let Some(title) = title {
            self.title = title;
        }
        self.chosen = chosen;
        self.note = note;
        let is_stale = {
            let field = self.field.read(cx);
            !field.is_recording() && field.value() != value
        };
        if is_stale {
            self.field
                .update(cx, |field, cx| field.set_value(value, cx));
        }
        cx.notify();
    }

    /// Whether the user chose the shortcut.
    pub fn is_chosen(&self) -> bool {
        self.chosen
    }

    fn bind(
        &mut self,
        shortcut: Option<Shortcut>,
        on_conflict: OnConflict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = (Services::global(cx).shortcuts).bind(&self.command, shortcut, on_conflict);
        self.finish(result, Wish::Bind, window, cx);
    }

    fn reset(&mut self, on_conflict: OnConflict, window: &mut Window, cx: &mut Context<Self>) {
        let result = (Services::global(cx).shortcuts).reset(&self.command, on_conflict);
        self.finish(result, Wish::Reset, window, cx);
    }

    fn finish(
        &mut self,
        result: Result<(), BindError>,
        wish: Wish,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        if self.conflict.take().is_some() {
            self.field.focus_handle(cx).focus(window, cx);
        }
        match result {
            Ok(()) => {}
            Err(BindError::Taken {
                shortcut,
                by,
                title,
            }) => self.ask(shortcut, by, title, wish, window, cx),
            Err(error) => self.error = Some(format!("Not changed: {error}.").into()),
        }
        let stored = Services::global(cx).shortcuts.of(&self.command);
        self.field.update(cx, |field, cx| {
            if field.value() != stored {
                field.set_value(stored, cx);
            }
        });
        cx.notify();
    }

    fn ask(
        &mut self,
        shortcut: Shortcut,
        by: BindingId,
        title: String,
        wish: Wish,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.conflict = Some(Conflict {
            shortcut,
            by,
            title,
            wish,
            focus,
        });
        cx.notify();
    }

    fn replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conflict) = &self.conflict else {
            return;
        };
        match conflict.wish {
            Wish::Bind => self.bind(Some(conflict.shortcut), OnConflict::Replace, window, cx),
            Wish::Reset => self.reset(OnConflict::Replace, window, cx),
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conflict.take().is_some() {
            self.field.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    /// The question about the keys that something else has.
    fn render_conflict(
        &self,
        conflict: &Conflict,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let keys = conflict.shortcut.display_for(Platform::current());
        let place = match &conflict.by {
            BindingId::Command(_) => None,
            BindingId::Owned { owner, .. } => Some(home(owner)),
        };
        let already = match conflict.wish {
            Wish::Bind => format!(
                "{keys} already belongs to \u{201c}{}\u{201d}.",
                conflict.title
            ),
            Wish::Reset => format!(
                "The default, {keys}, belongs to \u{201c}{}\u{201d} now.",
                conflict.title
            ),
        };
        let text = match place {
            None => format!("{already} Replace it, and that one is left without a shortcut."),
            Some(Some(page)) => format!("{already} Change it on the {} page first.", page.title),
            Some(None) => format!("{already} Change it there first."),
        };
        let main = match place {
            None => Some(
                labeled(Button::new("replace").primary(), "Replace")
                    .on_click(cx.listener(|this, _, window, cx| this.replace(window, cx))),
            ),
            Some(Some(page)) => Some(
                labeled(
                    Button::new("open-owner").outline(),
                    format!("Open {}", page.title),
                )
                .on_click(move |_, _, cx| {
                    Services::global(cx).request(Request::OpenPage(page.id.into()));
                }),
            ),
            Some(None) => None,
        };
        let has_main = main.is_some();
        let focus = conflict.focus.clone();
        let cancel = labeled(Button::new("cancel").ghost().small(), "Cancel")
            .when(!has_main, |this| this.track_focus(&focus))
            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)));
        question("conflict", text.into(), cx)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.cancel(window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(u(8.0))
                    .child(cancel)
                    .children(main.map(|main| main.small().track_focus(&conflict.focus))),
            )
    }
}

/// A line that asks something; its buttons are added as a child.
pub(super) fn question(
    id: &'static str,
    question: SharedString,
    cx: &App,
) -> impl InteractiveElement + ParentElement + Styled + IntoElement + use<> {
    let tokens = cx.tokens();
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(question.clone())
        .test_support()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_x(u(16.0))
        .gap_y(u(8.0))
        .px(u(ROW_INSET))
        .py(u(8.0))
        .rounded(px(radius::CONTROL))
        .bg(tokens.raised)
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .child(
            div()
                .flex_1()
                .min_w(u(200.0))
                .text_color(tokens.text)
                .child(question),
        )
}

/// The left side of a row: what the keys do, and below it what there is to say about them.
pub(super) fn describe(
    title: SharedString,
    description: SharedString,
    note: Option<Note>,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let narrow = is_narrow(window);
    let tokens = cx.tokens();
    let (quiet, below) = match note {
        // Below a description there is room for all of it.
        Some(note) if note.tone == Tone::Quiet && description.is_empty() => (Some(note.text), None),
        other => (None, other),
    };
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .child(
            // One line high: what has no room beside the title wraps to the second, out of sight.
            // A narrow page has no room to spare, so there everything gets its own lines.
            div()
                .flex()
                .map(|this| {
                    if narrow {
                        this.flex_col()
                    } else {
                        this.h(u(20.0)).overflow_hidden().flex_wrap()
                    }
                })
                .content_start()
                .gap_x(u(12.0))
                .child(
                    div()
                        .max_w_full()
                        .when(!narrow, |this| this.truncate())
                        .child(title),
                )
                .children(quiet.map(|quiet| {
                    let quiet = SharedString::from(quiet);
                    div()
                        .id("note")
                        .role(Role::Label)
                        .aria_label(quiet.clone())
                        .test_support()
                        .when(!narrow, |this| this.flex_1().min_w(u(96.0)).truncate())
                        .text_color(tokens.text_tertiary)
                        .child(quiet)
                })),
        )
        .when(!description.is_empty(), |this| {
            this.child(div().text_color(tokens.text_secondary).child(description))
        })
        .children(below.map(|below| {
            let words = SharedString::from(below.text);
            div()
                .id("note")
                .role(Role::Label)
                .aria_label(words.clone())
                .test_support()
                .text_color(match below.tone {
                    Tone::Broken => tokens.danger,
                    Tone::Notable => tokens.text_secondary,
                    Tone::Quiet => tokens.text_tertiary,
                })
                .child(words)
        }))
}

impl Focusable for Editor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.tokens().text_secondary;
        let error = (self.error.clone()).or_else(|| self.field.read(cx).error());
        let note = match error {
            Some(error) => Some(Note {
                tone: Tone::Broken,
                text: error.to_string(),
            }),
            None => self.note.clone(),
        };
        // Sentences need the whole width.
        let is_wordy = !self.description.is_empty()
            || (note.as_ref()).is_some_and(|note| note.tone != Tone::Quiet);
        let stacked = is_wordy && is_narrow(window);
        let conflict = (self.conflict.as_ref()).map(|conflict| self.render_conflict(conflict, cx));
        div()
            .id(SharedString::from(format!("command-{}", self.command)))
            .role(Role::ListItem)
            .aria_label(self.title.clone())
            .test_support()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .child(
                div()
                    .min_h(u(40.0))
                    .flex()
                    .items_center()
                    .when(stacked, |this| this.flex_col().items_start())
                    .gap(u(if stacked { 8.0 } else { 12.0 }))
                    .px(u(ROW_INSET))
                    .py(u(4.0))
                    .child(describe(
                        self.title.clone(),
                        self.description.clone(),
                        note,
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .when(stacked, |this| this.self_end())
                            .items_center()
                            .gap(u(4.0))
                            .when(self.chosen, |this| {
                                this.child(
                                    Button::new("reset")
                                        .ghost()
                                        .small()
                                        .icon(icon("rotate-ccw", 14.0, color))
                                        .tooltip("Reset to default")
                                        .accessibility_label(format!(
                                            "Reset the shortcut for {} to its default",
                                            self.title
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.reset(OnConflict::Refuse, window, cx);
                                        })),
                                )
                            })
                            .child(self.field.clone()),
                    ),
            )
            .children(conflict)
    }
}
