use super::{Named as _, icon};
use crate::theme::ActiveTokens as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How a [`page_action`] looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// In the accent: what the page is for. There is one on a page.
    Main,
    /// Outlined: an action beside the main one, or the main one while the middle of the empty page
    /// has the same in the accent.
    Side,
}

impl Weight {
    /// [`Weight::Side`] while the empty page has the same action in its middle.
    pub fn beside_empty(is_empty: bool) -> Self {
        if is_empty { Self::Side } else { Self::Main }
    }
}

/// A button at the right end of a page's header, or in the middle of an empty page. `compact` leaves
/// the icon alone, with the label as its tooltip, where there is no room for more.
pub fn page_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon_name: Option<&str>,
    weight: Weight,
    compact: bool,
    cx: &App,
) -> Button {
    let tokens = cx.tokens();
    let label = label.into();
    let compact = compact && icon_name.is_some();
    let (button, color) = match weight {
        Weight::Main => (Button::new(id).primary(), tokens.on_accent),
        Weight::Side => (Button::new(id).outline(), tokens.text_secondary),
    };
    button
        .when_some(icon_name, |this, name| this.icon(icon(name, 16.0, color)))
        .map(|this| {
            if compact {
                this.accessibility_label(label.clone()).tooltip(label)
            } else {
                this.named(label)
            }
        })
}
