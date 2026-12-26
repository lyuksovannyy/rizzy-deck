//! The frame around the canvas: the recording controls, the scenes, and where the panels go.

use super::geometry::area_height;
use super::stage::MARGIN;
use super::text::{bytes, clock, count, frames_lost, item_name, measured};
use super::widgets::{
    PANEL_INSET, Titled as _, Tone, choice, commands, copy_button, icon_button, line, note, reveal,
    slim_note,
};
use super::{RecorderPage, SetMark, Tab, TogglePause, ToggleRecording, View};
use crate::builtin_keys;
use crate::services::{Media, ServiceId, Use, ffmpeg_command};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, design_height, design_width, radius, text, u};
use crate::ui::{
    ActionTooltip as _, Keycaps, Segmented, SteadyTooltip as _, Weight, icon, page_action,
};
use deck_recorder::{
    CallRule, IsoSource, Phase, RecorderMode, SceneId, Shortfall, SourceError, SourceSpec,
};
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The width of the page, in design pixels, below which the list is under the canvas instead of beside
/// it.
const STACKED_BELOW: f32 = 640.0;
/// Below this the buttons in the header have no text, except for the main one.
pub const TIGHT_BELOW: f32 = 480.0;
/// The width of the column at the left, which every view of the page has.
const PANEL_WIDTH: f32 = 288.0;
/// Space around the notes above the page.
const GAP: f32 = 12.0;
/// The height of the scenes, and of the tabs of the panel, with the line below.
pub const BAR: f32 = 45.0;
/// What the inspector gets below the canvas at least.
const INSPECTOR: f32 = 196.0;
/// With less than this for the panel, everything scrolls together.
const LEAST_PANEL: f32 = 112.0;
/// In a window lower than this, everything below the header scrolls together. A large interface scale
/// does that.
const LOW_BELOW: f32 = 400.0;
/// The header and the title bar, until the real room is known.
const ABOVE: f32 = 126.0;

pub type RenderSection =
    fn(&mut RecorderPage, &mut Window, &mut Context<RecorderPage>) -> AnyElement;

/// A part of the page that is drawn when the page changes, but not for every picture of the
/// preview.
pub struct Section {
    page: WeakEntity<RecorderPage>,
    render: RenderSection,
    renders: usize,
}

impl Section {
    pub fn new(page: &Entity<RecorderPage>, render: RenderSection, cx: &mut Context<Self>) -> Self {
        cx.observe(page, |_, _, cx| cx.notify()).detach();
        Self {
            page: page.downgrade(),
            render,
            renders: 0,
        }
    }

    pub fn renders(&self) -> usize {
        self.renders
    }
}

impl Render for Section {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let render = self.render;
        self.page
            .update(cx, |page, cx| render(page, window, cx))
            // The page is gone, and this with the next picture.
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// A scene that is dragged to another place.
#[derive(Clone)]
struct DraggedScene(SceneId, SharedString);

/// What follows the pointer while something is dragged.
pub struct DragLabel(pub SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .px(u(12.0))
            .h(u(28.0))
            .flex()
            .items_center()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.0.clone())
    }
}

impl RecorderPage {
    /// What a button does, and the key for it that works in every window.
    fn with_shortcut(&self, title: &str, command: &str) -> String {
        match self.shortcuts.get(command) {
            Some(keys) => format!("{title} (anywhere: {keys})"),
            None => title.to_owned(),
        }
    }

    /// What the button that records does, and the question that comes first.
    fn start_tip(&self) -> String {
        let start = self.with_shortcut("Start recording", "recorder.toggle");
        match self.asks_first(Use::Recording) {
            "" => start,
            asks => format!("{start}. {asks}"),
        }
    }

