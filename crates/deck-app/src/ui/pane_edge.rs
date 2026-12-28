//! The edge of a pane that can be dragged to make it wider.

use crate::builtin_keys as all;
use crate::theme::{ActiveTokens as _, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::*;
use std::ops::RangeInclusive;
use std::rc::Rc;

/// How far the pointer may be from the line, on either side, in design pixels.
const REACH: f32 = 4.0;
/// How much an arrow key changes, in design pixels.
const STEP: f32 = 16.0;

/// On which side of the edge the pane is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneSide {
    Left,
    Right,
}

/// The pane whose edge is dragged.
struct EdgeDrag(ElementId);

/// What there is to say about the pane.
pub struct PaneEdge {
    pub id: ElementId,
    /// What it is called: "Width of the panel".
    pub label: SharedString,
    /// For the keyboard, kept by whoever draws the pane.
    pub focus: FocusHandle,
    pub side: PaneSide,
    /// How wide the pane is, in design pixels.
    pub width: f32,
    /// How wide it can be.
    pub limits: RangeInclusive<f32>,
    /// How wide it is without the user. A double click brings that back.
    pub usual: f32,
}

/// What a key makes of a width. `None` if it is for something else.
fn stepped(
    key: &Keystroke,
    side: PaneSide,
    width: f32,
    limits: &RangeInclusive<f32>,
) -> Option<f32> {
    if all::PANEL_NARROWEST.pressed(key) {
        return Some(*limits.start());
    } else if all::PANEL_WIDEST.pressed(key) {
        return Some(*limits.end());
    }
    // The edge goes where the arrow points.
    let is_wider = if all::PANEL_EDGE_LEFT.pressed(key) {
        side == PaneSide::Right
    } else if all::PANEL_EDGE_RIGHT.pressed(key) {
        side == PaneSide::Left
    } else {
        return None;
    };
    Some(clamp(
        if is_wider { width + STEP } else { width - STEP },
        limits,
    ))
}

fn clamp(width: f32, limits: &RangeInclusive<f32>) -> f32 {
    width.min(*limits.end()).max(*limits.start())
}

/// A line of one pixel that can be dragged, or moved with the arrow keys once Tab has reached it. It calls
/// `resize` with the width that the user wants, which is within the limits.
pub fn pane_edge(
    edge: PaneEdge,
    resize: impl Fn(f32, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let (line, accent) = (tokens.separator, tokens.accent);
    let PaneEdge {
        id,
        label,
        focus,
        side,
        width,
        limits,
        usual,
    } = edge;
    let resize = Rc::new(resize);
    let (by_key, by_click) = (resize.clone(), resize.clone());
    let (of_keys, of_drag, of_click) = (limits.clone(), limits.clone(), limits.clone());
    let dragged = id.clone();
    let group = SharedString::from(format!("{id}-group"));
    let handle = div()
        .id(id.clone())
        .role(Role::Splitter)
        .aria_label(label)
        .aria_numeric_value(f64::from(width))
        .aria_min_numeric_value(f64::from(*limits.start()))
        .aria_max_numeric_value(f64::from(*limits.end()))
        .aria_orientation(accesskit::Orientation::Vertical)
        .test_support()
        .absolute()
        .top_0()
        .left(u(-REACH))
        .w(u(2.0 * REACH + 1.0))
        .h_full()
        .cursor(CursorStyle::ResizeLeftRight)
        .group(group.clone())
        .track_focus(&focus.tab_index(0).tab_stop(true))
        // What is below must not be hovered or clicked.
        .occlude()
        .child(
            div()
                .absolute()
                .top_0()
                .left(u(REACH))
                .w(px(1.0))
                .h_full()
                .group_hover(group, move |style| style.bg(accent)),
        )
        .border_1()
        .border_color(accent.opacity(0.0))
        .focus_visible(move |style| style.border_color(accent))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if let Some(wanted) = stepped(&event.keystroke, side, width, &of_keys) {
                cx.stop_propagation();
                by_key(wanted, window, cx);
            }
        })
        .on_click(move |event, window, cx| {
            if event.click_count() == 2 {
                by_click(clamp(usual, &of_click), window, cx);
            }
        })
        .on_drag(EdgeDrag(id), |_, _, _, cx| cx.new(|_| Empty))
        .on_drag_move(move |event: &DragMoveEvent<EdgeDrag>, window, cx| {
            if event.drag(cx).0 != dragged {
                return;
            }
            cx.set_active_drag_cursor_style(CursorStyle::ResizeLeftRight, window);
            // The width and the place are of the same frame, however many moves there are in it.
            let far = event.event.position.x - event.bounds.center().x;
            let far = far / u(1.0).to_pixels(window.rem_size());
            let wider = match side {
                PaneSide::Left => far,
                PaneSide::Right => -far,
            };
            resize(clamp(width + wider, &of_drag), window, cx);
        });
    div()
        .relative()
        .flex_none()
        .w(px(1.0))
        .h_full()
        .bg(line)
        // Above both parts, as it reaches into them.
        .child(deferred(handle))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn the_edge_goes_where_the_arrow_points() {
        let limits = 240.0..=400.0;
        let of = |key: &'static str, side, width| {
            let key = Keystroke::parse(key).unwrap();
            stepped(&key, side, width, &limits)
        };
        assert_eq!(of("left", PaneSide::Right, 300.0), Some(316.0));
        assert_eq!(of("left", PaneSide::Left, 300.0), Some(284.0));
        assert_eq!(of("right", PaneSide::Right, 245.0), Some(240.0));
        assert_eq!(of("right", PaneSide::Left, 395.0), Some(400.0));
        assert_eq!(of("home", PaneSide::Left, 300.0), Some(240.0));
        assert_eq!(of("end", PaneSide::Right, 300.0), Some(400.0));
        assert_eq!(of("up", PaneSide::Left, 300.0), None);
        assert_eq!(of("alt-left", PaneSide::Left, 300.0), None);
        // A window without room for more.
        assert_eq!(clamp(300.0, &(240.0..=200.0)), 240.0);
    }
}
