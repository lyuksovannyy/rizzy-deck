//! A field that records a shortcut from the keyboard.

use super::{Keycaps, RevealOnTab as _, does, icon, replaced_note};
use crate::services::{
    BindingId, BindingInfo, CaptureError, CaptureUpdate, Keybindings, OnConflict, Services,
};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::{bridge, builtin_keys, keys};
use deck_core::command::CommandId;
use deck_core::keys::Key;
use deck_core::platform::Platform;
use deck_core::settings::{Section as _, SettingsChange};
use deck_core::shortcut::{Shortcut, Trigger};
use deck_hotkeys::HotkeyError;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// How long the service waits for the keys.
const PATIENCE: Duration = Duration::from_secs(60);

/// Shown instead of taking the keys of a macro for those of the user.
const BUSY: &str = "A macro is pressing keys. Stop it to record a shortcut.";

/// Shown when the window lost the keyboard before a key came, as when a key opens something of the desktop.
const LOST: &str = if cfg!(target_os = "linux") {
    "No keys recorded: another window came up. If the keys did that, the desktop has them. Take them away \
     there first, in its shortcut settings, where F13 is mostly called Tools."
} else {
    "No keys recorded: another window came up. If the keys did that, something else has them. Take them away \
     there first."
};

const REMOVE_SHORTCUT: &str = "Remove shortcut";

/// What a [`ShortcutField`] tells its owner.
#[derive(Debug, Clone, PartialEq)]
pub enum ShortcutFieldEvent {
    /// The user recorded other keys, or removed them. The field shows them already; store them.
    Changed(Option<Shortcut>),
    /// The user pressed keys that something else has. The field says so and goes on recording. The
    /// owner may offer to take them away, for a command with
    /// [`OnConflict::Replace`](crate::services::OnConflict::Replace), and then call
    /// [`ShortcutField::set_value`].
    Taken {
        /// The keys.
        shortcut: Shortcut,
        /// Who has them.
        by: Box<BindingInfo>,
    },
}

/// Shows a global shortcut and records another one: for a setting, a command, a macro, a sound.
///
/// While it records, Esc leaves the shortcut as it was, and Backspace or Delete removes it. Keys
/// that cannot be a global shortcut, or that something else has, are refused with a reason. Where
/// the system allows it, the keys come from the [shortcuts service](crate::services::Shortcuts),
/// which also gets the ones that the desktop or another application would take. Otherwise they come
/// from the window.
///
/// Keys that do something in the windows of this application may be chosen, and a line below says
/// what they [replace](crate::builtin_keys) there, once they work. That needs
/// [`Self::belonging_to`].
///
/// ```ignore
/// let field = cx.new(|cx| {
///     let own = BindingId::Owned { owner: "macros".into(), id: id.to_string() };
///     ShortcutField::new(name, trigger, window, cx).belonging_to(own)
/// });
/// cx.subscribe(&field, |this, _, event, cx| {
///     if let ShortcutFieldEvent::Changed(shortcut) = event {
///         this.store(*shortcut, cx);
///     }
/// })
/// .detach();
/// ```
pub struct ShortcutField {
    label: SharedString,
    value: Option<Shortcut>,
    /// The binding that is edited, whose keys are not taken.
    own: Option<BindingId>,
    error: Option<SharedString>,
    shows_error: bool,
    quiet: bool,
    stops_when_taken: bool,
    /// Keys that wait for an answer of the user, shown in place of the shortcut.
    pending: Option<Shortcut>,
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

impl EventEmitter<ShortcutFieldEvent> for ShortcutField {}

impl ShortcutField {
    /// The name of the hover group ([`InteractiveElement::group`]) of a row around a
    /// [quiet](Self::quiet) field, which stands out more while the pointer is over that row.
    pub const ROW: &'static str = "shortcut-row";
    /// The space between the edge of the field and its content, in design pixels.
    pub const INSET: f32 = 9.0;

