//! The application's palette. The only place with color values, but for the marks of others in
//! [`crate::assets`].

use super::{alpha, color, to_rgb};
use deck_core::accent::{Accent, AccentPalette};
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
    ///
    /// Text on it is [`Self::text`] or [`Self::text_secondary`]; the tertiary one is too weak.
    pub selected: Hsla,
    /// The selected row under the pointer.
    pub selected_hover: Hsla,
    /// The selected row while it is pressed.
    pub selected_pressed: Hsla,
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
    /// The track of a switch that is off.
    pub control_off: Hsla,
    /// The face of a keycap.
    pub keycap: Hsla,
    /// The outline of a keycap.
    pub keycap_border: Hsla,
    /// The accent color, for fills, rings and the caret. One that would not stand out from the
    /// window is replaced by a lighter or darker one of the same hue.
    pub accent: Hsla,
    /// The accent under the pointer.
    pub accent_hover: Hsla,
    /// The accent while pressed.
    pub accent_active: Hsla,
    /// The accent as the color of a text, such as a link.
    pub accent_text: Hsla,
    /// Text on the accent.
    pub on_accent: Hsla,
    /// Errors and destructive actions.
    pub danger: Hsla,
    /// Something that works only in part.
    pub warning: Hsla,
    /// Text on a fill of [`Self::danger`].
    pub on_danger: Hsla,
    /// Over a picture of the screen, to set apart what is selected in it.
    pub scrim: Hsla,
}

impl Global for Tokens {}

/// What text needs against its background, by WCAG AA.
const TEXT_CONTRAST: f64 = 4.5;
/// What a focus ring, a switch or an icon needs against its surroundings, by WCAG AA.
const CONTROL_CONTRAST: f64 = 3.0;
/// With less than this, the mark of somebody else is lost in what is behind it.
const MARK_CONTRAST: f64 = 1.5;
/// The least contrast between the selected row and the window around it.
const SELECTION_CONTRAST: f64 = 1.2;

