//! Small pieces that several parts of the page are made of.

use super::RecorderPage;
use crate::services::copy_text;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{DISABLED, ROW_INSET, SteadyTooltip as _, icon};
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Selectable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;

/// Space between the edge of a panel and the rows in it.
pub const PANEL_INSET: f32 = 8.0;

/// The height of a [`Row`] with a second line.
pub const ROW_WITH_DETAIL: f32 = 44.0;

/// A one pixel line across.
pub fn line(cx: &App) -> Div {
    div()
        .h(px(1.0))
        .w_full()
        .flex_none()
        .bg(cx.tokens().separator)
}

/// A line between two groups of a panel.
pub fn section_line(cx: &App) -> AnyElement {
    div().py(u(8.0)).child(line(cx)).into_any_element()
}

/// A small button with only an icon. Its name is its tooltip.
pub fn icon_button(
    id: impl Into<ElementId>,
    name: &'static str,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    let label = label.into();
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(name, 14.0, cx.tokens().text_secondary))
        .tooltip(label.clone())
        .accessibility_label(label)
}

/// An [`icon_button`] for something that is on or off.
pub fn toggle_button(
    id: impl Into<ElementId>,
    name: &'static str,
    label: impl Into<SharedString>,
    (is_on, is_enabled): (bool, bool),
    cx: &App,
) -> Button {
    let tokens = cx.tokens();
    let label = label.into();
    let color = if is_on {
        tokens.text
    } else {
        tokens.text_secondary
    };
    // The color of the icon is set here, so the Kit cannot dim it.
    let color = color.opacity(if is_enabled { 1.0 } else { DISABLED });
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(name, 14.0, color))
        .tooltip(label.clone())
        .accessibility_label(label)
        .toggled(is_on)
        .selected(is_on)
        .disabled(!is_enabled)
        .when(is_on, |this| this.bg(tokens.selected))
}

/// An icon that is strong while what it shows is set.
pub fn state_icon(name: &'static str, is_set: bool, cx: &App) -> gpui_kit::component::Icon {
    let tokens = cx.tokens();
    let color = if is_set {
        tokens.text
    } else {
        tokens.text_secondary
    };
    icon(name, 14.0, color)
}

/// Buttons with the text size of everything around them; the Kit's own is a little larger.
pub trait Titled {
    /// Gives the button a text, which is its name as well.
    fn title(self, title: impl Into<SharedString>) -> Self;
}

impl Titled for Button {
    fn title(self, title: impl Into<SharedString>) -> Self {
        let title = title.into();
        self.accessibility_label(title.clone()).child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(u(text::BODY))
                .child(title),
        )
    }
}

/// The size of a small Kit control whose text is as large as everything around it. A size of its
/// own is taken for the height of a line there, the text is 7/8 of it.
pub fn control_size(window: &Window) -> Size {
    Size::Size(crate::theme::to_px(u(text::BODY / 0.875), window))
}

/// A button that shows a value and opens a menu with the others.
pub fn choice<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    options: Vec<(T, SharedString)>,
    current: &T,
    set: impl Fn(&mut RecorderPage, T, &mut Context<RecorderPage>) + Clone + 'static,
    cx: &Context<RecorderPage>,
) -> AnyElement {
    let options = options
        .into_iter()
        .map(|(value, title)| (value, title, None));
    choice_with(id, label, options.collect(), current, set, cx)
}

/// A [`choice`] in which an option can have the reason why it cannot be chosen here. It is in the list
/// all the same, with that reason.
pub fn choice_with<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    options: Vec<(T, SharedString, Option<SharedString>)>,
    current: &T,
    set: impl Fn(&mut RecorderPage, T, &mut Context<RecorderPage>) + Clone + 'static,
    cx: &Context<RecorderPage>,
) -> AnyElement {
    let page = cx.weak_entity();
    let label = label.into();
    let shown = options
        .iter()
        .find(|(value, ..)| value == current)
        .map_or_else(SharedString::default, |(_, title, _)| title.clone());
    let current = current.clone();
    Button::new(id)
        .outline()
        .small()
        .title(shown.clone())
        .dropdown_caret(true)
        .accessibility_label(format!("{label}: {shown}"))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, title, reason)| {
                let (page, value, set) = (page.clone(), value.clone(), set.clone());
                let checked = value == current;
                let title = match reason {
                    Some(reason) => format!("{title} ({reason})").into(),
                    None => title.clone(),
                };
                let item = PopupMenuItem::new(title)
                    .checked(checked)
                    .disabled(reason.is_some());
                menu.item(item.on_click(move |_, _, cx| {
                    // Fails when the page is gone.
                    let _ = page.update(cx, |page, cx| set(page, value.clone(), cx));
                }))
            })
        })
        .into_any_element()
}

