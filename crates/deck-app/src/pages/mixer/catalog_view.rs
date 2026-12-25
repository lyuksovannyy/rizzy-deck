//! The list to pick a new effect from.

use super::catalog::{category_name, description, search};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, ListRow, SectionHeader, icon};
use deck_dsp::{EffectCategory, EffectKind};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::*;

/// What becomes of the choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogEvent {
    /// This effect is wanted.
    Chosen(EffectKind),
    /// None is wanted.
    Closed,
}

/// The view.
pub struct CatalogView {
    query: Entity<InputState>,
    found: Vec<(EffectCategory, Vec<EffectKind>)>,
    /// Which of the effects found the keyboard is at.
    cursor: usize,
    scroll: ScrollHandle,
}

impl EventEmitter<CatalogEvent> for CatalogView {}

impl CatalogView {
    /// Everything there is, with the keyboard in the search field.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search effects"));
        cx.subscribe(&query, |this: &mut Self, query, event, cx| match event {
            InputEvent::Change => {
                this.found = search(&query.read(cx).value());
                this.cursor = 0;
                this.scroll.scroll_to_item(0);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                if let Some(kind) = this.at(this.cursor) {
                    cx.emit(CatalogEvent::Chosen(kind));
                }
            }
            InputEvent::Focus | InputEvent::Blur => {}
        })
        .detach();
        query.update(cx, |query, cx| query.focus(window, cx));
        Self {
            query,
            found: search(""),
            cursor: 0,
            scroll: ScrollHandle::new(),
        }
    }

    fn at(&self, index: usize) -> Option<EffectKind> {
        let kinds = self.found.iter().flat_map(|(_, kinds)| kinds);
        kinds.copied().nth(index)
    }

    /// Which child of the list an effect is, counting the headers.
    fn child_of(&self, index: usize) -> usize {
        let mut before = 0;
        for (section, (_, kinds)) in self.found.iter().enumerate() {
            before += kinds.len();
            if index < before {
                return index + section + 1;
            }
        }
        0
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let count: usize = self.found.iter().map(|(_, kinds)| kinds.len()).sum();
        let last = count.saturating_sub(1);
        self.cursor = match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                cx.emit(CatalogEvent::Closed);
                return;
            }
            "down" => (self.cursor + 1).min(last),
            "up" => self.cursor.saturating_sub(1),
            "pagedown" => (self.cursor + 8).min(last),
            "pageup" => self.cursor.saturating_sub(8),
            _ => return,
        };
        cx.stop_propagation();
        let child = match self.cursor {
            0 => 0,
            cursor => self.child_of(cursor),
        };
        self.scroll.scroll_to_item(child);
        cx.notify();
    }
}

impl Render for CatalogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut index = 0;
        let mut rows = Vec::new();
        for (category, kinds) in &self.found {
            rows.push(SectionHeader::new(category_name(*category)).into_any_element());
            for kind in kinds {
                let kind = *kind;
                rows.push(
                    ListRow::new(("effect", index), kind.name())
                        .subtitle(description(kind))
                        .compact(true)
                        .selected(index == self.cursor)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(CatalogEvent::Chosen(kind));
                        }))
                        .into_any_element(),
                );
                index += 1;
            }
        }
        if rows.is_empty() {
            rows.push(
                EmptyState::new(
                    "search",
                    "No such effect",
                    "Try what it does, such as \u{201c}echo\u{201d} or \u{201c}bass\u{201d}.",
                )
                .into_any_element(),
            );
        }
        let tokens = cx.tokens();
        div()
            .id("catalog")
            .role(Role::Group)
            .aria_label("Add an effect")
            .test_support()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key))
            .child(
                div()
                    .flex_none()
                    .px(u(12.0))
                    .py(u(8.0))
                    .border_b_1()
                    .border_color(tokens.separator)
                    .child(
                        Input::new(&self.query)
                            .small()
                            .id("search")
                            .aria_label("Search effects")
                            .prefix(icon("search", 14.0, tokens.text_tertiary))
                            .text_size(u(text::BODY)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("effects")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(u(8.0))
                            .pb(u(8.0))
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}
