//! The saved conversations: search, open, rename and delete.

use super::hub::Hub;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, ListRow, ROW_INSET, icon};
use deck_ai::{ConversationId, ConversationSummary};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::{SystemTime, UNIX_EPOCH};

actions!(
    ai_list,
    [
        /// Opens the conversation above.
        Up,
        /// Opens the conversation below.
        Down,
        /// Changes the title of the open conversation.
        Rename,
        /// Deletes the open conversation.
        Delete,
        /// Gives up a new title, or the search.
        Leave,
        /// Goes to the question.
        Enter
    ]
);

const CONTEXT: &str = "AiList";
const ROW: f32 = 32.0;

pub(super) fn bind_keys(cx: &mut App) {
    let (list, field) = (Some(CONTEXT), Some("AiList > Input"));
    cx.bind_keys([
        KeyBinding::new("up", Up, list),
        KeyBinding::new("down", Down, list),
        KeyBinding::new("up", Up, field),
        KeyBinding::new("down", Down, field),
        KeyBinding::new("f2", Rename, list),
        KeyBinding::new("delete", Delete, list),
        KeyBinding::new("enter", Enter, list),
        KeyBinding::new("escape", Leave, list),
        KeyBinding::new("escape", Leave, field),
    ]);
}

/// What the page has to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEvent {
    /// A conversation was opened to read it.
    Opened,
    /// The user wants to write in the open one.
    Write,
}

/// See the module.
pub struct ConversationList {
    hub: Entity<Hub>,
    search: Entity<InputState>,
    renaming: Option<(ConversationId, Entity<InputState>)>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<ListEvent> for ConversationList {}

impl ConversationList {
    /// The list.
    pub fn new(hub: Entity<Hub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search conversations"));
        cx.subscribe(&search, |this, _, event, cx| match event {
            InputEvent::Change => {
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                // The first one found, unless an arrow key chose another one.
                let shown = this.shown(cx);
                let current = this.hub.read(cx).current().read(cx).id().clone();
                if !shown.iter().any(|found| found.id == current)
                    && let Some(first) = shown.first()
                {
                    this.open(&first.id, cx);
                }
                cx.emit(ListEvent::Write);
            }
            _ => {}
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        Self {
            hub,
            search,
            renaming: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Puts the cursor into the search field.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    fn shown(&self, cx: &App) -> Vec<ConversationSummary> {
        let typed = self.search.read(cx).value().to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().collect();
        self.hub
            .read(cx)
            .list()
            .iter()
            .filter(|known| {
                let title = known.title.to_lowercase();
                words.iter().all(|word| title.contains(word))
            })
            .cloned()
            .collect()
    }

    fn open(&mut self, id: &ConversationId, cx: &mut Context<Self>) {
        self.hub.update(cx, |hub, cx| hub.open(id, cx));
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let shown = self.shown(cx);
        if shown.is_empty() {
            return;
        }
        let current = self.hub.read(cx).current().read(cx).id().clone();
        let place = shown.iter().position(|known| known.id == current);
        let next = match place {
            Some(place) => place.saturating_add_signed(by).min(shown.len() - 1),
            None => 0,
        };
        self.scroll.scroll_to_item(next, ScrollStrategy::Top);
        self.open(&shown[next].id, cx);
    }

    fn current(&self, cx: &App) -> Option<ConversationSummary> {
        let hub = self.hub.read(cx);
        let id = hub.current().read(cx).id();
        hub.list().iter().find(|known| known.id == *id).cloned()
    }

    /// Makes the title of a conversation a field.
    pub fn rename(
        &mut self,
        known: &ConversationSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = known.title.clone();
        let field = cx.new(|cx| InputState::new(window, cx).default_value(title));
        cx.subscribe_in(&field, window, |this, field, event, window, cx| {
            let entered = match event {
                InputEvent::PressEnter { .. } => true,
                InputEvent::Blur => false,
                _ => return,
            };
            if let Some((id, _)) = this.renaming.take_if(|(_, open)| open == field) {
                let title = field.read(cx).value();
                this.hub.update(cx, |hub, cx| hub.rename(&id, &title, cx));
                if entered {
                    this.focus.focus(window, cx);
                }
                cx.notify();
            }
        })
        .detach();
        field.update(cx, |field, cx| {
            field.focus(window, cx);
            field.select_all(window, cx);
        });
        self.renaming = Some((known.id.clone(), field));
        cx.notify();
    }

    /// Asks whether to delete a conversation.
    pub fn delete(
        &mut self,
        known: &ConversationSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hub = self.hub.clone();
        let id = known.id.clone();
        let text = format!(
            "\u{201c}{}\u{201d} will be removed from this computer. This cannot be undone.",
            known.title
        );
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (hub, id) = (hub.clone(), id.clone());
            dialog
                .title("Delete this conversation?")
                .description(text.clone())
                .ok_text("Delete Conversation")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    hub.update(cx, |hub, cx| hub.delete(&id, cx));
                    true
                })
        });
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            self.focus.focus(window, cx);
        } else if !self.search.read(cx).value().is_empty() {
            self.search
                .update(cx, |search, cx| search.set_value("", window, cx));
        } else {
            cx.propagate();
        }
        cx.notify();
    }

