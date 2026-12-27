//! The row of a command: its shortcut, how that is doing, and what to do when the keys are taken.

use super::guide::labeled;
use super::health::{Note, Tone};
use super::is_narrow;
use crate::builtin_keys::{self, Replaced};
use crate::pages::{self, PageEntry};
use crate::services::{BindError, BindingId, OnConflict, Request, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EntryMenu as _, ListRow, MoreModifiers, ROW_INSET, ShortcutField, ShortcutFieldEvent,
    SteadyTooltip as _, does, icon, replaced_note,
};
use deck_core::command::CommandId;
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The page where the shortcuts of an owner are set. Owners are named after their page, except for
/// the voices, what belongs to the mixer or to the App Router, and radial menus.
pub(crate) fn home(owner: &str) -> Option<&'static PageEntry> {
    pages::find(owner).or_else(|| match owner {
        "voices" | "voice" => pages::find("voice_changer"),
        "routing" => pages::find("app_router"),
        "effects" | "audio" => pages::find("mixer"),
        "radial" => pages::find("radial_menus"),
        _ => None,
    })
}

const RESET: &str = "Reset to default";

/// What an [`Editor`] tells the page.
pub(super) enum EditorEvent {
    /// Its field got the keyboard.
    Focused,
    /// It has the keyboard and something new to say, which may take more room.
    Grown,
    /// The keyboard went somewhere else.
    Left,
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

/// Who has the keys that a [`Conflict`] is about, compared with what it says.
enum Holder {
    Same,
    Another,
    Nobody,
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
    /// Whether the row shows the option below the shortcut. The user opens it, or a new shortcut does: a row
    /// that grew with the keyboard would move the others away under the pointer.
    is_open: bool,
    error: Option<SharedString>,
    /// Around the field and all buttons of the row.
    scope: FocusHandle,
    window: AnyWindowHandle,
    _focus: [Subscription; 2],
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
            let field = field.read(cx);
            if field.is_recording() {
                this.conflict = None;
                this.error = None;
                cx.emit(EditorEvent::Grown);
            }
            cx.notify();
        })
        .detach();
        let scope = cx.focus_handle();
        let focus = [
            cx.on_focus(&field.focus_handle(cx), window, |_, _, cx| {
                cx.emit(EditorEvent::Focused);
            }),
            cx.on_focus_out(&scope, window, |_, _, _, cx| cx.emit(EditorEvent::Left)),
        ];
        Self {
            command,
            title,
            description: SharedString::default(),
            field,
            note: None,
            chosen: false,
            conflict: None,
            is_open: false,
            error: None,
            scope,
            window: window.window_handle(),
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
        if matches!(self.look_up_holder(cx), Some(Holder::Nobody)) {
            // The question has answered itself.
            self.drop_conflict(cx);
            let (scope, field) = (self.scope.clone(), self.field.focus_handle(cx));
            let window = self.window;
            cx.defer(move |cx| {
                // Fails only while the window is being closed.
                let _ = window.update(cx, |_, window, cx| {
                    if scope.contains_focused(window, cx) {
                        field.focus(window, cx);
                    }
                });
            });
        }
        cx.notify();
    }

    /// Whether the keyboard is somewhere in this row.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.scope.contains_focused(window, cx)
    }

    /// Lets the question name whoever has the keys now.
    fn look_up_holder(&mut self, cx: &App) -> Option<Holder> {
        let conflict = self.conflict.as_mut()?;
        let own = BindingId::Command(self.command.clone());
        let holder = (Services::global(cx).shortcuts).taken_by(conflict.shortcut, Some(&own));
        Some(match holder {
            None => Holder::Nobody,
            Some(holder) => {
                let is_same = holder.id == conflict.by;
                conflict.by = holder.id;
                conflict.title = holder.title;
                if is_same {
                    Holder::Same
                } else {
                    Holder::Another
                }
            }
        })
    }

    /// Takes the question back. False if there was none.
    fn drop_conflict(&mut self, cx: &mut Context<Self>) -> bool {
        let had_one = self.conflict.take().is_some();
        if had_one {
            (self.field).update(cx, |field, cx| field.show_pending(None, cx));
        }
        had_one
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
        if result.is_ok() {
            self.is_open = true;
            cx.emit(EditorEvent::Grown);
        }
        self.finish(result, Wish::Bind, window, cx);
    }

    /// Whether there is a button that brings the default back.
    fn can_reset(&self, cx: &App) -> bool {
        self.chosen && self.conflict.is_none() && !self.field.read(cx).is_recording()
    }

    /// What can be done with the row, as with its buttons. While it asks something there is no menu.
    fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let editor = this.read(cx);
        if editor.conflict.is_some() {
            return menu;
        }
        let mut menu = ShortcutField::menu(&editor.field, menu, cx);
        if editor.offered(cx).is_some() {
            let options = PopupMenuItem::new(editor.options_label());
            menu = menu.item(does(this, options, |this, _, cx| this.toggle_options(cx)));
        }
        if !editor.can_reset(cx) {
            return menu;
        }
        let reset = PopupMenuItem::new(RESET);
        menu.separator().item(does(this, reset, |this, window, cx| {
            this.reset(OnConflict::Refuse, window, cx);
        }))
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
        self.drop_conflict(cx);
        // The button that was pressed may be gone after this, with the keyboard.
        self.field.focus_handle(cx).focus(window, cx);
        match result {
            Ok(()) => {}
            Err(BindError::Taken {
                shortcut,
                by,
                title,
            }) => self.ask(shortcut, by, title, wish, window, cx),
            Err(error) => {
                self.error = Some(format!("Not changed: {error}.").into());
                cx.emit(EditorEvent::Grown);
            }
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
        (self.field).update(cx, |field, cx| field.show_pending(Some(shortcut), cx));
        cx.emit(EditorEvent::Grown);
        cx.notify();
    }

    fn replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.look_up_holder(cx), Some(Holder::Another)) {
            // The user agreed to take them from someone else.
            cx.notify();
            return;
        }
        let Some(conflict) = &self.conflict else {
            return;
        };
        match conflict.wish {
            Wish::Bind => self.bind(Some(conflict.shortcut), OnConflict::Replace, window, cx),
            Wish::Reset => self.reset(OnConflict::Replace, window, cx),
        }
    }

    /// The option to work with more modifiers held, if there is one for the shortcut that the row shows.
    /// While it asks something or records there is none.
    fn offered(&self, cx: &App) -> Option<MoreModifiers> {
        if self.conflict.is_some() || self.field.read(cx).is_recording() {
            return None;
        }
        let own = BindingId::Command(self.command.clone());
        let is_on = (Services::global(cx).shortcuts).has_more_modifiers(&self.command);
        let shortcut = self.field.read(cx).value();
        MoreModifiers::of(&own, shortcut, is_on, cx)
    }

    /// What the button and the menu call showing the option, or hiding it.
    fn options_label(&self) -> &'static str {
        match self.is_open {
            true => "Hide the option",
            false => "More modifiers",
        }
    }

    fn toggle_options(&mut self, cx: &mut Context<Self>) {
        self.is_open = !self.is_open;
        cx.emit(EditorEvent::Grown);
        cx.notify();
    }

    /// The option with what it does.
    fn more_modifiers(&self, cx: &mut Context<Self>) -> Option<MoreModifiers> {
        Some(
            self.offered(cx)?
                .on_change(cx.listener(|this, on: &bool, _, cx| {
                    let shortcuts = &Services::global(cx).shortcuts;
                    let result = shortcuts.set_more_modifiers(&this.command, *on);
                    this.error =
                        (result.err()).map(|error| format!("Not changed: {error}.").into());
                    cx.notify();
                })),
        )
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drop_conflict(cx) {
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
        let holder = &conflict.title;
        let used = match conflict.wish {
            Wish::Bind => format!("{keys} is used by \u{201c}{holder}\u{201d}."),
            Wish::Reset => {
                format!("The default, {keys}, is used by \u{201c}{holder}\u{201d} now.")
            }
        };
        let text = match place {
            None => format!(
                "{used} Use it for \u{201c}{}\u{201d} instead? \u{201c}{holder}\u{201d} will have \
                 no shortcut.",
                self.title
            ),
            Some(Some(page)) => format!("{used} Change it on the {} page first.", page.title),
            Some(None) => format!("{used} Change it there first."),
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

/// A line that asks something; its buttons are added as a child. The background is up to the
/// caller.
pub(super) fn question(
    id: &'static str,
    question: SharedString,
    cx: &App,
) -> impl InteractiveElement + ParentElement + Styled + IntoElement + use<> {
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
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .child(
            div()
                .flex_1()
                .min_w(u(200.0))
                .text_color(cx.tokens().text)
                .child(question),
        )
}

/// The width of the longest status that has a place of its own, in design pixels.
const STATUS: f32 = 88.0;
/// The room for the controls at the right end, in design pixels: a field with four keys and the three
/// buttons beside it. With it, the statuses of all rows start on the same line.
const CONTROLS: f32 = 240.0;
/// What the text of a row needs on a narrow page before the controls go below it, in design pixels.
const LEAST_TEXT: f32 = 160.0;
/// The same for a row with sentences.
const LEAST_SENTENCE: f32 = 260.0;
/// The number of characters from which a title may not fit.
const LONG_TITLE: usize = 32;

/// A row: what the keys do, what there is to say about them, what they replace in this application,
/// and the controls. Where the controls
/// do not fit beside the text, they have a line of their own.
pub(super) fn line(
    title: SharedString,
    description: SharedString,
    note: Option<Note>,
    replaced: Option<Replaced>,
    controls: impl IntoElement,
    window: &Window,
    cx: &App,
) -> Div {
    let narrow = is_narrow(window);
    let tokens = cx.tokens();
    // A word or two has its place before the controls; sentences go below the title.
    let is_beside = |note: &Note| match note.tone {
        Tone::Quiet => note.text.len() <= "Being set up\u{2026}".len(),
        Tone::Hint => !narrow,
        _ => false,
    };
    let (status, below) = match note {
        Some(note) if description.is_empty() && is_beside(&note) => (Some(note), None),
        other => (None, other),
    };
    let is_wordy = !description.is_empty() || below.is_some() || replaced.is_some();
    let plain = description.is_empty();
    let is_long = title.chars().count() > LONG_TITLE;
    let status = status.map(|note| {
        let is_hint = note.tone == Tone::Hint;
        said(note, cx)
            .when(!is_hint, |this| this.w(u(STATUS)))
            .map(|this| {
                if narrow {
                    this.flex_grow_1().flex_shrink_0()
                } else {
                    this.flex_none()
                }
            })
    });
    div()
        .min_h(u(ListRow::HEIGHT))
        .flex()
        .items_center()
        .when(narrow, |this| this.flex_wrap())
        .gap_x(u(12.0))
        .gap_y(u(4.0))
        .px(u(ROW_INSET))
        .py(u(4.0))
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .child(
            div()
                // All of the room, unless the controls are alone on their line.
                .flex_basis(px(0.0))
                .flex_grow(1000.0)
                .flex_shrink_1()
                .map(|this| match (narrow, is_wordy) {
                    (false, _) => this.min_w_0(),
                    (true, false) => this.min_w(u(LEAST_TEXT)),
                    (true, true) => this.min_w(u(LEAST_SENTENCE)),
                })
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("title")
                        .max_w_full()
                        .map(|this| {
                            if narrow {
                                this.line_clamp(2).text_ellipsis()
                            } else {
                                this.truncate()
                            }
                        })
                        .when(is_long, |this| {
                            let title = title.clone();
                            this.steady_tooltip(move |window, cx| {
                                Tooltip::new(title.clone()).build(window, cx)
                            })
                        })
                        .child(title),
                )
                .when(!plain, |this| {
                    this.child(div().text_color(tokens.text_secondary).child(description))
                })
                .children(below.map(|below| said(below, cx)))
                .children(replaced.map(|replaced| replaced_note(replaced, cx))),
        )
        .child(
            div()
                .flex()
                .flex_grow_1()
                .flex_shrink_0()
                .max_w_full()
                .items_center()
                .justify_end()
                // Very long keys push the status to a line of its own.
                .when(narrow, |this| this.flex_wrap())
                .gap_x(u(12.0))
                .children(status)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .max_w_full()
                        .when(!narrow && plain, |this| this.min_w(u(CONTROLS)))
                        .items_center()
                        .justify_end()
                        .gap(u(4.0))
                        .child(controls),
                ),
        )
}

/// What there is to say about a shortcut. The tooltip has what the text leaves out.
fn said(note: Note, cx: &App) -> impl Styled + IntoElement + use<> {
    let tokens = cx.tokens();
    let full = SharedString::from(note.full().to_owned());
    let has_more = note.detail.is_some() && note.full() != note.text;
    let color = match note.tone {
        Tone::Error => tokens.danger,
        Tone::Broken | Tone::Notable => tokens.text_secondary,
        Tone::Quiet | Tone::Hint => tokens.text_tertiary,
    };
    div()
        .id("note")
        .role(Role::Label)
        .aria_label(full.clone())
        .test_support()
        .flex()
        .items_start()
        .gap(u(6.0))
        .text_color(color)
        // As in the diagnostics.
        .when(note.tone == Tone::Broken, |this| {
            this.child(
                div()
                    .flex_none()
                    .pt(u(3.0))
                    .child(icon("triangle-alert", 14.0, color)),
            )
        })
        .child(div().min_w_0().child(SharedString::from(note.text)))
        .when(has_more, |this| {
            this.steady_tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        })
}

impl Focusable for Editor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.tokens().text_secondary;
        let (raised, hovered) = (cx.tokens().raised, cx.tokens().hovered);
        let field = self.field.read(cx);
        let error = (self.error.clone()).or_else(|| field.error());
        let is_recording = field.is_recording();
        let note = match (error, field.hint()) {
            (Some(error), _) => Some(Note::new(Tone::Error, error.to_string())),
            (None, Some(hint)) => Some(Note::new(Tone::Hint, hint)),
            (None, None) => self.note.clone(),
        };
        // The keys shown while asking are not in use.
        let note = note.filter(|_| self.conflict.is_none());
        let conflict = (self.conflict.as_ref()).map(|conflict| self.render_conflict(conflict, cx));
        let is_asking = conflict.is_some();
        // Keys that are being chosen replace nothing yet.
        let replaced = (!is_asking && !is_recording)
            .then(|| builtin_keys::replaced_by(&BindingId::Command(self.command.clone()), cx))
            .flatten();
        let more = self.more_modifiers(cx);
        let open = self.options_label();
        let sign = match self.is_open {
            true => "chevron-up",
            false => "chevron-down",
        };
        let controls = div()
            .flex()
            .items_center()
            .gap(u(4.0))
            .when(more.is_some(), |this| {
                this.child(
                    Button::new("options")
                        .ghost()
                        .small()
                        .icon(icon(sign, 14.0, color))
                        .tooltip(open)
                        .accessibility_label(format!("{open} for {}", self.title))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_options(cx))),
                )
            })
            .when(self.can_reset(cx), |this| {
                this.child(
                    Button::new("reset")
                        .ghost()
                        .small()
                        .icon(icon("rotate-ccw", 14.0, color))
                        .tooltip(RESET)
                        .accessibility_label(format!(
                            "Reset the shortcut for {} to its default",
                            self.title
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reset(OnConflict::Refuse, window, cx);
                        })),
                )
            })
            .child(self.field.clone());
        let more = more.filter(|_| self.is_open).map(|more| {
            div()
                .px(u(ROW_INSET))
                .pb(u(8.0))
                .text_size(u(text::BODY))
                .child(more)
        });
        let line = line(
            self.title.clone(),
            self.description.clone(),
            note,
            replaced,
            controls,
            window,
            cx,
        );
        // The row and its question are one block, apart from the next row.
        div().when(is_asking, |this| this.pb(u(8.0))).child(
            div()
                .id(SharedString::from(format!("command-{}", self.command)))
                .role(Role::ListItem)
                .aria_label(self.title.clone())
                .test_support()
                .track_focus(&self.scope)
                .group(ShortcutField::ROW)
                .flex()
                .flex_col()
                .rounded(px(radius::CONTROL))
                .map(|this| {
                    if is_asking {
                        this.bg(raised)
                    } else {
                        this.hover(|style| style.bg(hovered))
                    }
                })
                .child(line)
                .children(more)
                .children(conflict)
                .entry_menu_of(
                    cx.weak_entity(),
                    None,
                    |_, _, _| {},
                    |this, menu, _, cx| Self::menu(this, menu, cx),
                ),
        )
    }
}
