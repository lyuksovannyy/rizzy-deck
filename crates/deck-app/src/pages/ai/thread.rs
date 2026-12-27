//! The messages of a conversation.
//!
//! Only the rows on the screen exist, and every text keeps its parsed form. While an answer arrives
//! its new words go to its own text alone, so a long conversation costs no more than a short one.

use super::failure::Fix;
use super::parts::{CopyButton, icon_button, labeled};
use super::session::{Live, Note, Session, SessionEvent, Tail, Tool};
use crate::services::Services;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ActionTooltip as _, EntryMenu as _, does, icon};
use deck_ai::{Role as Speaker, ToolStatus, Turn, Usage};
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::SelectableText;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::{TextView, TextViewState, TextViewStyle};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};

/// The widest a line of an answer gets, in design pixels.
const COLUMN: f32 = 720.0;
const LINE: f32 = 20.0;

const EDIT: &str = "Edit question";
const COPY: &str = "Copy answer";
const AGAIN: &str = "Ask again";

/// What can be done with a question or an answer, as with the buttons beside it. In the palette there
/// are none.
fn turn_menu(menu: PopupMenu, thread: &Entity<ThreadView>, row: usize, cx: &App) -> PopupMenu {
    let this = thread.read(cx);
    let session = this.session.read(cx);
    let Some(turn) = session.turns().get(row).filter(|_| !this.compact) else {
        return menu;
    };
    match turn.message.role {
        Speaker::User if session.last_question() == Some(row) => {
            let edit = PopupMenuItem::new(EDIT);
            menu.item(does(thread, edit, |_, _, cx| cx.emit(ThreadEvent::Edit)))
        }
        Speaker::User => menu,
        Speaker::Assistant => {
            let text = turn.message.content.clone();
            let menu = menu.item(PopupMenuItem::new(COPY).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            }));
            if row + 1 != session.row_count() || session.is_answering() {
                return menu;
            }
            let again = PopupMenuItem::new(AGAIN);
            menu.item(does(thread, again, |this, _, cx| this.retry(cx)))
        }
    }
}

/// What the thread asks of the view around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadEvent {
    /// Edit the last question.
    Edit,
    /// Do something about a failure, other than asking again.
    Fix(Fix),
}

/// The thread of one conversation.
pub struct ThreadView {
    session: Entity<Session>,
    scroller: Entity<MessageScrollerState>,
    /// Scrolls the compact thread, which has two or three rows and begins at the start of the answer
    /// instead of following its end.
    scroll: ScrollHandle,
    /// There is more of the compact thread below what is shown.
    more_below: bool,
    /// The parsed texts of the answers, by their row.
    texts: HashMap<usize, Entity<TextViewState>>,
    open: HashSet<usize>,
    /// In the palette: the question is the title there, and not edited.
    compact: bool,
    /// How often a row was built, to see that a stream builds only those in sight.
    built: usize,
    count: usize,
}

impl EventEmitter<ThreadEvent> for ThreadView {}