    /// The buttons at the right end of the header.
    pub(super) fn render_controls(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let tokens = cx.tokens();
        let is_tight = page_width(window) < TIGHT_BELOW;
        let phase = self.state.phase;
        let mut controls = Vec::new();
        if self.state.replay.active {
            let length = clock(self.state.replay.buffered);
            let save = Button::new("save-replay")
                .outline()
                .icon(icon("rotate-ccw", 14.0, tokens.text_secondary))
                .tooltip(
                    self.with_shortcut(&format!("Save the last {length}"), "recorder.save_replay"),
                )
                .accessibility_label("Save replay")
                .disabled(self.state.replay.buffered.is_zero())
                .when(!is_tight, |this| this.title("Save replay"))
                .on_click(cx.listener(|this, _, _, _| this.save_replay()));
            controls.push(save.into_any_element());
        }
        if phase != Phase::Idle {
            let is_paused = phase == Phase::Paused;
            let mark = Button::new("mark")
                .outline()
                .icon(icon("bookmark", 14.0, tokens.text_secondary))
                .tooltip_with_keys(
                    self.with_shortcut("Set a mark", "recorder.mark"),
                    &SetMark,
                    "Recorder",
                    cx,
                )
                .accessibility_label("Set a mark")
                .disabled(phase == Phase::Starting)
                .on_click(cx.listener(|this, _, _, _| this.mark()));
            let title = if is_paused { "Resume" } else { "Pause" };
            let pause = Button::new("pause")
                .outline()
                .icon(if is_paused {
                    icon("play", 14.0, tokens.text_secondary)
                } else {
                    icon("pause", 14.0, tokens.text_secondary)
                })
                .tooltip_with_keys(
                    self.with_shortcut(title, "recorder.pause"),
                    &TogglePause,
                    "Recorder",
                    cx,
                )
                .accessibility_label(title)
                .disabled(phase == Phase::Starting)
                .on_click(cx.listener(|this, _, _, _| this.toggle_pause()));
            controls.push(mark.into_any_element());
            controls.push(pause.into_any_element());
        }
        let is_idle = phase == Phase::Idle;
        let is_split = self.is_split();
        if is_idle || !is_tight {
            controls.insert(0, self.render_mode(is_tight, cx));
        }
        let has_target = match is_split {
            true => !self.split_plan().1,
            false => self.settings.record_program || self.settings.record_sources,
        };
        // One button is the main one: this one, or the one on the canvas.
        let is_main =
            is_idle && (is_split || self.stage_message().is_none()) && self.view == View::Studio;
        let title = match (is_idle, is_tight) {
            (true, false) => "Start recording",
            (true, true) => "Record",
            (false, false) => "Stop recording",
            (false, true) => "Stop",
        };
        let weight = Weight::beside_empty(!is_main);
        let button = page_action("record", title, None, weight, false, cx)
            .accessibility_label(if is_idle {
                "Start recording"
            } else {
                "Stop recording"
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx)));
        let problem = if self.lacks_ffmpeg() {
            Some("Install ffmpeg first")
        } else if !has_target {
            Some(match is_split {
                true => "Tick something to record first",
                false => "Choose what to record under Output first",
            })
        } else {
            None
        };
        controls.push(if is_idle {
            button
                .disabled(problem.is_some())
                .map(|this| match problem {
                    Some(problem) => this.tooltip(problem),
                    None => {
                        this.tooltip_with_keys(self.start_tip(), &ToggleRecording, "Recorder", cx)
                    }
                })
                .into_any_element()
        } else {
            button
                .icon(icon("square", 12.0, tokens.danger))
                .tooltip_with_keys(
                    self.with_shortcut("Stop recording", "recorder.toggle"),
                    &ToggleRecording,
                    "Recorder",
                    cx,
                )
                .into_any_element()
        });
        controls
    }

    /// The choice between the studio and what was recorded.
    pub(super) fn render_views(&self, cx: &Context<Self>) -> Segmented {
        let page = cx.entity();
        Segmented::new(
            "recorder-view",
            "Show",
            vec!["Studio".into(), "Recordings".into()],
            Some(usize::from(self.view == View::Recordings)),
        )
        .on_change(move |index, _, cx| {
            let view = if index == 0 {
                View::Studio
            } else {
                View::Recordings
            };
            page.update(cx, |page, cx| page.show(view, cx));
        })
    }

    /// How the recording is doing, beside the views.
    pub(super) fn render_toolbar(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_tight = page_width(window) < TIGHT_BELOW;
        let status = (self.recorder.is_ok()).then(|| self.render_status(is_tight, cx));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(12.0))
            .gap_y(u(8.0))
            .children(status)
    }

    /// The choice between one video of a scene and everything apart: a setting beside the button it is
    /// for, and no third row of tabs. A running recording keeps its mode.
    fn render_mode(&self, is_tight: bool, cx: &Context<Self>) -> AnyElement {
        const MODES: [(RecorderMode, &str, &str); 2] = [
            (
                RecorderMode::Standard,
                "Standard",
                "Records the scene: everything on the canvas in one video, with the sound",
            ),
            (
                RecorderMode::Split,
                "Split",
                "Records every screen, window and sound you tick into a file of its own, all on one \
                 timeline",
            ),
        ];
        let now = usize::from(self.is_split());
        let (_, name, about) = MODES[now];
        let page = cx.weak_entity();
        let title = match is_tight {
            true => name.to_owned(),
            false => format!("Mode: {name}"),
        };
        Button::new("recorder-mode")
            .outline()
            .title(title)
            .dropdown_caret(true)
            .accessibility_label(format!("Mode: {name}"))
            .tooltip(about)
            .disabled(self.is_recording())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                MODES.iter().enumerate().fold(menu, |menu, (index, mode)| {
                    let (mode, name, about) = *mode;
                    let page = page.clone();
                    let item = PopupMenuItem::element(move |_, cx| {
                        div()
                            .w(u(264.0))
                            .py(u(4.0))
                            .child(div().line_height(u(20.0)).child(name))
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(u(text::SMALL))
                                    .line_height(u(16.0))
                                    .text_color(cx.tokens().text_secondary)
                                    .child(format!("{about}.")),
                            )
                    });
                    let item = item.accessibility_label(name).checked(index == now);
                    menu.item(item.on_click(move |_, _, cx| {
                        // Fails when the page is gone.
                        let _ = page.update(cx, |page, cx| page.set_mode(mode, cx));
                    }))
                })
            })
            .into_any_element()
    }

    fn render_status(&self, is_tight: bool, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let state = &self.state;
        let mut spoken = Vec::new();
        let mut parts: Vec<AnyElement> = Vec::new();
        // Where there is little room, only the time and what is wrong.
        let mut add = |text: String, color: Hsla, is_vital: bool| {
            if is_vital || !is_tight {
                let part = div().flex_none().text_color(color).child(text.clone());
                parts.push(part.into_any_element());
            }
            spoken.push(text);
        };
        let quiet = tokens.text_secondary;
        if state.phase == Phase::Idle {
            let (what, is_problem) = if self.is_split() {
                self.split_plan()
            } else {
                let apart = (self.settings.record_sources).then(|| {
                    let has_call = self.setup.call != CallRule::NOBODY && self.has_calls();
                    (self.files_apart().count(), has_call)
                });
                plan(self.settings.record_program, apart)
            };
            add(what, quiet, is_problem);
        } else {
            let phase = match state.phase {
                Phase::Starting => "Starting\u{2026}".to_owned(),
                Phase::Paused => format!("Paused at {}", clock(state.elapsed)),
                Phase::Recording | Phase::Idle => clock(state.elapsed),
            };
            add(phase, tokens.text, true);
            if state.waits_for_call {
                let what = match self.is_split() {
                    true => "Waiting for something to record",
                    false => "Waiting for a call",
                };
                add(what.into(), quiet, true);
            }
            let losing = self.losing_files();
            let is_apart = self.is_split() && losing > 0;
            if is_apart {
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
            if lost > 0 && !self.is_split() {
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
            add("Finishing files\u{2026}".into(), quiet, false);
        }
        if state.replay.active {
            let held = clock(state.replay.buffered);
            add(format!("Replay {held}"), quiet, false);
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
        if self.is_split()
            && let Some(why) = self.worst_shortfall()
        {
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

    /// The list of the tab at the left, and what it is about beside it. Every view of the page has its
    /// list there, in the same place and width.
    pub(super) fn beside_list(
        &self,
        list: impl IntoElement,
        main: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let main = self.below_banners(main, cx);
        div()
            .size_full()
            .flex()
            .child(
                div()
                    .id("left-column")
                    .test_support()
                    .w(u(PANEL_WIDTH))
                    .h_full()
                    .flex_none()
                    .child(list),
            )
            .child(
                div()
                    .w(px(1.0))
                    .h_full()
                    .flex_none()
                    .bg(cx.tokens().separator),
            )
            .child(
                div()
                    .id("main-area")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(main),
            )
            .into_any_element()
    }

    /// What is wrong, and a part of the page below it, whose height is measured.
    pub(super) fn below_banners(&self, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let banners = self.render_banners(true, cx);
        let room = self.room.clone();
        let page = cx.weak_entity();
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(banners)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .on_prepaint(move |bounds, window, _| {
                        let unit = f32::from(crate::theme::to_px(u(1.0), window));
                        let height = f32::from(bounds.size.height) / unit;
                        if (room.replace(height) - height).abs() > 0.5 {
                            let page = page.clone();
                            window.on_next_frame(move |_, cx| {
                                // Fails when the page is gone.
                                let _ = page.update(cx, |_, cx| cx.notify());
                            });
                        }
                    })
                    .child(content),
            )
            .into_any_element()
    }

    /// The canvas with everything around it, or what split mode records.
    pub(super) fn render_studio(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_stacked = is_stacked(window);
        let [scenes, side, inspector, split, _] = self.sections.clone();
        let whole = StyleRefinement::default().size_full();
        if self.is_split() {
            self.is_one_scroll = scrolls_whole(window);
            if self.is_one_scroll {
                let banners = self.render_banners(false, cx);
                return self.one_scroll(banners.into_iter().chain([side.into_any_element()]), cx);
            }
            let side = side.cached(whole.clone()).into_any_element();
            if is_stacked {
                // What can be chosen is one of its tabs.
                return side;
            }
            let split = split.cached(whole).into_any_element();
            return self.beside_list(side, split, cx);
        }
        let area = self.stage_area(window);
        let across = StyleRefinement::default().w_full().flex_none();
        let top = [
            scenes.cached(across.h(u(BAR - 1.0))).into_any_element(),
            line(cx).into_any_element(),
            div()
                .id("stage-area")
                .test_support()
                .w_full()
                .h(u(area))
                .flex_none()
                .overflow_hidden()
                .child(self.stage.clone())
                .into_any_element(),
            line(cx).into_any_element(),
        ];
        let rest = StyleRefinement::default().w_full().flex_1().min_h_0();
        if self.is_one_scroll {
            let banners = scrolls_whole(window)
                .then(|| self.render_banners(false, cx))
                .flatten();
            let parts = banners.into_iter().chain(top);
            return self.one_scroll(parts.chain([side.into_any_element()]), cx);
        }
        if is_stacked {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .children(top)
                .child(side.cached(rest))
                .into_any_element();
        }
        let main = div()
            .size_full()
            .flex()
            .flex_col()
            .children(top)
            .child(inspector.cached(rest))
            .into_any_element();
        self.beside_list(side.cached(whole), main, cx)
    }

    /// Everything in one column that scrolls.
    fn one_scroll(&self, parts: impl IntoIterator<Item = AnyElement>, _: &App) -> AnyElement {
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("studio")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.main_scroll)
                    .children(parts),
            )
            .vertical_scrollbar(&self.main_scroll)
            .into_any_element()
    }

    /// The height of the area with the canvas, which leaves room for what is below it.
    fn stage_area(&mut self, window: &Window) -> f32 {
        let shape = self.scene().map_or((16.0, 9.0), |scene| {
            (scene.canvas.width as f32, scene.canvas.height as f32)
        });
        let room = match self.room.get() {
            room if room > 0.0 => room,
            _ => {
                let window_size = window.viewport_size();
                f32::from(window_size.height) / f32::from(window_size.width).max(1.0)
                    * design_width(window)
                    - ABOVE
            }
        };
        let is_stacked = is_stacked(window);
        // Without the scenes above it and the two lines.
        let room = (room - BAR - 1.0).max(0.0);
        let most = if is_stacked {
            room * 0.45
        } else {
            room - INSPECTOR
        };
        let height = |most, room| area_height(main_width(window), shape, MARGIN, most, room);
        let area = height(most, room);
        self.is_one_scroll =
            scrolls_whole(window) || (is_stacked && room - area - BAR < LEAST_PANEL);
        if self.is_one_scroll {
            // Nothing has to fit below it then, and what does not fit is scrolled to.
            return height(room * 0.8, f32::INFINITY);
        }
        area
    }

    /// What scrolls the panel with the sources, the sound and the output.
    pub(super) fn panel_scroll(&self) -> ScrollHandle {
        if self.is_one_scroll {
            self.main_scroll.clone()
        } else {
            self.side_scroll.clone()
        }
    }

    /// What is wrong, above the page. With `is_beside` the page is below it at the same time, and gets
    /// at least half of the room.
    pub(super) fn render_banners(
        &self,
        is_beside: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // Without a recorder the page is about that.
        let Ok(recorder) = &self.recorder else {
            return None;
        };
        let mut banners = Vec::new();
        let concerns = |service| matches!(service, ServiceId::Recorder | ServiceId::Capture);
        for problem in self.problems.iter().filter(|p| concerns(p.service)) {
            let id = SharedString::from(format!("problem-{}", problem.key));
            let text = problem.problem.clone();
            if problem.key == "ffmpeg" && problem.service == ServiceId::Recorder {
                banners.push(self.render_ffmpeg(id, text, cx));
            } else {
                let fix = problem.fix.clone().map(SharedString::from);
                banners.push(note(id, Tone::Problem, text, fix, None, cx));
            }
        }
        banners.extend(self.render_shortfall(cx));
        if self.view == View::Studio && !self.is_split() {
            let is_other = self.scene().is_some_and(|scene| {
                let wanted = (scene.canvas.even(), scene.fps);
                (self.state.format).is_some_and(|running| running != wanted)
            });
            if is_other {
                let text = "This scene has another size or frame rate than the running recording.";
                let fix = "It is fitted into the old one until the recording ends.";
                banners.push(slim_note("deferred", Tone::Info, text, fix, None, cx));
            }
            let mut items = self.scene().into_iter().flat_map(|scene| &scene.items);
            let failed = items.find_map(|item| {
                let error = self.statuses.get(&item.id)?.error.clone()?;
                let is_told = !item.visible || self.is_unchosen(item);
                (!is_told && !Media::is_unshared(&error)).then(|| (item.clone(), error))
            });
            if let Some((item, error)) = failed {
                let fix = match error {
                    SourceError::Denied(_) => "It stays empty until you try again.",
                    SourceError::Unsupported(_) => {
                        "Remove it, or use the scene on another computer."
                    }
                    SourceError::NotFound(_) | SourceError::Failed(_) => {
                        "It is tried again every few seconds."
                    }
                };
                let name = item_name(&item);
                let text = match (&error, &item.source) {
                    // Its id says nothing that the name does not.
                    (SourceError::NotFound(_), SourceSpec::Window { .. }) => {
                        format!("\u{201c}{name}\u{201d} is not open")
                    }
                    (
                        SourceError::NotFound(_),
                        SourceSpec::Camera { .. } | SourceSpec::Display { .. },
                    ) => format!("\u{201c}{name}\u{201d} is not connected"),
                    _ => format!("\u{201c}{name}\u{201d} does not work: {error}"),
                };
                let text = format!("{}.", text.trim_end_matches('.'));
                let recorder = recorder.clone();
                let retry = Button::new("retry-source")
                    .outline()
                    .small()
                    .title("Try again")
                    .on_click(move |_, _, _| recorder.retry_source(&item.source));
                let retry = Some(retry.into_any_element());
                let banner = slim_note("failed-source", Tone::Problem, text, fix, retry, cx);
                banners.push(banner);
            }
        }
        (!banners.is_empty()).then(|| {
            div()
                .id("banners")
                .flex_none()
                .when(is_beside, |this| {
                    this.max_h(relative(0.5)).overflow_y_scroll()
                })
                .flex()
                .flex_col()
                .gap(u(8.0))
                .px(u(GAP))
                .py(u(8.0))
                .border_b_1()
                .border_color(cx.tokens().separator)
                .children(banners)
                .into_any_element()
        })
    }

    /// Why files of the running recording lose frames, by the one that is told first.
    fn worst_shortfall(&self) -> Option<Shortfall> {
        let frames = self.state.frames.filter(|_| self.is_recording())?;
        frames.shortfall.filter(|why| why.loses_frames())
    }

    /// How many files of the running recording lose frames now.
    fn losing_files(&self) -> usize {
        let losing = self.state.tracks.iter().filter(|track| {
            let why = track.frames.and_then(|frames| frames.shortfall);
            why.is_some_and(|why| why.loses_frames())
        });
        losing.count()
    }

    /// Frames are missing in the running recording of the scene: how many, why, and what helps. In split
    /// mode every file says it for itself.
    fn render_shortfall(&self, cx: &App) -> Option<AnyElement> {
        let why = self.worst_shortfall().filter(|_| !self.is_split())?;
        let rate = measured(&self.state.frames?, true)?;
        let text = format!("The recording gets {rate}: {why}.");
        let (id, fix) = ("rate-missed", advice(why, false));
        Some(slim_note(id, Tone::Problem, text, fix, None, cx))
    }

    /// Recording needs ffmpeg: how to get it.
    fn render_ffmpeg(
        &self,
        id: SharedString,
        problem: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let command = ffmpeg_command();
        let fix = if command.is_some() {
            "Install it with this command in a terminal, or choose the program if you have it."
        } else {
            "Install it with your package manager, or choose the program if you have it."
        };
        let is_checking = self.output.is_checking;
        let actions = div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .children(command.map(|command| commands([command.into()], cx)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.0))
                    .children(command.map(|command| {
                        copy_button("copy-ffmpeg", "Copy command", command.to_owned(), cx)
                    }))
                    .child(
                        Button::new("choose-ffmpeg")
                            .outline()
                            .small()
                            .title("Choose ffmpeg\u{2026}")
                            .on_click(cx.listener(|this, _, _, cx| this.choose_ffmpeg(cx))),
                    )
                    .child(
                        Button::new("check-ffmpeg")
                            .outline()
                            .small()
                            .title(if is_checking {
                                "Checking\u{2026}"
                            } else {
                                "Check again"
                            })
                            .disabled(is_checking)
                            .on_click(cx.listener(|this, _, _, cx| this.check_ffmpeg(cx))),
                    ),
            );
        let actions = Some(actions.into_any_element());
        note(id, Tone::Problem, problem, Some(fix.into()), actions, cx)
    }

    /// The scenes side by side, the active one marked.
    pub(super) fn render_scenes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let accent = tokens.accent;
        let count = self.scenes.scenes.len();
        let is_tight = page_width(window) < TIGHT_BELOW;
        let has_keys = self.scenes_focus.is_focused(window) && window.last_input_was_keyboard();
        let must_show = std::mem::take(&mut self.reveal_scene);
        let in_view = |tab: AnyElement| {
            let holder = div().flex_none().child(tab);
            if must_show {
                reveal(holder, &self.scenes_scroll).into_any_element()
            } else {
                holder.into_any_element()
            }
        };
        let scenes = self.scenes.scenes.iter().enumerate().map(|(index, scene)| {
            if self.renaming.as_ref() == Some(&scene.id) {
                let field = div()
                    .w(u(140.0))
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.finish_renaming(None, cx);
                            let focus = this.scenes_focus.clone();
                            this.focus_on(&focus, cx);
                        }
                    }))
                    .child(
                        Input::new(&self.scene_name)
                            .id("scene-name")
                            .aria_label("Name of the scene")
                            .small()
                            .text_size(u(text::BODY)),
                    );
                return in_view(field.into_any_element());
            }
            let is_active = scene.id == self.scenes.active;
            let (id, on_click) = (scene.id.clone(), scene.id.clone());
            let name = SharedString::from(scene.name.clone());
            let dragged = DraggedScene(scene.id.clone(), name.clone());
            let page = cx.weak_entity();
            let (rest, hovered, pressed) = if is_active {
                (
                    tokens.selected,
                    tokens.selected_hover,
                    tokens.selected_pressed,
                )
            } else {
                (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
            };
            let tab = div()
                .id(SharedString::from(format!("scene-{}", scene.id)))
                .role(Role::Tab)
                .aria_label(name.clone())
                .aria_selected(is_active)
                .aria_position_in_set(index + 1)
                .aria_size_of_set(count)
                .test_support()
                .max_w(u(180.0))
                .h(u(28.0))
                .px(u(12.0))
                .flex()
                .items_center()
                .rounded(px(radius::CONTROL))
                .border_1()
                .border_color(if is_active && has_keys {
                    accent
                } else {
                    accent.opacity(0.0)
                })
                .bg(rest)
                .hover(|style| style.bg(hovered))
                .active(|style| style.bg(pressed))
                .text_color(if is_active {
                    tokens.text
                } else {
                    tokens.text_secondary
                })
                .on_drag(dragged, |dragged, _, _, cx| {
                    cx.new(|_| DragLabel(dragged.1.clone()))
                })
                .drag_over::<DraggedScene>(move |style, _, _, _| style.border_color(accent))
                .on_drop(cx.listener(move |this, dragged: &DraggedScene, _, cx| {
                    this.move_scene(&dragged.0, index, cx);
                }))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.rename_scene(&on_click, window, cx);
                    } else {
                        this.switch_scene(&on_click, cx);
                    }
                }))
                .child(div().truncate().child(name))
                .context_menu(move |menu, _, _| scene_menu(menu, &page, &id, index, count));
            if is_active {
                in_view(tab.into_any_element())
            } else {
                div().flex_none().child(tab).into_any_element()
            }
        });
        let scenes: Vec<AnyElement> = scenes.collect();
        let page = cx.weak_entity();
        let active = self.scenes.active.clone();
        let at = self
            .scenes
            .scenes
            .iter()
            .position(|scene| scene.id == active);
        let all: Vec<(SceneId, SharedString)> = (self.scenes.scenes.iter())
            .map(|scene| (scene.id.clone(), scene.name.clone().into()))
            .collect();
        let (hides_left, hides_right) = self.scenes_hidden.get();
        let (hidden, on_menu) = (self.scenes_hidden.clone(), self.scenes_hidden.clone());
        let handle = self.scenes_scroll.clone();
        let edge = |is_shown: bool| {
            is_shown.then(|| div().w(px(1.0)).h(u(24.0)).flex_none().bg(tokens.separator))
        };
        let edges = (edge(hides_left), edge(hides_right));
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(u(4.0))
            .px(u(PANEL_INSET))
            .children(edges.0)
            .child(
                div()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .flex()
                    .items_center()
                    .on_prepaint(move |_, window, _| {
                        let (at, most) = (handle.offset().x, handle.max_offset().x);
                        let now = (at < px(-1.0), at > px(1.0) - most);
                        if hidden.replace(now) != now {
                            window.on_next_frame(|window, _| window.refresh());
                        }
                    })
                    .child(
                        div()
                            .id("scenes")
                            .role(Role::TabList)
                            .aria_label("Scenes")
                            .test_support()
                            .track_focus(&self.scenes_focus)
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(u(2.0))
                            .overflow_x_scroll()
                            .track_scroll(&self.scenes_scroll)
                            .on_key_down(cx.listener(|this, event, window, cx| {
                                this.scene_key(event, window, cx);
                            }))
                            .children(scenes),
                    ),
            )
            .children(edges.1)
            .child(
                icon_button("add-scene", "plus", "Add a scene", cx)
                    .on_click(cx.listener(|this, _, window, cx| this.add_scene(window, cx))),
            )
            .child(
                icon_button("scene-menu", "ellipsis", "More for this scene", cx).dropdown_menu(
                    move |mut menu, _, _| {
                        if on_menu.get() != (false, false) {
                            for (id, name) in &all {
                                let (page, id) = (page.clone(), id.clone());
                                let item = PopupMenuItem::new(name.clone())
                                    .checked(id == active)
                                    .on_click(move |_, _, cx| {
                                        // Fails when the window is closing.
                                        let _ = page.update(cx, |page, cx| {
                                            page.reveal_scene = true;
                                            page.switch_scene(&id, cx);
                                        });
                                    });
                                menu = menu.item(item);
                            }
                            menu = menu.separator();
                        }
                        match at {
                            Some(at) => scene_menu(menu, &page, &active, at, count),
                            None => menu,
                        }
                    },
                ),
            )
            .child(div().flex_1())
            .when(!is_tight, |this| this.child(self.render_transition(cx)))
            .into_any_element()
    }

    /// The keys of the scenes, which are about the active one.
    fn scene_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The name takes them while it is edited.
        if self.renaming.is_some() {
            return;
        }
        let id = self.scenes.active.clone();
        let mut all = self.scenes.scenes.iter();
        let Some(at) = all.position(|scene| scene.id == id) else {
            return;
        };
        let keys = &event.keystroke;
        match keys.key.as_str() {
            _ if builtin_keys::MOVE_SCENE_LEFT.pressed(keys) => {
                self.move_scene(&id, at.saturating_sub(1), cx);
            }
            _ if builtin_keys::MOVE_SCENE_RIGHT.pressed(keys) => self.move_scene(&id, at + 1, cx),
            _ if keys.modifiers.modified() => return,
            "left" => self.step_scene(-1, cx),
            "right" => self.step_scene(1, cx),
            _ if builtin_keys::RENAME_SCENE.pressed(keys) => self.rename_scene(&id, window, cx),
            "delete" | "backspace" => self.delete_scene(&id, cx),
            _ => return,
        }
        self.reveal_scene = true;
        cx.stop_propagation();
    }

    /// How one scene gives way to the next.
    pub(super) fn render_transition(&self, cx: &Context<Self>) -> AnyElement {
        let fades: Vec<(u32, SharedString)> = [
            (0, "Cut"),
            (150, "Fade 0.15 s"),
            (300, "Fade 0.3 s"),
            (500, "Fade 0.5 s"),
            (1000, "Fade 1 s"),
        ]
        .map(|(length, title)| (length, title.into()))
        .into();
        let fade = self.settings.transition_ms;
        let fades = if fades.iter().any(|(length, _)| *length == fade) {
            fades
        } else {
            let own = (fade, format!("Fade {fade} ms").into());
            fades.into_iter().chain([own]).collect()
        };
        choice(
            "transition",
            "Change between scenes",
            fades,
            &fade,
            |page, length, cx| {
                page.change_settings(|settings| settings.transition_ms = length, cx);
            },
            cx,
        )
    }

    /// The column at the left: the sources, the sound or the output, and the properties where the canvas
    /// is above it.
    pub(super) fn render_side(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const TABS: [(Tab, &str); 4] = [
            (Tab::Sources, "Sources"),
            (Tab::Audio, "Audio"),
            (Tab::Output, "Output"),
            (Tab::Properties, "Properties"),
        ];
        const SPLIT: [(Tab, &str); 3] = [
            (Tab::Choose, "Choose"),
            (Tab::Sources, "Files"),
            (Tab::Output, "Output"),
        ];
        let is_stacked = is_stacked(window);
        let is_split = self.is_split();
        let tabs = match (is_split, is_stacked) {
            (true, true) => &SPLIT[..],
            (true, false) => &SPLIT[1..],
            (false, true) => &TABS[..],
            (false, false) => &TABS[..3],
        };
        let is_there = tabs.iter().any(|(tab, _)| *tab == self.tab);
        let tab = if is_there { self.tab } else { Tab::Sources };
        let (head, content) = match tab {
            Tab::Sources if is_split => self.render_split_files(window, cx),
            Tab::Choose => {
                let scroll = self.panel_scroll();
                let mut rows = self.render_picks(main_width(window), &scroll, window, cx);
                rows.push(self.render_place(cx));
                let bar = self.render_picker_bar(cx);
                let head = div().w_full().child(bar).child(line(cx));
                (Some(head.into_any_element()), rows)
            }
            Tab::Sources => self.render_sources(window, cx),
            Tab::Audio => self.render_audio(window, cx),
            Tab::Output => self.render_output(window, cx),
            Tab::Properties => (None, self.render_inspector(main_width(window), window, cx)),
        };
        let scroll = self.panel_scroll();
        // Lists scroll to the row they are at.
        let has_lists = tab == Tab::Choose || (tab == Tab::Sources && !self.is_recording());
        let content = if has_lists || (tab == Tab::Sources && !is_split) || self.is_adding() {
            content
        } else {
            self.side_rows.wrap(content, &scroll, window, cx)
        };
        let page = cx.entity();
        // The inspector lines up with the canvas above it.
        let inset = if tab == Tab::Properties {
            0.0
        } else {
            PANEL_INSET
        };
        let content = div()
            .flex()
            .flex_col()
            .px(u(inset))
            .pt(u(4.0))
            .pb(u(8.0))
            .children(content);
        // The one of the picker goes from edge to edge.
        let beside = if tab == Tab::Choose { 0.0 } else { inset };
        let head = head.map(|head| div().px(u(beside)).flex_none().child(head));
        let bar = div()
            .h(u(BAR - 1.0))
            .flex_none()
            .flex()
            .items_center()
            .px(u(PANEL_INSET))
            .child(
                Segmented::new(
                    "recorder-tab",
                    "Panel",
                    tabs.iter().map(|(_, title)| (*title).into()).collect(),
                    tabs.iter().position(|(other, _)| *other == tab),
                )
                .on_change(move |index, _, cx| {
                    page.update(cx, |page, cx| page.open_tab(tabs[index].0, cx));
                }),
            );
        let column = div()
            .w_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(line(cx))
            .children(head);
        if self.is_one_scroll {
            return column.child(content).into_any_element();
        }
        column
            .h_full()
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("recorder-side")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.side_scroll)
                            .child(content),
                    )
                    .vertical_scrollbar(&self.side_scroll),
            )
            .into_any_element()
    }

    /// The inspector below the canvas.
    pub(super) fn render_inspector_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.render_inspector(main_width(window), window, cx);
        let scroll = self.inspector_scroll.clone();
        let rows = self.inspector_rows.wrap(rows, &scroll, window, cx);
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("inspector")
                    .role(Role::Group)
                    .aria_label(if self.selected.is_some() {
                        "Selected source"
                    } else {
                        "Scene"
                    })
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .py(u(8.0))
                    .children(rows),
            )
            .vertical_scrollbar(&scroll)
            .into_any_element()
    }

    /// The sources with files of their own beside the scene that can be there: those of a call only while
    /// there can be calls.
    pub(super) fn files_apart(&self) -> impl Iterator<Item = &IsoSource> {
        let is_offered = self.media().discord().is_offered();
        let sources = self.setup.sources.iter();
        sources.filter(move |source| is_offered || !source.is_of_call())
    }

    pub(super) fn mark(&self) {
        if let Ok(recorder) = &self.recorder
            && self.is_recording()
        {
            drop(recorder.mark(None));
        }
    }

    pub(super) fn toggle_pause(&self) {
        if let Ok(recorder) = &self.recorder
            && self.is_recording()
        {
            drop(recorder.toggle_pause());
        }
    }

    fn save_replay(&self) {
        if let Ok(recorder) = &self.recorder {
            drop(recorder.save_replay(None));
        }
    }
}

