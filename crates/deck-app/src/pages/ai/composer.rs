//! The field for a question, and the bar below it: who answers, with which model, send and stop.

use super::choose::{self, Kind};
use super::hub::Hub;
use super::parts::{above, is_cut, labeled, quiet};
use super::picker::{Picker, PickerEvent};
use super::session::{Session, SessionEvent};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::icon;
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

actions!(
    ai_composer,
    [
        /// Edits the last question, if nothing is typed.
        EditLast,
        /// Ends the answer, or what else is going on.
        Leave
    ]
);

const CONTEXT: &str = "AiComposer";

pub(super) fn bind_keys(cx: &mut App) {
    let field = Some("AiComposer > Input");
    cx.bind_keys([
        KeyBinding::new("up", EditLast, field),
        KeyBinding::new("escape", Leave, field),
        KeyBinding::new("escape", Leave, Some(CONTEXT)),
    ]);
}

/// See the module.
pub struct Composer {
    hub: Entity<Hub>,
    session: Entity<Session>,
    field: Entity<TextareaState>,
    /// What was typed before the last question took its place to be edited.
    editing: Option<SharedString>,
    picker: Option<(Kind, Entity<Picker>)>,
    /// What the empty field says.
    asks: SharedString,
    _follow: Subscription,
}

impl Composer {
    /// The field for this conversation.
    pub fn new(
        hub: Entity<Hub>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = session.read(cx).draft().clone();
        let field = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder(placeholder(&hub, &session, cx));
            field.set_value(draft, window, cx);
            field
        });
        cx.subscribe_in(
            &field,
            window,
            |this, field, event, window, cx| match event {
                InputEvent::Change => {
                    let typed = field.read(cx).value();
                    if this.editing.is_none() {
                        this.session
                            .update(cx, |session, _| session.note_draft(typed));
                    }
                    cx.notify();
                }
                // Shift and Enter begins a line.
                InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
                _ => {}
            },
        )
        .detach();
        cx.observe_in(&hub, window, |this, hub, window, cx| {
            if let Some((kind, picker)) = &this.picker {
                choose::refresh(*kind, picker, &hub, &this.session, cx);
            }
            this.name_who_answers(window, cx);
            cx.notify();
        })
        .detach();
        let follow = Self::follow(&session, window, cx);
        Self {
            hub,
            session,
            field,
            editing: None,
            picker: None,
            asks: SharedString::default(),
            _follow: follow,
        }
    }

    fn follow(
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            session,
            window,
            |this, session, event, window, cx| match event {
                SessionEvent::Details => {
                    let draft = session.read(cx).draft().clone();
                    if this.editing.is_none() && this.field.read(cx).value() != draft {
                        this.set_text(draft, window, cx);
                    }
                    this.name_who_answers(window, cx);
                    cx.notify();
                }
                SessionEvent::Rows { .. } => cx.notify(),
                _ => {}
            },
        )
    }

    /// Turns to another conversation, and to what was typed there.
    pub fn set_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing = None;
        self.picker = None;
        self._follow = Self::follow(&session, window, cx);
        self.session = session;
        let draft = self.session.read(cx).draft().clone();
        self.set_text(draft, window, cx);
        self.name_who_answers(window, cx);
        cx.notify();
    }

    fn name_who_answers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = placeholder(&self.hub, &self.session, cx);
        if self.asks != text {
            self.asks = text.clone();
            self.field
                .update(cx, |field, cx| field.set_placeholder(text, window, cx));
        }
    }

    fn set_text(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.field
            .update(cx, |field, cx| field.set_value(text, window, cx));
    }

    /// What gets the keyboard.
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }

    /// Puts the cursor into the field.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.focus(window, cx));
    }

    /// Whether the last question is being edited.
    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Takes the last question back into the field.
    pub fn edit_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some(question) = session.last_question() else {
            return;
        };
        let question = session.turns()[question].message.content.clone();
        if self.editing.is_none() {
            self.editing = Some(self.field.read(cx).value());
        }
        self.set_text(question.into(), window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    fn stop_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = self.editing.take() {
            self.set_text(draft, window, cx);
            cx.notify();
        }
    }

    /// Asks what is in the field.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.field.read(cx).value();
        let editing = self.editing.is_some();
        let sent = self.session.update(cx, |session, cx| {
            if editing {
                session.resend(&typed, cx)
            } else {
                session.send(&typed, cx)
            }
        });
        if sent {
            let draft = self.editing.take().unwrap_or_default();
            // Asking emptied the draft; without this, the news of it would empty the field.
            self.session
                .update(cx, |session, _| session.note_draft(draft.clone()));
            self.set_text(draft, window, cx);
            cx.notify();
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            self.close_picker(window, cx);
        } else if self.editing.is_some() {
            self.stop_editing(window, cx);
        } else if !self.session.update(cx, |session, cx| session.stop(cx)) {
            cx.propagate();
        }
    }

    /// Opens the list of providers or models, or closes it.
    pub fn toggle_picker(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.as_ref().is_some_and(|(open, _)| *open == kind) {
            self.close_picker(window, cx);
            return;
        }
        let picker = choose::open(kind, &self.hub, &self.session, window, cx);
        cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
            if let PickerEvent::Picked(id) = event {
                let id = id.clone();
                choose::apply(kind, &id, &this.hub, &this.session, cx);
            }
            this.close_picker(window, cx);
        })
        .detach();
        self.picker = Some((kind, picker));
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.focus(window, cx);
            cx.notify();
        }
    }

    fn picker_button(
        &self,
        kind: Kind,
        label: SharedString,
        enabled: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        // The name of a provider is short, and says more than a part of it. A model gets the rest.
        let (id, name, widest) = match kind {
            Kind::Provider => ("ai-provider", "Provider", 160.0_f32),
            Kind::Model => ("ai-model", "Model", 320.0),
        };
        let bar = (page_width(window) - 2.0 * 20.0).min(720.0);
        let room = match kind {
            Kind::Provider => widest,
            // Beside a provider with the widest name and the button to send.
            Kind::Model => widest.min(bar - 160.0 - 48.0),
        };
        // The padding, the gap and the arrow.
        let cut = is_cut(&label, room - 34.0, window);
        let whole = label.clone();
        let open = self.picker.as_ref().filter(|(open, _)| *open == kind);
        let (hovered, pressed, ring) = (tokens.hovered, tokens.pressed, tokens.accent);
        div()
            .relative()
            .map(|this| match kind {
                Kind::Provider => this.flex_none(),
                Kind::Model => this.flex_initial().min_w_0(),
            })
            .when_some(open, |this, (_, picker)| {
                let opener = picker.read(cx).opener();
                this.on_prepaint(move |bounds, _, _| opener.set(bounds))
                    .child(above(picker))
            })
            .child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(format!("{name}: {label}"))
                    .aria_expanded(open.is_some())
                    .aria_disabled(!enabled)
                    .test_support()
                    .h(u(28.0))
                    .max_w(u(widest))
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .px(u(8.0))
                    .rounded(px(radius::CONTROL))
                    .border_1()
                    .border_color(ring.opacity(0.0))
                    .text_color(tokens.text_secondary)
                    .when(open.is_some(), |this| this.bg(pressed))
                    .when(!enabled, |this| this.opacity(crate::ui::DISABLED))
                    .child(div().min_w_0().truncate().child(label))
                    .child(icon("chevron-down", 12.0, tokens.text_tertiary).flex_none())
                    .when(cut, |this| {
                        this.steady_tooltip(move |window, cx| {
                            Tooltip::new(whole.clone()).build(window, cx)
                        })
                    })
                    .when(enabled, |this| {
                        this.tab_index(0)
                            .hover(|style| style.bg(hovered))
                            .active(|style| style.bg(pressed))
                            .focus_visible(|style| style.border_color(ring))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_picker(kind, window, cx);
                            }))
                    }),
            )
    }
}