impl ThreadView {
    /// The thread of a conversation, at its end.
    pub fn new(session: Entity<Session>, compact: bool, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&session, Self::follow).detach();
        let count = session.read(cx).row_count();
        let scroller = cx.new(|cx| MessageScrollerState::new(count, cx));
        cx.observe(&scroller, |_, _, cx| cx.notify()).detach();
        scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        Self {
            session,
            scroller,
            scroll: ScrollHandle::new(),
            more_below: false,
            texts: HashMap::new(),
            open: HashSet::new(),
            compact,
            built: 0,
            count,
        }
    }

    /// How many rows were built so far.
    pub fn rows_built(&self) -> usize {
        self.built
    }

    /// The text of an answer as it is on the screen, if its row was drawn.
    pub fn shown_text(&self, row: usize, cx: &App) -> Option<String> {
        let text = self.texts.get(&row)?.read(cx).rendered_text();
        Some(text.as_str().to_owned())
    }

    /// Whether the end of the thread is out of sight because the user scrolled up.
    pub fn is_scrolled_up(&self, cx: &App) -> bool {
        if self.compact {
            self.more_below
        } else {
            self.scroller.read(cx).is_scrolled_up()
        }
    }

    /// Scrolls to the end, and stays there while an answer arrives.
    pub fn scroll_to_end(&self, cx: &mut Context<Self>) {
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
    }

    /// Scrolls by a distance in design pixels; up if it is negative.
    pub fn scroll_by(&self, distance: f32, window: &Window, cx: &mut Context<Self>) {
        let distance = u(distance).to_pixels(window.rem_size());
        if self.compact {
            let lowest = -self.scroll.max_offset().y;
            let mut offset = self.scroll.offset();
            offset.y = (offset.y - distance).clamp(lowest.min(px(0.0)), px(0.0));
            self.scroll.set_offset(offset);
            cx.notify();
            return;
        }
        self.scroller.update(cx, |scroller, cx| {
            let top = scroller.logical_scroll_top();
            let last = scroller.item_count().saturating_sub(1);
            let mut to = ListOffset {
                item_ix: top.item_ix.min(last),
                offset_in_item: top.offset_in_item + distance,
            };
            if to.offset_in_item < px(0.0) {
                if top.offset_in_item > px(0.0) || top.item_ix == 0 {
                    to.offset_in_item = px(0.0);
                } else {
                    // The start of the row before.
                    to = ListOffset {
                        item_ix: top.item_ix - 1,
                        offset_in_item: px(0.0),
                    };
                }
            }
            scroller.scroll_to_offset(to, cx);
        });
    }

    fn follow(&mut self, _: Entity<Session>, event: &SessionEvent, cx: &mut Context<Self>) {
        if self.compact {
            // Two or three rows, which are drawn together.
            cx.notify();
        }
        let live = self.session.read(cx).turns().len();
        match event {
            SessionEvent::Rows { from, keep } => {
                self.texts.retain(|row, _| row < keep);
                self.open.retain(|row| row < keep);
                let count = self.session.read(cx).row_count();
                let from = (*from).min(self.count).min(count);
                let grew = count > self.count;
                let old = std::mem::replace(&mut self.count, count);
                self.scroller.update(cx, |scroller, cx| {
                    scroller.splice(from..old, count - from, cx);
                    if grew {
                        // The user asked something, or opened the conversation.
                        scroller.scroll_to_end(cx);
                    }
                });
                cx.notify();
            }
            SessionEvent::Text { row, added } => match self.texts.get(row) {
                Some(text) => text.update(cx, |text, cx| text.push_str(added, cx)),
                // The row changes from waiting to answering.
                None => self.remeasure(*row, cx),
            },
            SessionEvent::Thinking | SessionEvent::Tools => self.remeasure(live, cx),
            SessionEvent::Details => {}
        }
    }

    fn remeasure(&mut self, row: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(row..row + 1, cx);
        });
        cx.notify();
    }

    fn text(&mut self, row: usize, content: &str, cx: &mut Context<Self>) -> Entity<TextViewState> {
        if let Some(text) = self.texts.get(&row) {
            return text.clone();
        }
        let text = cx.new(|cx| TextViewState::markdown(content, cx));
        if self.compact {
            // It is read on another thread. Then there may be more below.
            cx.observe(&text, |_, _, cx| cx.notify()).detach();
        }
        self.texts.insert(row, text.clone());
        text
    }

    fn row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.built += 1;
        let session = self.session.clone();
        let session = session.read(cx);
        let turns = session.turns().len();
        let content = if let Some(turn) = session.turns().get(row) {
            let turn = turn.clone();
            let last_question = session.last_question() == Some(row);
            let last = row + 1 == session.row_count();
            let note = session.note(row).cloned().unwrap_or_default();
            let answering = session.is_answering();
            match turn.message.role {
                // The palette has it in its header.
                Speaker::User if self.compact => return Empty.into_any_element(),
                Speaker::User => self
                    .question(row, &turn, last_question, cx)
                    .into_any_element(),
                Speaker::Assistant => self
                    .answer(row, &turn, &note, last && !answering, window, cx)
                    .into_any_element(),
            }
        } else if row == turns {
            match session.tail() {
                Tail::Live(live) => {
                    let live = Arriving::of(live);
                    self.arriving(row, live, window, cx).into_any_element()
                }
                Tail::Failed(failure) => {
                    let failure = failure.clone();
                    self.failed(&failure, cx).into_any_element()
                }
                Tail::Unanswered => self.unanswered(cx).into_any_element(),
                Tail::None => Empty.into_any_element(),
            }
        } else {
            Empty.into_any_element()
        };
        div()
            .id(("message", row))
            .test_support()
            .w_full()
            .flex()
            .justify_center()
            .pb(u(20.0))
            .child(div().w_full().max_w(u(COLUMN)).child(content))
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, _, cx| turn_menu(menu, this, row, cx),
            )
            .into_any_element()
    }

    fn question(
        &self,
        row: usize,
        turn: &Turn,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = cx.tokens();
        let group = SharedString::from(format!("question-{row}"));
        div()
            .group(group.clone())
            .w_full()
            .flex()
            .justify_end()
            .items_start()
            .gap(u(4.0))
            .when(editable, |this| {
                this.child(
                    div().mt(u(6.0)).child(
                        Button::new("edit")
                            .ghost()
                            .small()
                            .icon(icon("pencil", 14.0, tokens.text_secondary))
                            .tooltip("Edit and ask again (Up in an empty field)")
                            .accessibility_label(EDIT)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ThreadEvent::Edit))),
                    ),
                )
            })
            .child(
                div()
                    .max_w(relative(0.85))
                    .min_w_0()
                    .px(u(12.0))
                    .py(u(8.0))
                    .rounded(px(radius::PANEL))
                    .bg(tokens.raised)
                    .text_color(tokens.text)
                    .child(SelectableText::new(
                        ("question", row),
                        turn.message.content.clone(),
                    )),
            )
    }

    fn answer(
        &mut self,
        row: usize,
        turn: &Turn,
        note: &Note,
        last: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let text = self.text(row, &turn.message.content, cx);
        let activity = self.activity(row, &turn.thinking, &note.tools, None, cx);
        let tokens = cx.tokens();
        let mut facts: Vec<SharedString> = Vec::new();
        if note.stopped {
            facts.push("Stopped".into());
        }
        facts.extend(turn.model.clone().map(SharedString::from));
        facts.extend(turn.usage.and_then(|usage| usage_text(&usage)));
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .children(activity)
            .child(markdown(&text, window, cx))
            .when_some(note.cut.clone(), |this, cut| {
                this.child(div().text_color(tokens.text_secondary).child(cut))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .h(u(LINE))
                    // The palette has these in the bar below.
                    .when(!self.compact, |this| {
                        let copy =
                            CopyButton::new(("copy", row), COPY, turn.message.content.clone());
                        // The key copies the last answer.
                        let copy = if last {
                            copy.action(super::CopyAnswer, super::CONTEXT)
                        } else {
                            copy
                        };
                        // The icons stand on the line the text starts at.
                        this.ml(u(-4.0)).child(copy)
                    })
                    .when(last && !self.compact, |this| {
                        this.child(
                            icon_button("retry", "rotate-cw", AGAIN, cx)
                                .tooltip_with_keys(AGAIN, &super::AskAgain, super::CONTEXT, cx)
                                .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                        )
                    })
                    .when(!facts.is_empty(), |this| {
                        this.child(
                            div()
                                .id("facts")
                                .role(Role::Label)
                                .aria_label(facts.join(", "))
                                .test_support()
                                .min_w_0()
                                .when(!self.compact, |this| this.ml(u(4.0)))
                                .truncate()
                                .text_size(u(text::SMALL))
                                .text_color(tokens.text_tertiary)
                                .child(facts.join("  \u{b7}  ")),
                        )
                    }),
            )
    }

    fn arriving(
        &mut self,
        row: usize,
        live: Arriving,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let content = self.session.read(cx).live_text().map(str::to_owned);
        let text = content.map(|content| self.text(row, &content, cx));
        let tool = live
            .tools
            .iter()
            .rev()
            .find(|tool| tool.status == ToolStatus::Started)
            .map(tool_text);
        // What goes on stands where the next words will be: above until there are some, then below
        // them.
        let (doing, below) = match (&text, tool) {
            (Some(_), tool) => (None, Some(tool.unwrap_or_else(|| "Answering".to_owned()))),
            (None, Some(tool)) => (Some(tool), None),
            (None, None) if !live.thinking.is_empty() => (Some("Thinking".to_owned()), None),
            (None, None) => (Some(format!("Waiting for {}", live.provider)), None),
        };
        let activity = self.activity(row, &live.thinking, &live.tools, doing, cx);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .children(activity)
            .children(text.map(|text| markdown(&text, window, cx)))
            // As high as the line with the facts, which takes its place.
            .children(below.map(|below| {
                let tokens = cx.tokens();
                div()
                    .id("answering")
                    .role(Role::Status)
                    .aria_label(below.clone())
                    .test_support()
                    .h(u(LINE))
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .text_size(u(text::SMALL))
                    .text_color(tokens.text_tertiary)
                    .child(Spinner::new().xsmall().color(tokens.text_tertiary))
                    .child(div().min_w_0().truncate().child(below))
            }))
    }

    /// The quiet line about the reasoning and the tools, which opens to show them. `doing` is what
    /// happens right now.
    fn activity(
        &mut self,
        row: usize,
        thinking: &str,
        tools: &[Tool],
        doing: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let has_details = !thinking.trim().is_empty() || !tools.is_empty();
        if !has_details && doing.is_none() {
            return None;
        }
        let open = has_details && self.open.contains(&row);
        // As it is, without Markdown: it is a note, and quieter than the answer.
        let thoughts = (open && !thinking.trim().is_empty())
            .then(|| SelectableText::new("thoughts", thinking.trim().to_owned()));
        let tokens = cx.tokens();
        let failed = tools.iter().any(|tool| tool.status == ToolStatus::Failed);
        let label = doing.clone().unwrap_or_else(|| {
            let mut label = match (thinking.trim().is_empty(), tools.len()) {
                (_, 0) => "Thought about it".to_owned(),
                (true, count) => format!("Used {}", count_of(count, "tool")),
                (false, count) => format!("Thought and used {}", count_of(count, "tool")),
            };
            if failed {
                label.push_str(", with an error");
            }
            label
        });
        let line = div()
            .id(("activity", row))
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(open)
            .test_support()
            .flex()
            .items_center()
            .gap(u(8.0))
            .max_w_full()
            .h(u(24.0))
            .px(u(8.0))
            .ml(u(-8.0))
            .rounded(px(radius::SMALL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .text_color(tokens.text_secondary)
            .when(doing.is_some(), |this| {
                this.child(Spinner::new().xsmall().color(tokens.text_tertiary))
            })
            .child(div().min_w_0().truncate().child(label))
            .when(has_details, |this| {
                let (hovered, pressed, ring) = (tokens.hovered, tokens.pressed, tokens.accent);
                this.child(icon(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    14.0,
                    tokens.text_tertiary,
                ))
                .tab_index(0)
                .hover(|style| style.bg(hovered))
                .active(|style| style.bg(pressed))
                .focus_visible(|style| style.border_color(ring))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.open.remove(&row) {
                        this.open.insert(row);
                    }
                    this.remeasure(row, cx);
                }))
            });
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_start()
                .child(line)
                .when(open, |this| {
                    this.child(
                        div()
                            .w_full()
                            .mt(u(4.0))
                            .pl(u(12.0))
                            .border_l_1()
                            .border_color(tokens.separator)
                            .flex()
                            .flex_col()
                            .gap(u(4.0))
                            .text_color(tokens.text_secondary)
                            .children(tools.iter().enumerate().map(|(index, tool)| {
                                let (name, color) = match tool.status {
                                    ToolStatus::Started => ("ellipsis", tokens.text_tertiary),
                                    ToolStatus::Finished => ("check", tokens.text_tertiary),
                                    ToolStatus::Failed => ("x", tokens.danger),
                                };
                                div()
                                    .id(("tool", index))
                                    .flex()
                                    .items_center()
                                    .gap(u(8.0))
                                    .child(icon(name, 14.0, color))
                                    .child(div().min_w_0().truncate().child(tool_text(tool)))
                            }))
                            .children(thoughts),
                    )
                })
                .into_any_element(),
        )
    }

    fn failed(
        &self,
        failure: &super::failure::Failure,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .id("failure")
            .role(Role::Alert)
            .aria_label(format!("{}. {}", failure.title, failure.text))
            .test_support()
            .w_full()
            .flex()
            .items_start()
            .gap(u(8.0))
            .child(
                div()
                    .pt(u(2.0))
                    .child(icon("circle-alert", 16.0, tokens.danger)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(4.0))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(failure.title.clone()),
                    )
                    .when(!failure.text.is_empty(), |this| {
                        this.child(
                            div()
                                .text_color(tokens.text_secondary)
                                .child(SelectableText::new("failure-text", failure.text.clone())),
                        )
                    })
                    .when(!failure.fixes.is_empty(), |this| {
                        this.child(
                            div()
                                .mt(u(4.0))
                                .flex()
                                .flex_wrap()
                                .gap(u(8.0))
                                .children(failure.fixes.iter().map(|fix| self.fix(fix, cx))),
                        )
                    }),
            )
    }

    fn fix(&self, fix: &Fix, cx: &mut Context<Self>) -> Button {
        match fix {
            Fix::Retry => labeled("fix-retry", "Ask again")
                .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
            Fix::Copy(command) => {
                let command = command.clone();
                labeled("fix-copy", "Copy command").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                })
            }
            Fix::Reload => {
                labeled("fix-reload", "Try again").on_click(cx.listener(|this, _, _, cx| {
                    this.session.update(cx, |session, cx| session.reload(cx));
                }))
            }
            Fix::Provider(_) | Fix::Providers | Fix::NewChat => {
                let label = match fix {
                    Fix::Provider(id) => {
                        let hub = super::hub::hub(cx);
                        let name = hub.read(cx).provider(id).map(|known| known.title());
                        match name {
                            Some(name) => format!("Open {name} settings").into(),
                            None => SharedString::from("Open providers"),
                        }
                    }
                    Fix::NewChat => "New chat".into(),
                    _ => "Open providers".into(),
                };
                let fix = fix.clone();
                labeled("fix-provider", label).on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(ThreadEvent::Fix(fix.clone()));
                }))
            }
        }
    }

    fn unanswered(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .id("unanswered")
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(12.0))
            .text_color(tokens.text_secondary)
            .child("Stopped before there was an answer.")
            .child(
                labeled("ask-again", "Ask again")
                    .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
            )
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.retry(cx);
        });
    }
}

