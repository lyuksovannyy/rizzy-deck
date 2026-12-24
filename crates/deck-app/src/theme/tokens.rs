//! The application's palette. The only place with color values.

use super::{alpha, color};
use deck_core::accent::AccentPalette;
use deck_core::color::Rgb;
use gpui_kit::component::ThemeColor;
use gpui_kit::{Global, Hsla};

/// Colors the Kit's theme has no name for, and the settings they come from.
///
/// Surfaces are translucent tints rather than flat colors, so that they work over glass and over
/// each other.
#[derive(Debug, Clone, PartialEq)]
pub struct Tokens {
    /// Whether this is the dark theme.
    pub dark: bool,
    /// Whether windows are translucent over a blurred background.
    pub glass: bool,
    /// The background of a window; translucent with glass.
    pub window: Hsla,
    /// A surface that floats over others. Always opaque, since it covers text.
    pub panel: Hsla,
    /// A quiet fill that sets a control apart from the window.
    pub raised: Hsla,
    /// The fill of a row or control under the pointer.
    pub hovered: Hsla,
    /// The fill of a row or control while it is pressed.
    pub pressed: Hsla,
    /// The tint of the selected row.
    pub selected: Hsla,
    /// Titles and values.
    pub text: Hsla,
    /// Descriptions and subtitles.
    pub text_secondary: Hsla,
    /// Section headers, hints and placeholders.
    pub text_tertiary: Hsla,
    /// One pixel lines.
    pub separator: Hsla,
    /// The outline of a control.
    pub outline: Hsla,
    /// The face of a keycap.
    pub keycap: Hsla,
    /// The outline of a keycap.
    pub keycap_border: Hsla,
    /// The accent color.
    pub accent: Hsla,
    /// The accent under the pointer.
    pub accent_hover: Hsla,
    /// The accent while pressed.
    pub accent_active: Hsla,
    /// Text on the accent.
    pub on_accent: Hsla,
    /// Errors and destructive actions.
    pub danger: Hsla,
}

impl Global for Tokens {}

impl Tokens {
    /// The tokens for a theme and an accent. `opacity` is that of the window's background.
    pub fn new(dark: bool, accent: AccentPalette, glass: bool, opacity: f32) -> Self {
        let hex = Rgb::from_u32;
        let ink = if dark { Rgb::WHITE } else { Rgb::BLACK };
        let tint = |on_dark: f32, on_light: f32| alpha(ink, if dark { on_dark } else { on_light });
        let pick = |on_dark: u32, on_light: u32| color(hex(if dark { on_dark } else { on_light }));
        Self {
            dark,
            glass,
            window: pick(0x161618, 0xf7f7f8).opacity(opacity),
            panel: pick(0x212124, 0xffffff),
            raised: tint(0.06, 0.045),
            hovered: tint(0.05, 0.04),
            pressed: tint(0.09, 0.075),
            selected: alpha(accent.subtle.color, accent.subtle.alpha),
            text: pick(0xededef, 0x1a1a1c),
            text_secondary: pick(0xa6a6ae, 0x55555d),
            text_tertiary: pick(0x8c8c95, 0x6a6a73),
            separator: tint(0.08, 0.09),
            outline: tint(0.12, 0.16),
            keycap: tint(0.08, 0.05),
            keycap_border: tint(0.10, 0.12),
            accent: color(accent.base),
            accent_hover: color(accent.hover),
            accent_active: color(accent.active),
            on_accent: color(accent.on_accent),
            danger: pick(0xf4707a, 0xc42b36),
        }
    }

    /// Colors the Kit's components with these tokens.
    pub fn write_to(&self, theme: &mut ThemeColor) {
        let clear = self.window.opacity(0.0);
        let white = color(Rgb::WHITE);

        theme.background = self.window;
        theme.foreground = self.text;
        theme.muted = self.raised;
        theme.muted_foreground = self.text_secondary;
        theme.border = self.separator;
        theme.input = self.outline;
        theme.window_border = self.outline;
        theme.popover = self.panel;
        theme.popover_foreground = self.text;
        theme.caret = self.accent;
        theme.ring = self.accent;
        theme.selection = self.accent.opacity(0.35);
        theme.drag_border = self.accent;
        theme.drop_target = self.selected;
        theme.progress_bar = self.accent;
        theme.skeleton = self.raised;

        // Highlighted menu and select items.
        theme.accent = self.selected;
        theme.accent_foreground = self.text;

        theme.primary = self.accent;
        theme.primary_hover = self.accent_hover;
        theme.primary_active = self.accent_active;
        theme.primary_foreground = self.on_accent;
        theme.button_primary = self.accent;
        theme.button_primary_hover = self.accent_hover;
        theme.button_primary_active = self.accent_active;
        theme.button_primary_foreground = self.on_accent;

        theme.secondary = self.raised;
        theme.secondary_hover = self.pressed;
        theme.secondary_active = self.pressed;
        theme.secondary_foreground = self.text;
        theme.button = self.raised;
        theme.button_hover = self.pressed;
        theme.button_active = self.pressed;
        theme.button_foreground = self.text;
        theme.button_secondary = self.raised;
        theme.button_secondary_hover = self.pressed;
        theme.button_secondary_active = self.pressed;
        theme.button_secondary_foreground = self.text;

        theme.danger = self.danger;
        theme.link = self.accent;
        theme.link_hover = self.accent_hover;
        theme.link_active = self.accent_active;

        theme.switch = self.outline;
        theme.switch_thumb = white;
        theme.slider_bar = self.accent;
        theme.slider_thumb = white;

        theme.list = clear;
        theme.list_even = clear;
        theme.list_head = clear;
        theme.list_hover = self.hovered;
        theme.list_active = self.selected;
        theme.list_active_border = clear;
        theme.list_highlight_foreground = self.accent;
        theme.table = clear;
        theme.table_even = clear;
        theme.table_head = clear;
        theme.table_head_foreground = self.text_tertiary;
        theme.table_hover = self.hovered;
        theme.table_active = self.selected;
        theme.table_active_border = clear;
        theme.table_row_border = self.separator;

        theme.tab = clear;
        theme.tab_bar = clear;
        theme.tab_bar_segmented = self.raised;
        theme.tab_active = self.pressed;
        theme.tab_active_foreground = self.text;
        theme.tab_foreground = self.text_secondary;

        theme.scrollbar = clear;
        theme.scrollbar_thumb = self.text_tertiary.opacity(0.35);
        theme.scrollbar_thumb_hover = self.text_tertiary.opacity(0.6);

        theme.title_bar = clear;
        theme.title_bar_border = self.separator;
        theme.status_bar = clear;
        theme.status_bar_border = self.separator;
        theme.sidebar = clear;
        theme.sidebar_border = self.separator;
        theme.sidebar_foreground = self.text_secondary;
        theme.sidebar_accent = self.selected;
        theme.sidebar_accent_foreground = self.text;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::to_rgb;
    use deck_core::accent::Accent;

    #[test]
    fn text_is_readable_on_window_and_panel() {
        for dark in [true, false] {
            let tokens = Tokens::new(dark, Accent::Green.palette(dark), false, 1.0);
            for surface in [tokens.window, tokens.panel] {
                for text in [
                    tokens.text,
                    tokens.text_secondary,
                    tokens.text_tertiary,
                    tokens.danger,
                ] {
                    let contrast = to_rgb(text).contrast(to_rgb(surface));
                    assert!(contrast >= 4.5, "{contrast} dark={dark}");
                }
            }
        }
    }
}
