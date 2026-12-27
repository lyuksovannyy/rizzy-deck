//! Sliders for volumes: from silence to twice as loud, with 100 % in the middle.

use crate::theme::{ActiveTokens as _, u};
use crate::ui::wheel_slider;
use gpui_kit::component::slider::{Slider, SliderState, ValueMapping};
use gpui_kit::*;

/// The loudest a volume goes here. Louder ones, from other programs, stay.
pub(super) const LOUDEST: f32 = 2.0;
/// How near to the middle the pointer counts as in the middle, as a share of the slider.
const CATCH: f32 = 0.02;

/// The volume at a place of the slider, between 0 and 1.
fn at(place: f32) -> f32 {
    if (place - 0.5).abs() <= CATCH {
        1.0
    } else {
        place * LOUDEST
    }
}

/// A slider at this volume. The keys go to every percent, the pointer is caught by 100 %.
pub(super) fn state(volume: f32) -> SliderState {
    SliderState::new()
        .min(0.0)
        .max(LOUDEST)
        .step(0.01)
        .mapping(ValueMapping::custom(|volume| volume / LOUDEST, at))
        .default_value(volume.min(LOUDEST))
}

/// The slider, with a mark at 100 %, where a double click leads back to. Its color is a quiet one,
/// for the accent to say what is selected or plays.
pub(super) fn slider(
    state: &Entity<SliderState>,
    label: SharedString,
    reset: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let slider = state.clone();
    div()
        .relative()
        .w_full()
        .capture_any_mouse_down(move |event, window, cx| {
            if event.button == MouseButton::Left && event.click_count == 2 {
                // The slider would go to the pointer.
                cx.stop_propagation();
                // At once: the slider tells of its value again when the button goes up.
                slider.update(cx, |slider, cx| slider.set_value(1.0, window, cx));
                reset(window, cx);
            }
        })
        .child(
            div()
                .absolute()
                .left(relative(0.5))
                .ml(px(-0.5))
                .top(u(5.0))
                .w(px(1.0))
                .h(u(14.0))
                .bg(tokens.text_tertiary),
        )
        .child(wheel_slider(
            state,
            0.01,
            Slider::new(state)
                .accessibility_label(label)
                .bg(tokens.text_secondary),
            cx,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn the_middle_is_easy_to_hit() {
        assert_eq!(at(0.49), 1.0);
        assert_eq!(at(0.515), 1.0);
        assert_eq!(at(0.25), 0.5);
        assert_eq!((at(0.0), at(1.0)), (0.0, LOUDEST));
    }
}