/// What the row of an arriving answer shows besides its text.
struct Arriving {
    provider: SharedString,
    thinking: String,
    tools: Vec<Tool>,
}

impl Arriving {
    fn of(live: &Live) -> Self {
        Self {
            provider: live.provider.clone(),
            thinking: live.thinking.clone(),
            tools: live.tools.clone(),
        }
    }
}

impl ThreadView {
    /// The thread in the palette. It stays where it is while the answer grows, for that is read from
    /// its start.
    fn compact(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let rows: Vec<AnyElement> = (0..self.count)
            .map(|row| self.row(row, window, cx))
            .collect();
        let view = cx.weak_entity();
        let (scroll, shown) = (self.scroll.clone(), self.more_below);
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("thread")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(16.0))
                    .pt(u(12.0))
                    .children(rows),
            )
            .vertical_scrollbar(&self.scroll)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(u(12.0))
                    .flex()
                    .justify_center()
                    // Known only once the rows above are laid out.
                    .on_prepaint(move |_, window, cx| {
                        let more = -scroll.offset().y + px(1.0) < scroll.max_offset().y;
                        if more != shown {
                            window.defer(cx, move |_, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.more_below = more;
                                    cx.notify();
                                });
                            });
                        }
                    })
                    .when(shown, |this| {
                        let tokens = cx.tokens();
                        this.child(
                            Button::new("jump-to-end")
                                .outline()
                                .small()
                                .rounded(px(radius::PANEL))
                                .bg(tokens.panel)
                                .icon(icon("arrow-down", 14.0, tokens.text))
                                .tooltip("Jump to the end")
                                .accessibility_label("Jump to the end")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let end = -this.scroll.max_offset().y;
                                    this.scroll.set_offset(point(px(0.0), end));
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.compact {
            return self
                .compact(window, cx)
                .text_size(u(text::BODY))
                .line_height(u(LINE))
                .text_color(cx.tokens().text);
        }
        let view = cx.entity();
        let inset = u(20.0);
        let row = StyleRefinement::default().px(inset).pt(u(0.0)).pb(u(0.0));
        div()
            .size_full()
            .text_size(u(text::BODY))
            .line_height(u(LINE))
            .text_color(cx.tokens().text)
            .child(
                MessageScroller::new("thread", self.scroller.clone(), move |index, window, cx| {
                    view.update(cx, |this, cx| this.row(index, window, cx))
                })
                .with_row_style(row)
                .with_list_style(StyleRefinement::default().pt(u(12.0)))
                .with_jump_button_label("Jump to the end"),
            )
    }
}

/// A text with everything Markdown has: code that can be copied, tables that scroll on their own,
/// and links that open in the browser.
fn markdown(state: &Entity<TextViewState>, window: &Window, cx: &App) -> TextView {
    let tokens = cx.tokens();
    let rem = window.rem_size();
    let block = StyleRefinement::default()
        .bg(tokens.raised)
        .rounded(px(radius::CONTROL))
        // The button to copy it stands there.
        .pr(u(40.0))
        .text_size(cx.theme().mono_font_size);
    let clear = tokens.separator.opacity(0.0);
    let body = u(text::BODY).to_pixels(rem);
    let style = TextViewStyle::default()
        .paragraph_gap(rems(0.625))
        // The weight makes a heading; more sizes in an answer are too many.
        .heading_font_size(move |_, _| body)
        // Only the lines between the rows: no box, and nothing between the columns.
        .table(
            StyleRefinement::default()
                .bg(clear)
                .border_0()
                .rounded_none()
                .text_size(body),
        )
        .table_head(
            StyleRefinement::default()
                .bg(clear)
                .text_color(tokens.text_tertiary),
        )
        .table_cell(
            StyleRefinement::default()
                .border_color(clear)
                .pl(u(0.0))
                .pr(u(24.0)),
        )
        .code_block(block);
    TextView::new(state)
        .selectable(true)
        .style(style)
        .inline_code_style(
            // With a padding, the box is as high as the font says. Else it follows the height of
            // the capitals, which some fonts do not tell.
            StyleRefinement::default()
                .px(u(4.0))
                .py(u(1.0))
                .rounded(px(radius::SMALL))
                .text_size(u(text::SMALL))
                .bg(tokens.keycap),
        )
        .code_block_actions(|block, _, _| CopyButton::new("copy-code", "Copy code", block.code()))
        .on_link_click(|address, _, _, cx| open_link(address, cx))
}

/// Opens a link of an answer in the browser. Only addresses of the web and of mail: a model may
/// write anything, and a file or a program must not open with one click.
fn open_link(address: &str, cx: &mut App) {
    let address = address.trim().to_owned();
    let services = Services::global(cx).clone();
    let lower = address.to_lowercase();
    if !["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        services.notify.warning(
            "This link was not opened",
            format!("{address} is not a web address."),
        );
        return;
    }
    let notify = services.notify.clone();
    let opened = crate::services::spawn("open link", move || {
        if let Err(error) = services.finder.opener().open_url(&address) {
            services.notify.error("The link could not be opened", error);
        }
    });
    if let Err(error) = opened {
        notify.error("The link could not be opened", error);
    }
}

