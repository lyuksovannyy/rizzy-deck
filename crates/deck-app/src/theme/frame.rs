//! The frame around windows that draw their own: round corners, a line, a shadow, and the shape of
//! the blur behind them.
//!
//! The Kit draws all of that on Linux, but its shadow does not suit a translucent window: it also
//! covers the whole square of each round corner, inside the arc as well, where it shows through as
//! a darker square of 12 pixels. The Kit has no option for that. So this hides the Kit's shadow and
//! line and draws its own, with the same look, up to the arc. The Kit still does the rest: the
//! margins, the resizing at the edges, and telling GPUI about both.
//!
//! Hiding works by opacity, as nothing else reaches into the Kit's frame: one [`gpui_kit::base`]
//! plugin that runs after the Kit's makes the frame all but invisible, and one that runs before
//! the Kit's makes the content in it opaque again. The factors are powers of two, so the product
//! is exactly 1.

#[cfg(target_os = "linux")]
use super::ActiveTokens as _;
use super::rounded;
#[cfg(target_os = "linux")]
use crate::system::blur::{Blur, Compositor, Shape};
use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::component::{ActiveTheme as _, window_corner_radii, window_paddings};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ContentMask, Context, Corners, Decorations, Div, Empty,
    Entity, IntoElement, ParentElement as _, Pixels, Render, Stateful, Styled as _, Window, black,
    canvas, div, point, px, size, transparent_black,
};
#[cfg(target_os = "linux")]
use gpui_kit::{Global, Subscription};

/// The opacity of the Kit's frame. Far less than one step of a color channel is left of it.
const HIDDEN: f32 = 1.0 / 1024.0;

/// Initializes the Kit, with this frame around the windows.
pub fn install_kit(cx: &mut App) {
    // The order counts: a plugin that is registered later goes around the earlier ones.
    Root::register_plugin::<Content>(cx, |_, _| Content);
    gpui_kit::init(cx);
    Root::register_plugin::<Frame>(cx, Frame::new);
}

/// Whether windows draw their own frame, which only happens on Linux.
fn is_drawn(window: &Window) -> bool {
    matches!(window.window_decorations(), Decorations::Client { .. })
}

/// Undoes [`HIDDEN`] for what is inside the Kit's frame.
struct Content;

impl Render for Content {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl RootPlugin for Content {
    fn decorate(
        &self,
        surface: AnyElement,
        _: &Root,
        window: &mut Window,
        _: &mut App,
    ) -> impl IntoElement {
        div()
            .size_full()
            .when(is_drawn(window), |this| this.opacity(1.0 / HIDDEN))
            .child(surface)
    }

    fn has_open_layers(&self, _: &App) -> bool {
        false
    }
}

/// The frame of one window.
pub struct Frame {
    is_layer: bool,
    /// Whether the window is only the ground for something that floats in it, see [`Frame::set_floating`].
    is_ground: bool,
    /// Where that is, in the window.
    floating: Option<Bounds<Pixels>>,
    #[cfg(target_os = "linux")]
    blur: Option<Blur>,
    #[cfg(target_os = "linux")]
    _quit: Subscription,
}

impl Frame {
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            is_layer: false,
            is_ground: false,
            floating: None,
            #[cfg(target_os = "linux")]
            blur: None,
            // The blur borrows GPUI's connection to the compositor.
            #[cfg(target_os = "linux")]
            _quit: cx.on_app_quit(|this, _| {
                this.blur = None;
                std::future::ready(())
            }),
        }
    }

    /// Says that this window is a layer of the desktop, and not a window to it.
    pub fn set_layer(root: &Root, cx: &mut App) {
        if let Some(frame) = root.plugin::<Self>() {
            frame.update(cx, |frame, _| frame.is_layer = true);
        }
    }

    /// Says that this window is a layer over the screen and has nothing to be seen of itself. Its view draws
    /// something that looks like a window with [`floating`], and tells where with [`Self::set_floating`].
    pub fn set_ground(root: &Root, cx: &mut App) -> Option<Entity<Self>> {
        let frame = root.plugin::<Self>()?;
        frame.update(cx, |frame, _| {
            (frame.is_layer, frame.is_ground) = (true, true);
        });
        Some(frame)
    }

    /// Moves the blur to where this is, with the frame that is being drawn.
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    pub fn set_floating(&mut self, bounds: Bounds<Pixels>, window: &Window, cx: &App) {
        self.floating = Some(bounds);
        #[cfg(target_os = "linux")]
        self.update_blur(window, cx);
    }

    /// Makes the blur fit the window as it is now.
    #[cfg(target_os = "linux")]
    fn update_blur(&mut self, window: &Window, cx: &App) {
        let Some(compositor) = cx.try_global::<OwnBlur>().map(|own| own.0) else {
            return;
        };
        // Also if the compositor draws the frame, or none in fullscreen: then the shape is the whole
        // surface, without margins and round corners.
        if !cx.tokens().glass {
            self.blur = None;
            return;
        }
        if self.blur.is_none() {
            self.blur = Blur::new(window, compositor);
        }
        let Some(blur) = &mut self.blur else {
            return;
        };
        let margins = window_paddings(window);
        let size = window.viewport_size();
        let shown = match (self.is_ground, self.floating) {
            (false, _) => Bounds::from_corners(
                point(margins.left, margins.top),
                point(size.width - margins.right, size.height - margins.bottom),
            ),
            (true, Some(floating)) => floating,
            (true, None) => return,
        };
        // GPUI rounds the frame it tells the compositor in the same way.
        let whole = |length: Pixels| f32::from(length) as i32;
        let radii = window_corner_radii(window, cx);
        blur.set_shape(Shape {
            origin: (whole(shown.origin.x), whole(shown.origin.y)),
            size: (whole(shown.size.width), whole(shown.size.height)),
            radii: [
                radii.top_left,
                radii.top_right,
                radii.bottom_left,
                radii.bottom_right,
            ]
            .map(whole),
            is_layer: self.is_layer,
        });
    }
}

