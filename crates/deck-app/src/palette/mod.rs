//! The command palette.
//!
//! [`PaletteView`] is the user interface and knows nothing about what it finds. What it shows
//! comes from the application's [`PaletteModel`]: text goes in, sections of rows come out, and a
//! chosen action goes back. [`BuiltinModel`] answers from `deck-core` alone, with commands and
//! settings; [`set_model`] puts another one in its place, such as the full search engine.

mod builtin;
mod details;
mod model;
mod view;

pub use builtin::BuiltinModel;
pub(crate) use builtin::section_title;
pub use details::Details;
pub use model::{
    Accessory, Action, Outcome, PaletteModel, Results, Row, RowIcon, RowKind, Section, SubView,
    Updates,
};
pub use view::{PaletteEvent, PaletteView};

use gpui_kit::{App, Global};
use std::cell::RefCell;
use std::rc::Rc;

/// The model, shared by every palette window that opens.
type SharedModel = Rc<RefCell<Box<dyn PaletteModel>>>;

struct ActiveModel(SharedModel);

impl Global for ActiveModel {}

/// Registers the palette's keys and starts with the [`BuiltinModel`].
pub fn install(cx: &mut App) {
    view::bind_keys(cx);
    if !cx.has_global::<ActiveModel>() {
        set_model(BuiltinModel, cx);
    }
}

/// Uses another model, from the next time the palette opens.
pub fn set_model(model: impl PaletteModel, cx: &mut App) {
    cx.set_global(ActiveModel(Rc::new(RefCell::new(Box::new(model)))));
}

fn model(cx: &App) -> SharedModel {
    cx.global::<ActiveModel>().0.clone()
}
