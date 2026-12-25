//! The sound library.

use super::Page;
use crate::ui::{EmptyState, PageScaffold};
use gpui_kit::{Context, IntoElement, Render, Window};

/// The page's view.
pub struct SoundpadPage;

impl Page for SoundpadPage {
    const ID: &'static str = "soundpad";
    const TITLE: &'static str = "Soundpad";
    const ICON: &'static str = "music";

    fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for SoundpadPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PageScaffold::new(Self::TITLE).content(EmptyState::new(
            Self::ICON,
            "No sounds yet",
            "Your sounds will be listed here, to play with a click or a shortcut into the microphone and your headphones.",
        ))
    }
}