/// Present if the application asks for the blur of its windows, and not GPUI.
#[cfg(target_os = "linux")]
struct OwnBlur(Compositor);

#[cfg(target_os = "linux")]
impl Global for OwnBlur {}

/// Finds out who asks for the blur. Before the first window.
#[cfg(target_os = "linux")]
pub(super) fn install_blur(is_kwin: bool, cx: &mut App) {
    if cx.is_test() || cx.compositor_name() != "Wayland" {
        return;
    }
    if let Some(compositor) = Compositor::detect(is_kwin) {
        cx.set_global(OwnBlur(compositor));
    }
}

/// Whether GPUI must not ask for a blur, as [`Frame`] does.
pub(super) fn owns_blur(cx: &App) -> bool {
    #[cfg(target_os = "linux")]
    return cx.has_global::<OwnBlur>();
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        false
    }
}

impl Render for Frame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl RootPlugin for Frame {
    #[cfg(target_os = "linux")]
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_blur(window, cx);
    }

    fn style(&self, surface: &mut Stateful<Div>, _: &mut Window, _: &mut App) {
        if self.is_ground {
            surface.style().background = Some(transparent_black().into());
        }
    }

    fn decorate(
        &self,
        surface: AnyElement,
        _: &Root,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        if self.is_ground {
            // Only on Linux does the content undo it.
            let is_hidden = is_drawn(window);
            let hidden = div()
                .size_full()
                .when(is_hidden, |this| this.opacity(HIDDEN));
            return hidden.child(surface).into_any_element();
        }
        let Decorations::Client { tiling } = window.window_decorations() else {
            return surface;
        };
        let margins = window_paddings(window);
        let radii = window_corner_radii(window, cx);
        let strength = if window.is_window_active() { 1.0 } else { 0.7 };
        let line = |is_tiled: bool| px(if is_tiled { 0.0 } else { 1.0 });
        div()
            .relative()
            .size_full()
            .when(!tiling.is_tiled(), |this| {
                let shadow = canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let frame = Bounds::from_corners(
                            bounds.origin + point(margins.left, margins.top),
                            bounds.bottom_right() - point(margins.right, margins.bottom),
                        );
                        paint_shadow(frame, radii, bounds, strength, window);
                    },
                );
                this.child(shadow.absolute().size_full())
            })
            .child(div().size_full().opacity(HIDDEN).child(surface))
            .child(
                div()
                    .absolute()
                    .top(margins.top)
                    .right(margins.right)
                    .bottom(margins.bottom)
                    .left(margins.left)
                    .border_color(cx.theme().window_border)
                    .border_t(line(tiling.top))
                    .border_r(line(tiling.right))
                    .border_b(line(tiling.bottom))
                    .border_l(line(tiling.left))
                    .rounded_tl(radii.top_left)
                    .rounded_tr(radii.top_right)
                    .rounded_bl(radii.bottom_left)
                    .rounded_br(radii.bottom_right),
            )
            .into_any_element()
    }

    fn has_open_layers(&self, _: &App) -> bool {
        false
    }
}

/// What looks like a window inside of a window that is only the [ground](Frame::set_ground): the background, the
/// line and the shadow around `content`, which fills it.
pub fn floating(content: impl IntoElement, window: &Window, cx: &App) -> Div {
    let radii = Corners::all(cx.theme().window_radius);
    let strength = if window.is_window_active() { 1.0 } else { 0.7 };
    let shadow = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let outer = bounds.dilate(px(SHADOW));
            paint_shadow(bounds, radii, outer, strength, window);
        },
    );
    div()
        .relative()
        .child(shadow.absolute().inset_0().size_full())
        .child(
            div()
                .size_full()
                .overflow_hidden()
                .rounded(cx.theme().window_radius)
                .bg(cx.theme().tokens.background)
                .child(content),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(cx.theme().window_radius)
                .border_1()
                .border_color(cx.theme().window_border),
        )
}

