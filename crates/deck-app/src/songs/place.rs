//! Where the window in which a song is recognized is on the screen, and how it is moved.
//!
//! A place is where the middle of the window is, as a share of the free part of a screen: 0.5, 0.5 is the
//! middle. The bar and the card have the same middle, so that the card grows out of the bar in every direction,
//! and each is moved back onto the screen as far as it would leave it ([`placed`]). A share also makes sense on a
//! screen that got another size.
//!
//! How it moves depends on the system:
//!
//! | System | How |
//! |---|---|
//! | Wayland with layers | a layer has no way to be moved. So the layer is as large as the free part of the screen and empty but for the window drawn in it, and clicks beside that go to what is behind ([`Ground::Layer`]). It stays on its screen |
//! | Wayland without (GNOME) | the desktop moves it. It tells nobody where to, so the place cannot be kept, nor set |
//! | X11 | the window manager moves it, and the X server is asked where it is ([`Ground::Desktop`]). The places and the keys were run in a nested KWin, the mouse not yet |
//! | Windows, macOS | the same with the means of the system. Not run on these yet |

use crate::system::native_window::{self, ScreenArea};
use deck_core::settings::{Section, SettingDescriptor};
use gpui_kit::{Bounds, MouseDownEvent, Pixels, Point, Size, Window, point, px};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How far the pointer goes with the button held before that is a drag and no click.
pub(super) const SLOP: f32 = 3.0;
/// How far a key moves the window, in design pixels.
pub(super) const STEP: f32 = 24.0;
/// How close the window gets to the edge of a screen where the system places it, in design pixels. In a layer
/// its shadow keeps that distance.
const MARGIN: f32 = 8.0;

/// Where the middle of the window is, as a share of the free part of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Middle {
    pub x: f32,
    pub y: f32,
}

impl Default for Middle {
    fn default() -> Self {
        Self { x: 0.5, y: 0.5 }
    }
}

impl Middle {
    /// What makes sense of a file that somebody may have edited.
    fn checked(self) -> Self {
        let share = |share: f32| match share.is_finite() {
            true => share.clamp(0.0, 1.0),
            false => 0.5,
        };
        Self {
            x: share(self.x),
            y: share(self.y),
        }
    }

    /// The middle of these bounds.
    pub fn of(bounds: Bounds<Pixels>, area: Bounds<Pixels>) -> Self {
        let from = bounds.center() - area.origin;
        let share = |at: Pixels, length: Pixels| match length > px(0.0) {
            true => at / length,
            false => 0.5,
        };
        Self {
            x: share(from.x, area.size.width),
            y: share(from.y, area.size.height),
        }
    }

    /// This far from there. It may be outside of the screen while the user drags farther than there is room.
    pub fn moved(self, by: Point<Pixels>, area: Bounds<Pixels>) -> Self {
        Self {
            x: self.x + by.x / area.size.width.max(px(1.0)),
            y: self.y + by.y / area.size.height.max(px(1.0)),
        }
    }
}

/// Where a window of this size is with its middle there, but not beyond the edges of the screen.
pub(super) fn placed(
    middle: Middle,
    size: Size<Pixels>,
    area: Bounds<Pixels>,
    margin: Pixels,
) -> Bounds<Pixels> {
    let along = |share: f32, length: Pixels, start: Pixels, room: Pixels| {
        let last = room - margin - length;
        // Without room for all of it, its beginning is there.
        let at = (room * share - length / 2.0)
            .min(last)
            .max(margin.min(last.max(px(0.0))));
        // Whole pixels, or the texts would be blurred.
        (start + at).round()
    };
    let origin = point(
        along(middle.x, size.width, area.left(), area.size.width),
        along(middle.y, size.height, area.top(), area.size.height),
    );
    Bounds::new(origin, size)
}

/// The section "song_window" of the settings: where the user put the window. It has no descriptors, as it is
/// changed by moving the window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SongPlaces {
    /// By the name of the screen. One without is in the middle.
    pub screens: BTreeMap<String, Middle>,
    /// The screen that the window was moved to last. The next one opens there where the system does not choose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

impl Section for SongPlaces {
    const NAME: &'static str = "song_window";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

impl SongPlaces {
    pub fn on(&self, screen: &str) -> Middle {
        let kept = self.screens.get(screen).copied();
        kept.unwrap_or_default().checked()
    }

    pub fn put(&mut self, screen: &str, middle: Middle) {
        self.screens.insert(screen.to_owned(), middle.checked());
        self.last = Some(screen.to_owned());
    }

    pub fn reset(&mut self, screen: &str) {
        self.screens.remove(screen);
    }
}

/// The screen to open on: the one that the window was on last if it is still there, or else the one that the
/// system chose.
fn screen_to_open<'a>(
    screens: &'a [ScreenArea],
    last: Option<&str>,
    chosen: &'a ScreenArea,
) -> &'a ScreenArea {
    let there = last.and_then(|last| screens.iter().find(|screen| screen.name == last));
    there.unwrap_or(chosen)
}

