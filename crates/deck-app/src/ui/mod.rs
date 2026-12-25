//! Building blocks shared by the palette, the settings and the feature pages.
//!
//! These cover what GPUI Kit has no component for. Buttons, inputs, switches, sliders and the like
//! come from the Kit, whose theme follows the same settings.

mod empty_state;
mod keycap;
mod list_row;
mod scaffold;
mod section_header;
mod segmented;
mod shortcut_field;
mod switch;

pub use empty_state::EmptyState;
pub use keycap::Keycaps;
pub use list_row::{ListRow, row_frame};
pub use scaffold::PageScaffold;
pub use section_header::SectionHeader;
pub use segmented::{Segmented, step};
pub use shortcut_field::{ShortcutField, ShortcutFieldEvent};
pub use switch::Switch;

use crate::assets::icon_path;
use crate::theme::u;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{Hsla, Styled as _};

/// The space between the edge of a row and its content, in design pixels. Headers, search fields and
/// buttons above a list use it, too, so that everything starts on the same line.
pub const ROW_INSET: f32 = 12.0;
/// The space between an icon and its text, in design pixels.
pub const ICON_GAP: f32 = 12.0;

/// The opacity of a control that cannot be used right now.
pub const DISABLED: f32 = 0.5;

/// An icon by its Lucide name, `size` design pixels large. See [`crate::assets`] for the names.
pub fn icon(name: &str, size: f32, color: Hsla) -> Icon {
    Icon::empty()
        .path(icon_path(name))
        .with_size(gpui_kit::component::Size::Medium)
        .size(u(size))
        .text_color(color)
}

/// A number as a person writes it: without the noise of floating point, and without zeros at the
/// end.
pub fn number(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_short() {
        assert_eq!(number(0.1 + 0.2), "0.3");
        assert_eq!(number(100.0), "100");
        assert_eq!(number(-0.00001), "0");
    }
}
