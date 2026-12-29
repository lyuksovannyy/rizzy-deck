//! The window around an open ring.
//!
//! It never gets the keyboard: the focused application, often a game, keeps every key that is
//! down, and the shortcut that opened the menu is let go of there as well. It comes in two sizes:
//!
//! - While the mouse is captured, as large as the ring and transparent to the pointer. The window
//!   underneath does not even notice that something is above it.
//! - Otherwise, as large as the screen. It then takes the motion, the wheel and the clicks that
//!   would go to the window underneath. A game that has locked the pointer still sees its motion.
//!
//! | System | How |
//! |---|---|
//! | Wayland with layers, while nothing else of ours is above the other windows | the surface that is always there: see `shell/overlay/host.rs`. The ring is on the screen some milliseconds after the shortcut in place of about 80. Not where the window has to take the mouse, nor where the desktop does not name the screen |
//! | Wayland with layers (KDE Plasma, Hyprland, Sway, COSMIC) | a layer above everything, full screen windows included, without the keyboard and with an empty input region |
//! | Wayland without (GNOME) | a normal window, which the desktop places and may focus |
//! | X11, Windows, macOS | a popup that is not activated. Clicks do not pass through it. Not run on these yet |

use super::ring::{self, Face, Look, Motion};
use crate::bridge;
use crate::services::Services;
use crate::services::radial::{Aimed, OpenMenu, Placement, RadialNews};
#[cfg(target_os = "linux")]
use crate::shell::overlay::host::{self, HostView};
use crate::shell::overlay::{self, stack::Kind};
use crate::shell::{APP_ID, screen_window};
use crate::theme::Tokens;
use deck_core::keys::MouseButton as DeckButton;
use deck_radial::cursor::{Aim, Feel, Frame as Shapes, Shape};
use deck_radial::geometry::keep_on_screen;
use deck_radial::{Cursor, RadialMenu, Rect, Screen, SessionEvent};
use gpui_kit::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a ring takes to appear, and a page to come in.
const APPEAR: Duration = Duration::from_millis(140);
/// What a notch of the wheel is in GPUI's lines.
const LINES: f32 = if cfg!(target_os = "macos") { 1.0 } else { 3.0 };
/// How far a touchpad scrolls for one page, in pixels.
const PAGE: f32 = 60.0;
/// A ring this close to the pointer, in pixels, is at the pointer.
const SAME_PLACE: f64 = 4.0;

/// The open overlay.
#[derive(Default)]
struct Overlay(Slot);

#[derive(Default)]
enum Slot {
    #[default]
    Closed,
    /// The window is on its way, and what happened to the menu since.
    Opening(u64, Vec<RadialNews>),
    Open(Place),
}

/// Where the ring is.
#[derive(Clone)]
enum Place {
    /// In a window of its own.
    Window(WindowHandle<OverlayView>),
    /// In the surface that is always there. Only that keeps the ring, so that it ends with the surface.
    #[cfg(target_os = "linux")]
    Host(WindowHandle<HostView>, WeakEntity<OverlayView>),
}

impl Place {
    fn follow(self, news: &RadialNews, cx: &mut App) {
        match self {
            // Fails when the desktop closed the window first.
            Self::Window(window) => {
                let _ = window.update(cx, |view, _, cx| view.follow(news, cx));
            }
            #[cfg(target_os = "linux")]
            Self::Host(_, view) => {
                let _ = view.update(cx, |view, cx| view.follow(news, cx));
            }
        }
    }

