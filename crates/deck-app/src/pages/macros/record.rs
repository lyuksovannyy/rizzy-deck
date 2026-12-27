//! Recording actions from the real keyboard and mouse, and trimming what was recorded.

use super::look;
use super::look::Words as _;
use crate::bridge;
use crate::services::{
    CaptureError, Input, Recording, ServiceError, Services, raw_input, sentence,
};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EntryMenu as _, ROW_INSET, Switch, does, icon};
use deck_core::flume::{self, Receiver, Selector, Sender};
use deck_core::keys::Key;
use deck_core::shortcut::Trigger;
use deck_hotkeys::{HotkeyError, HotkeyState, RawEvent};
use deck_macros::{Action, MacroRecorder, RawInput, RecorderOptions};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// What became of the recording.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordEvent {
    /// Put these actions into the macro, after those that are there or in their place.
    Use { actions: Vec<Action>, replace: bool },
    /// Forget it.
    Cancelled,
}

/// How a recording was ended, which leaves its own traces in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// With Esc.
    Key,
    /// With a click on the button.
    Click,
    /// With the button and the keyboard.
    ButtonKey,
}

enum Update {
    /// Something was pressed.
    Heard(String),
    Done(Vec<Action>),
}

enum State {
    /// The keyboard cannot be watched.
    Impossible {
        problem: SharedString,
        /// Whether that can change while the application runs.
        is_final: bool,
    },
    Recording {
        stop: Sender<Stop>,
        last: SharedString,
        count: usize,
        /// Keeps the keys that are recorded from doing something in this window.
        _keystrokes: Subscription,
        _updates: Task<()>,
        _unread: Recording,
    },
    Review(Vec<Recorded>),
}

struct Recorded {
    action: Action,
    keep: bool,
    /// Holds the focus of the buttons that only show with it.
    focus: FocusHandle,
}

/// Records, then lets the user leave out what does not belong.
pub struct RecordPanel {
    state: State,
    /// Whether the waits between the actions are kept.
    keep_waits: bool,
    /// Whether the macro has actions already, which the recording could replace.
    has_actions: bool,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl EventEmitter<RecordEvent> for RecordPanel {}

impl RecordPanel {
    /// Starts to record at once.
    pub fn new(has_actions: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            state: State::Review(Vec::new()),
            keep_waits: true,
            has_actions,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        };
        this.start(window, cx);
        this
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let services = Services::global(cx);
        let input = services.input.clone();
        let events = match services.shortcuts.raw_events() {
            Ok(events) => events,
            Err(error) => {
                let is_final = is_final(&error);
                let mut problem = sentence(&error.to_string());
                if is_final {
                    problem.push_str(" Add the actions one by one instead.");
                }
                self.state = State::Impossible {
                    problem: problem.into(),
                    is_final,
                };
                return;
            }
        };
        let (updates, receiver) = flume::unbounded();
        let (stop, stopped) = flume::bounded(1);
        // Asking for the pointer takes some milliseconds, and the desktop.
        let spawned = std::thread::Builder::new()
            .name("macro recorder".into())
            .spawn(move || record(&events, &stopped, &updates, &input));
        if let Err(error) = spawned {
            self.state = State::Impossible {
                problem: sentence(&error.to_string()).into(),
                is_final: false,
            };
            return;
        }
        let updates = bridge::deliver(receiver, cx, |this: &mut Self, updates, cx| {
            for update in updates {
                match (&mut this.state, update) {
                    (State::Recording { last, count, .. }, Update::Heard(what)) => {
                        *last = what.into();
                        *count += 1;
                    }
                    (_, Update::Done(actions)) => {
                        let keep = |action| Recorded {
                            action,
                            keep: true,
                            focus: cx.focus_handle(),
                        };
                        this.state = State::Review(actions.into_iter().map(keep).collect());
                    }
                    _ => {}
                }
            }
            cx.notify();
        });
        let handle = window.window_handle();
        let keystrokes = cx.intercept_keystrokes(move |_, window, cx| {
            if window.window_handle() == handle {
                cx.stop_propagation();
            }
        });
        // The button that was clicked is gone with the state it belongs to.
        self.focus.focus(window, cx);
        self.state = State::Recording {
            stop,
            last: SharedString::default(),
            count: 0,
            _keystrokes: keystrokes,
            _updates: updates,
            _unread: Services::global(cx).typing.recording(),
        };
    }

    /// Whether it still listens.
    pub fn is_recording(&self) -> bool {
        matches!(self.state, State::Recording { .. })
    }

