//! The look of the application.
//!
//! [`install`] turns the settings section `appearance` into two things and keeps them up to date
//! while it changes: the GPUI Kit theme, which every Kit component reads, and [`Tokens`], for the
//! few things that theme has no color for. Views take every color from one of the two.
//!
//! Sizes are in [`u`]: design pixels that follow the interface scale.

mod frame;
pub(crate) mod rounded;
mod tokens;

pub use frame::{Frame, floating, install_kit};
pub use tokens::{Tokens, over};

use crate::bridge;
use crate::services::Services;
use deck_core::color::Rgb;
use deck_core::settings::{Appearance, Theme as ThemeChoice};
use deck_ext::HostTheme;
use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::component::{Theme, ThemeMode, window_paddings};
use gpui_kit::{
    App, Hsla, Pixels, Rems, Rgba, Size, Window, WindowAppearance, WindowBackgroundAppearance, px,
    size,
};

/// The size `length` design pixels have at the chosen interface scale.
pub const fn u(length: f32) -> Rems {
    Rems(length / BASE_REM)
}

/// Design pixels per rem: the Kit sizes its controls for this.
const BASE_REM: f32 = 16.0;

/// The most translucent a window may be. Below this even plain white text could not be told from
/// what is behind the window, so a lower value of the setting counts as this one.
pub const MIN_GLASS_OPACITY: f32 = 0.8;

/// Text sizes, in design pixels. A view uses at most three of them.
pub mod text {
    /// The title of a page, and the palette's search field.
    pub const TITLE: f32 = 17.0;
    /// Everything else.
    pub const BODY: f32 = 13.0;
    /// Section headers, keycaps, hints.
    pub const SMALL: f32 = 11.5;
}

/// Corner radii, in pixels.
pub mod radius {
    /// Controls and rows.
    pub const CONTROL: f32 = 8.0;
    /// Keycaps and other small things.
    pub const SMALL: f32 = 5.0;
    /// Windows, popovers and panels.
    pub const PANEL: f32 = 12.0;
}

/// Reaches the application's tokens, as `ActiveTheme` does the Kit's theme.
pub trait ActiveTokens {
    /// The current tokens.
    fn tokens(&self) -> &Tokens;
}

impl ActiveTokens for App {
    fn tokens(&self) -> &Tokens {
        self.global::<Tokens>()
    }
}

/// Applies the settings, and again whenever they change. Needs [`Services`] and an initialized Kit.
pub fn install(cx: &mut App) {
    let changes = Services::global(cx).settings.subscribe();
    #[cfg(target_os = "linux")]
    frame::install_blur(
        current_desktops()
            .split(':')
            .any(|desktop| desktop == "KDE"),
        cx,
    );
    apply(cx);
    bridge::deliver_to_app(changes, cx, |changes, cx| {
        if changes.iter().any(|change| change.section == "appearance") {
            apply(cx);
        }
    })
    .detach();
}

/// Applies the current settings to the theme and to every open window.
pub fn apply(cx: &mut App) {
    let appearance = Services::global(cx).settings.get::<Appearance>();
    let dark = match appearance.theme {
        ThemeChoice::Dark => true,
        ThemeChoice::Light => false,
        ThemeChoice::System => matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    let glass = appearance.glass && blur_supported(cx);
    let opacity = if glass {
        (appearance.window_opacity as f32).max(MIN_GLASS_OPACITY)
    } else {
        1.0
    };
    let tokens = Tokens::new(dark, appearance.accent.palette(dark), glass, opacity);

    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        tokens.write_to(&mut theme.colors);
        theme.font_size = px(BASE_REM * appearance.ui_scale as f32);
        theme.mono_font_size = px(text::BODY * appearance.ui_scale as f32);
        theme.radius = px(radius::CONTROL);
        theme.radius_lg = px(radius::PANEL);
        theme.window_radius = px(radius::PANEL);
    });
    cx.set_global(tokens);
    let look = HostTheme::from_kit(Theme::global(cx), appearance.reduce_motion);
    Services::global(cx).extensions.set_theme(look);
    set_reduce_motion_preference(
        if appearance.reduce_motion {
            ReduceMotionPreference::Reduce
        } else {
            ReduceMotionPreference::System
        },
        cx,
    );

    let background = window_background(cx);
    for window in cx.windows() {
        // A window that is being updated right now opened with the current background.
        let _ = window.update(cx, |_, window, _| {
            window.set_background_appearance(background);
        });
    }
    cx.refresh_windows();
}