    fn close(self, cx: &mut App) {
        match self {
            Self::Window(window) => {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            #[cfg(target_os = "linux")]
            Self::Host(window, _) => host::clear(window, cx),
        }
    }
}

impl Global for Overlay {}

/// Shows and closes the overlay as the service says.
pub(super) fn install(cx: &mut App) {
    cx.set_global(Overlay::default());
    let news = Services::global(cx).radial.news();
    bridge::deliver_to_app(news, cx, |news, cx| {
        for news in news {
            follow(news, cx);
        }
    })
    .detach();
}

fn follow(news: RadialNews, cx: &mut App) {
    match news {
        RadialNews::Opened(mut menu) => {
            menu.placement = on_a_screen(menu.placement, overlay::active_screen(cx));
            overlay::opens(Kind::Ring, cx);
            overlay::covers(Kind::Ring, cx);
            open(*menu, cx);
        }
        RadialNews::Closed(reason) => {
            overlay::ring_closed(reason, cx);
            close(cx);
        }
        change => match &mut cx.global_mut::<Overlay>().0 {
            Slot::Closed => {}
            Slot::Opening(_, missed) => missed.push(change),
            Slot::Open(place) => place.clone().follow(&change, cx),
        },
    }
}

fn close(cx: &mut App) {
    if let Slot::Open(place) = std::mem::take(&mut cx.global_mut::<Overlay>().0) {
        place.close(cx);
    }
}

fn open(menu: OpenMenu, cx: &mut App) {
    close(cx);
    let asked = Instant::now();
    let session = menu.session;
    #[cfg(target_os = "linux")]
    if let Some(place) = open_in_host(&menu, asked, cx) {
        cx.global_mut::<Overlay>().0 = Slot::Open(place);
        return;
    }
    cx.global_mut::<Overlay>().0 = Slot::Opening(session, Vec::new());
    cx.spawn(async move |cx| {
        for frame in cx.update(|cx| frames(&menu, cx)) {
            let opened = cx.update(|cx| open_window(&menu, &frame, asked, cx)).await;
            let window = match opened {
                Ok(window) => window,
                Err(error) => {
                    log::warn!("a radial menu did not open as {:?}: {error:#}", frame.kind);
                    continue;
                }
            };
            cx.update(|cx| {
                let slot = &mut cx.global_mut::<Overlay>().0;
                match slot {
                    Slot::Opening(current, missed) if *current == session => {
                        let missed = std::mem::take(missed);
                        *slot = Slot::Open(Place::Window(window));
                        let _ = window.update(cx, |_, _, cx| end_with_the_view(cx));
                        for news in missed {
                            follow(news, cx);
                        }
                    }
                    // Closed meanwhile, or another menu opened.
                    _ => {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                }
            });
            return;
        }
        cx.update(|cx| {
            let slot = &mut cx.global_mut::<Overlay>().0;
            if matches!(slot, Slot::Opening(current, _) if *current == session) {
                *slot = Slot::Closed;
                // Nobody should pick from a menu that cannot be seen.
                let services = Services::global(cx);
                let _ = services.radial.cancel();
                (services.notify).error("The radial menu did not open", "no window could be made");
            }
        });
    })
    .detach();
}

/// The desktop may close the window, for example with its screen. The mouse must not stay with a menu that nobody
/// sees. After a menu it says nothing new.
fn end_with_the_view(cx: &mut Context<OverlayView>) {
    cx.on_release(|view, cx| view.report(SessionEvent::FocusLost, cx))
        .detach();
}

/// Draws the ring in the surface that is always there. `None` if that is not over the screen of the ring, if something
/// else of ours is open, which would be above it, or if the ring needs the clicks. The desktop is only known to pass
/// them on at once to a window that is new.
#[cfg(target_os = "linux")]
fn open_in_host(menu: &OpenMenu, asked: Instant, cx: &mut App) -> Option<Place> {
    let screen = menu.placement.screen.as_ref()?;
    if menu.needs_pointer || !overlay::is_alone(Kind::Ring, cx) {
        return None;
    }
    let display = host::display_named(&screen.name, cx)?;
    let reach = ring::reach(&menu.menu.appearance);
    let view = OverlayView::of(menu, Some(center_on(&menu.placement, screen.bounds, reach)));
    let placed = SessionEvent::Placed {
        at_pointer: is_at_pointer(&menu.placement, screen.bounds, reach),
    };
    let mut drawn = None;
    let window = host::put(display, cx, |window, cx| {
        view.report(placed, cx);
        log_first_frame(asked, window);
        let view = cx.new(|cx| {
            end_with_the_view(cx);
            view
        });
        drawn = Some(view.downgrade());
        view.into()
    })?;
    Some(Place::Host(window, drawn?))
}

fn log_first_frame(asked: Instant, window: &Window) {
    let ms = move || asked.elapsed().as_secs_f64() * 1e3;
    window.on_next_frame(move |window, _| {
        let (size, first) = (window.viewport_size(), ms());
        // By then the first one has gone to the desktop.
        window.on_next_frame(move |_, _| {
            log::debug!(
                "the overlay was drawn after {first:.1} ms, the frame behind it after {:.1} ms, {size:?} large",
                ms()
            );
        });
    });
}

/// A window to try.
struct Frame {
    kind: WindowKind,
    display: Option<DisplayId>,
    bounds: Bounds<Pixels>,
    /// The middle of the ring in the window. `None` is the middle of the window.
    center: Option<gpui_kit::Point<Pixels>>,
    /// Whether that is where the pointer was when the menu opened.
    is_at_pointer: bool,
    is_click_through: bool,
}

/// Where nobody knew the pointer in time, the ring goes to the middle of the screen that the user is at.
fn on_a_screen(placement: Placement, active: Option<Screen>) -> Placement {
    match (&placement.center, &placement.screen) {
        (None, None) => Placement {
            screen: active,
            ..placement
        },
        _ => placement,
    }
}

/// The middle of the ring on the screen, seen from its corner, so that all of the ring is on it.
fn center_on(placement: &Placement, area: Rect, reach: f64) -> gpui_kit::Point<Pixels> {
    let wanted = placement.center.unwrap_or(area.center());
    let center = keep_on_screen(wanted, reach, area);
    point(
        px((center.x - area.x) as f32),
        px((center.y - area.y) as f32),
    )
}

/// Whether the ring can be where the pointer is without leaving the screen.
fn is_at_pointer(placement: &Placement, area: Rect, reach: f64) -> bool {
    placement.is_at_pointer
        && placement.center.is_some_and(|wanted| {
            (keep_on_screen(wanted, reach, area) - wanted).length() < SAME_PLACE
        })
}

/// What to try, best first.
fn frames(menu: &OpenMenu, cx: &App) -> Vec<Frame> {
    let reach = ring::reach(&menu.menu.appearance);
    #[cfg(target_os = "linux")]
    if cx.compositor_name() == "Wayland" {
        return wayland_frames(menu, reach, cx);
    }
    vec![popup_frame(menu, reach, cx)]
}

#[cfg(target_os = "linux")]
fn wayland_frames(menu: &OpenMenu, reach: f64, cx: &App) -> Vec<Frame> {
    use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};

    let screen = menu.placement.screen.as_ref().and_then(|screen| {
        let display = screen_window::wayland_display(&screen.name, cx)?;
        Some((display, screen.bounds))
    });
    let layer = |anchor, margin| {
        WindowKind::LayerShell(LayerShellOptions {
            namespace: format!("{APP_ID}-radial"),
            layer: Layer::Overlay,
            anchor,
            margin,
            // Over panels as well.
            exclusive_zone: Some(px(-1.0)),
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        })
    };
    let side = px(2.0 * reach as f32);
    let square = Bounds::new(Point::default(), size(side, side));
    let center = screen.map(|(_, area)| center_on(&menu.placement, area, reach));
    let display = screen.map(|(id, _)| id);
    let is_at_pointer = screen.is_some_and(|(_, area)| is_at_pointer(&menu.placement, area, reach));
    let best = if menu.needs_pointer {
        // Anchored to every edge, the desktop makes it as large as the screen.
        let area = screen.map_or(square.size, |(_, area)| {
            size(px(area.width as f32), px(area.height as f32))
        });
        Frame {
            kind: layer(Anchor::all(), None),
            display,
            bounds: Bounds::new(Point::default(), area),
            center,
            is_at_pointer,
            is_click_through: false,
        }
    } else {
        // Anchored nowhere is centered.
        let (anchor, margin) = match center {
            Some(center) => {
                let margin = (
                    center.y - side / 2.0,
                    px(0.0),
                    px(0.0),
                    center.x - side / 2.0,
                );
                (Anchor::TOP | Anchor::LEFT, Some(margin))
            }
            None => (Anchor::empty(), None),
        };
        Frame {
            kind: layer(anchor, margin),
            display,
            bounds: square,
            center: None,
            is_at_pointer,
            is_click_through: true,
        }
    };
    let normal = Frame {
        kind: WindowKind::Normal,
        display: None,
        bounds: square,
        center: None,
        // The desktop puts it somewhere.
        is_at_pointer: false,
        is_click_through: !menu.needs_pointer,
    };
    vec![best, normal]
}

/// A popup as large as the ring, or as the screen.
fn popup_frame(menu: &OpenMenu, reach: f64, cx: &App) -> Frame {
    let wanted = menu.placement.center.map(|at| {
        let scale = crate::system::native_window::desktop_scale(at.x, at.y);
        deck_radial::Point::new(at.x / scale, at.y / scale)
    });
    let area_of = |display: &dyn PlatformDisplay| {
        let bounds = display.bounds();
        Rect::new(
            bounds.origin.x.into(),
            bounds.origin.y.into(),
            bounds.size.width.into(),
            bounds.size.height.into(),
        )
    };
    let display = screen_window::display_at(wanted.map(|at| (at.x, at.y)), cx);
    let side = 2.0 * reach;
    let area = (display.as_ref()).map_or(Rect::new(0.0, 0.0, side, side), |display| {
        area_of(display.as_ref())
    });
    let placement = Placement {
        center: wanted,
        screen: None,
        is_at_pointer: menu.placement.is_at_pointer,
    };
    let center = center_on(&placement, area, reach);
    let corner = point(px(area.x as f32), px(area.y as f32));
    let half = px(reach as f32);
    let (bounds, center) = if menu.needs_pointer {
        let room = size(px(area.width as f32), px(area.height as f32));
        (Bounds::new(corner, room), Some(center))
    } else {
        let start = corner + center - point(half, half);
        (Bounds::new(start, size(half * 2.0, half * 2.0)), None)
    };
    Frame {
        kind: WindowKind::PopUp,
        display: display.map(|display| display.id()),
        bounds,
        center,
        is_at_pointer: is_at_pointer(&placement, area, reach),
        is_click_through: !menu.needs_pointer,
    }
}

fn open_window(
    menu: &OpenMenu,
    frame: &Frame,
    asked: Instant,
    cx: &mut App,
) -> Task<Result<WindowHandle<OverlayView>>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(frame.bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: frame.kind.clone(),
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: frame.display,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        // The overlay never has the keyboard, so GPUI takes it for a window in the background
        // and would draw it at 30 frames per second.
        inactive_frame_interval: None,
        // It is only open for moments, and only draws while something moves.
        low_power_frame_interval: None,
        ..Default::default()
    };
    let view = OverlayView::of(menu, frame.center);
    let is_click_through = frame.is_click_through;
    let placed = SessionEvent::Placed {
        at_pointer: frame.is_at_pointer,
    };
    view.report(placed, cx);
    cx.open_window(options, move |window, cx| {
        log_first_frame(asked, window);
        window.set_window_title("Rizzy Deck radial menu");
        if is_click_through {
            window.set_input_region(Some(&[]));
        }
        crate::system::native_window::never_activate(window, is_click_through);
        cx.new(|cx| {
            // A change of the theme blurs the background of every window, and this one is mostly
            // empty.
            cx.observe_global_in::<Tokens>(window, |_, window, _| {
                window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            })
            .detach();
            view
        })
    })
}