/// The screen with the middle of these bounds, or else the closest one.
fn screen_at(screens: &[ScreenArea], bounds: Bounds<Pixels>) -> Option<&ScreenArea> {
    let at = bounds.center();
    let away = |screen: &&ScreenArea| {
        let area = screen.area;
        let x = (area.left() - at.x).max(at.x - area.right()).max(px(0.0));
        let y = (area.top() - at.y).max(at.y - area.bottom()).max(px(0.0));
        f32::from(x).hypot(f32::from(y))
    };
    screens.iter().min_by(|a, b| away(a).total_cmp(&away(b)))
}

/// What the window is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ground {
    /// A layer as large as the screen, in which it is drawn.
    Layer,
    /// A window of its own, of which the system may tell where it is.
    Desktop,
}

/// The button of the mouse that is held on the window.
#[derive(Debug, Clone, Copy)]
pub(super) struct Held {
    pub at: Point<Pixels>,
    /// Where the middle was then.
    middle: Middle,
    /// Whether it has moved far enough.
    pub is_drag: bool,
}

/// Where the window is, and what moves it.
#[derive(Debug)]
pub(super) struct Placement {
    pub ground: Ground,
    pub middle: Middle,
    /// The screen that `middle` is of, once that is known.
    pub screen: Option<String>,
    pub held: Option<Held>,
    /// The system moves the window, so where it is now is where the user wants it.
    pub is_moved_by_system: bool,
    /// What takes clicks in a layer.
    pub region: Option<Vec<Bounds<Pixels>>>,
    /// How many frames were drawn without knowing the screen.
    pub waited: usize,
    /// How often the window got another size than it was asked to have.
    pub refused: usize,
}

impl Placement {
    pub fn new() -> Self {
        Self {
            ground: Ground::Desktop,
            middle: Middle::default(),
            screen: None,
            held: None,
            is_moved_by_system: false,
            region: None,
            waited: 0,
            refused: 0,
        }
    }

    pub fn press(&mut self, event: &MouseDownEvent) {
        self.held = Some(Held {
            at: event.position,
            middle: self.middle,
            is_drag: false,
        });
    }

    /// Whether the pointer has begun a drag with this.
    pub fn begins_drag(&mut self, to: Point<Pixels>) -> bool {
        let Some(held) = self.held.as_mut().filter(|held| !held.is_drag) else {
            return false;
        };
        let by = to - held.at;
        held.is_drag = f32::from(by.x).hypot(f32::from(by.y)) >= SLOP;
        held.is_drag
    }

    /// The pointer is there now, in a layer.
    pub fn drag(&mut self, to: Point<Pixels>, area: Bounds<Pixels>) -> bool {
        let Some(held) = self.held.filter(|held| held.is_drag) else {
            return false;
        };
        let middle = held.middle.moved(to - held.at, area);
        let is_other = middle != self.middle;
        self.middle = middle;
        is_other
    }

    pub fn is_dragged(&self) -> bool {
        self.held.is_some_and(|held| held.is_drag)
    }
}

/// The window on a desktop where the system tells where it is. Everything is in the units of that system.
pub(super) struct OnDesktop {
    screens: Vec<ScreenArea>,
    /// The window without its shadow.
    pub bounds: Bounds<Pixels>,
    /// The width of the shadow.
    shadow: Point<Pixels>,
    /// How many units a pixel of GPUI has.
    scale: f32,
    margin: Pixels,
}

impl OnDesktop {
    /// `None` where the desktop does not tell, or not to this window.
    pub fn of(window: &Window, shadow: Point<Pixels>, design: Pixels) -> Option<Self> {
        let desktop = native_window::on_desktop(window)?;
        let scale = desktop.scale;
        let shadow = point(shadow.x * scale, shadow.y * scale);
        let size = desktop.window.size;
        let inner = gpui_kit::size(size.width - shadow.x * 2.0, size.height - shadow.y * 2.0);
        Some(Self {
            bounds: Bounds::new(desktop.window.origin + shadow, inner),
            screens: desktop.screens,
            shadow,
            scale,
            margin: design * MARGIN * scale,
        })
    }

    /// The screen that it is on.
    pub fn screen(&self) -> Option<&ScreenArea> {
        screen_at(&self.screens, self.bounds)
    }

    /// The screen that it should open on.
    pub fn first_screen(&self, last: Option<&str>) -> Option<&ScreenArea> {
        Some(screen_to_open(&self.screens, last, self.screen()?))
    }

    /// Moves the window so that it has its middle there with this size, which is in GPUI's pixels.
    pub fn put(&self, window: &Window, screen: &str, middle: Middle, size: Size<Pixels>) {
        let Some(screen) = self.screens.iter().find(|it| it.name == screen) else {
            return;
        };
        let size = size.map(|side| side * self.scale);
        let at = placed(middle, size, screen.area, self.margin).origin;
        if at != self.bounds.origin {
            native_window::move_to(window, at - self.shadow);
        }
    }

