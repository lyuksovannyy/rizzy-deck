//! The `radial` section of the settings: what all menus have in common.

use crate::capture::CaptureOptions;
use crate::geometry::{Point, Rect};
use crate::model::{Appearance, RadialMenu};
use crate::session::SessionOptions;
use deck_core::prelude::{Section, SettingDescriptor};
use deck_core::settings::SettingKind;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::time::Duration;

/// When rizzy-deck stands between the mouse and the desktop. Only matters on Linux; the
/// [module of the Linux capture](crate::capture) weighs the two.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    /// Only while a menu is open. Nothing can go wrong the rest of the time.
    #[default]
    WhileOpen,
    /// Always: every mouse is mirrored to a virtual one, so that a menu opens without a gap.
    Passthrough,
    /// Never. The overlay window is all there is.
    Off,
}

/// Where a menu opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAt {
    /// Around the pointer, where the system says where that is. See
    /// [`PointerLocator`](crate::PointerLocator).
    #[default]
    Pointer,
    /// In the middle of the screen.
    ScreenCenter,
    /// Where the last menu was.
    LastPosition,
}

/// What [`OpenAt`] comes down to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OpenPosition {
    /// Put the centre here, moved onto the screen with
    /// [`keep_on_screen`](crate::geometry::keep_on_screen).
    At(Point),
    /// The app does not know a screen either. Let the system place the window.
    Unknown,
}

impl OpenAt {
    /// Where to open. `pointer` is what the locator found, `last` where the last menu was, and
    /// `screen` the display to use otherwise. What is not known falls back to the middle of the
    /// screen, which is where the pointer of most games is.
    pub fn resolve(
        self,
        pointer: Option<Point>,
        last: Option<Point>,
        screen: Option<Rect>,
    ) -> OpenPosition {
        let wanted = match self {
            Self::Pointer => pointer,
            Self::ScreenCenter => None,
            Self::LastPosition => last.or(pointer),
        };
        wanted
            .filter(|point| point.is_finite())
            .or(screen.map(Rect::center))
            .map_or(OpenPosition::Unknown, OpenPosition::At)
    }
}

/// What the user can choose about radial menus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RadialSettings {
    /// Whether the shortcuts open menus.
    pub enabled: bool,
    /// Where menus open.
    pub open_at: OpenAt,
    /// How large the ring is drawn. Multiplies the size of every menu.
    pub size: f64,
    /// How far the pointer must be from the centre to pick something, before
    /// [`size`](Self::size).
    pub dead_zone: f64,
    /// Whether an open menu shows a cursor of its own, which becomes the highlight.
    pub show_cursor: bool,
    /// How the pointer is kept from the application underneath.
    pub capture: CaptureMode,
    /// Multiplies the motion of a captured mouse.
    pub pointer_speed: f64,
    /// Milliseconds a shortcut must be held to pick something.
    pub min_hold_ms: u32,
    /// Seconds after which a menu closes by itself.
    pub max_open_seconds: u32,
}

impl Default for RadialSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            open_at: OpenAt::default(),
            size: 1.0,
            dead_zone: Appearance::default().dead_zone,
            show_cursor: true,
            capture: CaptureMode::default(),
            pointer_speed: 1.0,
            min_hold_ms: 100,
            max_open_seconds: 15,
        }
    }
}

impl RadialSettings {
    /// What [`size`](Self::size) can be.
    pub const SIZE: RangeInclusive<f64> = 0.6..=2.0;

    fn max_open(&self) -> Duration {
        // The capture has a limit of its own, and must outlast the menu.
        Duration::from_secs(self.max_open_seconds.clamp(2, 55).into())
    }

