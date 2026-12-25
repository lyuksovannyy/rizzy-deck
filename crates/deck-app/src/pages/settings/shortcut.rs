//! Recording a shortcut from the keyboard.

use super::control::SettingControl;
use crate::keys;
use crate::services::{CaptureError, CaptureUpdate, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{Keycaps, icon};
use deck_core::keys::Key;
use deck_core::shortcut::{Shortcut, Trigger};
use deck_hotkeys::HotkeyError;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// How long the service waits for the keys.
const PATIENCE: Duration = Duration::from_secs(60);

/// The state of a shortcut control.
pub(super) struct Recorder {
    focus: FocusHandle,
    /// Present while keys are recorded.
    recording: Option<Recording>,
}

struct Recording {
    /// Reads the keys that are recorded in the whole system, if that is how it is done.
    global: Option<Task<()>>,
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

    /// Takes every key press from now on, before any key binding, until a shortcut was pressed or
    /// the control loses the focus.
    ///
    /// Where the system allows it, the keys come from the shortcuts service, which also gets the
    /// ones that the desktop or another application would take. Otherwise they come from the window.
    pub(super) fn start(&mut self, window: &mut Window, cx: &mut Context<SettingControl>) {
        self.focus.focus(window, cx);
        let control = cx.weak_entity();
        let handle = window.window_handle();
        let keystrokes = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == handle {
                cx.stop_propagation();
                // Fails only while the window is being closed.
                let _ = control.update(cx, |control, cx| {
                    control.record_keystroke(&event.keystroke, window, cx);
                });
            }
        });
        let blur = cx.on_blur(&self.focus, window, |control, _, cx| {
            control.stop_recording(cx);
        });
        self.recording = Some(Recording {
            global: record_globally(window, cx),
            _keystrokes: keystrokes,
            _blur: blur,
        });
        cx.notify();
    }

    /// Whether the keys come from the shortcuts service, and those of the window do not count.
    pub(super) fn is_global(&self) -> bool {
        (self.recording.as_ref()).is_some_and(|recording| recording.global.is_some())
    }

    /// Goes on with the next keys, or with those of the window.
    pub(super) fn go_on(
        &mut self,
        globally: bool,
        window: &mut Window,
        cx: &mut Context<SettingControl>,
    ) {
        if let Some(recording) = &mut self.recording {
            recording.global = globally.then(|| record_globally(window, cx)).flatten();
        }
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

/// Records with the shortcuts service, if it can.
fn record_globally(window: &Window, cx: &mut Context<SettingControl>) -> Option<Task<()>> {
    let shortcuts = &Services::global(cx).shortcuts;
    if !shortcuts.can_capture() {
        return None;
    }
    let capture = match shortcuts.start_capture(PATIENCE) {
        Ok(capture) => capture,
        Err(error) => {
            log::warn!("recording in the window instead: {error}");
            return None;
        }
    };
    Some(cx.spawn_in(window, async move |control, cx| {
        let result = loop {
            match capture.updates().recv_async().await {
                Ok(CaptureUpdate::Held(_)) => {}
                Ok(CaptureUpdate::Done(result)) => break result,
                Err(_) => break Err(CaptureError::Hotkey(HotkeyError::Cancelled)),
            }
        };
        // Before another recording starts, which this would cancel otherwise.
        drop(capture);
        // Fails when the window was closed meanwhile.
        let _ = control.update_in(cx, |control, window, cx| {
            control.record_global(result, window, cx);
        });
    }))
}

/// What a shortcut from the service means.
pub(super) fn read_global(
    result: Result<Shortcut, CaptureError>,
) -> Result<Recorded, CaptureError> {
    match result {
        Ok(shortcut) if shortcut.modifiers.is_empty() => Ok(match shortcut.trigger {
            Trigger::Key(Key::Backspace | Key::Delete) => Recorded::Clear,
            _ => Recorded::Shortcut(shortcut),
        }),
        Ok(shortcut) => Ok(Recorded::Shortcut(shortcut)),
        Err(CaptureError::Hotkey(HotkeyError::Cancelled | HotkeyError::TimedOut)) => {
            Ok(Recorded::Cancel)
        }
        Err(error) => Err(error),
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

    #[test]
    fn the_service_says_the_same_in_its_own_way() {
        let keys = |keys: &str| read_global(Ok(keys.parse().unwrap())).unwrap();
        assert_eq!(keys("Backspace"), Recorded::Clear);
        assert!(matches!(keys("Ctrl+Backspace"), Recorded::Shortcut(_)));
        let cancelled = read_global(Err(HotkeyError::Cancelled.into()));
        assert_eq!(cancelled.unwrap(), Recorded::Cancel);
        assert!(read_global(Err(HotkeyError::CaptureBusy.into())).is_err());
    }
}