/// What is in the window.
pub struct OverlayView {
    session: u64,
    menu: Arc<RadialMenu>,
    page: usize,
    /// The texts of that page.
    face: Option<Arc<Face>>,
    aimed: Aimed,
    shows_cursor: bool,
    /// The moving shape. Made with the first frame, where it already belongs.
    cursor: Option<Cursor>,
    /// Counts the pages that came in, and says from where the last one did.
    turns: usize,
    direction: i8,
    center: Option<gpui_kit::Point<Pixels>>,
    needs_pointer: bool,
}

impl OverlayView {
    /// The ring of `menu`, with its middle at `center` of the window or in the middle of it.
    pub fn of(menu: &OpenMenu, center: Option<gpui_kit::Point<Pixels>>) -> Self {
        Self {
            session: menu.session,
            menu: menu.menu.clone(),
            page: menu.page,
            face: None,
            aimed: menu.aimed,
            shows_cursor: menu.shows_cursor,
            cursor: None,
            turns: 0,
            direction: 0,
            center,
            needs_pointer: menu.needs_pointer,
        }
    }

    /// The page that is shown, and the highlighted slot.
    pub fn state(&self) -> (usize, Option<usize>) {
        (self.page, self.aimed.highlighted)
    }

    /// The moving shape at this time, if there is one to see.
    pub fn highlight(&self, now: Instant) -> Option<Shape> {
        self.cursor.as_ref()?.frame(now).shapes().next().copied()
    }

