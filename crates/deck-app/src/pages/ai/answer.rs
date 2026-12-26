//! The answer to a question from the palette, inside the palette.

use super::choose::{self, Kind};
use super::failure::Fix;
use super::hub::{Hub, Place, hub};
use super::parts::{above, quiet};
use super::picker::{Picker, PickerEvent};
use super::session::{Session, SessionEvent};
use super::thread::{ThreadEvent, ThreadView};
use crate::builtin_keys;
use crate::palette::{Outcome, SubView};
use crate::services::{Prompt, Request, Services};
use crate::theme::{ActiveTokens as _, design_width, text, u};
use crate::ui::{ActionTooltip as _, DISABLED, Keycaps, icon};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

actions!(
    ai_answer,
    [
        /// Copies the answer.
        Copy,
        /// Opens the conversation in the AI page.
        Continue,
        /// Asks again.
        Retry,
        /// Asks another provider.
        RetryWith,
        /// Scrolls up a little.
        LineUp,
        /// Scrolls down a little.
        LineDown,
        /// Scrolls up by most of the view.
        PageUp,
        /// Scrolls down by most of the view.
        PageDown,
        /// Ends the answer, or closes the list of providers.
        Leave
    ]
);

const CONTEXT: &str = "AiAnswer";
/// Below this width of the window, in design pixels, the buttons are without their keys.
const KEYS_FROM: f32 = 640.0;

pub(super) fn install(cx: &mut App) {
    let here = Some(CONTEXT);
    cx.bind_keys([
        builtin_keys::COPY_ANSWER.bind(Copy, here, cx),
        builtin_keys::CONTINUE_IN_AI.bind(Continue, here, cx),
        KeyBinding::new("enter", Continue, here),
        builtin_keys::ASK_AGAIN.bind(Retry, here, cx),
        builtin_keys::ASK_ANOTHER.bind(RetryWith, here, cx),
        KeyBinding::new("up", LineUp, here),
        KeyBinding::new("down", LineDown, here),
        KeyBinding::new("pageup", PageUp, here),
        KeyBinding::new("pagedown", PageDown, here),
        KeyBinding::new("space", PageDown, here),
        KeyBinding::new("escape", Leave, here),
    ]);
    crate::palette::set_ask_handler(ask, cx);
    // The bar of the view says all that the one of the palette would.
    crate::palette::has_own_footer::<AnswerView>(cx);
}

/// Answers a question of the palette in a view of its own. One that is not to be sent yet goes to
/// the page.
pub fn ask(prompt: Prompt, _: &mut Window, cx: &mut App) -> Outcome {
    if !prompt.submit || prompt.text.trim().is_empty() {
        Services::global(cx).ai.ask(prompt);
        return Outcome::Hide;
    }
    let hub = hub(cx);
    let title = prompt.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let session = hub.update(cx, |hub, cx| hub.aside(cx));
    session.update(cx, |session, cx| session.send(&prompt.text, cx));
    let view = cx.new(|cx| AnswerView::new(hub, session, cx));
    let focus = view.read(cx).focus.clone();
    Outcome::Push(SubView {
        title: title.into(),
        view: view.into(),
        focus: Some(focus),
    })
}

/// See the module.
pub struct AnswerView {
    hub: Entity<Hub>,
    session: Entity<Session>,
    thread: Entity<ThreadView>,
    picker: Option<Entity<Picker>>,
    focus: FocusHandle,
    /// The page goes on with the conversation.
    carried_over: bool,
    copied: Option<Task<()>>,
}

impl AnswerView {
    fn new(hub: Entity<Hub>, session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let thread = cx.new(|cx| ThreadView::new(session.clone(), true, cx));
        cx.subscribe(&thread, |this, _, event, cx| match event {
            ThreadEvent::Edit => this.carry_over(cx),
            ThreadEvent::Fix(Fix::Provider(id)) => this.providers(Some(id.clone()), cx),
            ThreadEvent::Fix(Fix::NewChat) => this.carry_over(cx),
            ThreadEvent::Fix(_) => this.providers(None, cx),
        })
        .detach();
        cx.subscribe(&session, |_, _, event, cx| {
            if matches!(event, SessionEvent::Rows { .. } | SessionEvent::Details) {
                cx.notify();
            }
        })
        .detach();
        cx.observe(&hub, |this, hub, cx| {
            if let Some(picker) = &this.picker {
                choose::refresh(Kind::Provider, picker, &hub, &this.session, cx);
            }
            cx.notify();
        })
        .detach();
        // Nobody would see the rest. What there is of it is in the list of conversations.
        cx.on_release(|this, cx| {
            if !this.carried_over {
                this.session.update(cx, |session, cx| session.stop(cx));
            }
        })
        .detach();
        Self {
            hub,
            session,
            thread,
            picker: None,
            focus: cx.focus_handle(),
            carried_over: false,
            copied: None,
        }
    }

    /// Goes on in the AI page, also with an answer that is still arriving.
    fn carry_over(&mut self, cx: &mut Context<Self>) {
        self.carried_over = true;
        let session = self.session.clone();
        self.hub.update(cx, |hub, cx| hub.show(session, cx));
        self.leave_for_page(cx);
    }