    /// The menu as it is shown on a screen where the app's other text and controls are drawn
    /// `ui_scale` times their normal size.
    #[must_use]
    pub fn prepare(&self, menu: &RadialMenu, ui_scale: f64) -> RadialMenu {
        let within = |value: f64, low, high| {
            if value.is_finite() {
                value.clamp(low, high)
            } else {
                1.0
            }
        };
        let appearance = Appearance {
            dead_zone: self.dead_zone,
            ..menu.appearance
        };
        let scale = within(self.size, *Self::SIZE.start(), *Self::SIZE.end());
        RadialMenu {
            // Sanitized before it is scaled, as the limits are for the size the user sees.
            appearance: (appearance.sanitized()).scaled(scale * within(ui_scale, 0.25, 4.0)),
            ..menu.clone()
        }
    }

    /// Where a menu opens.
    pub fn open_at(&self, menu: &RadialMenu) -> OpenAt {
        menu.open_at.unwrap_or(self.open_at)
    }

    /// For [`RadialSession`](crate::RadialSession)s.
    pub fn session_options(&self) -> SessionOptions {
        let speed = self.pointer_speed;
        SessionOptions {
            min_hold: Duration::from_millis(self.min_hold_ms.min(1000).into()),
            max_open: self.max_open(),
            pointer_speed: if speed.is_finite() {
                speed.clamp(0.1, 10.0)
            } else {
                1.0
            },
        }
    }

    /// For [`capture::open`](crate::capture::open). The capture outlasts the menu by a little, so
    /// that its watchdog is only the last resort.
    pub fn capture_options(&self) -> CaptureOptions {
        CaptureOptions {
            mode: self.capture,
            max_hold: self.max_open() + Duration::from_secs(2),
        }
    }
}

