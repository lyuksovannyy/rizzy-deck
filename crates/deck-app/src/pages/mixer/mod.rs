//! The audio mixer.

use super::Page;
use crate::ui::{EmptyState, PageScaffold};
use gpui_kit::{Context, IntoElement, Render, Window};

/// The page's view.
pub struct MixerPage;

impl Page for MixerPage {
    const ID: &'static str = "mixer";
    const TITLE: &'static str = "Mixer";
    const ICON: &'static str = "sliders-vertical";

    fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for MixerPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PageScaffold::new(Self::TITLE).content(EmptyState::new(
            Self::ICON,
            "No channels yet",
            "Every microphone, app and output gets a channel here, with levels, effects and voice changing.",
        ))
    }
}
