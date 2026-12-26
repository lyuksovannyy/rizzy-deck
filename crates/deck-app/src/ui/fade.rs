use crate::theme::u;
use gpui_kit::*;

/// How far something fades out, in design pixels.
const FADE: f32 = 20.0;

/// Fades out the ends of a scrolled area where it goes on, into the `color` behind it. The area
/// beside it is its sibling, in a parent that is `relative()`.
pub fn edge_fades(scroll: &ScrollHandle, axis: Axis, color: Hsla) -> impl IntoElement + use<> {
    let scroll = scroll.clone();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let length = u(FADE).to_pixels(window.rem_size());
            let (behind, most) = match axis {
                Axis::Horizontal => (-scroll.offset().x, scroll.max_offset().x),
                Axis::Vertical => (-scroll.offset().y, scroll.max_offset().y),
            };
            let mut fade = |at_end: bool| {
                let Bounds {
                    mut origin,
                    mut size,
                } = bounds;
                let angle = match axis {
                    Axis::Horizontal => {
                        size.width = length.min(size.width);
                        if at_end {
                            origin.x = bounds.right() - size.width;
                        }
                        if at_end { 90.0 } else { 270.0 }
                    }
                    Axis::Vertical => {
                        size.height = length.min(size.height);
                        if at_end {
                            origin.y = bounds.bottom() - size.height;
                        }
                        if at_end { 180.0 } else { 0.0 }
                    }
                };
                let gradient = linear_gradient(
                    angle,
                    linear_color_stop(color.opacity(0.0), 0.0),
                    linear_color_stop(color, 1.0),
                );
                window.paint_quad(fill(Bounds::new(origin, size), gradient));
            };
            if behind > px(1.0) {
                fade(false);
            }
            if behind < most - px(1.0) {
                fade(true);
            }
        },
    )
    .absolute()
    .inset_0()
}