    fn stop(&self, how: Stop) {
        if let State::Recording { stop, .. } = &self.state {
            // Full or closed means that it ends already.
            let _ = stop.try_send(how);
        }
    }

    /// What was recorded and is kept.
    pub fn kept(&self) -> Vec<Action> {
        let State::Review(recorded) = &self.state else {
            return Vec::new();
        };
        let kept = recorded.iter().filter(|recorded| recorded.keep);
        kept.filter(|recorded| self.keep_waits || !is_wait(&recorded.action))
            .map(|recorded| recorded.action.clone())
            .collect()
    }

    fn keep(&mut self, index: usize, keep: bool, cx: &mut Context<Self>) {
        if let State::Review(recorded) = &mut self.state
            && let Some(recorded) = recorded.get_mut(index)
        {
            recorded.keep = keep;
            cx.notify();
        }
    }

    /// Leaves out everything before an action, or everything after it.
    fn cut(&mut self, index: usize, before: bool, cx: &mut Context<Self>) {
        if let State::Review(recorded) = &mut self.state {
            for (place, recorded) in recorded.iter_mut().enumerate() {
                if (before && place < index) || (!before && place > index) {
                    recorded.keep = false;
                } else if place == index {
                    recorded.keep = true;
                }
            }
            cx.notify();
        }
    }

    fn render_recorded(
        &self,
        index: usize,
        recorded: &Recorded,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens().clone();
        let is_cut = !recorded.keep || (!self.keep_waits && is_wait(&recorded.action));
        let summary = look::summary(&recorded.action, cx);
        let group = SharedString::from(format!("recorded-{index}"));
        let cut = |id: &'static str, label: &'static str, tooltip: &'static str, before: bool| {
            Button::new((id, index))
                .ghost()
                .xsmall()
                .words(label)
                .tooltip(tooltip)
                .on_click(cx.listener(move |this, _, _, cx| this.cut(index, before, cx)))
        };
        div()
            .id(("recorded", index))
            .role(Role::ListItem)
            .aria_label(summary.clone())
            .test_support()
            .group(group.clone())
            .h(u(32.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(8.0))
            .px(u(ROW_INSET))
            .rounded(px(crate::theme::radius::CONTROL))
            .hover(|style| style.bg(tokens.hovered))
            .child(
                Checkbox::new(("keep", index))
                    .checked(!is_cut)
                    .accessibility_label(format!("Keep {summary}"))
                    .on_click(cx.listener(move |this, keep: &bool, _, cx| {
                        this.keep(index, *keep, cx);
                    })),
            )
            .child(icon(
                look::icon_of(recorded.action.kind()),
                14.0,
                tokens.text_secondary,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(is_cut, |this| {
                        this.text_color(tokens.text_tertiary).line_through()
                    })
                    .child(summary),
            )
            .child(
                div()
                    .flex()
                    .track_focus(&recorded.focus)
                    .opacity(0.0)
                    .group_hover(group, |style| style.opacity(1.0))
                    .when(recorded.focus.contains_focused(window, cx), |this| {
                        this.opacity(1.0)
                    })
                    .children(
                        CUTS.map(|(id, label, tooltip, before)| cut(id, label, tooltip, before)),
                    ),
            )
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |panel, menu, _, _| {
                    let keep = PopupMenuItem::new("Keep").checked(!is_cut);
                    let keep = does(panel, keep, move |panel, _, cx| {
                        panel.keep(index, is_cut, cx);
                    });
                    CUTS.iter().fold(
                        menu.item(keep).separator(),
                        |menu, (_, label, _, before)| {
                            let item = PopupMenuItem::new(*label);
                            menu.item(does(panel, item, move |panel, _, cx| {
                                panel.cut(index, *before, cx);
                            }))
                        },
                    )
                },
            )
    }
}

/// What leaves out one end of a recording: the id of its button, what it says, what that means, and
/// whether it is the beginning.
const CUTS: [(&str, &str, &str, bool); 2] = [
    ("from", "Start here", "Leave out everything before", true),
    ("until", "End here", "Leave out everything after", false),
];

/// Whether trying again is of no use: this system has no way to watch the keyboard, or the shortcuts
/// do not work in this run.
fn is_final(error: &CaptureError) -> bool {
    match error {
        CaptureError::Hotkey(error) => matches!(error, HotkeyError::Unsupported(_)),
        CaptureError::Service(error) => !matches!(error, ServiceError::Starting(_)),
    }
}

fn is_wait(action: &Action) -> bool {
    matches!(action, Action::Delay { .. })
}

