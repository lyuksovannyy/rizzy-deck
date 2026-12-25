//! Displays: names, geometry and scale, without a UI toolkit.
//!
//! | System | Source | Coordinates |
//! |---|---|---|
//! | Wayland | `wl_output`, `xdg_output`; the primary from `kde_output_order_v1` | logical |
//! | X11 | RandR monitors | pixels |
//! | Windows | `EnumDisplayMonitors` | pixels of a DPI-aware process |
//! | macOS | Core Graphics | points |
//!
//! Wayland has no idea of a primary display. KDE Plasma says which one it is; elsewhere the display
//! at the desktop's top left corner is reported as primary.
//!
//! The Windows and macOS modules were not run on those systems yet.

use crate::error::{InputError, Result};
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// A point in desktop coordinates, see [`Display::rect`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Point {
    /// To the right.
    pub x: f64,
    /// Down.
    pub y: f64,
}

/// A rectangle in desktop coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    /// The left edge.
    pub x: f64,
    /// The top edge.
    pub y: f64,
    /// The width.
    pub width: f64,
    /// The height.
    pub height: f64,
}

impl Rect {
    /// The smallest rectangle around both.
    pub fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    /// Whether the point is inside. The right and bottom edges are outside.
    pub fn contains(self, point: Point) -> bool {
        (self.x..self.x + self.width).contains(&point.x)
            && (self.y..self.y + self.height).contains(&point.y)
    }

    /// The closest pixel inside to a point.
    fn clamp(self, point: Point) -> Point {
        Point {
            x: point.x.min(self.x + self.width - 1.0).max(self.x),
            y: point.y.min(self.y + self.height - 1.0).max(self.y),
        }
    }
}

/// A connected, enabled display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Display {
    /// The system's name for it: a connector such as `DP-1`, `\\.\DISPLAY1` on Windows,
    /// `display-<id>` on macOS. It can change when the display moves to another port.
    pub name: String,
    /// The model or product name for people, or the same as `name`.
    pub description: String,
    /// Whether it is the main display.
    pub primary: bool,
    /// Where it is on the desktop, in the coordinates that windows and
    /// [`InputSimulator::move_abs`](crate::InputSimulator::move_abs) use.
    pub rect: Rect,
    /// The width of its picture in physical pixels.
    pub pixel_width: u32,
    /// The height of its picture in physical pixels.
    pub pixel_height: u32,
    /// The scale of the interface: 1.0, 1.5, 2.0...
    pub scale: f64,
}

/// Which part of the desktop a position is relative to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplaySelector {
    /// The rectangle around all displays, from its top left corner.
    Desktop,
    /// The main display.
    #[default]
    Primary,
    /// The display with this [`Display::name`], or else with this [`Display::description`]. Case
    /// does not matter.
    Named(String),
}

/// A position on a display.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "unit")]
pub enum Position {
    /// In the units of [`Display::rect`], from the top left corner.
    Pixels {
        /// To the right.
        x: f64,
        /// Down.
        y: f64,
    },
    /// As a part of the size: 0.0 is the left or top edge, 1.0 the last pixel at the other end.
    Fraction {
        /// To the right.
        x: f64,
        /// Down.
        y: f64,
    },
}

/// Where the pointer is, in the coordinates of [`Display::rect`].
///
/// Wayland tells a client only while the pointer is over its own windows, so there the compositor
/// is asked: KWin through a script that runs once, Hyprland through its socket. Others have no way.
/// Not run on Hyprland, X11, Windows and macOS yet.
pub fn pointer_position() -> Result<Point> {
    #[cfg(target_os = "linux")]
    return linux::pointer();
    #[cfg(target_os = "windows")]
    return windows::pointer();
    #[cfg(target_os = "macos")]
    return macos::pointer();
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    return Err(InputError::unsupported(
        "finding the pointer",
        "it needs Linux, Windows or macOS",
    ));
}

/// The connected displays, the primary one first.
pub fn displays() -> Result<Vec<Display>> {
    #[cfg(target_os = "linux")]
    let list = linux::displays();
    #[cfg(target_os = "windows")]
    let list = windows::displays();
    #[cfg(target_os = "macos")]
    let list = macos::displays();
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    let list = Err(InputError::unsupported(
        "display enumeration",
        "it needs Linux, Windows or macOS",
    ));
    finish(list?)
}

/// Makes sure that there is exactly one primary display and puts it first.
fn finish(mut list: Vec<Display>) -> Result<Vec<Display>> {
    let primary = list
        .iter()
        .position(|d| d.primary)
        .or_else(|| {
            let distance = |d: &Display| d.rect.x + d.rect.y;
            (0..list.len()).min_by(|a, b| distance(&list[*a]).total_cmp(&distance(&list[*b])))
        })
        .ok_or(InputError::NoDisplay)?;
    for (index, display) in list.iter_mut().enumerate() {
        display.primary = index == primary;
    }
    list.sort_by_key(|d| !d.primary);
    Ok(list)
}

/// The rectangle around all displays.
pub fn desktop_rect(displays: &[Display]) -> Option<Rect> {
    displays.iter().map(|d| d.rect).reduce(Rect::union)
}