pub fn is_stacked(window: &Window) -> bool {
    page_width(window) < STACKED_BELOW
}

/// Whether the window is so small that the notes scroll with the page.
pub fn scrolls_whole(window: &Window) -> bool {
    is_stacked(window) && is_low(window)
}

/// Whether the window is lower than what the page needs.
fn is_low(window: &Window) -> bool {
    design_height(window) < LOW_BELOW
}

/// The width of the column with the canvas.
pub fn main_width(window: &Window) -> f32 {
    let width = page_width(window);
    if is_stacked(window) {
        width
    } else {
        width - PANEL_WIDTH - 1.0
    }
}

/// What helps against lost frames.
const fn advice(why: Shortfall, is_split: bool) -> &'static str {
    match (why, is_split) {
        (Shortfall::Encoder, true) => "Tick fewer videos, or choose a lower frame rate or quality.",
        (Shortfall::Encoder, false) => {
            "Choose another encoder or a lower quality under Output, or a smaller canvas."
        }
        (_, true) => "Tick fewer videos, or choose a lower frame rate.",
        (_, false) => "Choose a smaller canvas or a lower frame rate.",
    }
}

/// An item of a menu with the key that does the same in the list it belongs to.
pub fn keyed_item(title: impl Into<SharedString>, key: &'static str) -> PopupMenuItem {
    let title = title.into();
    let label = title.clone();
    PopupMenuItem::element(move |_, _| {
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(u(24.0))
            .child(title.clone())
            .child(Keycaps::parse(key))
    })
    .accessibility_label(label)
}