impl Section for RadialSettings {
    const NAME: &'static str = "radial";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind, description| {
            SettingDescriptor::new(Self::NAME, key, title, kind).with_description(description)
        };
        vec![
            new(
                "enabled",
                "Radial menus",
                SettingKind::Toggle,
                "Open radial menus with their shortcuts.",
            )
            .with_keywords(["pie", "ring", "wheel", "hotkeys"]),
            new(
                "open_at",
                "Open radial menus",
                SettingKind::choice([
                    ("pointer", "At the pointer"),
                    ("screen_center", "In the middle of the screen"),
                    ("last_position", "Where the last one was"),
                ]),
                "Some Linux desktops do not tell where the pointer is. The menu then opens in the \
                 middle of the screen.",
            )
            .with_keywords(["position", "cursor", "mouse"]),
            new(
                "size",
                "Size of radial menus",
                SettingKind::number_in(0.6, 2.0, 0.05, "x"),
                "Each menu can also have a size of its own.",
            )
            .with_keywords(["scale", "radius", "larger"]),
            new(
                "dead_zone",
                "Dead zone of radial menus",
                SettingKind::number_in(8.0, 100.0, 1.0, "px"),
                "How far the pointer must be from the middle to pick something.",
            )
            .with_keywords(["center", "radius", "accident"]),
            new(
                "show_cursor",
                "Show the cursor in radial menus",
                SettingKind::Toggle,
                "A circle in your accent color shows where you point, and becomes the highlight \
                 of the item. Without it, only the highlight moves.",
            )
            .with_keywords(["pointer", "circle", "highlight", "animation"]),
            new(
                "capture",
                "Keep the mouse from other apps",
                SettingKind::choice([
                    ("while_open", "While a menu is open"),
                    ("passthrough", "Through a virtual mouse"),
                    ("off", "Never"),
                ]),
                "While a menu is open, the mouse moves only the menu, so a game does not turn its \
                 camera. On Linux your user has to be in the \"input\" group, on macOS the app \
                 needs the Accessibility permission. Without that the menu itself follows the \
                 pointer. The virtual mouse, only on Linux, avoids a gap when a menu opens, but \
                 passes on every motion of the mouse all the time.",
            )
            .with_keywords(["grab", "exclusive", "passthrough", "game", "camera"]),
            new(
                "pointer_speed",
                "Pointer speed in radial menus",
                SettingKind::number_in(0.1, 10.0, 0.1, "x"),
                "How far the mouse has to move to reach an item.",
            )
            .with_keywords(["sensitivity", "mouse", "dpi"]),
            new(
                "min_hold_ms",
                "Shortest hold for a radial menu",
                SettingKind::number_in(0.0, 1000.0, 10.0, "ms"),
                "Letting go of the shortcut sooner picks nothing.",
            )
            .with_keywords(["accident", "tap", "delay"]),
            new(
                "max_open_seconds",
                "Close radial menus after",
                SettingKind::number_in(2.0, 55.0, 1.0, "s"),
                "A menu never holds the mouse longer than this.",
            )
            .with_keywords(["timeout", "stuck"]),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::prelude::SettingsStore;

    #[test]
    fn the_section_works_with_the_store() {
        let store = SettingsStore::in_memory();
        store.register::<RadialSettings>();
        assert_eq!(store.get::<RadialSettings>(), RadialSettings::default());
        // Every descriptor names a field, and its choices are values of that field.
        for descriptor in RadialSettings::descriptors() {
            assert!(store.get_value(&descriptor.id).is_some());
            if let SettingKind::Choice { options } = descriptor.kind {
                for (value, _) in options {
                    store.set_value(&descriptor.id, value).unwrap();
                }
            }
        }
        let settings = store.get::<RadialSettings>();
        assert_eq!(settings.capture, CaptureMode::Off);
        assert_eq!(settings.open_at, OpenAt::LastPosition);
    }

    #[test]
    fn a_menu_is_prepared_with_the_settings() {
        let mut menu = RadialMenu::new("m");
        let settings = RadialSettings {
            size: 1.5,
            dead_zone: 20.0,
            ..RadialSettings::default()
        };
        let shown = settings.prepare(&menu, 2.0).appearance;
        assert_eq!((shown.radius, shown.dead_zone), (132.0 * 3.0, 60.0));
        assert_eq!(settings.open_at(&menu), OpenAt::Pointer);
        menu.open_at = Some(OpenAt::ScreenCenter);
        assert_eq!(settings.open_at(&menu), OpenAt::ScreenCenter);
        let broken = RadialSettings {
            size: f64::NAN,
            dead_zone: f64::INFINITY,
            ..settings
        };
        assert_eq!(broken.prepare(&menu, f64::NAN).appearance, menu.appearance);
    }

    #[test]
    fn the_capture_outlasts_the_menu() {
        for seconds in [0, 15, 55, u32::MAX] {
            let settings = RadialSettings {
                max_open_seconds: seconds,
                pointer_speed: f64::NAN,
                ..RadialSettings::default()
            };
            let (session, capture) = (settings.session_options(), settings.capture_options());
            assert!(session.max_open < capture.hold());
            assert!(session.max_open >= Duration::from_secs(2));
            assert_eq!(session.pointer_speed, 1.0);
        }
    }

    #[test]
    fn the_position_falls_back_to_the_screen() {
        let (pointer, last) = (Point::new(1.0, 2.0), Point::new(3.0, 4.0));
        let screen = Rect::new(0.0, 0.0, 200.0, 100.0);
        let middle = OpenPosition::At(Point::new(100.0, 50.0));
        let resolve = |at: OpenAt, pointer, last| at.resolve(pointer, last, Some(screen));
        assert_eq!(
            resolve(OpenAt::Pointer, Some(pointer), Some(last)),
            OpenPosition::At(pointer)
        );
        assert_eq!(resolve(OpenAt::Pointer, None, Some(last)), middle);
        assert_eq!(
            resolve(OpenAt::ScreenCenter, Some(pointer), Some(last)),
            middle
        );
        assert_eq!(
            resolve(OpenAt::LastPosition, Some(pointer), Some(last)),
            OpenPosition::At(last)
        );
        assert_eq!(
            resolve(OpenAt::LastPosition, Some(pointer), None),
            OpenPosition::At(pointer)
        );
        assert_eq!(
            OpenAt::Pointer.resolve(None, None, None),
            OpenPosition::Unknown
        );
    }
}
