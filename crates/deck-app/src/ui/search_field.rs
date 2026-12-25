use super::icon;
use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;

/// The field that filters a list or a page. It looks the same everywhere: one height, an icon, and
/// a button that clears it.
#[derive(IntoElement)]
pub struct SearchField {
    id: ElementId,
    state: Entity<InputState>,
    label: SharedString,
}

impl SearchField {
    /// The state of a field that searches `things`, such as "macros", with the text it shows while
    /// it is empty.
    pub fn state(things: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
        cx.new(|cx| InputState::new(window, cx).placeholder(format!("Search {things}\u{2026}")))
    }

    /// The field; `label` names it for assistive technology.
    pub fn new(
        id: impl Into<ElementId>,
        state: &Entity<InputState>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            label: label.into(),
        }
    }

    /// The field in the header of a page, as wide as it is on every page.
    pub fn in_header(self) -> Div {
        div().w(u(240.0)).min_w(u(120.0)).child(self)
    }
}

impl RenderOnce for SearchField {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        Input::new(&self.state)
            .id(self.id)
            .aria_label(self.label)
            .cleanable(true)
            .text_size(u(text::BODY))
            .prefix(icon("search", 14.0, cx.tokens().text_tertiary))
    }
}
