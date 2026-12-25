//! The controls of the Appearance section: the theme with a preview of each choice, and the accent
//! color.

use super::control::SettingControl;
use crate::theme::{self, ActiveTokens as _, Tokens, radius, text, u};
use crate::ui::{icon, step};
use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The theme's choices as the store has them, with their labels.
const THEMES: [(Theme, &str, &str); 3] = [
    (Theme::System, "system", "System"),
    (Theme::Dark, "dark", "Dark"),
    (Theme::Light, "light", "Light"),
];

/// Three small windows, one for each choice.
pub(super) fn theme_picker(
    appearance: &Appearance,
    focus: &FocusHandle,
    cx: &mut Context<SettingControl>,
) -> AnyElement {
    let tokens = cx.tokens();
    let selected = THEMES
        .iter()
        .position(|(theme, ..)| *theme == appearance.theme);
    let accent = appearance.accent;
    div()
        .id("theme")
        .role(Role::RadioGroup)
        .aria_label("Theme")
        .test_support()
        .track_focus(focus)
        .tab_index(0)
        .flex()
        .gap(u(8.0))
        .p(px(3.0))
        // The previews line up with the other controls; the rings around them stick out.
        .mr(px(-7.0))
        .rounded(px(radius::PANEL))
        .border_1()
        .border_color(tokens.accent.opacity(0.0))
        .focus_visible(|style| style.border_color(tokens.accent))
        .on_key_down(cx.listener(move |control, event: &KeyDownEvent, _, cx| {
            if let Some(index) = step(&event.keystroke.key, selected, THEMES.len()) {
                cx.stop_propagation();
                control.commit(THEMES[index].1, cx);
            }
        }))
        .children(
            THEMES
                .into_iter()
                .enumerate()
                .map(|(index, (theme, value, label))| {
                    let is_selected = selected == Some(index);
                    let hovered = tokens.outline;
                    div()
                        .id(value)
                        .role(Role::RadioButton)
                        .aria_label(label)
                        .aria_selected(is_selected)
                        .test_support()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(u(8.0))
                        .text_size(u(text::BODY))
                        .text_color(if is_selected {
                            tokens.text
                        } else {
                            tokens.text_secondary
                        })
                        .child(
                            div()
                                .p(px(2.0))
                                .rounded(px(radius::CONTROL + 3.0))
                                .border_1()
                                .border_color(if is_selected {
                                    tokens.accent
                                } else {
                                    tokens.accent.opacity(0.0)
                                })
                                .when(!is_selected, |this| {
                                    this.hover(|style| style.border_color(hovered))
                                })
                                .child(preview(theme, accent, tokens.outline)),
                        )
                        .child(label)
                        .on_click(cx.listener(move |control, _, _, cx| control.commit(value, cx)))
                }),
        )
        .into_any_element()
}

/// A window with a sidebar, two lines of text and a selected row, in the theme's own colors.
fn preview(theme: Theme, accent: Accent, frame: Hsla) -> impl IntoElement {
    let side = |dark: bool, left: bool, right: bool| {
        let tokens = Tokens::new(dark, accent.palette(dark), false, 1.0);
        let line = |width: f32, color: Hsla| {
            div()
                .h(px(3.0))
                .w(relative(width))
                .rounded(px(2.0))
                .bg(color)
        };
        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(u(4.0))
            .px(u(8.0))
            .bg(tokens.window)
            .when(left, |this| this.rounded_l(px(radius::CONTROL)))
            .when(right, |this| this.rounded_r(px(radius::CONTROL)))
            .child(line(0.5, tokens.text))
            .child(line(0.9, tokens.text_tertiary.opacity(0.6)))
            .child(line(0.7, tokens.accent))
    };
    div()
        .w(u(80.0))
        .h(u(52.0))
        .flex()
        .rounded(px(radius::CONTROL))
        .border_1()
        .border_color(frame)
        .map(|this| match theme {
            Theme::Dark => this.child(side(true, true, true)),
            Theme::Light => this.child(side(false, true, true)),
            Theme::System => this
                .child(side(true, true, false))
                .child(side(false, false, true)),
        })
}