fn count_of(count: usize, what: &str) -> String {
    if count == 1 {
        format!("1 {what}")
    } else {
        format!("{count} {what}s")
    }
}

fn tool_text(tool: &Tool) -> String {
    let detail = tool.detail.split_whitespace().collect::<Vec<_>>().join(" ");
    if detail.is_empty() {
        tool.name.clone()
    } else {
        format!("{} {detail}", tool.name)
    }
}

/// "1.2k tokens in, 340 out, $0.004", or nothing if the provider said nothing.
fn usage_text(usage: &Usage) -> Option<SharedString> {
    if usage.input_tokens == 0 && usage.output_tokens == 0 {
        return None;
    }
    let mut text = format!(
        "{} tokens in, {} out",
        short(usage.input_tokens),
        short(usage.output_tokens)
    );
    if let Some(cost) = usage.cost_usd.filter(|cost| *cost > 0.0) {
        let digits = if cost < 0.01 { 4 } else { 2 };
        text.push_str(&format!(", ${cost:.digits$}"));
    }
    Some(text.into())
}

fn short(count: u64) -> String {
    match count {
        0..1000 => count.to_string(),
        1000..1_000_000 => format!(
            "{}k",
            crate::ui::number((count as f64 / 100.0).round() / 10.0)
        ),
        _ => format!(
            "{}M",
            crate::ui::number((count as f64 / 100_000.0).round() / 10.0)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{Usage, short, usage_text};

    #[test]
    fn usage_is_short() {
        let usage = Usage {
            input_tokens: 1200,
            output_tokens: 340,
            cached_tokens: 0,
            cost_usd: Some(0.0042),
        };
        assert_eq!(
            usage_text(&usage).unwrap(),
            "1.2k tokens in, 340 out, $0.0042"
        );
        assert_eq!(usage_text(&Usage::default()), None);
        assert_eq!(short(2_500_000), "2.5M");
    }
}
