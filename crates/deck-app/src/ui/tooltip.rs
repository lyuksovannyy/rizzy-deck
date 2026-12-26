use crate::builtin_keys;
use gpui_kit::component::button::Button;
use gpui_kit::{Action, App, SharedString};

/// A tooltip with the keys of an action.
pub trait ActionTooltip {
    /// Shows the keys that are bound to the action in this key context, unless a shortcut of the user
    /// [has them](builtin_keys). The Kit's `tooltip_with_action` would show them all the same.
    fn tooltip_with_keys(
        self,
        text: impl Into<SharedString>,
        action: &dyn Action,
        context: &str,
        cx: &App,
    ) -> Self;
}

impl ActionTooltip for Button {
    fn tooltip_with_keys(
        self,
        text: impl Into<SharedString>,
        action: &dyn Action,
        context: &str,
        cx: &App,
    ) -> Self {
        let bindings = cx.key_bindings();
        let bindings = bindings.borrow();
        let is_replaced = bindings.bindings_for_action(action).any(|binding| {
            let mut strokes = binding.keystrokes().iter();
            strokes.any(|stroke| builtin_keys::is_replaced(stroke.inner(), cx))
        });
        if is_replaced {
            self.tooltip(text)
        } else {
            self.tooltip_with_action(text, action, Some(context))
        }
    }
}