    fn render_row(
        &self,
        index: usize,
        count: usize,
        known: ConversationSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some((_, field)) = self.renaming.as_ref().filter(|(id, _)| *id == known.id) {
            return div()
                .h(u(ROW))
                .flex()
                .items_center()
                .child(
                    Input::new(field)
                        .id("ai-title")
                        .aria_label("Title")
                        .small()
                        .text_size(u(text::BODY)),
                )
                .into_any_element();
        }
        let hub = self.hub.read(cx);
        let selected = hub.current().read(cx).id() == &known.id;
        let answering = hub.is_answering(&known.id, cx);
        let tokens = cx.tokens();
        let title = if known.title.is_empty() {
            "Untitled".to_owned()
        } else {
            known.title.clone()
        };
        let menu = {
            let (list, known) = (cx.weak_entity(), known.clone());
            move |menu: PopupMenu| {
                let (rename, delete) = (list.clone(), list.clone());
                let (renamed, deleted) = (known.clone(), known.clone());
                menu.item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                    let _ = rename.update(cx, |this, cx| this.rename(&renamed, window, cx));
                }))
                .item(PopupMenuItem::new("Delete\u{2026}").danger().on_click(
                    move |_, window, cx| {
                        let _ = delete.update(cx, |this, cx| this.delete(&deleted, window, cx));
                    },
                ))
            }
        };
        let trailing = if answering {
            Spinner::new()
                .xsmall()
                .color(tokens.text_secondary)
                .into_any_element()
        } else if selected {
            let menu = menu.clone();
            Button::new("ai-more")
                .ghost()
                .xsmall()
                .icon(icon("ellipsis", 14.0, tokens.text_secondary))
                .accessibility_label("More")
                .dropdown_menu(move |popup, _, _| menu(popup))
                .into_any_element()
        } else {
            div()
                .text_size(u(text::SMALL))
                .text_color(tokens.text_tertiary)
                .child(age(now_ms().saturating_sub(known.updated_ms)))
                .into_any_element()
        };
        let id = known.id.clone();
        div()
            .id(("conversation", index))
            .h(u(ROW))
            .child(
                ListRow::new(SharedString::from(format!("ai-{}", known.id)), title)
                    .height(ROW)
                    .selected(selected)
                    .position(index, count)
                    .trailing(trailing)
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            let known = this.current(cx);
                            if let Some(known) = known {
                                this.rename(&known, window, cx);
                            }
                            return;
                        }
                        this.open(&id, cx);
                        this.focus.focus(window, cx);
                        cx.emit(ListEvent::Opened);
                    })),
            )
            .context_menu(move |popup, _, _| menu(popup))
            .into_any_element()
    }
}

impl Render for ConversationList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown(cx);
        let hub = self.hub.read(cx);
        let (none, listed, error) = (hub.list().is_empty(), hub.is_listed(), hub.list_error());
        let tokens = cx.tokens();
        let count = shown.len();
        let content = if let Some(error) = error {
            EmptyState::new("circle-alert", "Conversations could not be read", error)
                .into_any_element()
        } else if none && listed {
            div()
                .px(u(ROW_INSET))
                .py(u(8.0))
                .line_height(u(20.0))
                .text_color(tokens.text_tertiary)
                .child("Your conversations will be listed here.")
                .into_any_element()
        } else if count == 0 && listed {
            div()
                .px(u(ROW_INSET))
                .py(u(8.0))
                .line_height(u(20.0))
                .text_color(tokens.text_tertiary)
                .child("No title matches.")
                .into_any_element()
        } else {
            uniform_list(
                "ai-conversations",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let rows: Vec<_> = range
                        .filter_map(|index| Some((index, shown.get(index)?.clone())))
                        .collect();
                    rows.into_iter()
                        .map(|(index, known)| this.render_row(index, count, known, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
        };
        let ring = tokens.accent;
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                if let Some(known) = this.current(cx) {
                    this.rename(&known, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                if let Some(known) = this.current(cx) {
                    this.delete(&known, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Leave, window, cx| this.leave(window, cx)))
            .on_action(cx.listener(|this, _: &Enter, window, cx| {
                // A button in the list has its own use for the key.
                if this.focus.is_focused(window) {
                    cx.emit(ListEvent::Write);
                } else {
                    cx.propagate();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .child(
                div().px(u(8.0)).py(u(8.0)).child(
                    Input::new(&self.search)
                        .id("ai-search")
                        .aria_label("Search conversations")
                        .cleanable(true)
                        .text_size(u(text::BODY))
                        .prefix(icon("search", 14.0, tokens.text_tertiary)),
                ),
            )
            .child(
                div()
                    .id("ai-list")
                    .role(Role::ListBox)
                    .aria_label("Conversations")
                    .test_support()
                    .track_focus(&self.focus)
                    .tab_index(0)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mx(u(4.0))
                    .px(u(3.0))
                    .rounded(px(crate::theme::radius::CONTROL))
                    .border_1()
                    .border_color(ring.opacity(0.0))
                    .focus_visible(|style| style.border_color(ring))
                    .child(content)
                    .when(count > 0, |this| this.vertical_scrollbar(&self.scroll)),
            )
    }
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX))
}

/// "now", "3m", "2h", "5d" or "14w".
fn age(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        0 => "now".to_owned(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        1440..20160 => format!("{}d", minutes / 1440),
        _ => format!("{}w", minutes / 10080),
    }
}

#[cfg(test)]
mod tests {
    use super::age;

    #[test]
    fn ages() {
        let minute = 60_000;
        assert_eq!(age(1000), "now");
        assert_eq!(age(3 * minute), "3m");
        assert_eq!(age(130 * minute), "2h");
        assert_eq!(age(3 * 1440 * minute), "3d");
        assert_eq!(age(30 * 1440 * minute), "4w");
    }
}