    fn follow(&mut self, news: &RadialNews, cx: &mut Context<Self>) {
        // All news lead to the same place, which knows about the highlight and the pointer at once.
        let aimed = Services::global(cx).radial.aimed();
        if let RadialNews::Page { index, direction } = news {
            self.turn(*index, *direction, cx);
        }
        // A page that was turned meanwhile is in the news behind this one.
        if aimed.page == self.page {
            self.aim(aimed, cx);
        }
    }

    fn turn(&mut self, page: usize, direction: i8, cx: &mut Context<Self>) {
        self.page = page;
        self.direction = direction;
        self.turns += 1;
        cx.notify();
    }

    fn aim(&mut self, aimed: Aimed, cx: &mut Context<Self>) {
        if aimed.session == self.session && aimed != self.aimed {
            self.aimed = aimed;
            cx.notify();
        }
    }

    /// Shows what the pointer means, on a page that may have come from `direction`.
    pub fn show(&mut self, aimed: Aimed, direction: i8, cx: &mut Context<Self>) {
        if aimed.page != self.page {
            self.turn(aimed.page, direction, cx);
        }
        self.aim(aimed, cx);
    }

    /// The moving shape as it is now.
    fn shapes(&mut self, window: &Window, cx: &App) -> Option<Shapes> {
        let page = self.menu.pages.get(self.page)?;
        let stage = ring::stage(&self.menu.appearance, page, cx);
        let is_here = self.aimed.page == self.page;
        let aim = Aim {
            slot: self.aimed.highlighted.filter(|_| is_here),
            pointer: Some(self.aimed.pointer),
            is_blocked: self.aimed.is_blocked,
        };
        let feel = Feel {
            shows_dot: self.shows_cursor,
            reduce_motion: cx.reduce_motion(),
        };
        Some(ring::follow(&mut self.cursor, stage, aim, feel, window, cx))
    }