/// How the system should treat what is behind a window with the current theme.
pub fn window_background(cx: &App) -> WindowBackgroundAppearance {
    if cx.tokens().glass && !frame::owns_blur(cx) {
        WindowBackgroundAppearance::Blurred
    } else if cfg!(target_os = "linux") {
        // The round corners and the shadow around the window need it, and so does a blur that
        // [`Frame`] asks for.
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// Follows the system between light and dark while the window is open.
pub fn follow_system(window: &mut Window) {
    window
        .observe_window_appearance(|_, cx| {
            let choice = Services::global(cx).settings.get::<Appearance>().theme;
            if choice == ThemeChoice::System {
                // Applying updates every window, this one included, so it must be over first.
                cx.defer(apply);
            }
        })
        .detach();
}

/// Whether a translucent window gets a blurred background here.
///
/// Wayland and X11 have no way to ask that GPUI passes on: a request nobody honors shows whatever
/// is behind the window, sharp and unreadable. So on Linux this goes by the desktop: KWin,
/// Hyprland and COSMIC blur, others are treated as if they did not.
pub fn blur_supported(cx: &App) -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    cx.is_test() || (cx.compositor_name() == "Wayland" && desktop_blurs(&current_desktops()))
}

/// What the desktop calls itself, with colons between the names.
fn current_desktops() -> String {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
}

fn desktop_blurs(desktops: &str) -> bool {
    desktops.split(':').any(|desktop| {
        ["KDE", "Hyprland", "COSMIC"]
            .iter()
            .any(|known| desktop.eq_ignore_ascii_case(known))
    })
}

/// A color of the settings as GPUI takes it.
pub fn color(rgb: Rgb) -> Hsla {
    alpha(rgb, 1.0)
}

/// A color of the settings with an opacity.
pub fn alpha(rgb: Rgb, alpha: f32) -> Hsla {
    Rgba {
        r: f32::from(rgb.r) / 255.0,
        g: f32::from(rgb.g) / 255.0,
        b: f32::from(rgb.b) / 255.0,
        a: alpha,
    }
    .into()
}

/// A GPUI color as the settings store it; its opacity is dropped.
pub fn to_rgb(color: Hsla) -> Rgb {
    let rgba = Rgba::from(color);
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb::new(channel(rgba.r), channel(rgba.g), channel(rgba.b))
}

/// `wanted` design pixels at the current interface scale, but not more than fits the display.
pub fn window_size(wanted: (f32, f32), cx: &App) -> Size<Pixels> {
    /// Panels and docks are part of the display, too.
    const SHARE: f32 = 0.9;
    let scale = Theme::global(cx).font_size / px(BASE_REM);
    let size = size(px(wanted.0 * scale), px(wanted.1 * scale));
    match cx.primary_display() {
        Some(display) => size.min(&display.visible_bounds().size.map(|side| side * SHARE)),
        None => size,
    }
}

/// The width inside the frame of the window in design pixels, for layouts that depend on the room there
/// is. On Linux the window is larger than what is seen of it: the shadow around it is a part of it.
pub fn design_width(window: &Window) -> f32 {
    let paddings = window_paddings(window);
    let width = window.viewport_size().width - paddings.left - paddings.right;
    width / u(1.0).to_pixels(window.rem_size())
}

/// The height inside the frame of the window in design pixels.
pub fn design_height(window: &Window) -> f32 {
    let paddings = window_paddings(window);
    let height = window.viewport_size().height - paddings.top - paddings.bottom;
    height / u(1.0).to_pixels(window.rem_size())
}

/// `length` in the pixels of this window, for code that computes with lengths.
pub fn to_px(length: Rems, window: &Window) -> Pixels {
    length.to_pixels(window.rem_size())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_convert_both_ways() {
        for rgb in [Rgb::new(1, 2, 3), Rgb::new(200, 100, 50), Rgb::WHITE] {
            assert_eq!(to_rgb(color(rgb)), rgb);
        }
    }

    #[test]
    fn knows_the_desktops_that_blur() {
        assert!(desktop_blurs("KDE"));
        assert!(desktop_blurs("Foo:hyprland"));
        assert!(!desktop_blurs("ubuntu:GNOME"));
        assert!(!desktop_blurs(""));
    }
}