fn scene_menu(
    menu: PopupMenu,
    page: &WeakEntity<RecorderPage>,
    id: &SceneId,
    index: usize,
    count: usize,
) -> PopupMenu {
    let item = |title: &'static str,
                key: &'static str,
                run: fn(
        &mut RecorderPage,
        &SceneId,
        usize,
        &mut Window,
        &mut Context<RecorderPage>,
    )| {
        let (page, id) = (page.clone(), id.clone());
        let item = if key.is_empty() {
            PopupMenuItem::new(title)
        } else {
            keyed_item(title, key)
        };
        item.on_click(move |_, window, cx| {
            // Fails when the window is closing.
            let _ = page.update(cx, |page, cx| run(page, &id, index, window, cx));
        })
    };
    menu.item(item(
        "Rename",
        builtin_keys::RENAME_SCENE.keys,
        |page, id, _, window, cx| {
            page.rename_scene(id, window, cx);
        },
    ))
    .item(item("Duplicate", "", |page, id, _, _, cx| {
        page.duplicate_scene(id, cx);
    }))
    .separator()
    .item(
        item(
            "Move left",
            builtin_keys::MOVE_SCENE_LEFT.keys,
            |page, id, at, _, cx| {
                page.move_scene(id, at.saturating_sub(1), cx);
            },
        )
        .disabled(index == 0),
    )
    .item(
        item(
            "Move right",
            builtin_keys::MOVE_SCENE_RIGHT.keys,
            |page, id, at, _, cx| {
                page.move_scene(id, at + 1, cx);
            },
        )
        .disabled(index + 1 >= count),
    )
    .separator()
    .item(
        item("Delete", "Delete", |page, id, _, _, cx| {
            page.delete_scene(id, cx);
        })
        .danger()
        .disabled(count < 2),
    )
}