    /// A field with this shortcut. The label says to screen readers what the shortcut is for.
    pub fn new(
        label: impl Into<SharedString>,
        value: Option<Shortcut>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            label: label.into(),
            value,
            own: None,
            error: None,
            shows_error: true,
            quiet: false,
            stops_when_taken: false,
            pending: None,
            // On the handle: an element that tracks one is no tab stop by itself.
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            recording: None,
        }
    }

    /// The field for the shortcut of a command. It stores what the user records, and follows what is
    /// changed elsewhere.
    pub fn for_command(
        label: impl Into<SharedString>,
        command: CommandId,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let services = Services::global(cx).clone();
        let value = services.shortcuts.of(&command);
        let field = cx.new(|cx| {
            let (shortcuts, of) = (services.shortcuts.clone(), command.clone());
            let settings = services.settings.subscribe();
            bridge::deliver(settings, cx, move |field: &mut Self, changes, cx| {
                let is_ours = |change: &SettingsChange| change.section == Keybindings::NAME;
                if changes.iter().any(is_ours) && !field.is_recording() {
                    let value = shortcuts.of(&of);
                    if field.value != value {
                        field.set_value(value, cx);
                    }
                }
            })
            .detach();
            Self::new(label, value, window, cx).belonging_to(BindingId::Command(command.clone()))
        });
        cx.subscribe(&field, move |field, event, cx| {
            let ShortcutFieldEvent::Changed(shortcut) = event else {
                return;
            };
            let shortcuts = &services.shortcuts;
            if let Err(error) = shortcuts.bind(&command, *shortcut, OnConflict::Refuse) {
                let old = shortcuts.of(&command);
                field.update(cx, |field, cx| {
                    field.set_value(old, cx);
                    field.set_error(Some(error.to_string().into()), cx);
                });
            }
        })
        .detach();
        field
    }

    /// Says which binding is edited, so that its own keys do not count as taken.
    #[must_use]
    pub fn belonging_to(mut self, own: BindingId) -> Self {
        self.own = Some(own);
        self
    }

    /// Leaves it to the owner to show [`Self::error`], which appears below the field otherwise.
    /// Observe the field to follow it.
    #[must_use]
    pub fn without_error(mut self) -> Self {
        self.shows_error = false;
        self
    }

    /// For a list in which most have no shortcut: those stay in the background, without an
    /// outline, until the pointer is over the row (see [`Self::ROW`]). Everything ends at the
    /// right edge, so that the rows line up.
    #[must_use]
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Ends the recording when something else has the keys, with [`ShortcutFieldEvent::Taken`] and
    /// no error, for an owner that asks the user then: while it goes on, no key reaches a question.
    #[must_use]
    pub fn stops_when_taken(mut self) -> Self {
        self.stops_when_taken = true;
        self
    }

    /// The shortcut shown.
    pub fn value(&self) -> Option<Shortcut> {
        self.value
    }

    /// Shows another shortcut, without an event. Ends a recording and clears the error.
    pub fn set_value(&mut self, value: Option<Shortcut>, cx: &mut Context<Self>) {
        self.value = value;
        self.stop_recording(cx);
    }

    /// Shows keys that are not the shortcut yet, while the owner asks the user about them. The next
    /// recording ends that.
    pub fn show_pending(&mut self, keys: Option<Shortcut>, cx: &mut Context<Self>) {
        if self.pending != keys {
            self.pending = keys;
            cx.notify();
        }
    }