fn placeholder(hub: &Entity<Hub>, session: &Entity<Session>, cx: &App) -> SharedString {
    match choose::provider_name(hub.read(cx), session.read(cx)) {
        Some(name) => format!("Ask {name}").into(),
        None => "Ask a question".into(),
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (provider, model) = choose::labels(self.hub.read(cx), self.session.read(cx));
        let session = self.session.read(cx);
        let answering = session.is_answering();
        let enabled = self.hub.read(cx).problem().is_none()
            && !session.is_loading()
            && !session.is_unreadable();
        let empty = self.field.read(cx).value().trim().is_empty();
        let focused = enabled && self.focus_handle(cx).is_focused(window);
        let provider = self.picker_button(Kind::Provider, provider, enabled, window, cx);
        // There is none to choose without a provider.
        let model = (!model.is_empty())
            .then(|| self.picker_button(Kind::Model, model, enabled, window, cx));
        let tokens = cx.tokens();
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &EditLast, window, cx| {
                if this.field.read(cx).value().is_empty() && !this.is_editing() {
                    this.edit_last(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Leave, window, cx| this.leave(window, cx)))
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(if focused {
                tokens.accent
            } else {
                tokens.outline
            })
            .bg(tokens.raised)
            .text_size(u(text::BODY))
            .when(self.editing.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(u(8.0))
                        .line_height(u(24.0))
                        .pl(u(12.0))
                        .pr(u(6.0))
                        .pt(u(4.0))
                        .text_color(tokens.text_secondary)
                        .child(div().h(u(24.0)).flex().items_center().child(icon(
                            "pencil",
                            14.0,
                            tokens.text_tertiary,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child("Editing: replaces the last answer"),
                        )
                        .child(quiet("ai-cancel-edit", "Cancel").on_click(cx.listener(
                            |this, _, window, cx| {
                                this.stop_editing(window, cx);
                                this.focus(window, cx);
                            },
                        ))),
                )
            })
            .child(
                div().px(u(4.0)).pt(u(4.0)).child(
                    Textarea::new(&self.field)
                        .appearance(false)
                        .bordered(false)
                        .disabled(!enabled)
                        .aria_label("Question")
                        .accessibility_id("ai-question")
                        .text_size(u(text::BODY)),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .px(u(6.0))
                    .pb(u(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(u(4.0))
                            .child(provider)
                            .children(model),
                    )
                    .child(if answering {
                        labeled("ai-stop", "Stop")
                            .icon(icon("square", 12.0, tokens.text))
                            .tooltip("Stop the answer (Escape)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.session.update(cx, |session, cx| session.stop(cx));
                            }))
                    } else {
                        // Without a text there is nothing to draw the eye to.
                        let ready = !empty && enabled;
                        let color = if ready {
                            tokens.on_accent
                        } else {
                            tokens.text_tertiary
                        };
                        Button::new("ai-send")
                            .map(|this| {
                                if ready {
                                    this.primary()
                                } else {
                                    this.outline()
                                }
                            })
                            .small()
                            .icon(icon("arrow-up", 14.0, color))
                            .tooltip("Send (Enter)")
                            .accessibility_label("Send")
                            .disabled(!ready)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                    }),
            )
    }
}
