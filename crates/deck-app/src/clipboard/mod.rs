//! The clipboard history on the screen: the list with its preview and its actions, which the popup
//! and the page of the main window share.
//!
//! [`HistoryView`] is that view. `list` has what is shown and selected and `menu` the actions, both
//! without a window. The history itself is in `deck-clipboard`, behind
//! [`services::Clipboard`](crate::services::Clipboard), and the window of the popup is with the
//! others in [`shell`](crate::shell).

pub mod list;
mod look;
pub mod menu;
mod preview;
mod view;

pub(crate) use look::bytes;
pub use look::title_of;
pub use view::{HistoryEvent, HistoryView, Mode};

/// Registers the keys of the list. After the Kit's, which they take precedence over in the search
/// field.
pub fn install(cx: &mut gpui_kit::App) {
    view::bind_keys(cx);
}