/// Turns a position on a display into desktop coordinates, in whole pixels. Positions outside of the
/// display end at its edge.
pub fn resolve(
    displays: &[Display],
    selector: &DisplaySelector,
    position: Position,
) -> Result<Point> {
    let rect = match selector {
        DisplaySelector::Desktop => desktop_rect(displays),
        DisplaySelector::Primary => displays
            .iter()
            .find(|d| d.primary)
            .or(displays.first())
            .map(|d| d.rect),
        DisplaySelector::Named(name) => {
            let same = |text: &str| text.to_lowercase() == name.to_lowercase();
            let found = displays
                .iter()
                .find(|d| same(&d.name))
                .or_else(|| displays.iter().find(|d| same(&d.description)))
                .ok_or_else(|| InputError::UnknownDisplay {
                    name: name.clone(),
                    found: displays
                        .iter()
                        .map(|d| d.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                })?;
            Some(found.rect)
        }
    }
    .ok_or(InputError::NoDisplay)?;
    let number = |value: f64| if value.is_finite() { value } else { 0.0 };
    let point = match position {
        Position::Pixels { x, y } => Point {
            x: rect.x + number(x),
            y: rect.y + number(y),
        },
        Position::Fraction { x, y } => Point {
            x: rect.x + number(x) * (rect.width - 1.0).max(0.0),
            y: rect.y + number(y) * (rect.height - 1.0).max(0.0),
        },
    };
    Ok(rect.clamp(Point {
        x: point.x.floor(),
        y: point.y.floor(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(name: &str, primary: bool, x: f64, y: f64, width: f64, height: f64) -> Display {
        Display {
            name: name.into(),
            description: format!("Model {name}"),
            primary,
            rect: Rect {
                x,
                y,
                width,
                height,
            },
            pixel_width: width as u32,
            pixel_height: height as u32,
            scale: 1.0,
        }
    }

    fn two() -> Vec<Display> {
        vec![
            display("DP-1", true, 0.0, 0.0, 1920.0, 1080.0),
            display("HDMI-A-1", false, -1280.0, 100.0, 1280.0, 1024.0),
        ]
    }

    #[test]
    fn desktop_surrounds_all_displays() {
        assert_eq!(
            desktop_rect(&two()),
            Some(Rect {
                x: -1280.0,
                y: 0.0,
                width: 3200.0,
                height: 1124.0
            })
        );
        assert_eq!(desktop_rect(&[]), None);
    }

    #[test]
    fn positions_are_relative_to_the_selected_display() {
        let at = |selector: &DisplaySelector, position| {
            let p = resolve(&two(), selector, position).unwrap();
            (p.x, p.y)
        };
        let pixels = Position::Pixels { x: 10.0, y: 20.0 };
        assert_eq!(at(&DisplaySelector::Primary, pixels), (10.0, 20.0));
        assert_eq!(at(&DisplaySelector::Desktop, pixels), (-1270.0, 20.0));
        let named = DisplaySelector::Named("hdmi-a-1".into());
        assert_eq!(at(&named, pixels), (-1270.0, 120.0));
        let described = DisplaySelector::Named("model hdmi-a-1".into());
        assert_eq!(at(&described, pixels), (-1270.0, 120.0));
        let end = Position::Fraction { x: 1.0, y: 1.0 };
        assert_eq!(at(&DisplaySelector::Primary, end), (1919.0, 1079.0));
        assert_eq!(at(&named, end), (-1.0, 1123.0));
        let middle = Position::Fraction { x: 0.5, y: 0.5 };
        assert_eq!(at(&DisplaySelector::Primary, middle), (959.0, 539.0));
    }

    #[test]
    fn positions_outside_end_at_the_edge() {
        let far = Position::Pixels { x: 1e9, y: -5.0 };
        let p = resolve(&two(), &DisplaySelector::Primary, far).unwrap();
        assert_eq!((p.x, p.y), (1919.0, 0.0));
        let nan = Position::Pixels {
            x: f64::NAN,
            y: f64::INFINITY,
        };
        let p = resolve(&two(), &DisplaySelector::Primary, nan).unwrap();
        assert_eq!((p.x, p.y), (0.0, 0.0));
    }

    #[test]
    fn unknown_displays_name_the_known_ones() {
        let named = DisplaySelector::Named("eDP-1".into());
        let error = resolve(&two(), &named, Position::Fraction { x: 0.0, y: 0.0 }).unwrap_err();
        assert!(error.to_string().contains("DP-1, HDMI-A-1"), "{error}");
        let error = resolve(
            &[],
            &DisplaySelector::Primary,
            Position::Pixels { x: 0.0, y: 0.0 },
        );
        assert!(matches!(error, Err(InputError::NoDisplay)));
    }

    #[test]
    fn exactly_one_display_is_primary() {
        let mut list = two();
        list[0].primary = false;
        let list = finish(list).unwrap();
        // -1280 + 100 is closer to the top left than 0 + 0.
        assert_eq!(list[0].name, "HDMI-A-1");
        assert_eq!(list.iter().filter(|d| d.primary).count(), 1);
        assert!(matches!(finish(vec![]), Err(InputError::NoDisplay)));
    }

    #[test]
    fn positions_are_stable_in_files() {
        let json = serde_json::to_string(&(
            DisplaySelector::Named("DP-1".into()),
            Position::Fraction { x: 0.5, y: 0.25 },
        ))
        .unwrap();
        assert_eq!(
            json,
            r#"[{"named":"DP-1"},{"unit":"fraction","x":0.5,"y":0.25}]"#
        );
    }
}