    fn providers(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.carried_over = true;
        let session = self.session.clone();
        self.hub.update(cx, |hub, cx| {
            hub.show(session, cx);
            hub.go(Place::Providers(id), cx);
        });
        self.leave_for_page(cx);
    }

    fn leave_for_page(&self, cx: &App) {
        let services = Services::global(cx);
        services.request(Request::OpenPage("ai".into()));
        services.request(Request::HidePalette);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(answer) = self.session.read(cx).last_answer().map(str::to_owned) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(answer));
        self.copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        // Without the service there is nobody to ask.
        if self.hub.read(cx).problem().is_some() {
            return;
        }
        self.session.update(cx, |session, cx| session.retry(cx));
    }

    fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            self.close_picker(window, cx);
            return;
        }
        if self.hub.read(cx).problem().is_some() {
            return;
        }
        let picker = choose::open(Kind::Provider, &self.hub, &self.session, window, cx);
        cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            if let PickerEvent::Picked(id) = event {
                let id = id.to_string();
                if choose::apply(Kind::Provider, &id, &this.hub, &this.session, cx) {
                    this.retry(cx);
                } else {
                    this.providers(Some(id), cx);
                }
            }
            this.close_picker(window, cx);
        })
        .detach();
        self.picker = Some(picker);
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            self.close_picker(window, cx);
        } else if !self.session.update(cx, |session, cx| session.stop(cx)) {
            // The palette goes back.
            cx.propagate();
        }
    }

    fn scroll(&self, distance: f32, window: &Window, cx: &mut Context<Self>) {
        self.thread
            .update(cx, |thread, cx| thread.scroll_by(distance, window, cx));
    }
}

impl Render for AnswerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let answering = session.is_answering();
        let has_answer = session.last_answer().is_some();
        let works = self.hub.read(cx).problem().is_none();
        let (provider, _) = choose::labels(self.hub.read(cx), session);
        let keys = design_width(window) >= KEYS_FROM;
        let tokens = cx.tokens();
        // The Kit dims the label of a button that is off, and not what else is in it.
        let key = |keys_text: &str, on: bool| {
            keys.then(|| {
                div()
                    .when(!on, |this| this.opacity(DISABLED))
                    .child(Keycaps::parse(keys_text))
            })
        };
        div()
            .id("ai-answer")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Continue, window, cx| {
                // A focused button has its own use for Enter and Space.
                if this.focus.is_focused(window) {
                    this.carry_over(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Retry, _, cx| this.retry(cx)))
            .on_action(cx.listener(|this, _: &RetryWith, window, cx| {
                this.toggle_picker(window, cx);
            }))
            .on_action(cx.listener(|this, _: &LineUp, window, cx| this.scroll(-60.0, window, cx)))
            .on_action(cx.listener(|this, _: &LineDown, window, cx| this.scroll(60.0, window, cx)))
            .on_action(cx.listener(|this, _: &PageUp, window, cx| this.scroll(-300.0, window, cx)))
            .on_action(cx.listener(|this, _: &PageDown, window, cx| {
                if this.focus.is_focused(window) {
                    this.scroll(300.0, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Leave, window, cx| this.leave(window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(div().flex_1().min_h_0().child(self.thread.clone()))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .h(u(40.0))
                    .px(u(8.0))
                    .border_t_1()
                    .border_color(tokens.separator)
                    .child(
                        div()
                            .relative()
                            .min_w_0()
                            .when_some(self.picker.as_ref(), |this, picker| {
                                let opener = picker.read(cx).opener();
                                this.on_prepaint(move |bounds, _, _| opener.set(bounds))
                                    .child(above(picker))
                            })
                            .child(
                                quiet("answer-provider", provider)
                                    .dropdown_caret(true)
                                    .when(works, |this| this.text_color(tokens.text_secondary))
                                    .disabled(!works)
                                    .tooltip_with_keys(
                                        "Ask another provider",
                                        &RetryWith,
                                        CONTEXT,
                                        cx,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_picker(window, cx);
                                    })),
                            ),
                    )
                    .child(div().flex_1())
                    .child(if answering {
                        quiet("answer-stop", "Stop")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.session.update(cx, |session, cx| session.stop(cx));
                            }))
                            .children(key("Escape", true))
                    } else {
                        quiet("answer-retry", "Ask again")
                            .disabled(!works)
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx)))
                            .children(key(builtin_keys::ASK_AGAIN.keys, works))
                    })
                    .child(
                        quiet(
                            "answer-copy",
                            if self.copied.is_some() {
                                "Copied"
                            } else {
                                "Copy"
                            },
                        )
                        .when(self.copied.is_some(), |this| {
                            this.icon(icon("check", 14.0, tokens.accent_text))
                        })
                        .disabled(!has_answer)
                        .on_click(cx.listener(|this, _, _, cx| this.copy(cx)))
                        .children(key(builtin_keys::COPY_ANSWER.keys, has_answer)),
                    )
                    .child(
                        quiet("answer-continue", "Continue in AI")
                            .on_click(cx.listener(|this, _, _, cx| this.carry_over(cx)))
                            .children(key("Enter", true)),
                    ),
            )
    }
}