/// How far the shadow of [`floating`] goes.
const SHADOW: f32 = 20.0;

/// The Kit's shadow of a window.
fn shadows(strength: f32) -> [BoxShadow; 2] {
    let color = black().opacity(0.18 * strength);
    [
        BoxShadow::new(px(0.0), px(2.0), color)
            .blur_radius(px(10.0))
            .spread_radius(px(-1.0)),
        BoxShadow::new(px(0.0), px(1.0), color).blur_radius(px(3.0)),
    ]
}

/// Paints the shadow of the frame onto what is around it in the window.
fn paint_shadow(
    frame: Bounds<Pixels>,
    radii: Corners<Pixels>,
    window_bounds: Bounds<Pixels>,
    strength: f32,
    window: &mut Window,
) {
    let shadows = shadows(strength);
    for part in around(frame, radii, window_bounds, window.scale_factor()) {
        window.with_content_mask(Some(ContentMask { bounds: part }), |window| {
            window.paint_drop_shadows(frame, radii, &shadows);
        });
    }
}

/// What is around a round frame, in rectangles that do not overlap: the bands along its sides, and
/// at each corner the rows of pixels between the arc and the corner of the square.
fn around(
    frame: Bounds<Pixels>,
    radii: Corners<Pixels>,
    outer: Bounds<Pixels>,
    scale: f32,
) -> Vec<Bounds<Pixels>> {
    let mut parts = vec![
        Bounds::from_corners(outer.origin, point(outer.right(), frame.top())),
        Bounds::from_corners(point(outer.left(), frame.bottom()), outer.bottom_right()),
        Bounds::from_corners(
            point(outer.left(), frame.top()),
            point(frame.left(), frame.bottom()),
        ),
        Bounds::from_corners(
            point(frame.right(), frame.top()),
            point(outer.right(), frame.bottom()),
        ),
    ];
    for (radius, is_right, is_lower) in [
        (radii.top_left, false, false),
        (radii.top_right, true, false),
        (radii.bottom_left, false, true),
        (radii.bottom_right, true, true),
    ] {
        let steps = rounded::corner_steps((f32::from(radius) * scale).round() as i32);
        parts.extend(steps.into_iter().map(|step| {
            let length = |pixels: i32| px(pixels as f32 / scale);
            let size = size(length(step.cut), length(step.rows));
            let x = if is_right {
                frame.right() - size.width
            } else {
                frame.left()
            };
            let y = if is_lower {
                frame.bottom() - length(step.row) - size.height
            } else {
                frame.top() + length(step.row)
            };
            Bounds::new(point(x, y), size)
        }));
    }
    parts.retain(|part| !part.is_empty());
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Point;

    #[test]
    fn the_shadow_stays_out_of_the_round_frame() {
        let outer = Bounds::new(Point::default(), size(px(300.0), px(200.0)));
        let frame = outer.dilate(px(-20.0));
        let area =
            |bounds: &Bounds<Pixels>| f32::from(bounds.size.width) * f32::from(bounds.size.height);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let radius = 12.0;
            let parts = around(frame, Corners::all(px(radius)), outer, scale);
            for (index, part) in parts.iter().enumerate() {
                // Rounding leaves less than a thousandth of a pixel.
                let is_over = |other: &Bounds<Pixels>| {
                    let both = other.intersect(part).size;
                    both.width > px(0.001) && both.height > px(0.001)
                };
                assert!(!parts[..index].iter().any(is_over), "{part:?} at {scale}");
                // No pixel of it has its center inside the arcs.
                let half = 0.5 / scale;
                let away = |low: Pixels, high: Pixels, from: Pixels, to: Pixels| {
                    let low = f32::from(low) + half;
                    let high = f32::from(high) - half;
                    let (from, to) = (f32::from(from) + radius, f32::from(to) - radius);
                    (from - high).max(low - to).max(0.0)
                };
                let x = away(part.left(), part.right(), frame.left(), frame.right());
                let y = away(part.top(), part.bottom(), frame.top(), frame.bottom());
                assert!(x.hypot(y) > radius - 0.01, "{part:?} is inside at {scale}");
            }
            // All of what is around it: a circle leaves this much of its square.
            let covered: f32 = parts.iter().map(area).sum();
            let corners = (4.0 - std::f32::consts::PI) * radius * radius;
            let around = area(&outer) - area(&frame) + corners;
            assert!((covered - around).abs() < 12.0, "{covered} of {around}");
        }
    }
}
