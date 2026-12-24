use super::icon;
use crate::theme::{ActiveTokens as _, radius, text, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A row of a list: icon, title, subtitle and something at the right end.
///
/// By default the row is part of a list that owns the keyboard, like the palette's. In a list
/// without that, such as a sidebar, [`Self::tab_stop`] makes each row focusable.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    icon: Option<SharedString>,
    icon_color: Option<Hsla>,
    image: Option<Arc<Path>>,
    title: SharedString,
    highlights: Vec<Range<usize>>,
    subtitle: SharedString,
    trailing: Option<AnyElement>,
    selected: bool,
    destructive: bool,
    tab_stop: bool,
    height: f32,
    role: Role,
    position: Option<(usize, usize)>,
    on_click: Option<ClickHandler>,
}

impl ListRow {
    /// The usual height, in design pixels.
    pub const HEIGHT: f32 = 40.0;

    /// A row with a title.
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon: None,
            icon_color: None,
            image: None,
            title: title.into(),
            highlights: Vec::new(),
            subtitle: SharedString::default(),
            trailing: None,
            selected: false,
            destructive: false,
            tab_stop: false,
            height: Self::HEIGHT,
            role: Role::ListBoxOption,
            position: None,
            on_click: None,
        }
    }

    /// A Lucide icon in front of the title.
    pub fn icon(mut self, name: impl Into<SharedString>) -> Self {
        self.icon = Some(name.into());
        self
    }

    /// Draws the icon in a color that says something, such as a swatch of an accent.
    pub fn icon_color(mut self, color: Option<Hsla>) -> Self {
        self.icon_color = color;
        self
    }

    /// An image file in place of the icon.
    pub fn image(mut self, path: Arc<Path>) -> Self {
        self.image = Some(path);
        self
    }

    /// The byte ranges of the title that match what was typed.
    pub fn highlights(mut self, ranges: Vec<Range<usize>>) -> Self {
        self.highlights = ranges;
        self
    }

    /// Secondary text after the title.
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// What stands at the right end, such as keycaps.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    /// Marks the row as the selected one.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Warns that the row does something that cannot be undone.
    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    /// Lets Tab reach the row, and Enter and Space click it.
    pub fn tab_stop(mut self) -> Self {
        self.tab_stop = true;
        self
    }

    /// Another height, in design pixels.
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// What the row is to assistive technology; an option of a list box by default.
    pub fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }

    /// The place of the row in its list, from 0, and the length of the list. Virtual lists need it,
    /// because assistive technology sees only the rows that exist.
    pub fn position(mut self, index: usize, count: usize) -> Self {
        self.position = Some((index, count));
        self
    }

    /// What a click does.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for ListRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        let (hovered, pressed, ring) = (tokens.hovered, tokens.pressed, tokens.accent);
        let title_color = if self.destructive {
            tokens.danger
        } else {
            tokens.text
        };
        let icon_color = self.icon_color.unwrap_or(if self.destructive {
            tokens.danger
        } else if self.selected {
            tokens.text
        } else {
            tokens.text_secondary
        });
        let highlight = HighlightStyle {
            color: Some(tokens.accent),
            ..Default::default()
        };
        let title = StyledText::new(self.title.clone())
            .with_highlights(self.highlights.into_iter().map(|range| (range, highlight)));

        div()
            .id(self.id)
            .role(self.role)
            .aria_label(self.title)
            .aria_selected(self.selected)
            .when_some(self.position, |this, (index, count)| {
                this.aria_position_in_set(index + 1).aria_size_of_set(count)
            })
            .test_support()
            .when(self.tab_stop, |this| this.tab_index(0))
            .h(u(self.height))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(10.0))
            .px(u(10.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(ring.opacity(0.0))
            .text_size(u(text::BODY))
            .when(self.selected, |this| this.bg(tokens.selected))
            .when(!self.selected, |this| {
                this.hover(|style| style.bg(hovered))
                    .active(|style| style.bg(pressed))
            })
            .focus_visible(|style| style.border_color(ring))
            .when_some(self.icon, |this, name| {
                this.child(icon(&name, 16.0, icon_color))
            })
            .when_some(self.image, |this, path| {
                this.child(img(path).size(u(18.0)).flex_none())
            })
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(relative(0.7))
                    .truncate()
                    .text_color(title_color)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text_tertiary)
                    .child(self.subtitle),
            )
            .children(self.trailing)
            .when_some(self.on_click, |this, handler| this.on_click(handler))
    }
}