impl Tokens {
    /// The tokens for a theme and an accent. `opacity` is that of the window's background.
    ///
    /// Text and controls are made as strong as they have to be to stay readable, whatever the
    /// accent, and with glass whatever is behind the window: anything from black to white.
    pub fn new(dark: bool, accent: AccentPalette, glass: bool, opacity: f32) -> Self {
        let hex = Rgb::from_u32;
        let ink = if dark { Rgb::WHITE } else { Rgb::BLACK };
        let tint = |on_dark: f32, on_light: f32| alpha(ink, if dark { on_dark } else { on_light });
        let pick = |on_dark: u32, on_light: u32| hex(if dark { on_dark } else { on_light });

        let window = pick(0x161618, 0xf7f7f8);
        let panel = pick(0x212124, 0xffffff);
        // Everything between these two may be on the screen.
        let surfaces = [
            over(color(window).opacity(opacity), Rgb::BLACK),
            over(color(window).opacity(opacity), Rgb::WHITE),
            panel,
        ];
        let on = |fill: Hsla| surfaces.map(|surface| over(fill, surface));

        let raised = tint(0.06, 0.045);
        let hovered = tint(0.05, 0.04);
        let keycap = tint(0.08, 0.05);

        // An accent that can hardly be told from the window is of no use there: the same hue is
        // used as light or as dark as it takes.
        let base = strengthen(accent.base, dark, |candidate| {
            let selected = selection(candidate, ink, dark, &surfaces, 1.0);
            contrast(candidate, &surfaces) >= CONTROL_CONTRAST
                && contrast(candidate, &on(selected)) >= CONTROL_CONTRAST
        });
        let accent = if base == accent.base {
            accent
        } else {
            Accent::Custom(base).palette(dark)
        };
        let selected = selection(base, ink, dark, &surfaces, 1.0);
        let selected_hover = selection(base, ink, dark, &surfaces, 1.25);
        let selected_pressed = selection(base, ink, dark, &surfaces, 1.5);

        // A keycap on a selected row is the hardest place for text.
        let selected_keycap = on(selected).map(|surface| over(keycap, surface));
        let text_on = |wanted: Rgb, fills: &[[Rgb; 3]]| {
            color(strengthen(wanted, dark, |candidate| {
                contrast(candidate, &surfaces) >= TEXT_CONTRAST
                    && fills
                        .iter()
                        .all(|fill| contrast(candidate, fill) >= TEXT_CONTRAST)
            }))
        };
        let control_off = (0..=60)
            .map(|step| alpha(ink, 0.25 + step as f32 * 0.01))
            .find(|fill| {
                surfaces
                    .iter()
                    .all(|surface| over(*fill, *surface).contrast(*surface) >= CONTROL_CONTRAST)
            })
            .unwrap_or(color(ink));

        Self {
            dark,
            glass,
            window: color(window).opacity(opacity),
            panel: color(panel),
            raised,
            hovered,
            pressed: tint(0.09, 0.075),
            selected,
            selected_hover,
            selected_pressed,
            text: text_on(
                pick(0xededef, 0x1a1a1c),
                &[on(selected_pressed), selected_keycap],
            ),
            text_secondary: text_on(
                pick(0xa6a6ae, 0x55555d),
                &[on(selected_hover), selected_keycap],
            ),
            text_tertiary: text_on(pick(0x8c8c95, 0x6a6a73), &[on(raised), on(hovered)]),
            separator: tint(0.08, 0.09),
            outline: tint(0.12, 0.16),
            control_off,
            keycap,
            keycap_border: tint(0.10, 0.12),
            accent: color(accent.base),
            accent_hover: color(accent.hover),
            accent_active: color(accent.active),
            accent_text: text_on(accent.base, &[on(raised), on(hovered)]),
            on_accent: color(accent.on_accent),
            danger: text_on(pick(0xf4707a, 0xc42b36), &[on(selected_hover)]),
            warning: text_on(pick(0xf5c242, 0x8f5f00), &[on(selected_hover)]),
            // The danger color is light on dark and dark on light.
            on_danger: color(pick(0x1a0608, 0xffffff)),
            // The same in both themes: what is behind it is not ours.
            scrim: alpha(Rgb::BLACK, 0.45),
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

        // Away from the text on it, so that this only gets easier to read.
        let shift = |amount: f64| {
            let danger = to_rgb(self.danger);
            color(if self.dark {
                danger.lighten(amount)
            } else {
                danger.darken(amount)
            })
        };
        let (danger_hover, danger_active) = (shift(0.04), shift(0.08));
        theme.danger = self.danger;
        theme.danger_hover = danger_hover;
        theme.danger_active = danger_active;
        theme.danger_foreground = self.on_danger;
        theme.button_danger = self.danger;
        theme.button_danger_hover = danger_hover;
        theme.button_danger_active = danger_active;
        theme.button_danger_foreground = self.on_danger;
        theme.link = self.accent_text;
        theme.link_hover = self.accent_text;
        theme.link_active = self.accent_text;

        theme.switch = self.control_off;
        // The one color for both states: the track is as strong as the accent when it is off.
        theme.switch_thumb = self.on_accent;
        // Quiet, for the accent to say what is selected or plays.
        theme.slider_bar = self.text_secondary;
        theme.slider_thumb = white;

        theme.list = clear;
        theme.list_even = clear;
        theme.list_head = clear;
        theme.list_hover = self.hovered;
        theme.list_active = self.selected;
        theme.list_active_border = clear;
        theme.list_highlight_foreground = self.accent_text;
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

    /// The color of somebody else's mark, or that of the text if it would hardly be seen here, such as a black
    /// one on the dark theme. A mark stands beside its name, so it needs less contrast than a control.
    pub fn brand(&self, wanted: Rgb) -> Hsla {
        match wanted.contrast(to_rgb(self.panel)) >= MARK_CONTRAST {
            true => color(wanted),
            false => self.text,
        }
    }
}

/// `color` as it looks on an opaque background.
pub fn over(color: Hsla, background: Rgb) -> Rgb {
    let (top, share) = (to_rgb(color), f64::from(color.a));
    // GPUI blends encoded values.
    let blend = |top: u8, bottom: u8| {
        (f64::from(top) * share + f64::from(bottom) * (1.0 - share)).round() as u8
    };
    Rgb::new(
        blend(top.r, background.r),
        blend(top.g, background.g),
        blend(top.b, background.b),
    )
}

/// The contrast of `color` with the background it stands out from the least.
fn contrast(color: Rgb, backgrounds: &[Rgb]) -> f64 {
    backgrounds
        .iter()
        .map(|background| color.contrast(*background))
        .fold(f64::INFINITY, f64::min)
}

/// `color`, or the nearest one of its hue that is `enough`: lighter on dark, darker on light.
fn strengthen(color: Rgb, dark: bool, enough: impl Fn(Rgb) -> bool) -> Rgb {
    (0..=100)
        .map(|step| {
            let amount = f64::from(step) * 0.01;
            if dark {
                color.lighten(amount)
            } else {
                color.darken(amount)
            }
        })
        .find(|candidate| enough(*candidate))
        .unwrap_or(if dark { Rgb::WHITE } else { Rgb::BLACK })
}

/// The accent laid thinly over a row, over just enough ink that even a gray accent shows.
/// `strength` is 1 for a row at rest.
fn selection(accent: Rgb, ink: Rgb, dark: bool, surfaces: &[Rgb], strength: f32) -> Hsla {
    let tint = if dark { 0.16 } else { 0.12 };
    let layers = |floor: f32| {
        // The two layers as one.
        let share = 1.0 - (1.0 - tint) * (1.0 - floor);
        let mix = |accent: u8, ink: u8| {
            let sum = f32::from(accent) * tint + f32::from(ink) * floor * (1.0 - tint);
            (sum / share).round() as u8
        };
        let mixed = Rgb::new(
            mix(accent.r, ink.r),
            mix(accent.g, ink.g),
            mix(accent.b, ink.b),
        );
        alpha(mixed, share)
    };
    let resting = (0..=20)
        .map(|step| layers(step as f32 * 0.01))
        .find(|fill| {
            surfaces
                .iter()
                .all(|surface| over(*fill, *surface).contrast(*surface) >= SELECTION_CONTRAST)
        })
        .unwrap_or_else(|| layers(0.2));
    resting.alpha((resting.a * strength).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::MIN_GLASS_OPACITY;

    /// Every preset, and custom colors that are hard to see on one of the themes or on both.
    fn accents() -> Vec<Accent> {
        let custom = [0x000000, 0xffffff, 0x101030, 0x161618, 0xf7f7f8, 0x777777];
        Accent::presets()
            .iter()
            .copied()
            .chain(custom.map(|hex| Accent::Custom(Rgb::from_u32(hex))))
            .collect()
    }

    /// Calls `check` with the tokens of each theme, accent and opacity, a surface text may be on,
    /// and a description.
    fn everywhere(check: impl Fn(&Tokens, Rgb, &str)) {
        for dark in [true, false] {
            for accent in accents() {
                for opacity in [1.0, 0.85, MIN_GLASS_OPACITY] {
                    let tokens = Tokens::new(dark, accent.palette(dark), opacity < 1.0, opacity);
                    for (name, surface) in [
                        ("over black", over(tokens.window, Rgb::BLACK)),
                        ("over white", over(tokens.window, Rgb::WHITE)),
                        ("panel", to_rgb(tokens.panel)),
                    ] {
                        let place = format!("dark={dark} {accent} opacity={opacity} {name}");
                        check(&tokens, surface, &place);
                    }
                }
            }
        }
    }

    fn assert_contrast(color: Hsla, surface: Rgb, least: f64, what: &str) {
        let contrast = over(color, surface).contrast(surface);
        assert!(contrast >= least, "{what}: {contrast:.2}");
    }

    #[test]
    fn text_is_readable_on_every_surface() {
        everywhere(|tokens, surface, place| {
            for fill in [None, Some(tokens.hovered), Some(tokens.raised)] {
                let surface = fill.map_or(surface, |fill| over(fill, surface));
                for (name, text) in [
                    ("text", tokens.text),
                    ("secondary", tokens.text_secondary),
                    ("tertiary", tokens.text_tertiary),
                    ("accent", tokens.accent_text),
                    ("danger", tokens.danger),
                    ("warning", tokens.warning),
                ] {
                    assert_contrast(text, surface, 4.5, &format!("{name} {place}"));
                }
            }
        });
    }

    #[test]
    fn text_is_readable_on_the_selected_row() {
        everywhere(|tokens, surface, place| {
            for fill in [tokens.selected, tokens.selected_hover] {
                let row = over(fill, surface);
                for (name, text) in [
                    ("text", tokens.text),
                    ("secondary", tokens.text_secondary),
                    ("danger", tokens.danger),
                ] {
                    assert_contrast(text, row, 4.5, &format!("{name} on selected {place}"));
                }
            }
            let keycap = over(tokens.keycap, over(tokens.selected, surface));
            assert_contrast(tokens.text_secondary, keycap, 4.5, place);
        });
    }

    #[test]
    fn selection_rings_and_switches_show_with_every_accent() {
        everywhere(|tokens, surface, place| {
            assert_contrast(tokens.selected, surface, 1.19, &format!("row {place}"));
            assert_contrast(tokens.accent, surface, 3.0, &format!("ring {place}"));
            let row = over(tokens.selected, surface);
            assert_contrast(tokens.accent, row, 3.0, &format!("ring on row {place}"));
            assert_contrast(tokens.control_off, surface, 3.0, &format!("off {place}"));
            // The thumb.
            let on = to_rgb(tokens.on_accent).contrast(to_rgb(tokens.accent));
            assert!(on >= 4.5, "thumb {place}: {on:.2}");
            let off = to_rgb(tokens.on_accent).contrast(over(tokens.control_off, surface));
            assert!(off >= 3.0, "thumb of an off switch {place}: {off:.2}");
        });
    }

    #[test]
    fn a_button_for_something_destructive_is_readable() {
        everywhere(|tokens, surface, place| {
            let mut theme = ThemeColor::default();
            tokens.write_to(&mut theme);
            for fill in [
                theme.button_danger,
                theme.button_danger_hover,
                theme.button_danger_active,
            ] {
                assert_contrast(theme.button_danger_foreground, to_rgb(fill), 4.5, place);
            }
            assert_contrast(theme.button_danger, surface, 3.0, place);
        });
    }

    #[test]
    fn an_accent_that_shows_is_used_as_it_is() {
        for dark in [true, false] {
            for accent in Accent::presets() {
                let tokens = Tokens::new(dark, accent.palette(dark), false, 1.0);
                let drift = accent.color(dark).to_oklch().l - to_rgb(tokens.accent).to_oklch().l;
                assert!(drift.abs() < 0.06, "{accent} dark={dark}: {drift}");
            }
        }
    }

    #[test]
    fn the_three_text_colors_stay_apart_by_default() {
        for dark in [true, false] {
            let tokens = Tokens::new(dark, Accent::Green.palette(dark), true, 0.85);
            let lightness = |color| to_rgb(color).to_oklch().l;
            let (first, second, third) = (
                lightness(tokens.text),
                lightness(tokens.text_secondary),
                lightness(tokens.text_tertiary),
            );
            assert!((first - second).abs() > 0.08, "{first} {second}");
            assert!((second - third).abs() > 0.04, "{second} {third}");
        }
    }
}
