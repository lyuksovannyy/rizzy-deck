//! The frame around the canvas: the recording controls, the scenes, and where the panels go.

use super::stage::MARGIN;
use super::text::{bytes, clock, count, item_name};
use super::widgets::{Titled as _, choice, icon_button, line, problem};
use super::{RecorderPage, Tab, View};
use crate::services::{Request, ServiceId, Services};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, design_width, radius, text, u};
use crate::ui::{Segmented, icon};
use deck_recorder::{Phase, SceneId, SourceError};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The width of the page, in design pixels, below which the panel is under the canvas instead of
/// beside it.
const STACKED_BELOW: f32 = 640.0;
/// Below this the buttons in the header have no text, except for the main one.
pub const TIGHT_BELOW: f32 = 480.0;
const PANEL_WIDTH: f32 = 288.0;
/// Space around the canvas and between it and what follows.
const GAP: f32 = 12.0;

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
                .tooltip(format!("Save the last {length}"))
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
                .tooltip("Set a mark")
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
                .tooltip(title)
                .accessibility_label(title)
                .disabled(phase == Phase::Starting)
                .on_click(cx.listener(|this, _, _, _| this.toggle_pause()));
            controls.push(mark.into_any_element());
            controls.push(pause.into_any_element());
        }
        let is_idle = phase == Phase::Idle;
        let has_target = self.settings.record_program || self.settings.record_sources;
        let button = Button::new("record")
            .title(match (is_idle, is_tight) {
                (true, false) => "Start recording",
                (true, true) => "Record",
                (false, false) => "Stop recording",
                (false, true) => "Stop",
            })
            .accessibility_label(if is_idle {
                "Start recording"
            } else {
                "Stop recording"
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx)));
        controls.push(if is_idle {
            button
                .primary()
                .disabled(!has_target)
                .when(!has_target, |this| {
                    this.tooltip("Turn on the program or separate files under Output first")
                })
                .into_any_element()
        } else {
            button
                .outline()
                .icon(icon("square", 12.0, tokens.danger))
                .into_any_element()
        });
        controls
    }

    /// The row under the header: what is shown, and how the recording is doing.
    pub(super) fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.entity();
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(12.0))
            .gap_y(u(8.0))
            .child(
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
                }),
            )
            .child(self.render_status(cx))
    }

    fn render_status(&self, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let state = &self.state;
        let part = |text: String| div().flex_none().child(text);
        let mut spoken = Vec::new();
        let mut parts: Vec<AnyElement> = Vec::new();
        let mut add = |text: String, color: Hsla| {
            spoken.push(text.clone());
            parts.push(part(text).text_color(color).into_any_element());
        };
        let quiet = tokens.text_secondary;
        if state.phase == Phase::Idle {
            let mut what = Vec::new();
            if self.settings.record_program {
                what.push("the program".to_owned());
            }
            if self.settings.record_sources {
                what.push(match self.setup.sources.len() {
                    0 => "separate files, but none is chosen under Output".to_owned(),
                    chosen => count(chosen, "separate file"),
                });
            }
            add(
                match what.as_slice() {
                    [] => "Nothing is set to be recorded".to_owned(),
                    what => format!("Records {}", what.join(" and ")),
                },
                quiet,
            );
        } else {
            let phase = match state.phase {
                Phase::Starting => "Starting\u{2026}".to_owned(),
                Phase::Paused => format!("Paused at {}", clock(state.elapsed)),
                Phase::Recording | Phase::Idle => clock(state.elapsed),
            };
            add(phase, tokens.text);
            add(bytes(state.bytes_written), quiet);
            let dropped = state.dropped_frames;
            add(
                format!("{dropped} dropped"),
                if dropped > 0 { tokens.danger } else { quiet },
            );
            if let Some(encoder) = &state.encoder {
                add(encoder.clone(), quiet);
            }
            if state.marks > 0 {
                add(count(state.marks, "mark"), quiet);
            }
            if let Some(speed) = state.encoder_speed.filter(|speed| *speed < 0.97) {
                add(format!("Encoder at {:.0}%", speed * 100.0), tokens.danger);
            }
        }
        if state.finishing > 0 {
            add("Finishing files\u{2026}".into(), quiet);
        }
        if state.replay.active {
            add(format!("Replay {}", clock(state.replay.buffered)), quiet);
        }
        let dot = match state.phase {
            Phase::Idle => None,
            Phase::Recording => Some(tokens.danger),
            Phase::Starting | Phase::Paused => Some(tokens.text_tertiary),
        };
        div()
            .id("recorder-status")
            .role(Role::Status)
            .aria_label(spoken.join(", "))
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(12.0))
            .text_size(u(text::SMALL))
            .line_height(u(20.0))
            .children(dot.map(|color| div().size(u(8.0)).flex_none().rounded_full().bg(color)))
            .children(parts)
    }

    /// The canvas with everything around it.
    pub(super) fn render_studio(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = page_width(window);
        let is_stacked = width < STACKED_BELOW;
        let main_width = if is_stacked {
            width
        } else {
            width - PANEL_WIDTH - 1.0
        };
        self.size_stage(main_width, is_stacked, window, cx);
        let banners = self.render_banners(cx);
        let inspector = self.render_inspector(main_width, window, cx);
        let side = self.render_side(window, cx);
        let scenes = self.render_scenes(window, cx);
        let main = div()
            .flex()
            .flex_col()
            .w_full()
            .child(scenes)
            .child(line(cx))
            .children(banners)
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .py(u(GAP - MARGIN))
                    .child(self.stage.clone()),
            );
        if is_stacked {
            // One long column, with the panel right under the canvas.
            return div()
                .size_full()
                .relative()
                .child(
                    div()
                        .id("studio")
                        .test_support()
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.main_scroll)
                        .child(main)
                        .child(line(cx))
                        .child(side)
                        .child(line(cx))
                        .child(inspector),
                )
                .vertical_scrollbar(&self.main_scroll)
                .into_any_element();
        }
        div()
            .size_full()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .child(
                        div()
                            .id("studio")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.main_scroll)
                            .child(main)
                            .child(line(cx))
                            .child(inspector),
                    )
                    .vertical_scrollbar(&self.main_scroll),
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
                    .w(u(PANEL_WIDTH))
                    .h_full()
                    .flex_none()
                    .relative()
                    .child(
                        div()
                            .id("recorder-side")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.side_scroll)
                            .child(side),
                    )
                    .vertical_scrollbar(&self.side_scroll),
            )
            .into_any_element()
    }

    /// Fits the canvas into the width, and leaves room for the inspector below it.
    fn size_stage(&self, width: f32, is_stacked: bool, window: &Window, cx: &mut Context<Self>) {
        let shape = self.scene().map_or(16.0 / 9.0, |scene| {
            scene.canvas.width as f32 / scene.canvas.height as f32
        });
        let height = f32::from(window.viewport_size().height)
            / f32::from(window.viewport_size().width).max(1.0)
            * design_width(window);
        let most = height * if is_stacked { 0.7 } else { 0.52 };
        let across = (width - 2.0 * GAP).max(120.0);
        let size = if across / shape > most {
            (most * shape, most)
        } else {
            (across, across / shape)
        };
        self.stage.update(cx, |stage, _| stage.set_size(size));
    }

    /// What does not work right now.
    fn render_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut banners = Vec::new();
        let mut problems = self.services.diagnostics.of(ServiceId::Recorder);
        problems.extend(self.services.diagnostics.of(ServiceId::Capture));
        for diagnostic in problems {
            let id = SharedString::from(format!("problem-{}", diagnostic.key));
            let settings = (diagnostic.key == "ffmpeg").then(|| {
                Button::new("ffmpeg-settings")
                    .outline()
                    .small()
                    .title("Open recorder settings")
                    .on_click(|_, _, cx| {
                        Services::global(cx)
                            .request(Request::OpenSetting(Some("recorder.ffmpeg_path".into())));
                    })
                    .into_any_element()
            });
            let fix = diagnostic.fix.map(SharedString::from);
            banners.push(problem(id, diagnostic.problem, fix, settings, cx).into_any_element());
        }
        if self.is_format_deferred && self.is_recording() {
            let text = "This scene has another size or frame rate than the running recording.";
            let fix = "It is fitted into the old one until the recording ends.";
            banners.push(problem("deferred", text, Some(fix.into()), None, cx).into_any_element());
        }
        let failed = self.scene().and_then(|scene| {
            scene
                .items
                .iter()
                .filter(|item| item.visible)
                .find_map(|item| {
                    let error = self.statuses.get(&item.id)?.error.clone()?;
                    Some((item.clone(), error))
                })
        });
        if let Some((item, error)) = failed {
            let source = item.source.clone();
            let fix = match error {
                SourceError::Denied(_) => "It stays empty until you try again.",
                SourceError::Unsupported(_) => "Remove it, or use the scene on another computer.",
                SourceError::NotFound(_) | SourceError::Failed(_) => {
                    "It is tried again every few seconds."
                }
            };
            let retry = Button::new("retry-source")
                .outline()
                .small()
                .title("Try again")
                .on_click(cx.listener(move |this, _, _, _| {
                    if let Ok(recorder) = &this.recorder {
                        recorder.retry_source(&source);
                    }
                }))
                .into_any_element();
            let text = format!(
                "\u{201c}{}\u{201d} does not work: {error}",
                item_name(&item)
            );
            banners.push(
                problem("failed-source", text, Some(fix.into()), Some(retry), cx)
                    .into_any_element(),
            );
        }
        banners
            .into_iter()
            .map(|banner| div().px(u(GAP)).pt(u(8.0)).child(banner).into_any_element())
            .collect()
    }

    /// The scenes side by side, the active one marked.
    fn render_scenes(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let accent = tokens.accent;
        let count = self.scenes.scenes.len();
        let is_tight = page_width(window) < TIGHT_BELOW;
        let scenes = self.scenes.scenes.iter().enumerate().map(|(index, scene)| {
            if self.renaming.as_ref() == Some(&scene.id) {
                return div()
                    .w(u(140.0))
                    .flex_none()
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.finish_renaming(None, cx);
                            this.focus.focus(window, cx);
                        }
                    }))
                    .child(
                        Input::new(&self.scene_name)
                            .id("scene-name")
                            .aria_label("Name of the scene")
                            .small()
                            .text_size(u(text::BODY)),
                    )
                    .into_any_element();
            }
            let is_active = scene.id == self.scenes.active;
            let (id, on_click, on_drop) = (scene.id.clone(), scene.id.clone(), index);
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
            div()
                .id(SharedString::from(format!("scene-{}", scene.name)))
                .role(Role::Tab)
                .aria_label(name.clone())
                .aria_selected(is_active)
                .aria_position_in_set(index + 1)
                .aria_size_of_set(count)
                .test_support()
                .tab_index(0)
                .flex_none()
                .max_w(u(180.0))
                .h(u(28.0))
                .px(u(12.0))
                .flex()
                .items_center()
                .rounded(px(radius::CONTROL))
                .border_1()
                .border_color(tokens.accent.opacity(0.0))
                .focus_visible(|style| style.border_color(tokens.accent))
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
                    this.move_scene(&dragged.0, on_drop, cx);
                }))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.rename_scene(&on_click, window, cx);
                    } else {
                        this.switch_scene(&on_click, cx);
                    }
                }))
                .on_key_down(cx.listener({
                    let id = id.clone();
                    move |this, event: &KeyDownEvent, window, cx| {
                        let keys = &event.keystroke;
                        let alt = keys.modifiers.alt;
                        match keys.key.as_str() {
                            "left" if alt => this.move_scene(&id, index.saturating_sub(1), cx),
                            "right" if alt => this.move_scene(&id, index + 1, cx),
                            "left" => this.step_scene(-1, cx),
                            "right" => this.step_scene(1, cx),
                            "f2" => this.rename_scene(&id, window, cx),
                            "delete" => this.ask_to_delete_scene(&id, window, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }
                }))
                .child(div().truncate().child(name))
                .context_menu(move |menu, _, _| scene_menu(menu, &page, &id, index, count))
                .into_any_element()
        });
        let page = cx.weak_entity();
        let active = self.scenes.active.clone();
        let at = self
            .scenes
            .scenes
            .iter()
            .position(|scene| scene.id == active);
        div()
            .w_full()
            .h(u(44.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .px(u(8.0))
            .child(
                div()
                    .id("scenes")
                    .role(Role::TabList)
                    .aria_label("Scenes")
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(u(2.0))
                    .overflow_x_scroll()
                    .children(scenes),
            )
            .child(
                icon_button("add-scene", "plus", "Add a scene", cx)
                    .on_click(cx.listener(|this, _, window, cx| this.add_scene(window, cx))),
            )
            .child(
                icon_button("scene-menu", "ellipsis", "More for this scene", cx).dropdown_menu(
                    move |menu, _, _| match at {
                        Some(at) => scene_menu(menu, &page, &active, at, count),
                        None => menu,
                    },
                ),
            )
            .child(div().flex_1())
            .when(!is_tight, |this| this.child(self.render_transition(cx)))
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

    /// The panel with the sources, the sound or the output.
    fn render_side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        const TABS: [(Tab, &str); 3] = [
            (Tab::Sources, "Sources"),
            (Tab::Audio, "Audio"),
            (Tab::Output, "Output"),
        ];
        let content = match self.tab {
            Tab::Sources => self.render_sources(cx),
            Tab::Audio => self.render_audio(window, cx),
            Tab::Output => self.render_output(window, cx),
        };
        let page = cx.entity();
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div().h(u(44.0)).flex().items_center().px(u(8.0)).child(
                    Segmented::new(
                        "recorder-tab",
                        "Panel",
                        TABS.map(|(_, title)| title.into()).into(),
                        TABS.iter().position(|(tab, _)| *tab == self.tab),
                    )
                    .on_change(move |index, _, cx| {
                        page.update(cx, |page, cx| page.open_tab(TABS[index].0, cx));
                    }),
                ),
            )
            .child(line(cx))
            .child(content)
            .into_any_element()
    }

    pub(super) fn mark(&self) {
        if let Ok(recorder) = &self.recorder
            && self.is_recording()
        {
            drop(recorder.mark(None));
        }
    }

    fn toggle_pause(&self) {
        if let Ok(recorder) = &self.recorder {
            drop(recorder.toggle_pause());
        }
    }

    fn save_replay(&self) {
        if let Ok(recorder) = &self.recorder {
            drop(recorder.save_replay(None));
        }
    }

    /// Deletes a scene, after a question if there is something in it.
    fn ask_to_delete_scene(&mut self, id: &SceneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scene) = self.scenes.scene(id) else {
            return;
        };
        if self.scenes.scenes.len() < 2 {
            return;
        }
        if scene.items.is_empty() {
            self.delete_scene(id, cx);
            return;
        }
        let title = format!("Delete \u{201c}{}\u{201d}?", scene.name);
        let what = count(scene.items.len(), "source");
        let (page, id) = (cx.weak_entity(), id.clone());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (page, id) = (page.clone(), id.clone());
            alert
                .title(title.clone())
                .description(format!(
                    "The scene and its {what} are removed. Recordings stay."
                ))
                .confirm()
                .ok_text("Delete scene")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    // Fails when the window is closing.
                    let _ = page.update(cx, |page, cx| page.delete_scene(&id, cx));
                    true
                })
        });
    }
}