    /// How to leave the recording, while there is one, for the owner to show beside the field.
    ///
    /// Keys that the desktop has for itself never get to the window, so there it says what silence means.
    pub fn hint(&self) -> Option<&'static str> {
        let has_one = self.value.is_some();
        self.is_recording()
            .then_some(match (self.is_global(), has_one) {
                (true, true) => "Esc cancels, Backspace removes",
                (true, false) => "Esc cancels",
                (false, true) => {
                    "Esc cancels, Backspace removes. If nothing happens, something else has the keys."
                }
                (false, false) => "Esc cancels. If nothing happens, something else has the keys.",
            })
    }

    /// What is wrong with the keys that were pressed last.
    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    /// Says that something is wrong, such as why the shortcut could not be stored.
    pub fn set_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.error = error;
        cx.notify();
    }

    /// Whether it waits for keys.
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// Takes every key press from now on, before any key binding, until a shortcut was pressed or
    /// the field loses the focus.
    pub fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.pending = None;
        self.focus.focus(window, cx);
        let field = cx.weak_entity();
        let handle = window.window_handle();
        let keystrokes = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == handle {
                cx.stop_propagation();
                // Fails only while the window is being closed.
                let _ = field.update(cx, |field, cx| {
                    if field.is_global() {
                        return;
                    }
                    // A window cannot tell whose keyboard a key is from.
                    if Services::global(cx).shortcuts.are_keys_ours() {
                        field.set_error(Some(BUSY.into()), cx);
                        return;
                    }
                    if field.error.as_deref() == Some(BUSY) {
                        field.set_error(None, cx);
                    }
                    field.record(read(&event.keystroke), window, cx);
                });
            }
        });
        let blur = cx.on_blur(&self.focus, window, |field, window, cx| {
            let is_lost = !field.is_global() && !window.is_window_active();
            field.stop_recording(cx);
            if is_lost {
                field.set_error(Some(LOST.into()), cx);
            }
        });
        self.recording = Some(Recording {
            global: record_globally(window, cx),
            _keystrokes: keystrokes,
            _blur: blur,
        });
        cx.notify();
    }

    /// Stops waiting for keys and leaves the shortcut as it is.
    pub fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.error = None;
        cx.notify();
    }

    /// Whether the keys come from the shortcuts service, and those of the window do not count.
    fn is_global(&self) -> bool {
        (self.recording.as_ref()).is_some_and(|recording| recording.global.is_some())
    }

    /// Takes what the shortcuts service recorded.
    fn record_global(
        &mut self,
        result: Result<Shortcut, CaptureError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match read_global(result) {
            Ok(recorded) => self.record(recorded, window, cx),
            Err(error) => {
                log::warn!("recording in the window instead: {error}");
                if let Some(recording) = &mut self.recording {
                    recording.global = None;
                }
            }
        }
    }

    fn record(&mut self, recorded: Recorded, window: &mut Window, cx: &mut Context<Self>) {
        match recorded {
            Recorded::Nothing => return,
            Recorded::Unknown => {
                self.error = Some("Shortcuts cannot use this key.".into());
                cx.notify();
                return;
            }
            Recorded::Cancel => {}
            Recorded::Clear => self.change(None, cx),
            Recorded::Shortcut(shortcut) => {
                if let Some(problem) = self.problem_with(shortcut, cx) {
                    if self.stops_when_taken && shortcut.is_valid_global().is_ok() {
                        self.stop_recording(cx);
                        return;
                    }
                    self.error = Some(problem.into());
                    // The service records one shortcut at a time.
                    if self.is_global() {
                        let global = record_globally(window, cx);
                        if let Some(recording) = &mut self.recording {
                            recording.global = global;
                        }
                    }
                    cx.notify();
                    return;
                }
                self.change(Some(shortcut), cx);
            }
        }
        self.stop_recording(cx);
    }

    /// Removes the shortcut.
    fn clear(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.change(None, cx);
    }

    /// Adds what can be done with the shortcut to the menu of the row it is in.
    pub fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let field = this.read(cx);
        if field.is_recording() {
            return menu;
        }
        let has_one = field.pending.or(field.value).is_some();
        let record = match has_one {
            true => "Change shortcut",
            false => "Record shortcut",
        };
        let record = does(this, PopupMenuItem::new(record), |_, window, cx| {
            let field = cx.entity();
            // The menu that is closing would take the keyboard, which ends the recording.
            window.defer(cx, move |window, cx| {
                field.update(cx, |field, cx| field.start_recording(window, cx));
            });
        });
        let menu = menu.item(record);
        if !has_one || field.pending.is_some() {
            return menu;
        }
        let remove = PopupMenuItem::new(REMOVE_SHORTCUT);
        menu.item(does(this, remove, |field, _, cx| field.clear(cx)))
    }

    fn change(&mut self, value: Option<Shortcut>, cx: &mut Context<Self>) {
        if self.value != value {
            self.value = value;
            cx.emit(ShortcutFieldEvent::Changed(value));
            cx.notify();
        }
    }

    /// Why these keys cannot be used.
    fn problem_with(&self, shortcut: Shortcut, cx: &mut Context<Self>) -> Option<String> {
        // Such a key would be taken from every other application.
        if let Err(error) = shortcut.is_valid_global() {
            return Some(keys::why_not_global(error, Platform::current()));
        }
        if self.value == Some(shortcut) {
            return None;
        }
        let shortcuts = &Services::global(cx).shortcuts;
        let by = shortcuts.taken_by(shortcut, self.own.as_ref())?;
        let problem = format!("{} already has these keys.", by.title);
        let by = Box::new(by);
        cx.emit(ShortcutFieldEvent::Taken { shortcut, by });
        Some(problem)
    }
}