    fn center(&self, window: &Window) -> gpui_kit::Point<Pixels> {
        self.center.unwrap_or_else(|| {
            let size = window.viewport_size();
            point(size.width / 2.0, size.height / 2.0)
        })
    }

    fn report(&self, event: SessionEvent, cx: &App) {
        Services::global(cx).radial.report(self.session, event);
    }

    fn listen(&self, root: Stateful<Div>, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let center = self.center(window);
        let button = |button: MouseButton, event: fn(DeckButton) -> SessionEvent| {
            let ours = match button {
                MouseButton::Left => DeckButton::Left,
                _ => DeckButton::Right,
            };
            event(ours)
        };
        let mut root = root
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                let at = event.position - center;
                let at = deck_radial::Point::new(at.x.into(), at.y.into());
                view.report(SessionEvent::PointerAt(at), cx);
            }))
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                let notches = notches(&event.delta);
                view.report(SessionEvent::Scrolled(notches), cx);
            }));
        for which in [MouseButton::Left, MouseButton::Right] {
            let pressed = button(which, SessionEvent::ButtonPressed);
            let released = button(which, SessionEvent::ButtonReleased);
            root = root
                .on_mouse_down(
                    which,
                    cx.listener(move |view, _, _, cx| view.report(pressed, cx)),
                )
                .on_mouse_up(
                    which,
                    cx.listener(move |view, _, _, cx| view.report(released, cx)),
                );
        }
        root
    }
}

