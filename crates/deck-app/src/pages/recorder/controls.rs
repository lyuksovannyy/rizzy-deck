//! What controls a running recording and says how it is doing, for the pages Recorder and Media.

use super::text::{bytes, clock, count, frames_lost, measured};
use super::widgets::Titled as _;
use super::{SetMark, TogglePause, ToggleRecording};
use crate::services::{Media, Services, Sharing, Use, pictures_of};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{ActionTooltip as _, SteadyTooltip as _, Weight, icon, page_action};
use deck_core::command::CommandId;
use deck_core::platform::Platform;
use deck_recorder::{
    Phase, RecorderHandle, RecorderMode, RecorderSettings, RecorderState, RecordingSetup, Scene,
    Shortfall, SourceSpec, StartOptions,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

/// The global shortcuts of the recorder's commands, as the user reads them.
#[derive(Debug, Default)]
pub struct Shortcuts(HashMap<&'static str, String>);

impl Shortcuts {
    /// As they are now.
    pub fn read(services: &Services) -> Self {
        let commands = [
            "recorder.toggle",
            "recorder.pause",
            "recorder.mark",
            "recorder.save_replay",
            "vcam.toggle",
        ];
        let known = commands.into_iter().filter_map(|command| {
            let shortcut = services.shortcuts.of(&CommandId::new(command))?;
            Some((command, shortcut.display_for(Platform::current())))
        });
        Self(known.collect())
    }

    /// What a button does, and the key for it that works in every window.
    pub fn with(&self, title: &str, command: &str) -> String {
        match self.0.get(command) {
            Some(keys) => format!("{title} (anywhere: {keys})"),
            None => title.to_owned(),
        }
    }
}

/// Sets a mark in the running recording.
pub fn mark(recorder: &RecorderHandle) {
    if recorder.is_recording() {
        drop(recorder.mark(None));
    }
}

/// Pauses the running recording, or goes on with it.
pub fn toggle_pause(recorder: &RecorderHandle) {
    if recorder.is_recording() {
        drop(recorder.toggle_pause());
    }
}

/// Starts a recording, or stops the running one. The desktop is asked first for what is recorded and nobody has
/// chosen anything for.
pub fn toggle(services: &Services, recorder: &RecorderHandle) {
    // A failure is told by the service.
    if recorder.is_recording() {
        drop(recorder.stop());
        return;
    }
    let (media, scenes) = (&services.media, recorder.scenes());
    let (setup, settings) = (recorder.setup(), services.settings.get());
    let scene = scenes.active_scene();
    for source in unanswered(media, Use::Recording, &setup, scene, &settings) {
        media.ask(&source);
        recorder.retry_source(&source);
    }
    drop(recorder.start(StartOptions::default()));
}

/// What a button is about to use that nobody has chosen anything for yet.
pub fn unanswered(
    media: &Media,
    what: Use,
    setup: &RecordingSetup,
    scene: Option<&Scene>,
    settings: &RecorderSettings,
) -> Vec<SourceSpec> {
    let used = pictures_of(what, setup, scene, settings).into_iter();
    used.map(|(_, source)| source)
        .filter(|source| media.sharing(source) == Sharing::NotChosen && !media.is_asking(source))
        .collect()
}

/// The buttons that set a mark and pause, while something is recorded. `context` is the key context of the page.
pub fn render_running(
    recorder: &RecorderHandle,
    phase: Phase,
    shortcuts: &Shortcuts,
    context: &str,
    cx: &App,
) -> [AnyElement; 2] {
    let color = cx.tokens().text_secondary;
    let (marking, pausing) = (recorder.clone(), recorder.clone());
    let mark_button = Button::new("mark")
        .outline()
        .icon(icon("bookmark", 14.0, color))
        .tooltip_with_keys(
            shortcuts.with("Set a mark", "recorder.mark"),
            &SetMark,
            context,
            cx,
        )
        .accessibility_label("Set a mark")
        .disabled(phase == Phase::Starting)
        .on_click(move |_, _, _| mark(&marking));
    let (title, sign) = match phase {
        Phase::Paused => ("Resume", "play"),
        _ => ("Pause", "pause"),
    };
    let pause_button = Button::new("pause")
        .outline()
        .icon(icon(sign, 14.0, color))
        .tooltip_with_keys(
            shortcuts.with(title, "recorder.pause"),
            &TogglePause,
            context,
            cx,
        )
        .accessibility_label(title)
        .disabled(phase == Phase::Starting)
        .on_click(move |_, _, _| toggle_pause(&pausing));
    [
        mark_button.into_any_element(),
        pause_button.into_any_element(),
    ]
}

/// The button that saves the last seconds, while the instant replay runs.
pub fn replay_button(
    recorder: &RecorderHandle,
    state: &RecorderState,
    is_tight: bool,
    shortcuts: &Shortcuts,
    cx: &App,
) -> Option<AnyElement> {
    if !state.replay.active {
        return None;
    }
    let length = clock(state.replay.buffered);
    let recorder = recorder.clone();
    let button = Button::new("save-replay")
        .outline()
        .icon(icon("rotate-ccw", 14.0, cx.tokens().text_secondary))
        .tooltip(shortcuts.with(&format!("Save the last {length}"), "recorder.save_replay"))
        .accessibility_label("Save replay")
        .disabled(state.replay.buffered.is_zero())
        .when(!is_tight, |this| this.title("Save replay"))
        // A failure is told by the service.
        .on_click(move |_, _, _| drop(recorder.save_replay(None)));
    Some(button.into_any_element())
}

/// Whether there is something to say about the recorder on a page that does not start it.
pub fn has_status(state: &RecorderState) -> bool {
    state.phase != Phase::Idle || state.replay.active || !state.finishing_folders.is_empty()
}

/// The button that stops the recording, without what it does.
pub fn stop_button(is_tight: bool, shortcuts: &Shortcuts, context: &str, cx: &App) -> Button {
    let title = if is_tight { "Stop" } else { "Stop recording" };
    page_action("record", title, None, Weight::Side, false, cx)
        .accessibility_label("Stop recording")
        .icon(icon("square", 12.0, cx.tokens().danger))
        .tooltip_with_keys(
            shortcuts.with("Stop recording", "recorder.toggle"),
            &ToggleRecording,
            context,
            cx,
        )
}

/// Why files of the running recording lose frames, by the one that is told first.
pub fn worst_shortfall(state: &RecorderState) -> Option<Shortfall> {
    let frames = state.frames.filter(|_| state.phase != Phase::Idle)?;
    frames.shortfall.filter(|why| why.loses_frames())
}

/// How many files of the running recording lose frames now.
fn losing_files(state: &RecorderState) -> usize {
    let losing = state.tracks.iter().filter(|track| {
        let why = track.frames.and_then(|frames| frames.shortfall);
        why.is_some_and(|why| why.loses_frames())
    });
    losing.count()
}

/// How the recording is doing. `plan` is what the next one will have, and whether that is nothing: for a page that
/// starts it.
pub fn render_status(
    state: &RecorderState,
    plan: Option<(String, bool)>,
    is_tight: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let is_split = state.mode == RecorderMode::Split;
    let mut spoken = Vec::new();
    let mut parts: Vec<AnyElement> = Vec::new();
    // Where there is little room, only the time and what is wrong.
    let is_sentence = state.phase == Phase::Idle && !is_tight;
    let mut add = |text: String, color: Hsla, is_vital: bool| {
        if is_vital || !is_tight {
            let part = div().text_color(color).child(text.clone());
            // A sentence ends in dots where there is no room for it.
            let part = match is_sentence {
                true => part.min_w_0().truncate(),
                false => part.flex_none(),
            };
            parts.push(part.into_any_element());
        }
        spoken.push(text);
    };
    let quiet = tokens.text_secondary;
    // Nothing else is said then.
    let is_alone = state.phase == Phase::Idle && plan.is_none();
    if state.phase == Phase::Idle {
        if let Some((what, is_problem)) = plan {
            add(what, quiet, is_problem);
        }
    } else {
        let phase = match state.phase {
            Phase::Starting => "Starting\u{2026}".to_owned(),
            Phase::Paused => format!("Paused at {}", clock(state.elapsed)),
            Phase::Recording | Phase::Idle => clock(state.elapsed),
        };
        add(phase, tokens.text, true);
        if state.waits_for_call {
            let what = match is_split {
                true => "Waiting for something to record",
                false => "Waiting for a call",
            };
            add(what.into(), quiet, true);
        }
        let losing = losing_files(state);
        if is_split && losing > 0 {
            // Which ones, and how much, is in their rows.
            let verb = if losing == 1 { "is" } else { "are" };
            let what = format!("{} {verb} losing frames", count(losing, "file"));
            add(what, tokens.danger, true);
        } else if let Some(frames) = &state.frames {
            let is_slow = frames.shortfall.is_some_and(|why| why.loses_frames());
            let color = if is_slow { tokens.danger } else { quiet };
            if let Some(rate) = measured(frames, true) {
                add(rate, color, true);
            }
        }
        let lost = (state.frames).map_or(0, |frames| frames.lost());
        let lost = lost.max(state.dropped_frames);
        if lost > 0 && !is_split {
            add(frames_lost(lost), tokens.danger, true);
        }
        add(bytes(state.bytes_written), quiet, false);
        if let Some(encoder) = &state.encoder {
            add(encoder.clone(), quiet, false);
        }
        if state.marks > 0 {
            add(count(state.marks, "mark"), quiet, false);
        }
    }
    if !state.finishing_folders.is_empty() {
        add("Finishing files\u{2026}".into(), quiet, is_alone);
    }
    if state.replay.active {
        let held = clock(state.replay.buffered);
        add(format!("Replay {held}"), quiet, is_alone);
    }
    let dot = match state.phase {
        Phase::Idle => None,
        Phase::Recording => Some(tokens.danger),
        Phase::Starting | Phase::Paused => Some(tokens.text_tertiary),
    };
    let mut all = spoken.join(", ");
    // A screen sends a picture only when something on it changes, so this is no fault.
    if let Some(source) = state.frames.and_then(|frames| frames.source)
        && state.phase != Phase::Idle
    {
        let new = crate::ui::number(source.round());
        all.push_str(&format!(
            ". The picture itself changes {new} times per second"
        ));
    }
    if is_split && let Some(why) = worst_shortfall(state) {
        all.push_str(&format!(". {}", advice(why, true)));
    }
    let all = SharedString::from(all);
    div()
        .id("recorder-status")
        .role(Role::Status)
        .aria_label(all.clone())
        .test_support()
        .flex()
        // One line, or the page would move when it gets longer.
        .map(|this| match is_tight {
            true => this.flex_wrap(),
            false => this.h(u(28.0)).overflow_hidden(),
        })
        .items_center()
        .gap_x(u(12.0))
        .text_size(u(text::SMALL))
        .line_height(u(20.0))
        .when(state.phase != Phase::Idle, |this| {
            this.steady_tooltip(move |window, cx| Tooltip::new(all.clone()).build(window, cx))
        })
        .children(dot.map(|color| div().size(u(8.0)).flex_none().rounded_full().bg(color)))
        .children(parts)
}

/// What helps against lost frames.
pub const fn advice(why: Shortfall, is_split: bool) -> &'static str {
    match (why, is_split) {
        (Shortfall::Encoder, true) => "Tick fewer videos, or choose a lower frame rate or quality.",
        (Shortfall::Encoder, false) => {
            "Choose another encoder or a lower quality under Output, or a smaller canvas."
        }
        (_, true) => "Tick fewer videos, or choose a lower frame rate.",
        (_, false) => "Choose a smaller canvas or a lower frame rate.",
    }
}