impl Focusable for ShortcutField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ShortcutField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let (label, shortcut) = (self.label.clone(), self.pending.or(self.value));
        let recording = self.is_recording();
        let is_faint = self.quiet && shortcut.is_none() && !recording;
        let is_focused = self.focus.is_focused(window);
        let (hovered, pressed) = (tokens.pressed, tokens.selected);
        let field = div()
            .max_w_full()
            .flex()
            .items_center()
            .gap(u(4.0))
            .when(
                shortcut.is_some() && self.pending.is_none() && !recording,
                |this| {
                    this.child(
                        Button::new("clear")
                            .ghost()
                            .small()
                            .icon(icon("x", 14.0, tokens.text_secondary))
                            .tooltip(REMOVE_SHORTCUT)
                            .accessibility_label(format!("Remove the shortcut for {label}"))
                            .on_click(cx.listener(|field, _, window, cx| {
                                // This button goes away, and must not take the keyboard with it.
                                field.focus.focus(window, cx);
                                field.clear(cx);
                            })),
                    )
                },
            )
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
                    // Many keys take a second line where the field is short.
                    .min_h(u(32.0))
                    .py(u(5.0))
                    .min_w(u(136.0))
                    .flex()
                    .items_center()
                    .map(|this| {
                        if self.quiet {
                            this.justify_end()
                        } else {
                            this.justify_center()
                        }
                    })
                    // With the border.
                    .px(u(Self::INSET - 1.0))
                    .rounded(px(radius::CONTROL))
                    .border_1()
                    .border_color(if recording {
                        tokens.accent
                    } else if is_faint && !is_focused {
                        tokens.outline.opacity(0.0)
                    } else {
                        tokens.outline
                    })
                    .text_size(u(text::BODY))
                    .text_color(if is_faint && !is_focused {
                        tokens.text_tertiary
                    } else {
                        tokens.text_secondary
                    })
                    .when(is_faint && !is_focused, |this| {
                        let (outline, color) = (tokens.outline, tokens.text_secondary);
                        this.group_hover(Self::ROW, |style| {
                            style.border_color(outline).text_color(color)
                        })
                    })
                    .when(!recording, |this| {
                        this.hover(|style| style.bg(hovered))
                            .active(|style| style.bg(pressed))
                            .focus_visible(|style| style.border_color(tokens.accent))
                    })
                    .map(|this| match (recording, shortcut) {
                        (true, _) => this.child("Press the keys\u{2026}"),
                        (false, Some(shortcut)) => this.child(Keycaps::new(shortcut).wrap()),
                        (false, None) => this.child("Record shortcut"),
                    })
                    .on_click(cx.listener(|field, _, window, cx| {
                        field.start_recording(window, cx);
                    }))
                    .reveal_on_tab(),
            );
        let error = self.error.clone().filter(|_| self.shows_error);
        let hint = (self.hint()).filter(|_| self.shows_error && error.is_none());
        let hint_color = tokens.text_tertiary;
        // Keys that are being chosen, or that wait for an answer, replace nothing yet. A list says it
        // elsewhere in the row.
        let replaced = (self.own.as_ref())
            .filter(|_| !recording && !self.quiet && self.pending.is_none())
            .and_then(|own| builtin_keys::replaced_by(own, cx));
        div()
            .max_w_full()
            .flex()
            .flex_col()
            .items_end()
            .gap(u(4.0))
            .child(field)
            .when_some(error, |this, error| {
                this.child(
                    div()
                        .id("error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .test_support()
                        .text_size(u(text::SMALL))
                        .text_color(tokens.danger)
                        .child(error),
                )
            })
            .when_some(hint, |this, hint| {
                this.child(
                    div()
                        .text_size(u(text::SMALL))
                        .text_color(hint_color)
                        .child(hint),
                )
            })
            .children(replaced.map(|replaced| replaced_note(replaced, cx)))
    }
}

