//! The macro builder.

use super::Page;
use crate::ui::{EmptyState, PageScaffold};
use gpui_kit::{Context, IntoElement, Render, Window};

/// The page's view.
pub struct MacrosPage;

impl Page for MacrosPage {
    const ID: &'static str = "macros";
    const TITLE: &'static str = "Macros";
    const ICON: &'static str = "workflow";

    fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for MacrosPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PageScaffold::new(Self::TITLE).content(EmptyState::new(
            Self::ICON,
            "No macros yet",
            "A macro presses keys, types text, waits and runs commands, one step after the other, from a single shortcut.",
        ))
    }
}