/// A label with a control at the right end.
pub fn field(label: impl Into<SharedString>, control: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .min_h(u(32.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(u(8.0))
        .px(u(ROW_INSET))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .child(div().flex_none().max_w(relative(0.7)).child(control))
        .into_any_element()
}

/// A sentence that explains what is above it.
pub fn hint(content: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .px(u(ROW_INSET))
        .pb(u(8.0))
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(cx.tokens().text_secondary)
        .child(content.into())
        .into_any_element()
}

/// What a [`note`] is about.
#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    /// Something does not work.
    Problem,
    /// Something is not set up, or worth knowing.
    Info,
}

/// What the matter is, and what to do about it.
pub fn note(
    id: impl Into<ElementId>,
    tone: Tone,
    matter: impl Into<SharedString>,
    fix: Option<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let matter = matter.into();
    let label = match &fix {
        Some(fix) => format!("{matter} {fix}").into(),
        None => matter.clone(),
    };
    let (sign, role) = match tone {
        Tone::Problem => (icon("triangle-alert", 14.0, tokens.danger), Role::Alert),
        Tone::Info => (icon("info", 14.0, tokens.text_secondary), Role::Note),
    };
    div()
        .id(id)
        .role(role)
        .aria_label(label)
        .test_support()
        .w_full()
        .flex()
        .items_start()
        .gap(u(8.0))
        .p(u(ROW_INSET))
        .rounded(px(radius::CONTROL))
        .bg(tokens.raised)
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .child(sign.mt(u(1.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .gap(u(4.0))
                .child(div().w_full().text_color(tokens.text).child(matter))
                .when_some(fix, |this, fix| {
                    this.child(div().w_full().text_color(tokens.text_secondary).child(fix))
                })
                .children(action.map(|action| div().w_full().pt(u(4.0)).child(action))),
        )
        .into_any_element()
}

/// The same in one line, for the time of a recording: the page must not jump then. The advice is in the
/// tooltip, and an action is at the right end.
pub fn slim_note(
    id: impl Into<ElementId>,
    tone: Tone,
    matter: impl Into<SharedString>,
    fix: impl Into<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let matter = matter.into();
    let whole = format!("{matter} {}", fix.into());
    let whole = SharedString::from(whole.trim_end().to_owned());
    let (sign, role) = match tone {
        Tone::Problem => (icon("triangle-alert", 14.0, tokens.danger), Role::Alert),
        Tone::Info => (icon("info", 14.0, tokens.text_secondary), Role::Note),
    };
    div()
        .id(id)
        .role(role)
        .aria_label(whole.clone())
        .test_support()
        .w_full()
        .h(u(32.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(u(8.0))
        .pl(u(ROW_INSET))
        .pr(u(4.0))
        .rounded(px(radius::CONTROL))
        .bg(tokens.raised)
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(tokens.text)
        .child(sign.flex_none())
        .child(div().flex_1().min_w_0().truncate().child(matter))
        .children(action.map(|action| div().flex_none().child(action)))
        .steady_tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
        .into_any_element()
}

/// Commands for a terminal, as they are typed.
pub fn commands(lines: impl IntoIterator<Item = SharedString>, cx: &App) -> Div {
    let tokens = cx.tokens();
    div()
        .w_full()
        .p(u(8.0))
        .rounded(px(radius::SMALL))
        .bg(tokens.window)
        .text_color(tokens.text)
        .font_family(cx.theme().mono_font_family.clone())
        .children(lines.into_iter().map(|line| div().w_full().child(line)))
}

/// Puts a text on the clipboard.
pub fn copy_button(id: &'static str, title: &'static str, content: String, cx: &App) -> Button {
    Button::new(id)
        .outline()
        .small()
        .icon(icon("copy", 12.0, cx.tokens().text_secondary))
        .title(title)
        // The viewer has it, too, which may end before somebody pastes.
        .on_click(move |_, _, cx| copy_text(content.clone(), cx))
}

/// What stands in front of a [`Row`].
pub enum Lead {
    Icon(&'static str),
    /// Somebody's picture, or the initials.
    Person(String, Option<Arc<RenderImage>>),
}

/// The keyboard of something that is one stop for Tab. An element with a handle of its own does
/// not become a stop by itself.
pub fn list_focus(cx: &App) -> FocusHandle {
    cx.focus_handle().tab_index(0).tab_stop(true)
}

/// A row of a list that owns the keyboard: the list is one stop for Tab, and the row it is at has
/// the ring.
pub struct Row {
    pub title: SharedString,
    pub lead: Lead,
    /// After the title, in a weaker color.
    pub about: SharedString,
    /// A second line below the title, which keeps its end.
    pub detail: SharedString,
    pub is_selected: bool,
    pub has_ring: bool,
    /// Not in use now, as a hidden source.
    pub is_quiet: bool,
}

impl Row {
    pub fn new(lead: Lead, title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            lead,
            about: SharedString::default(),
            detail: SharedString::default(),
            is_selected: false,
            has_ring: false,
            is_quiet: false,
        }
    }

    pub fn render<I: Into<ElementId>>(
        self,
        id: I,
        trailing: Option<AnyElement>,
        cx: &App,
    ) -> impl StatefulInteractiveElement + ParentElement + Styled + Element + use<I> {
        let tokens = cx.tokens();
        let (rest, hovered, pressed) = if self.is_selected {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        let weak = if self.is_selected {
            tokens.text_secondary
        } else {
            tokens.text_tertiary
        };
        let lead = match self.lead {
            Lead::Icon(name) => {
                let color = match (self.is_quiet, self.is_selected) {
                    (true, _) => weak,
                    (_, true) => tokens.text,
                    _ => tokens.text_secondary,
                };
                icon(name, 16.0, color).into_any_element()
            }
            Lead::Person(name, picture) => person_picture(&name, picture, cx).into_any_element(),
        };
        let height = match self.detail.is_empty() {
            true => 32.0,
            false => ROW_WITH_DETAIL,
        };
        let detail = (!self.detail.is_empty()).then(|| {
            div()
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(weak)
                .child(self.detail)
        });
        div()
            .id(id)
            .role(Role::ListBoxOption)
            .aria_label(self.title.clone())
            .aria_selected(self.is_selected)
            .test_support()
            .h(u(height))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(12.0))
            .px(u(ROW_INSET - 1.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(if self.has_ring {
                tokens.accent
            } else {
                tokens.accent.opacity(0.0)
            })
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .child(
                div()
                    .w(u(20.0))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(lead),
            )
            .child({
                let title = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .flex_shrink(1.0)
                            .min_w_0()
                            .truncate()
                            .when(self.is_quiet, |this| this.text_color(weak))
                            .child(self.title),
                    )
                    .when(!self.about.is_empty(), |this| {
                        this.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(weak)
                                .child(self.about),
                        )
                    });
                match detail {
                    None => title,
                    Some(detail) => div()
                        .flex_1()
                        .min_w_0()
                        .child(title.line_height(u(20.0)))
                        .child(detail),
                }
            })
            .children(trailing)
    }
}

pub fn person_picture(name: &str, picture: Option<Arc<RenderImage>>, cx: &App) -> Avatar {
    let size = u(20.0).to_pixels(cx.theme().font_size);
    let avatar = Avatar::new().name(name.to_owned()).with_size(size);
    match picture {
        Some(picture) => avatar.src(picture),
        None => avatar,
    }
}

/// The box of something that is ticked as a whole.
pub fn check_box(is_on: bool, cx: &App) -> Div {
    let tokens = cx.tokens();
    div()
        .size(u(16.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .map(|this| {
            if is_on {
                this.border_color(tokens.accent)
                    .bg(tokens.accent)
                    .child(icon("check", 12.0, tokens.on_accent))
            } else {
                this.border_color(tokens.text_tertiary)
            }
        })
}

/// Where something is to be when it was scrolled to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// Anywhere where it can be seen.
    Near,
    /// At the top.
    Top,
}

/// Scrolls as far as it takes to show the element, once it is known where that is.
pub fn reveal<E: IntoElement + ParentElement + Styled + 'static>(
    element: E,
    scroll: &ScrollHandle,
) -> E {
    bring(element, scroll, Align::Near)
}

/// [`reveal`] for an element that has to be at a certain place.
pub fn bring<E: IntoElement + ParentElement + Styled + 'static>(
    element: E,
    scroll: &ScrollHandle,
    align: Align,
) -> E {
    let scroll = scroll.clone();
    element.relative().on_prepaint(move |bounds, window, _| {
        let view = scroll.bounds();
        if view.size.width <= px(0.0) || view.size.height <= px(0.0) {
            return;
        }
        let old = scroll.offset();
        let most = scroll.max_offset();
        let to =
            |at: Pixels, len: Pixels, from: Pixels, room: Pixels, old: Pixels, most: Pixels| {
                let new = if at < from || align == Align::Top {
                    old + from - at
                } else if at + len > from + room {
                    old - (at + len - from - room)
                } else {
                    old
                };
                new.min(px(0.0)).max(-most.max(px(0.0)))
            };
        let new = point(
            to(
                bounds.origin.x,
                bounds.size.width.min(view.size.width),
                view.origin.x,
                view.size.width,
                old.x,
                most.x,
            ),
            to(
                bounds.origin.y,
                bounds.size.height.min(view.size.height),
                view.origin.y,
                view.size.height,
                old.y,
                most.y,
            ),
        );
        if new != old {
            scroll.set_offset(new);
            window.on_next_frame(|window, _| window.refresh());
        }
    })
}

/// Keeps the row with the keyboard in view while Tab goes through the controls of a panel.
#[derive(Default)]
pub struct FocusRows {
    rows: Vec<FocusHandle>,
    last: Option<usize>,
}

impl FocusRows {
    pub fn wrap(
        &mut self,
        content: Vec<AnyElement>,
        scroll: &ScrollHandle,
        window: &Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        while self.rows.len() < content.len() {
            self.rows.push(cx.focus_handle());
        }
        let at = self
            .rows
            .iter()
            .position(|row| row.contains_focused(window, cx));
        let is_new = at != self.last && window.last_input_was_keyboard();
        self.last = at;
        content
            .into_iter()
            .enumerate()
            .map(|(index, child)| {
                let row = div().w_full().track_focus(&self.rows[index]).child(child);
                if is_new && at == Some(index) {
                    reveal(row, scroll).into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect()
    }
}