fn scene_menu(
    menu: PopupMenu,
    page: &WeakEntity<RecorderPage>,
    id: &SceneId,
    index: usize,
    count: usize,
) -> PopupMenu {
    let item = |title: &'static str,
                run: fn(
        &mut RecorderPage,
        &SceneId,
        usize,
        &mut Window,
        &mut Context<RecorderPage>,
    )| {
        let (page, id) = (page.clone(), id.clone());
        PopupMenuItem::new(title).on_click(move |_, window, cx| {
            // Fails when the window is closing.
            let _ = page.update(cx, |page, cx| run(page, &id, index, window, cx));
        })
    };
    menu.item(item("Rename\u{2026}", |page, id, _, window, cx| {
        page.rename_scene(id, window, cx);
    }))
    .item(item("Duplicate", |page, id, _, _, cx| {
        page.duplicate_scene(id, cx);
    }))
    .separator()
    .item(
        item("Move left", |page, id, at, _, cx| {
            page.move_scene(id, at.saturating_sub(1), cx);
        })
        .disabled(index == 0),
    )
    .item(
        item("Move right", |page, id, at, _, cx| {
            page.move_scene(id, at + 1, cx);
        })
        .disabled(index + 1 >= count),
    )
    .separator()
    .item(
        item("Delete\u{2026}", |page, id, _, window, cx| {
            page.ask_to_delete_scene(id, window, cx);
        })
        .danger()
        .disabled(count < 2),
    )
}
