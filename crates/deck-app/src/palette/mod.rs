//! The command palette.
//!
//! [`PaletteView`] is the user interface and knows nothing about what it finds. What it shows
//! comes from the application's [`PaletteModel`]: text goes in, sections of rows come out, and a
//! chosen action goes back. The model is the [`EngineModel`], over the search engine of
//! [`Services::finder`](crate::services::Services::finder); [`set_model`] puts another one in its
//! place, for tests.

mod about;
mod details;
mod engine;
mod file_icon;
mod fix_layout;
mod icons;
mod model;
mod view;

pub(crate) use about::section_title;
pub use details::Details;
pub use engine::{AskHandler, EngineModel, set_ask_handler};
pub(crate) use fix_layout::search as fix_layout;
pub(crate) use icons::{app_image, row_icon};
pub use model::{
    Accessory, Action, After, Finish, Nothing, Outcome, PaletteModel, Results, Row, RowIcon,
    RowKind, Search, Section, SubView, Updates,
};
pub use view::{PaletteEvent, PaletteView, has_own_footer};

use gpui_kit::{App, Global};
use std::cell::RefCell;
use std::rc::Rc;

/// The model, shared by every palette window that opens.
type SharedModel = Rc<RefCell<Box<dyn PaletteModel>>>;

struct ActiveModel(SharedModel);

impl Global for ActiveModel {}

/// Registers the palette's keys and starts with the [`EngineModel`].
pub fn install(cx: &mut App) {
    view::bind_keys(cx);
    if !cx.has_global::<ActiveModel>() {
        set_model(EngineModel::new(crate::services::Services::global(cx)), cx);
    }
}

/// Uses another model, from the next time the palette opens.
pub fn set_model(model: impl PaletteModel, cx: &mut App) {
    cx.set_global(ActiveModel(Rc::new(RefCell::new(Box::new(model)))));
}

fn model(cx: &App) -> SharedModel {
    cx.global::<ActiveModel>().0.clone()
}