/// How many pages to turn. GPUI counts upwards, menus downwards.
fn notches(delta: &ScrollDelta) -> f64 {
    let (x, y) = match delta {
        ScrollDelta::Pages(pages) => (pages.x, pages.y),
        ScrollDelta::Lines(lines) => (lines.x / LINES, lines.y / LINES),
        ScrollDelta::Pixels(pixels) => (f32::from(pixels.x) / PAGE, f32::from(pixels.y) / PAGE),
    };
    let larger = if y.abs() >= x.abs() { y } else { x };
    -f64::from(larger)
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shapes = self.shapes(window, cx);
        let face = Face::of(&mut self.face, &self.menu, self.page, cx);
        let Some((shapes, face)) = shapes.zip(face) else {
            return div().into_any_element();
        };
        let direction = self.direction;
        let look = Look {
            face,
            highlighted: self.aimed.highlighted,
            selected: None,
            hovered: None,
            is_center_selected: false,
            is_editor: false,
        };
        let half = px(ring::reach(&self.menu.appearance) as f32);
        let corner = self.center(window) - point(half, half);
        let place = div()
            .absolute()
            .left(corner.x)
            .top(corner.y)
            .size(half * 2.0);
        let is_first = self.turns == 0;
        let motion = move |progress: f32| {
            if is_first {
                Motion {
                    appear: progress,
                    ..Motion::default()
                }
            } else {
                Motion {
                    turn: progress,
                    direction,
                    ..Motion::default()
                }
            }
        };
        let place = if cx.reduce_motion() {
            place
                .child(ring::ring(&look, Motion::default(), shapes, cx))
                .into_any_element()
        } else {
            let animation = Animation::new(APPEAR).with_easing(ease_out_quint());
            let id = ElementId::NamedInteger("ring".into(), self.turns as u64);
            place
                .with_animation(id, animation, move |place, progress| {
                    place.child(Animated {
                        look: look.clone(),
                        motion: motion(progress),
                        shapes,
                    })
                })
                .into_any_element()
        };
        // The window has no root of the Kit, which would do this.
        let theme = cx.global::<gpui_kit::component::Theme>();
        let root = div()
            .id("radial")
            .size_full()
            .relative()
            .font_family(theme.font_family.clone())
            .child(place);
        if self.needs_pointer {
            self.listen(root, window, cx).into_any_element()
        } else {
            root.into_any_element()
        }
    }
}

/// A ring at one moment of its animation.
#[derive(IntoElement)]
struct Animated {
    look: Look,
    motion: Motion,
    shapes: Shapes,
}

impl RenderOnce for Animated {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        ring::ring(&self.look, self.motion, self.shapes, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{LINES, PAGE, center_on, is_at_pointer, notches, on_a_screen};
    use crate::services::radial::Placement;
    use deck_radial::{Rect, Screen};
    use gpui_kit::{ScrollDelta, point, px};

    #[test]
    fn the_whole_ring_stays_on_its_screen() {
        let area = Rect::new(2160.0, 0.0, 1280.0, 720.0);
        let at = |x, y| Placement {
            center: Some(deck_radial::Point::new(x, y)),
            screen: None,
            is_at_pointer: true,
        };
        assert!(is_at_pointer(&at(2800.0, 300.0), area, 200.0));
        assert!(!is_at_pointer(&at(2161.0, 719.0), area, 200.0));
        assert!(!is_at_pointer(&Placement::default(), area, 200.0));
        let middle = |placement| center_on(&placement, area, 200.0);
        assert_eq!(middle(at(2800.0, 300.0)), point(px(640.0), px(300.0)));
        assert_eq!(middle(at(2161.0, 719.0)), point(px(200.0), px(520.0)));
        assert_eq!(middle(Placement::default()), point(px(640.0), px(360.0)));
    }

    #[test]
    fn without_a_pointer_the_ring_is_where_the_user_is() {
        let screen = |name: &str| Screen {
            name: name.into(),
            bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
        };
        let nowhere = Placement::default();
        let active = || Some(screen("DP-2"));
        let placed = on_a_screen(nowhere.clone(), active());
        assert_eq!((placed.center, placed.screen), (None, active()));
        assert_eq!(on_a_screen(nowhere.clone(), None), nowhere);
        // What is known about the pointer is newer.
        let known = Placement {
            screen: Some(screen("DP-1")),
            ..nowhere
        };
        assert_eq!(on_a_screen(known.clone(), active()), known);
    }

    #[test]
    fn one_notch_turns_one_page() {
        let down = ScrollDelta::Lines(point(0.0, -LINES));
        assert_eq!(notches(&down), 1.0);
        let swipe = ScrollDelta::Pixels(point(px(PAGE), px(10.0)));
        assert_eq!(notches(&swipe), -1.0);
    }
}
