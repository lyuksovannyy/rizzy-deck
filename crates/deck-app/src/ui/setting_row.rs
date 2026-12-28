//! Settings on the page of a feature: rows with lines between them, below a title.

use super::{DISABLED, EntryMenu as _, ROW_INSET, SectionHeader};
use crate::theme::{ActiveTokens as _, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// With more letters than this a description is long: more than two or three lines of the least width.
const LONG: usize = 100;

/// The place of the title and the description in a row that wraps, beside a control or above it.
///
/// The control goes below where it does not fit beside the least width of this. For a long description that is half
/// of the row, or a wide control would leave it a narrow column of many lines. In a narrow row half would be less
/// than what every description gets.
pub(crate) fn setting_text(description: &str) -> Div {
    let is_long = description.chars().nth(LONG).is_some();
    div()
        .flex_1()
        .min_w(u(200.0))
        // The row wraps by the larger of the two.
        .when(is_long, |this| this.flex_basis(relative(0.5)))
        .line_height(u(20.0))
}

/// A title with what it is about on the left, and something to change it with on the right, or below
/// where there is no room for it.
pub struct SettingRow {
    id: SharedString,
    title: SharedString,
    about: SharedString,
    error: Option<SharedString>,
    is_wide: bool,
    is_tall: bool,
    is_disabled: bool,
    menu: Option<Box<RowMenu>>,
}

/// Adds what can be done with the setting to a menu.
type RowMenu = dyn Fn(PopupMenu, &App) -> PopupMenu;

impl SettingRow {
    /// `about` may be empty.
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        about: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            about: about.into(),
            error: None,
            is_wide: false,
            is_tall: false,
            is_disabled: false,
            menu: None,
        }
    }

    /// What a right click anywhere in the row offers, which is what its control can do.
    pub fn menu(mut self, menu: impl Fn(PopupMenu, &App) -> PopupMenu + 'static) -> Self {
        self.menu = Some(Box::new(menu));
        self
    }

    /// Why the value was refused.
    pub fn error(mut self, error: Option<SharedString>) -> Self {
        self.error = error;
        self
    }

    /// The control takes the whole width, below the text.
    pub fn wide(mut self, is_wide: bool) -> Self {
        self.is_wide = is_wide;
        self
    }

    /// The control is a list, and the title belongs at its top.
    pub fn tall(mut self, is_tall: bool) -> Self {
        self.is_tall = is_tall;
        self
    }

    /// It cannot be changed now.
    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }

    /// The row with this control.
    pub fn render(self, control: impl IntoElement, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let has_about = !self.about.is_empty();
        let menu = self.menu;
        let row = div()
            .id(self.id)
            .test_support()
            .flex()
            .flex_wrap()
            .map(|this| match self.is_tall {
                true => this.items_start(),
                false => this.items_center(),
            })
            .justify_end()
            .gap_x(u(24.0))
            .gap_y(u(8.0))
            .px(u(ROW_INSET))
            .py(u(if has_about { 12.0 } else { 8.0 }))
            .child(
                setting_text(&self.about)
                    .child(
                        div()
                            .when(self.is_disabled, |this| this.opacity(DISABLED))
                            .child(self.title),
                    )
                    .when(has_about, |this| {
                        this.child(div().text_color(tokens.text_secondary).child(self.about))
                    })
                    .when_some(self.error, |this, error| {
                        this.child(
                            div()
                                .id("error")
                                .role(Role::Alert)
                                .aria_label(error.clone())
                                .test_support()
                                .text_color(tokens.danger)
                                .child(error),
                        )
                    }),
            )
            .child(
                div()
                    .max_w_full()
                    .when(self.is_wide, |this| this.w_full())
                    .child(control),
            );
        match menu {
            Some(menu) => row
                .entry_menu(None, |_, _| {}, move |popup, _, cx| menu(popup, cx))
                .into_any_element(),
            None => row.into_any_element(),
        }
    }
}

/// Rows below a title, with lines between them.
pub fn setting_group(
    title: &'static str,
    rows: Vec<AnyElement>,
    cx: &App,
) -> impl IntoElement + use<> {
    let separator = cx.tokens().separator;
    let rows = rows.into_iter().enumerate().map(move |(index, row)| {
        div()
            .when(index > 0, |this| {
                this.child(div().h(px(1.0)).mx(u(ROW_INSET)).bg(separator))
            })
            .child(row)
    });
    div()
        .flex_none()
        .pb(u(16.0))
        .child(SectionHeader::new(title))
        .children(rows)
}