/// Records with the shortcuts service, if it can.
fn record_globally(window: &Window, cx: &mut Context<ShortcutField>) -> Option<Task<()>> {
    let services = Services::global(cx);
    let shortcuts = &services.shortcuts;
    if !shortcuts.can_capture() {
        return None;
    }
    let unread = services.typing.recording();
    let capture = match shortcuts.start_capture(PATIENCE) {
        Ok(capture) => capture,
        Err(error) => {
            log::warn!("recording in the window instead: {error}");
            return None;
        }
    };
    Some(cx.spawn_in(window, async move |field, cx| {
        let result = loop {
            match capture.updates().recv_async().await {
                Ok(CaptureUpdate::Held(_)) => {}
                Ok(CaptureUpdate::Done(result)) => break result,
                Err(_) => break Err(CaptureError::Hotkey(HotkeyError::Cancelled)),
            }
        };
        // Before another recording starts, which this would cancel otherwise.
        drop(capture);
        drop(unread);
        // Fails when the window was closed meanwhile.
        let _ = field.update_in(cx, |field, window, cx| {
            field.record_global(result, window, cx);
        });
    }))
}

/// What a shortcut from the service means.
fn read_global(result: Result<Shortcut, CaptureError>) -> Result<Recorded, CaptureError> {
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
enum Recorded {
    /// Leave the shortcut as it was.
    Cancel,
    /// Remove the shortcut.
    Clear,
    /// This one.
    Shortcut(Shortcut),
    /// Not a complete shortcut; go on.
    Nothing,
    /// A key that shortcuts do not know.
    Unknown,
}

fn read(keystroke: &Keystroke) -> Recorded {
    let plain = !keystroke.modifiers.modified();
    match keystroke.key.as_str() {
        "escape" if plain => Recorded::Cancel,
        "backspace" | "delete" if plain => Recorded::Clear,
        _ => match keys::shortcut_of(keystroke) {
            Some(shortcut) => Recorded::Shortcut(shortcut),
            None if keystroke.key.parse::<Key>().is_ok() => Recorded::Nothing,
            None => {
                // Nothing that writes, as this goes to the log.
                if keystroke.key_char.is_none() && keystroke.key.starts_with("xf86") {
                    log::info!("shortcuts do not know the key {:?}", keystroke.key);
                }
                Recorded::Unknown
            }
        },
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
        // F13 and F15, as Linux names them.
        assert_eq!(
            read("xf86tools"),
            Recorded::Shortcut("F13".parse().unwrap())
        );
        assert_eq!(
            read("ctrl-xf86launch6"),
            Recorded::Shortcut("Ctrl+F15".parse().unwrap())
        );
        assert_eq!(read("xf86launch0"), Recorded::Unknown);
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