/// Listens until it is told to stop or Esc is pressed.
fn record(
    events: &Receiver<RawEvent>,
    stopped: &Receiver<Stop>,
    updates: &Sender<Update>,
    input: &Input,
) {
    let mut heard: Vec<(Duration, RawInput)> = Vec::new();
    let mut start = None;
    // Asked once, a desktop that does not tell is not asked at every click.
    let mut knows_pointer = true;
    let how = loop {
        let next = Selector::new()
            .recv(stopped, |how| Err(how.ok()))
            .recv(events, |event| event.map_err(|_| Some(Stop::Key)))
            .wait();
        let event = match next {
            Ok(event) => event,
            Err(Some(how)) => break how,
            // The panel is gone.
            Err(None) => return,
        };
        let at = event
            .at
            .saturating_duration_since(*start.get_or_insert(event.at));
        if event.state == HotkeyState::Pressed {
            match event.input {
                Trigger::Key(Key::Escape) => break Stop::Key,
                Trigger::Key(_) => {}
                Trigger::Mouse(_) if knows_pointer => match input.pointer() {
                    Ok((x, y)) => heard.push((at, RawInput::MoveTo { x, y })),
                    Err(error) => {
                        log::info!("clicks are recorded without their position: {error}");
                        knows_pointer = false;
                    }
                },
                Trigger::Mouse(_) => {}
            }
            let what = match event.input {
                Trigger::Key(key) => key.label().to_owned(),
                Trigger::Mouse(button) => format!("{} mouse button", button.label()),
            };
            if updates.send(Update::Heard(what)).is_err() {
                return;
            }
        }
        heard.push((at, raw_input(&event)));
    };
    forget_stop(&mut heard, how);
    let mut recorder = MacroRecorder::new(RecorderOptions::default());
    for (at, input) in heard {
        recorder.push(at, input);
    }
    // Fails when the panel is gone.
    let _ = updates.send(Update::Done(recorder.finish()));
}

/// Takes out the click or the key press on the button that ended the recording.
fn forget_stop(heard: &mut Vec<(Duration, RawInput)>, how: Stop) {
    let is_stop = |input: &RawInput| match how {
        Stop::Key => false,
        Stop::Click => matches!(input, RawInput::Button { down: true, .. }),
        Stop::ButtonKey => matches!(
            input,
            RawInput::Key {
                key: Key::Enter | Key::NumpadEnter | Key::Space,
                down: true
            }
        ),
    };
    if let Some(place) = heard.iter().rposition(|(_, input)| is_stop(input)) {
        heard.truncate(place);
        // The way to the button.
        if how == Stop::Click && matches!(heard.last(), Some((_, RawInput::MoveTo { .. }))) {
            heard.pop();
        }
    }
}

