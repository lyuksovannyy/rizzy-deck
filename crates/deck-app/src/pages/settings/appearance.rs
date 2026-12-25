//! The controls of the Appearance section: the theme with a preview of each choice, and the accent
//! color.

use super::control::SettingControl;
use crate::theme::{self, ActiveTokens as _, Tokens, radius, text, u};
use crate::ui::{Swatches, color_button, step};
use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::color_picker::ColorPickerState;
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
    let dark = cx.tokens().dark;
    let presets = Accent::presets();
    let accent = appearance.accent;
    let selected = presets.iter().position(|preset| *preset == accent);
    let colors: Vec<_> = presets
        .iter()
        .map(|preset| (preset.title().into(), theme::color(preset.color(dark))))
        .collect();
    let custom = color_button(
        picker,
        selected.is_none().then(|| theme::color(accent.color(dark))),
        selected.is_none(),
        colors.iter().map(|(_, color)| *color).collect(),
        "Custom color".into(),
        window,
        cx,
    );
    let this = cx.entity();
    Swatches::new("accent", "Accent color", colors, selected)
        .custom(custom)
        .track_focus(focus)
        .on_change(move |index, _, cx| {
            this.update(cx, |control, cx| {
                control.commit(presets[index].to_string(), cx);
            });
        })
        .into_any_element()
}
