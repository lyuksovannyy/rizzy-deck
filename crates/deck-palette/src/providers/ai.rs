use crate::item::{Action, Icon, Item, ItemAction, Section, View};
use crate::provider::{Provider, Sink};
use crate::query::{Query, Route};

/// Hands the query to the AI chat: always for "@", and as a last resort for any other text.
#[derive(Debug, Default)]
pub struct AiProvider;

impl Provider for AiProvider {
    fn id(&self) -> &str {
        super::AI
    }

    fn title(&self) -> &str {
        "AI"
    }

    fn accepts(&self, query: &Query) -> bool {
        match query.route() {
            Route::Ai => true,
            Route::Root => !query.text().is_empty(),
            _ => false,
        }
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        let text = query.text();
        let chat = |submit| {
            Action::PushView(View::AiChat {
                prompt: text.to_owned(),
                submit,
            })
        };
        let item = if text.is_empty() {
            Item::new(
                "ai:open",
                "Open AI Chat",
                Section::Custom("AI".into()),
                ItemAction::new("Open Chat", chat(false)),
            )
        } else {
            let section = match query.route() {
                Route::Ai => Section::Custom("AI".into()),
                _ => Section::Fallback,
            };
            Item::new(
                "ai:ask",
                "Ask AI",
                section,
                ItemAction::new("Ask AI", chat(true)),
            )
            .with_subtitle(text)
            .with_action(ItemAction::new("Edit in Chat First", chat(false)))
            .with_action(ItemAction::new(
                "Copy Question",
                Action::CopyText(text.to_owned()),
            ))
            // Below the web search among the fallbacks.
            .with_score(90.0)
            .untracked()
        };
        sink.push(item.with_icon(Icon::symbol("sparkles")));
    }
}
