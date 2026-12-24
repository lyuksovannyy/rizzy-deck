//! Scenes, sources and recordings.

use super::Page;
use crate::ui::{EmptyState, PageScaffold};
use gpui_kit::{Context, IntoElement, Render, Window};

/// The page's view.
pub struct RecorderPage;

impl Page for RecorderPage {
    const ID: &'static str = "recorder";
    const TITLE: &'static str = "Recorder";
    const ICON: &'static str = "video";

    fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for RecorderPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PageScaffold::new(Self::TITLE).content(EmptyState::new(
            Self::ICON,
            "No scenes yet",
            "Scenes combine screens, windows, cameras and audio. Record them as one video or every source on its own.",
        ))
    }
}