/// What the next recording will have, and whether that is nothing. `apart` is how many separate files
/// are chosen and whether everyone in a call gets some, if there are to be any.
fn plan(has_program: bool, apart: Option<(usize, bool)>) -> (String, bool) {
    let files = apart.map(|(files, has_call)| {
        let chosen = (files > 0).then(|| count(files, "separate file"));
        let call = has_call.then(|| "everyone in a call".to_owned());
        chosen.into_iter().chain(call).collect::<Vec<_>>()
    });
    let what = match (has_program, files.as_deref()) {
        (true, None) => "Records the scene".to_owned(),
        (true, Some([])) => {
            "Records the scene. No separate files are chosen under Output".to_owned()
        }
        (true, Some([one])) => format!("Records the scene and {one}"),
        (true, Some(files)) => format!("Records the scene, {}", files.join(" and ")),
        (false, None) => "Nothing is set to be recorded".to_owned(),
        (false, Some([])) => "No separate files are chosen under Output".to_owned(),
        (false, Some(files)) => format!("Records {}", files.join(" and ")),
    };
    (
        what,
        !has_program && files.is_none_or(|files| files.is_empty()),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_plan_names_what_is_recorded() {
        let text = |program, apart| super::plan(program, apart).0;
        assert_eq!(text(true, None), "Records the scene");
        assert_eq!(
            text(true, Some((0, true))),
            "Records the scene and everyone in a call"
        );
        assert_eq!(
            text(true, Some((1, true))),
            "Records the scene, 1 separate file and everyone in a call"
        );
        assert_eq!(text(false, Some((2, false))), "Records 2 separate files");
        assert!(!super::plan(false, Some((0, true))).1);
        assert!(super::plan(false, Some((0, false))).1);
        assert!(super::plan(false, None).1);
    }
}