impl Focusable for RecordPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RecordPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens().clone();
        let close = |label: &'static str, cx: &mut Context<Self>| {
            Button::new("cancel-recording")
                .ghost()
                .small()
                .words(label)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(RecordEvent::Cancelled)))
        };
        let line = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(8.0))
                .px(u(ROW_INSET))
                .py(u(12.0))
        };
        let quiet = |text: SharedString| {
            div()
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(tokens.text_tertiary)
                .child(text)
        };
        let content = match &self.state {
            State::Impossible { problem, is_final } => line()
                .child(
                    div()
                        .id("record-problem")
                        .role(Role::Alert)
                        .aria_label(problem.clone())
                        .test_support()
                        .flex_1()
                        .min_w(u(200.0))
                        .flex()
                        .flex_col()
                        .line_height(u(20.0))
                        .child("The keyboard and mouse cannot be recorded.")
                        .child(
                            div()
                                .text_color(tokens.text_secondary)
                                .child(problem.clone()),
                        ),
                )
                .when(!is_final, |this| {
                    this.child(
                        Button::new("record-again")
                            .outline()
                            .small()
                            .words("Try again")
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    )
                })
                .child(close("Close", cx))
                .into_any_element(),
            State::Recording { last, count, .. } => {
                let status: SharedString = match count {
                    0 => "Press keys and click, in any window. Movement and scrolling are not \
                              recorded."
                        .into(),
                    1 => format!("1 press, {last}").into(),
                    count => format!("{count} presses, last {last}").into(),
                };
                line()
                    .child(icon("circle-dot", 16.0, tokens.accent_text))
                    .child(
                        div()
                            .id("recording")
                            .role(Role::Status)
                            .aria_label(format!("Recording. {status}"))
                            .test_support()
                            .flex_1()
                            .min_w(u(200.0))
                            .flex()
                            .flex_col()
                            .line_height(u(20.0))
                            .child("Recording. Press Esc to stop.")
                            .child(div().text_color(tokens.text_secondary).child(status)),
                    )
                    .child(
                        Button::new("stop-recording")
                            .outline()
                            .small()
                            .icon(icon("square", 12.0, tokens.text))
                            .words("Stop")
                            .on_click(cx.listener(|this, event: &ClickEvent, _, _| {
                                this.stop(if event.is_keyboard() {
                                    Stop::ButtonKey
                                } else {
                                    Stop::Click
                                });
                            })),
                    )
                    .child(close("Cancel", cx))
                    .into_any_element()
            }
            State::Review(recorded) if recorded.is_empty() => line()
                .child(div().flex_1().min_w(u(200.0)).child("Nothing was pressed."))
                .child(
                    Button::new("record-again")
                        .outline()
                        .small()
                        .words("Record again")
                        .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                )
                .child(close("Close", cx))
                .into_any_element(),
            State::Review(recorded) => {
                let count = self.kept().len();
                let rows: Vec<_> = recorded
                    .iter()
                    .enumerate()
                    .map(|(index, recorded)| self.render_recorded(index, recorded, window, cx))
                    .collect();
                let has_waits = recorded.iter().any(|recorded| is_wait(&recorded.action));
                let take = |id: &'static str, replace: bool, cx: &mut Context<Self>| {
                    Button::new(id)
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let actions = this.kept();
                            if !actions.is_empty() {
                                cx.emit(RecordEvent::Use { actions, replace });
                            }
                        }))
                };
                div()
                    .flex()
                    .flex_col()
                    .child(
                        line()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(u(160.0))
                                    .flex()
                                    .flex_col()
                                    .child("Recorded")
                                    .child(quiet(
                                        "Keys and clicks are recorded, not movement or scrolling. \
                                              Leave out what does not belong."
                                            .into(),
                                    )),
                            )
                            .when(has_waits, |this| {
                                this.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(u(8.0))
                                        .child("Keep waits")
                                        .child(
                                            Switch::new("keep-waits")
                                                .small()
                                                .checked(self.keep_waits)
                                                .accessibility_label("Keep waits")
                                                .on_click(cx.listener(
                                                    |this, keep: &bool, _, cx| {
                                                        this.keep_waits = *keep;
                                                        cx.notify();
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("recorded-list")
                            .role(Role::List)
                            .aria_label("Recorded actions")
                            .max_h(u(320.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .children(rows),
                    )
                    .child(
                        line()
                            .child(
                                div().flex_1().child(quiet(
                                    format!("{count} of {} kept", recorded.len()).into(),
                                )),
                            )
                            .child(close("Discard", cx))
                            .when(self.has_actions, |this| {
                                this.child(
                                    take("replace-actions", true, cx)
                                        .outline()
                                        .words("Replace all actions"),
                                )
                            })
                            .child(take("use-recording", false, cx).primary().words(
                                if self.has_actions {
                                    "Add to the end"
                                } else {
                                    "Use these actions"
                                },
                            )),
                    )
                    .into_any_element()
            }
        };
        div()
            .track_focus(&self.focus)
            .rounded(px(crate::theme::radius::CONTROL))
            .border_1()
            .border_color(tokens.separator)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::keys::MouseButton as Pressed;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn trying_again_is_only_offered_when_it_can_help() {
        use crate::services::ServiceId::Shortcuts;
        let missing = ServiceError::unavailable(Shortcuts, "a folder of its own");
        for error in [missing, ServiceError::Off(Shortcuts)] {
            assert!(is_final(&error.into()));
        }
        assert!(!is_final(&ServiceError::Starting(Shortcuts).into()));
        // A permission can be given at any time.
        assert!(!is_final(&HotkeyError::System("not yet".into()).into()));
    }

    #[test]
    fn the_click_that_stops_is_not_recorded() {
        let at = Duration::from_millis;
        let key = |key, down| RawInput::Key { key, down };
        let click = |down| RawInput::Button {
            button: Pressed::Left,
            down,
        };
        let there = RawInput::MoveTo { x: 1, y: 2 };
        let heard = vec![
            (at(0), key(Key::A, true)),
            (at(10), key(Key::A, false)),
            (at(500), there),
            (at(500), click(true)),
            (at(550), click(false)),
        ];
        let mut stopped = heard.clone();
        forget_stop(&mut stopped, Stop::Click);
        assert_eq!(stopped, heard[..2]);
        let mut stopped = heard.clone();
        forget_stop(&mut stopped, Stop::Key);
        assert_eq!(stopped, heard);
        // Nothing of the kind.
        forget_stop(&mut stopped, Stop::ButtonKey);
        assert_eq!(stopped, heard);
    }
}
