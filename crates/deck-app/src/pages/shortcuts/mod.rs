//! Global shortcuts: which keys do what, from any application.

use super::Page;
use crate::ui::{EmptyState, PageScaffold};
use gpui_kit::{Context, IntoElement, Render, Window};

/// The page's view.
pub struct ShortcutsPage;

impl Page for ShortcutsPage {
    const ID: &'static str = "shortcuts";
    const TITLE: &'static str = "Shortcuts";
    const ICON: &'static str = "keyboard";

    fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for ShortcutsPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PageScaffold::new(Self::TITLE).content(EmptyState::new(
            Self::ICON,
            "No shortcuts yet",
            "Every command, macro and sound that has global keys is listed here, with what else uses them.",
        ))
    }
}
