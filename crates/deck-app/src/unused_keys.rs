//! A key press that nothing uses changes nothing on the screen.
//!
//! GPUI switches a window to the keyboard at every key press without Ctrl or Cmd, before anything is
//! asked whether it wants the key (`Window::dispatch_event` in gpui-fast's `window.rs`, with
//! `fast/input_modality.rs`). From then on [`Window::last_input_was_keyboard`] is true, and whatever
//! has the focus shows it: the Kit's controls and `focus_visible` styles draw a ring, and the
//! soundboard marks a pad and lists its keys. That is right for Tab and the arrows. For F3 or the
//! volume keys it is a reaction to a key that does nothing.
//!
//! There is no way to tell GPUI beforehand which keys count, and none to set what it noted. A mouse
//! event does set it back. So [`undo_reaction`] hands the window a mouse move to where the pointer is
//! already, and stops it before any view hears of it. All of this happens before the next frame that
//! is shown. Nothing is sent to the system.
//!
//! GPUI also draws a frame, which is never shown, between the switch and the first one to be asked
//! about the key. A tooltip of GPUI's own hides in it and does not come back. That is why the views
//! use [`SteadyTooltip`](crate::ui::SteadyTooltip), which asks [`is_used_with_keyboard`] instead. The
//! tooltips of the Kit's controls only begin to hide in that frame, and stay. A key press with a use
//! takes both away.

use crate::ui::tooltip;
use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, DispatchPhase, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, Window, canvas,
};
use std::cell::Cell;
use std::rc::Rc;

/// Watches the keys of every window that is opened from now on.
pub(crate) fn install(cx: &mut App) {
    Root::register_plugin::<InputMode>(cx, |_, _| InputMode::default());
    // The first to hear of a key press.
    cx.intercept_keystrokes(|_, window, cx| {
        let mode = mode(window, cx);
        if let Some(mode) = &mode {
            mode.key_pressed(window);
        }
        // When everybody was asked.
        window.defer(cx, move |window, cx| {
            // With Ctrl or Cmd, the window is not used with the keyboard for GPUI.
            let was_taken = mode.is_some_and(|mode| mode.is_open.replace(false));
            if was_taken || is_used_with_keyboard(window, cx) {
                tooltip::dismiss(window, cx);
            }
        });
    })
    .detach();
    // Hears of a key press only when no key binding and no view took it.
    cx.observe_keystrokes(|event, window, cx| {
        if event.action.is_some() {
            return;
        }
        if let Some(mode) = mode(window, cx) {
            mode.is_open.set(false);
        }
        if !is_for_the_focus(&event.keystroke) {
            undo_reaction(window, cx);
        }
    })
    .detach();
}

/// Whether a key moves the focus or something in it, or writes, even if nobody says so.
fn is_for_the_focus(keystroke: &Keystroke) -> bool {
    let key = keystroke.key.as_str();
    let writes = key.chars().count() == 1 && !keystroke.modifiers.alt;
    keystroke.key_char.is_some()
        || writes
        || matches!(
            key,
            "tab"
                | "enter"
                | "space"
                | "escape"
                | "up"
                | "down"
                | "left"
                | "right"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
                | "backspace"
                | "delete"
                | "insert"
        )
}

/// Whether the window is used with the keyboard. Not yet in the frame that GPUI draws before anybody
/// could say what the key press was for.
pub(crate) fn is_used_with_keyboard(window: &Window, cx: &App) -> bool {
    window.last_input_was_keyboard() && mode(window, cx).is_none_or(|mode| mode.was_keyboard.get())
}

/// Makes the window look as it did before the key press that is being handled.
/// The press goes on afterwards, unless the caller stops it.
pub(crate) fn undo_reaction(window: &mut Window, cx: &mut App) {
    let Some(mode) = mode(window, cx) else {
        return;
    };
    mode.is_open.set(false);
    if !mode.is_reaction.replace(false) {
        return;
    }
    let here = PlatformInput::MouseMove(MouseMoveEvent {
        position: window.mouse_position(),
        pressed_button: mode.button.get(),
        modifiers: window.modifiers(),
    });
    mode.is_undoing.set(true);
    window.dispatch_event(here, cx);
    mode.is_undoing.set(false);
    mode.was_keyboard.set(window.last_input_was_keyboard());
    // It was stopped on its way; the key press was not.
    cx.propagate();
}

fn mode(window: &Window, cx: &App) -> Option<InputMode> {
    let root = window.root::<Root>().flatten()?;
    let mode = root.read(cx).plugin::<InputMode>()?;
    Some(mode.read(cx).clone())
}

/// What a window was used with last. It is a part of the window's root, because only what is drawn
/// can listen to the mouse. Clones share it.
#[derive(Clone, Default)]
struct InputMode {
    /// Whether that was the keyboard, before the key press that is being handled.
    was_keyboard: Rc<Cell<bool>>,
    /// Whether the key press that is being handled changed it.
    is_reaction: Rc<Cell<bool>>,
    /// Whether nobody has said yet that the key press that is being handled is of no use.
    is_open: Rc<Cell<bool>>,
    /// The mouse button that is held.
    button: Rc<Cell<Option<MouseButton>>>,
    /// Whether the mouse event on its way is the one of [`undo_reaction`].
    is_undoing: Rc<Cell<bool>>,
}

impl InputMode {
    fn key_pressed(&self, window: &mut Window) {
        self.is_open.set(true);
        let is_keyboard = window.last_input_was_keyboard();
        let was_keyboard = self.was_keyboard.replace(is_keyboard);
        let is_reaction = is_keyboard && !was_keyboard;
        self.is_reaction.set(is_reaction);
        if is_reaction {
            // From here on `is_used_with_keyboard` says so, too.
            window.refresh();
        }
    }
}

impl RootPlugin for InputMode {
    fn prepare(&mut self, window: &mut Window, _: &mut Context<Self>) {
        if !window.last_input_was_keyboard() {
            self.was_keyboard.set(false);
        }
    }

    fn has_open_layers(&self, _: &App) -> bool {
        false
    }
}

impl Render for InputMode {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mode = self.clone();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let moved = mode.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if moved.is_undoing.get() {
                        cx.stop_propagation();
                        return;
                    }
                    moved.was_keyboard.set(window.last_input_was_keyboard());
                    moved.button.set(event.pressed_button);
                });
                let pressed = mode.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture {
                        pressed.was_keyboard.set(window.last_input_was_keyboard());
                        pressed.button.set(Some(event.button));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        mode.button.set(None);
                    }
                });
            },
        )
        .size_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn navigation_and_typing_keep_their_effect() {
        let is_for_the_focus =
            |keys: &'static str| is_for_the_focus(&Keystroke::parse(keys).unwrap());
        for keys in ["tab", "shift-tab", "down", "enter", "space", "escape", "a"] {
            assert!(is_for_the_focus(keys), "{keys}");
        }
        for keys in ["f1", "f3", "shift-f9", "alt-x", "shift", "audiomute"] {
            assert!(!is_for_the_focus(keys), "{keys}");
        }
    }
}