/// A swatch for each preset, and a picker for any other color.
pub(super) fn accent_picker(
    appearance: &Appearance,
    picker: &Entity<ColorPickerState>,
    focus: &FocusHandle,
    window: &Window,
    cx: &mut Context<SettingControl>,
) -> AnyElement {
    let tokens = cx.tokens();
    let dark = tokens.dark;
    let presets = Accent::presets();
    let accent = appearance.accent;
    let selected = presets.iter().position(|preset| *preset == accent);
    let ring = move |on: bool| {
        if on {
            tokens.accent
        } else {
            tokens.accent.opacity(0.0)
        }
    };
    let custom = color_button(
        picker,
        selected.is_none().then(|| theme::color(accent.color(dark))),
        selected.is_none(),
        presets
            .iter()
            .map(|preset| theme::color(preset.color(dark)))
            .collect(),
        "Custom color".into(),
        window,
        cx,
    );
    div()
        .flex()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap(u(4.0))
        .child(
            div()
                .id("accent")
                .role(Role::RadioGroup)
                .aria_label("Accent color")
                .test_support()
                .track_focus(focus)
                .tab_index(0)
                .flex()
                .flex_wrap()
                .items_center()
                .p(px(2.0))
                .rounded_full()
                .border_1()
                .border_color(ring(false))
                .focus_visible(|style| style.border_color(tokens.accent))
                .on_key_down(cx.listener(move |control, event: &KeyDownEvent, _, cx| {
                    if let Some(index) = step(&event.keystroke.key, selected, presets.len()) {
                        cx.stop_propagation();
                        control.commit(presets[index].to_string(), cx);
                    }
                }))
                .children(presets.iter().enumerate().map(|(index, preset)| {
                    let is_selected = selected == Some(index);
                    let color = theme::color(preset.color(dark));
                    let hovered = tokens.outline;
                    div()
                        .id(preset.title())
                        .role(Role::RadioButton)
                        .aria_label(preset.title())
                        .aria_selected(is_selected)
                        .test_support()
                        .flex_none()
                        .p(px(2.0))
                        .rounded_full()
                        .border_2()
                        .border_color(ring(is_selected))
                        .when(!is_selected, |this| {
                            this.hover(|style| style.border_color(hovered))
                        })
                        .child(
                            div()
                                .size(u(16.0))
                                .rounded_full()
                                .border_1()
                                .border_color(color.opacity(0.0))
                                .bg(color),
                        )
                        .tooltip(|window, cx| Tooltip::new(preset.title()).build(window, cx))
                        .on_click(cx.listener(move |control, _, _, cx| {
                            control.commit(preset.to_string(), cx);
                        }))
                })),
        )
        .child(div().w(px(1.0)).h(u(16.0)).mx(u(4.0)).bg(tokens.separator))
        .child(custom)
        .into_any_element()
}

/// A round button that shows a color and opens a picker for it. Without a color it shows that one
/// can be picked.
pub(super) fn color_button(
    picker: &Entity<ColorPickerState>,
    color: Option<Hsla>,
    selected: bool,
    featured: Vec<Hsla>,
    label: SharedString,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let hidden = tokens.accent.opacity(0.0);
    // The Kit's picker draws no focus ring of its own.
    let focused = picker.focus_handle(cx).is_focused(window) && window.last_input_was_keyboard();
    let (ring, hovered) = (tokens.accent, tokens.outline);
    let tooltip = label.clone();
    div()
        .id("custom-color")
        .test_support()
        .relative()
        .flex_none()
        // The circle lines up with the other controls; the ring around it sticks out.
        .mr(px(-4.0))
        .p(px(2.0))
        .rounded_full()
        .border_2()
        .border_color(if selected || focused { ring } else { hidden })
        .when(focused, |this| this.bg(tokens.selected))
        .when(!selected && !focused, |this| {
            this.hover(|style| style.border_color(hovered))
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(
            div()
                .size(u(16.0))
                .rounded_full()
                .border_1()
                .border_color(tokens.outline)
                .flex()
                .items_center()
                .justify_center()
                .map(|this| match color {
                    Some(color) => this.bg(color),
                    None => this
                        .bg(tokens.raised)
                        .child(icon("plus", 12.0, tokens.text_secondary)),
                }),
        )
        // The picker's own swatch is square, so its button is laid over the circle, invisible.
        .child(
            div().absolute().top(px(-2.0)).left(px(-2.0)).child(
                ColorPicker::new(picker)
                    .icon(icon("plus", 24.0, hidden))
                    .anchor(Anchor::TopRight)
                    .when(!featured.is_empty(), |this| this.featured_colors(featured))
                    .accessibility_label(label),
            ),
        )
}
