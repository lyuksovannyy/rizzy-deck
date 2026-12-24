//! Conversations with AI models.

use super::Page;
use crate::ui::{EmptyState, PageScaffold};
use gpui_kit::{Context, IntoElement, Render, Window};

/// The page's view.
pub struct AiPage;

impl Page for AiPage {
    const ID: &'static str = "ai";
    const TITLE: &'static str = "AI";
    const ICON: &'static str = "sparkles";

    fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for AiPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PageScaffold::new(Self::TITLE).content(EmptyState::new(
            Self::ICON,
            "No conversations yet",
            "Ask a model over its API, or a command line tool such as claude or codex that is installed here.",
        ))
    }
}
