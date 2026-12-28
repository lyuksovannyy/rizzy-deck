//! Building blocks shared by the palette, the settings and the feature pages.
//!
//! These cover what GPUI Kit has no component for. Buttons, inputs, switches, sliders and the like
//! come from the Kit, whose theme follows the same settings.

pub(crate) mod apps;
mod ask_name;
mod confirm;
pub(crate) mod cut_text;
mod drag;
mod empty_state;
mod entry_menu;
mod fade;
mod history;
mod key_button;
mod keycap;
pub(crate) mod list_field;
mod list_row;
mod more_modifiers;
mod page_action;
mod pane_edge;
pub(crate) mod picker;
mod replaced_note;
mod scaffold;
mod search_field;
mod section_header;
mod segmented;
mod setting_row;
mod shortcut_field;
mod swatches;
mod switch;
pub(crate) mod tooltip;
mod unavailable;
mod undo_bar;
mod unsaved;
pub(crate) mod wheel;

pub use ask_name::ask_name;
pub use confirm::confirm;
pub(crate) use drag::{DragLabel, landing};
pub use empty_state::EmptyState;
pub use entry_menu::{EntryMenu, EntryMenus, FieldMenu, does, keyed_danger, keyed_item};
pub use fade::edge_fades;
pub use history::History;
pub use key_button::key_button;
pub use keycap::Keycaps;
pub use list_field::{ListChanged, ListField, ListKind};
pub use list_row::{ListRow, row_frame};
pub use more_modifiers::MoreModifiers;
pub(crate) use more_modifiers::modifiers;
pub use page_action::{Weight, page_action};
pub use pane_edge::{PaneEdge, PaneSide, pane_edge};
pub use replaced_note::replaced_note;
pub use scaffold::PageScaffold;
pub use search_field::SearchField;
pub use section_header::SectionHeader;
pub use segmented::{Segmented, step};
pub(crate) use setting_row::setting_text;
pub use setting_row::{SettingRow, setting_group};
pub use shortcut_field::{ShortcutField, ShortcutFieldEvent};
pub use swatches::{Swatches, color_button};
pub use switch::Switch;
pub use tooltip::{ActionTooltip, SteadyTooltip};
pub use unavailable::Unavailable;
pub use undo_bar::{Removed, UndoBar};
pub use unsaved::{Act, Left, Unsaved, choose};
pub(crate) use wheel::wheel_slider;

use crate::assets::{Mark, icon_path};
use crate::theme::{ActiveTokens as _, text, u};
use gpui_kit::base::A11yDisabledExt;
use gpui_kit::component::Icon;
use gpui_kit::component::button::Button;
use gpui_kit::{App, Hsla, ParentElement as _, SharedString, Styled as _, div};

/// Registers the keys of what is on several pages.
pub(crate) fn bind_keys(cx: &mut App) {
    entry_menu::bind_keys(cx);
    picker::bind_keys(cx);
}

/// The space between the edge of a row and its content, in design pixels. Headers, search fields and
/// buttons above a list use it, too, so that everything starts on the same line.
pub const ROW_INSET: f32 = 12.0;
/// The space between an icon and its text, in design pixels.
pub const ICON_GAP: f32 = 12.0;

/// The height of the row with the search field above a list, in design pixels. The palette and every
/// popup like it have the same, so that the text is at one place in all of them.
pub const SEARCH_HEIGHT: f32 = 56.0;

/// The opacity of a control that cannot be used right now.
pub const DISABLED: f32 = 0.5;

/// An icon by its Lucide name, `size` design pixels large. See [`crate::assets`] for the names.
pub fn icon(name: &str, size: f32, color: Hsla) -> Icon {
    Icon::empty()
        .path(icon_path(name))
        // Not the Kit's `with_size`, which has five sizes and overrules this one.
        .size(u(size))
        .text_color(color)
}

/// The mark of somebody else in its own color, `size` design pixels large.
pub fn mark_icon(mark: Mark, size: f32, cx: &App) -> Icon {
    Icon::empty()
        .path(mark.path())
        .size(u(size))
        .text_color(cx.tokens().brand(mark.color()))
}

/// A button with a label in the size of the text around it.
pub trait Named {
    /// Sets the label. The Kit's own `label` has one size, which is larger than ours.
    fn named(self, label: impl Into<SharedString>) -> Self;
}

impl Named for Button {
    fn named(self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.accessibility_label(label.clone())
            .child(div().text_size(u(text::BODY)).child(label))
    }
}

/// Scrolls to a control that is not one of the Kit's when Tab gives it the keyboard.
pub trait RevealOnTab: A11yDisabledExt {
    /// At the end of everything else that is said about the control. What scrolls needs a scrollbar
    /// of the Kit for this.
    fn reveal_on_tab(self) -> Self::Output {
        // The Kit scrolls to every control that says whether it is disabled.
        self.a11y_disabled(false)
    }
}

impl<E: A11yDisabledExt> RevealOnTab for E {}

/// A number as a person writes it: without the noise of floating point, and without zeros at the
/// end.
pub fn number(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_owned()
}

/// A share of one in percent, written the same way everywhere.
pub fn percent(share: f64) -> String {
    // Without it, a value just below zero is "-0".
    format!("{:.0} %", (share * 100.0).round() + 0.0)
}

/// Whether a number between these, without a unit, is a share of one: it reads better in percent.
pub fn is_share(min: f64, max: f64, unit: &str) -> bool {
    unit.is_empty() && min >= 0.0 && max <= 2.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::color;

    #[test]
    fn an_icon_has_the_size_that_was_asked_for() {
        let mut icon = icon("flag", 11.0, color(deck_core::color::Rgb::WHITE));
        let size = icon.style().size.clone();
        assert_eq!(size.width, Some(u(11.0).into()));
        // The Kit draws nothing else, unless it is given one of its own sizes on top.
        assert_eq!(size.height, Some(u(11.0).into()));
    }

    #[test]
    fn percent_is_written_one_way() {
        assert_eq!(percent(1.0), "100 %");
        assert_eq!(percent(0.256), "26 %");
        assert_eq!(percent(-0.001), "0 %");
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!(number(0.1 + 0.2), "0.3");
        assert_eq!(number(100.0), "100");
        assert_eq!(number(-0.00001), "0");
    }
}