    pub fn length(&self, pixels: Pixels) -> Pixels {
        pixels * self.scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::size;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    const BAR: Size<Pixels> = size(px(440.0), px(126.0));
    const CARD: Size<Pixels> = size(px(520.0), px(344.0));

    fn area(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    fn screen(name: &str, area: Bounds<Pixels>) -> ScreenArea {
        ScreenArea {
            name: name.to_owned(),
            area,
        }
    }

    #[test]
    fn the_card_has_the_middle_of_the_bar_unless_an_edge_is_near() {
        let area = area(0.0, 30.0, 1900.0, 1000.0);
        let margin = px(10.0);
        let of = |x, y, size| placed(Middle { x, y }, size, area, margin);
        let (bar, card) = (of(0.5, 0.5, BAR), of(0.5, 0.5, CARD));
        assert_eq!(
            (bar.center(), card.center()),
            (area.center(), area.center())
        );
        // Near the lower edge it grows upwards, and near the right one to the left.
        let (bar, card) = (of(1.0, 1.0, BAR), of(1.0, 1.0, CARD));
        assert_eq!(bar.bottom_right(), card.bottom_right());
        assert_eq!(bar.bottom_right(), point(px(1890.0), px(1020.0)));
        let (bar, card) = (of(0.0, 0.0, BAR), of(0.0, 0.0, CARD));
        assert_eq!(
            (bar.origin, card.origin),
            (point(px(10.0), px(40.0)), bar.origin)
        );
    }

    #[test]
    fn it_is_never_off_the_screen() {
        // Smaller than the card, and far outside.
        for screen in [
            area(0.0, 0.0, 400.0, 300.0),
            area(-1920.0, 0.0, 1920.0, 1080.0),
        ] {
            for (x, y) in [(-3.0, -3.0), (0.2, 7.0), (9.0, 0.5)] {
                let at = placed(Middle { x, y }, CARD, screen, px(8.0));
                assert!(screen.contains(&at.origin), "{at:?} on {screen:?}");
                let fits = screen.size.width >= CARD.width + px(16.0);
                assert!(!fits || at.right() <= screen.right() - px(8.0), "{at:?}");
            }
        }
    }

    #[test]
    fn a_place_is_the_same_after_it_was_measured() {
        let area = area(100.0, 0.0, 1600.0, 900.0);
        let at = placed(Middle { x: 0.3, y: 0.9 }, BAR, area, px(8.0));
        assert_eq!(placed(Middle::of(at, area), BAR, area, px(8.0)), at);
    }

    #[test]
    fn places_are_kept_for_each_screen() {
        let mut places = SongPlaces::default();
        assert_eq!(places.on("A"), Middle::default());
        places.put("A", Middle { x: 0.1, y: 0.2 });
        places.put("B", Middle { x: 0.9, y: 1.4 });
        assert_eq!(places.on("A"), Middle { x: 0.1, y: 0.2 });
        assert_eq!(places.on("B"), Middle { x: 0.9, y: 1.0 });
        assert_eq!(places.last.as_deref(), Some("B"));
        places.reset("A");
        assert_eq!(places.on("A"), Middle::default());
        // Somebody edited the file.
        let broken = Middle {
            x: f32::NAN,
            y: -4.0,
        };
        places.screens.insert("A".into(), broken);
        assert_eq!(places.on("A"), Middle { x: 0.5, y: 0.0 });
    }

    #[test]
    fn a_screen_that_is_gone_is_not_opened_on() {
        let left = screen("left", area(0.0, 0.0, 1920.0, 1080.0));
        let right = screen("right", area(1920.0, 0.0, 1280.0, 720.0));
        let both = [left.clone(), right.clone()];
        assert_eq!(screen_to_open(&both, Some("right"), &left).name, "right");
        assert_eq!(
            screen_to_open(&both[..1], Some("right"), &left).name,
            "left"
        );
        assert_eq!(screen_to_open(&both, None, &left).name, "left");
        // The window is where the screen was.
        let window = area(2200.0, 300.0, 440.0, 126.0);
        assert_eq!(screen_at(&both, window).unwrap().name, "right");
        assert_eq!(screen_at(&both[..1], window).unwrap().name, "left");
        assert!(screen_at(&[], window).is_none());
    }

    #[test]
    fn a_click_is_no_drag() {
        let area = area(0.0, 0.0, 1000.0, 1000.0);
        let mut placement = Placement::new();
        let at = |x, y| point(px(x), px(y));
        let press = MouseDownEvent {
            position: at(500.0, 500.0),
            ..Default::default()
        };
        assert!(!placement.begins_drag(at(900.0, 500.0)));
        placement.press(&press);
        assert!(!placement.begins_drag(at(501.0, 502.0)));
        assert!(!placement.drag(at(501.0, 502.0), area) && !placement.is_dragged());
        assert!(placement.begins_drag(at(504.0, 500.0)));
        assert!(placement.drag(at(600.0, 450.0), area));
        assert!((placement.middle.x - 0.6).abs() < 0.001);
        assert!((placement.middle.y - 0.45).abs() < 0.001);
        // The pointer goes outside and comes back: the same point of the window is below it.
        placement.drag(at(5000.0, 450.0), area);
        placement.drag(at(500.0, 500.0), area);
        assert!((placement.middle.x - 0.5).abs() < 0.001);
    }
}
