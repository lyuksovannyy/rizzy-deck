//! Recording a shortcut from the keyboard.

use super::control::SettingControl;
use crate::keys;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{Keycaps, icon};
use deck_core::shortcut::Shortcut;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The state of a shortcut control.
pub(super) struct Recorder {
    focus: FocusHandle,
    /// Present while keys are recorded.
    recording: Option<Recording>,
}

struct Recording {
    _keystrokes: Subscription,
    _blur: Subscription,
}

impl Recorder {
    pub(super) fn new(cx: &mut Context<SettingControl>) -> Self {
        Self {
            focus: cx.focus_handle(),
            recording: None,
        }
    }

    pub(super) fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Takes every key press of the window from now on, before any key binding, until a shortcut
    /// was pressed or the control loses the focus.
    pub(super) fn start(&mut self, window: &mut Window, cx: &mut Context<SettingControl>) {
        self.focus.focus(window, cx);
        let control = cx.weak_entity();
        let handle = window.window_handle();
        let keystrokes = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == handle {
                cx.stop_propagation();
                // Fails only while the window is being closed.
                let _ = control.update(cx, |control, cx| {
                    control.record_keystroke(&event.keystroke, cx);
                });
            }
        });
        let blur = cx.on_blur(&self.focus, window, |control, _, cx| {
            control.stop_recording(cx);
        });
        self.recording = Some(Recording {
            _keystrokes: keystrokes,
            _blur: blur,
        });
        cx.notify();
    }

    pub(super) fn stop(&mut self) {
        self.recording = None;
    }

    pub(super) fn render(
        &self,
        label: &str,
        shortcut: Option<Shortcut>,
        cx: &mut Context<SettingControl>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let recording = self.recording.is_some();
        let (hovered, pressed) = (tokens.pressed, tokens.selected);
        div()
            .flex()
            .items_center()
            .gap(u(4.0))
            .when(shortcut.is_some() && !recording, |this| {
                this.child(
                    Button::new("clear")
                        .ghost()
                        .small()
                        .icon(icon("x", 14.0, tokens.text_secondary))
                        .tooltip("Remove shortcut")
                        .accessibility_label(format!("Remove the shortcut for {label}"))
                        .on_click(cx.listener(|control, _, _, cx| control.commit("", cx))),
                )
            })
            .child(
                div()
                    .id("record")
                    .role(Role::Button)
                    .aria_label(match shortcut {
                        Some(shortcut) => format!("{label}: {shortcut}"),
                        None => format!("Record a shortcut for {label}"),
                    })
                    .test_support()
                    .track_focus(&self.focus)
                    .tab_index(0)
                    .h(u(32.0))
                    .min_w(u(136.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(u(8.0))
                    .rounded(px(radius::CONTROL))
                    .border_1()
                    .border_color(if recording {
                        tokens.accent
                    } else {
                        tokens.outline
                    })
                    .text_size(u(text::BODY))
                    .text_color(tokens.text_secondary)
                    .when(!recording, |this| {
                        this.hover(|style| style.bg(hovered))
                            .active(|style| style.bg(pressed))
                            .focus_visible(|style| style.border_color(tokens.accent))
                    })
                    .map(|this| match (recording, shortcut) {
                        (true, _) => this.child("Press the keys\u{2026}"),
                        (false, Some(shortcut)) => this.child(Keycaps::new(shortcut)),
                        (false, None) => this.child("Record shortcut"),
                    })
                    .on_click(cx.listener(|control, _, window, cx| {
                        control.start_recording(window, cx);
                    })),
            )
            .into_any_element()
    }
}

/// What a key press means while recording.
#[derive(Debug, PartialEq)]
pub(super) enum Recorded {
    /// Leave the shortcut as it was.
    Cancel,
    /// Remove the shortcut.
    Clear,
    /// This one.
    Shortcut(Shortcut),
    /// Not a complete shortcut; go on.
    Nothing,
}

pub(super) fn read(keystroke: &Keystroke) -> Recorded {
    let plain = !keystroke.modifiers.modified();
    match keystroke.key.as_str() {
        "escape" if plain => Recorded::Cancel,
        "backspace" | "delete" if plain => Recorded::Clear,
        _ => keys::shortcut_of(keystroke).map_or(Recorded::Nothing, Recorded::Shortcut),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn plain_escape_and_backspace_are_not_recorded() {
        let read = |keys: &'static str| read(&Keystroke::parse(keys).unwrap());
        assert_eq!(read("escape"), Recorded::Cancel);
        assert_eq!(read("backspace"), Recorded::Clear);
        assert_eq!(read("shift"), Recorded::Nothing);
        assert_eq!(
            read("ctrl-alt-k"),
            Recorded::Shortcut("Ctrl+Alt+K".parse().unwrap())
        );
        assert!(matches!(read("ctrl-escape"), Recorded::Shortcut(_)));
    }
}
