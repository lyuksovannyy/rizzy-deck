//! What a recording is made of and where it goes: the program, separate files, instant replay, the
//! encoder, the folder, and the virtual camera.

use super::RecorderPage;
use super::sources::is_voice;
use super::text::{
    avatar_hash, bytes, item_name, kind_icon, preference, preference_name, source_icon,
};
use super::widgets::{
    Titled as _, Tone, choice, commands, control_size, copy_button, field, hint, icon_button, line,
    note, section_line,
};
use crate::services::{Request, ServiceId, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ROW_INSET, SectionHeader, icon};
use deck_core::media::SourceId;
use deck_palette::open::Opener;
use deck_recorder::{
    Container, Encoder, EncoderPreference, IsoMedia, IsoSource, Person, Quality, SourceSpec,
    VideoCodec,
};
use deck_sunbird::protocol::{Participant, SourceType, parse_source_id, source_id};
use deck_vcam::{Availability, BackendInfo, BackendKind, Setup};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState, NumberInput};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::time::Duration;

/// How long a number rests before it counts, without Enter.
const SETTLE: Duration = Duration::from_millis(1200);
const REPLAY_SECONDS: std::ops::RangeInclusive<u32> = 5..=3600;

/// What the panel has found out, and its widgets.
pub struct OutputPanel {
    /// The encoders that work, by codec, as soon as they were tried.
    encoders: HashMap<VideoCodec, Result<Vec<Encoder>, String>>,
    is_trying: Option<VideoCodec>,
    cameras: Vec<BackendInfo>,
    /// The virtual camera is being turned on or off.
    is_switching: bool,
    /// The camera component is being registered.
    is_registering: bool,
    replay_seconds: Entity<InputState>,
    /// The list of separate files is open in place of the panel.
    pub is_choosing: bool,
    /// What was chosen when the list was opened. It stays at the top, so that nothing jumps.
    chosen: Vec<IsoSource>,
    settling: Option<Task<()>>,
    choose_button: FocusHandle,
    files_list: FocusHandle,
    /// The other ways to a virtual camera are unfolded.
    shows_ways: bool,
    /// Somebody looks for ffmpeg right now.
    pub is_checking: bool,
}

/// Something that can be recorded into a file of its own.
#[derive(Clone)]
struct Candidate {
    source: IsoSource,
    icon: &'static str,
    /// It is not there now, but was chosen before.
    is_missing: bool,
}

impl OutputPanel {
    /// Whether the list of separate files is open.
    pub(super) fn is_choosing(&self) -> bool {
        self.is_choosing
    }

    pub(super) fn files_focus(&self) -> FocusHandle {
        self.files_list.clone()
    }

    pub fn new(window: &mut Window, cx: &mut Context<RecorderPage>) -> Self {
        let (min, max) = (*REPLAY_SECONDS.start(), *REPLAY_SECONDS.end());
        let replay_seconds = cx.new(|cx| {
            InputState::new(window, cx)
                .min(f64::from(min))
                .max(f64::from(max))
                .step(5.0)
        });
        cx.subscribe(&replay_seconds, |page, field, event, cx| match event {
            // The arrow buttons change it while the field does not have the keyboard, and typing is
            // only done with Enter or by leaving.
            InputEvent::Blur | InputEvent::PressEnter { .. } => page.set_replay_length(&field, cx),
            InputEvent::Change => {
                let page_field = field.clone();
                page.output.settling = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SETTLE).await;
                    // Fails when the page is gone.
                    let _ = this.update(cx, |page, cx| page.set_replay_length(&page_field, cx));
                }));
            }
            InputEvent::Focus => {}
        })
        .detach();
        Self {
            encoders: HashMap::new(),
            is_trying: None,
            cameras: Vec::new(),
            is_registering: false,
            is_switching: false,
            replay_seconds,
            is_choosing: false,
            chosen: Vec::new(),
            settling: None,
            choose_button: cx.focus_handle(),
            files_list: cx.focus_handle(),
            shows_ways: false,
            is_checking: false,
        }
    }
}

impl RecorderPage {
    /// Takes over the length that was typed, once it is a whole one.
    fn set_replay_length(&mut self, field: &Entity<InputState>, cx: &mut Context<Self>) {
        self.output.settling = None;
        let typed = field.read(cx).value().trim().parse::<u32>();
        if let Ok(seconds) = typed
            && REPLAY_SECONDS.contains(&seconds)
            && seconds != self.settings.replay_seconds
        {
            self.change_settings(|settings| settings.replay_seconds = seconds, cx);
        }
        cx.notify();
    }

    /// Looks for ffmpeg again, after the user has installed it.
    pub(super) fn check_ffmpeg(&mut self, cx: &mut Context<Self>) {
        self.output.is_checking = true;
        let recorder = self.services.recorder.clone();
        let done = cx.background_spawn(async move { recorder.check_ffmpeg() });
        cx.spawn(async move |this, cx| {
            done.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.output.is_checking = false;
                this.follow_problems(cx);
                if this.lacks_ffmpeg() {
                    this.services.notify.error(
                        "ffmpeg still does not work",
                        "If it was installed a moment ago, restart rizzy-deck.",
                    );
                } else {
                    this.output.encoders.clear();
                    this.look_for_encoders(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn choose_ffmpeg(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use this ffmpeg".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        let path = path.to_string_lossy().into_owned();
                        this.change_settings(|settings| settings.ffmpeg_path = path, cx);
                        this.check_ffmpeg(cx);
                    }
                }
                Ok(Err(error)) => {
                    let notify = &this.services.notify;
                    notify.error("The file dialog could not be opened", error);
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Tries the encoders of the codec in the background, once.
    pub(super) fn look_for_encoders(&mut self, cx: &mut Context<Self>) {
        let codec = self.settings.codec;
        let is_known = matches!(self.output.encoders.get(&codec), Some(Ok(_)));
        if is_known || self.output.is_trying == Some(codec) || self.tab != super::Tab::Output {
            return;
        }
        let Ok(recorder) = &self.recorder else { return };
        self.output.is_trying = Some(codec);
        let reply = recorder.encoders(codec);
        let found = cx.background_spawn(async move { reply.wait() });
        cx.spawn(async move |this, cx| {
            let found = found.await.map_err(|error| error.to_string());
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.output.encoders.insert(codec, found);
                if this.output.is_trying == Some(codec) {
                    this.output.is_trying = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Looks which virtual cameras this computer can have.
    pub(super) fn look_for_cameras(&mut self, cx: &mut Context<Self>) {
        if !self.is_shown || self.tab != super::Tab::Output {
            return;
        }
        let camera = self.services.camera.clone();
        let found = cx.background_spawn(async move { camera.backends() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                this.output.cameras = found;
                cx.notify();
            });
        })
        .detach();
    }

    fn switch_camera(&mut self, on: bool, cx: &mut Context<Self>) {
        let camera = self.services.camera.clone();
        self.output.is_switching = true;
        let done = cx.background_spawn(async move {
            if on {
                camera.start().map_err(|error| error.to_string())
            } else {
                camera.stop();
                Ok(())
            }
        });
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                this.output.is_switching = false;
                if let Err(error) = result {
                    let notify = &this.services.notify;
                    notify.error("The virtual camera did not start", error);
                }
                this.look_for_cameras(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Has the camera component registered, which Windows asks the user about.
    fn register_camera(&mut self, cx: &mut Context<Self>) {
        let camera = self.services.camera.clone();
        self.output.is_registering = true;
        let done = cx.background_spawn(async move { camera.register() });
        cx.spawn(async move |this, cx| {
            let result = done.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| {
                this.output.is_registering = false;
                if let Err(error) = result {
                    let notify = &this.services.notify;
                    notify.error("The camera was not registered", error);
                }
                this.look_for_cameras(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// What a way to a virtual camera needs.
    fn render_way(&self, way: &BackendInfo, tone: Tone, cx: &mut Context<Self>) -> AnyElement {
        let Availability::Unavailable { reason, setup } = &way.availability else {
            return div().into_any_element();
        };
        let name = way.kind.title();
        let fix = setup.as_ref().map(|setup| setup.summary.clone().into());
        let steps = setup.as_ref().map(|setup| {
            // The others are set up outside of the program.
            let register = (way.kind == BackendKind::MediaFoundation).then(|| {
                Button::new("register-camera")
                    .outline()
                    .small()
                    .title("Register camera")
                    .loading(self.output.is_registering)
                    .disabled(self.output.is_registering)
                    .on_click(cx.listener(|this, _, _, cx| this.register_camera(cx)))
            });
            render_setup(setup, register, cx)
        });
        let id = SharedString::from(format!("camera-{name}"));
        note(id, tone, format!("{name}: {reason}"), fix, steps, cx)
    }

    pub(super) fn render_output(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Vec<AnyElement>) {
        if self.output.is_choosing {
            return self.render_files(cx);
        }
        let mut rows = self.render_modes(cx);
        rows.push(section_line(cx));
        rows.extend(self.render_replay(window, cx));
        rows.push(section_line(cx));
        rows.extend(self.render_format(cx));
        rows.push(section_line(cx));
        rows.extend(self.render_camera(cx));
        (None, rows)
    }

    fn render_modes(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = &self.settings;
        let mut rows = vec![
            SectionHeader::new("Record").into_any_element(),
            field(
                "Whole scene",
                Switch::new("record-program")
                    .checked(settings.record_program)
                    .accessibility_label("Record the whole scene")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.record_program = *on, cx);
                    })),
            ),
            hint("One video with everything on the canvas and the sound.", cx),
            field(
                "Separate files",
                Switch::new("record-sources")
                    .checked(settings.record_sources)
                    .accessibility_label("Record separate files")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.record_sources = *on, cx);
                    })),
            ),
            hint("A file for every source you choose, in its own size.", cx),
        ];
        if settings.record_sources || settings.replay_sources {
            let chosen: Vec<String> = self.setup.sources.iter().map(iso_title).collect();
            let (text, color) = if chosen.is_empty() {
                ("None chosen yet".to_owned(), cx.tokens().text_secondary)
            } else {
                (chosen.join(", "), cx.tokens().text)
            };
            let row = div()
                .id("separate-files")
                .role(Role::Group)
                .aria_label(format!("Files: {text}"))
                .test_support()
                .w_full()
                .min_h(u(32.0))
                .flex()
                .items_center()
                .gap(u(8.0))
                .px(u(ROW_INSET))
                .child(div().flex_none().child("Files"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_color(color)
                        .child(text),
                )
                .child(
                    Button::new("choose-files")
                        .outline()
                        .small()
                        .track_focus(&self.output.choose_button)
                        .title("Choose\u{2026}")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.output.is_choosing = true;
                            this.output.chosen = this.setup.sources.clone();
                            this.side_scroll.set_offset(Point::default());
                            let list = this.output.files_list.clone();
                            this.focus_on(&list, cx);
                        })),
                );
            rows.push(row.into_any_element());
        }
        rows
    }

    fn stop_choosing(&mut self, cx: &mut Context<Self>) {
        self.output.is_choosing = false;
        let button = self.output.choose_button.clone();
        self.focus_on(&button, cx);
    }

    /// Everything that can have a file of its own.
    fn render_files(&self, cx: &mut Context<Self>) -> (Option<AnyElement>, Vec<AnyElement>) {
        let is_first = |source: &IsoSource| {
            self.output
                .chosen
                .iter()
                .any(|other| same_media(other, source))
        };
        let (first, rest): (Vec<_>, Vec<_>) = self
            .candidates()
            .into_iter()
            .partition(|candidate| is_first(&candidate.source));
        let is_discord = |candidate: &Candidate| candidate.source.owner.is_some();
        let is_video =
            |candidate: &Candidate| matches!(candidate.source.media, IsoMedia::Video { .. });
        let (discord, own): (Vec<_>, Vec<_>) = rest.into_iter().partition(is_discord);
        let (video, sound): (Vec<_>, Vec<_>) = own.into_iter().partition(is_video);
        let mut rows = Vec::new();
        for (title, group) in [
            ("Chosen", first),
            ("Video", video),
            ("Discord", discord),
            ("Mixer", sound),
        ] {
            // Why nobody of the call is there.
            let problem = (title == "Discord" && self.is_tap_unsupported())
                .then(|| self.render_discord_problem(cx))
                .flatten();
            if group.is_empty() && problem.is_none() {
                continue;
            }
            rows.push(SectionHeader::new(title).into_any_element());
            rows.extend(problem);
            rows.extend(
                group
                    .into_iter()
                    .map(|candidate| self.render_candidate(candidate, cx)),
            );
        }
        let list = div()
            .id("files-list")
            .role(Role::Group)
            .aria_label("Separate files")
            .test_support()
            .track_focus(&self.output.files_list)
            .w_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.stop_choosing(cx);
                }
            }))
            .children(rows);
        let head = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(40.0))
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        icon_button("files-back", "arrow-left", "Back to the output", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.stop_choosing(cx))),
                    )
                    .child("Separate files"),
            )
            .child(line(cx));
        (Some(head.into_any_element()), vec![list.into_any_element()])
    }

    /// What the scenes show, who is in the call, and what the mixer has.
    fn candidates(&self) -> Vec<Candidate> {
        let mut found: Vec<Candidate> = Vec::new();
        let mut add = |source: IsoSource, icon| {
            let is_new = !found.iter().any(|other| same_media(&other.source, &source));
            if is_new {
                found.push(Candidate {
                    source,
                    icon,
                    is_missing: false,
                });
            }
        };
        for item in self.scenes.scenes.iter().flat_map(|scene| &scene.items) {
            // Still pictures need no recording, and those of a call come with their owners below.
            if matches!(
                item.source,
                SourceSpec::Display { .. }
                    | SourceSpec::Window { .. }
                    | SourceSpec::Camera { .. }
                    | SourceSpec::TestPattern { .. }
            ) {
                add(
                    IsoSource::video(item_name(item), item.source.clone()),
                    source_icon(&item.source),
                );
            }
        }
        let has_calls = !self.is_tap_unsupported();
        let people = self.people.iter().filter(|person| !person.is_self);
        for person in people.filter(|_| has_calls) {
            for candidate in of_person(person) {
                let icon = match &candidate.media {
                    IsoMedia::Video { source, .. } => source_icon(source),
                    IsoMedia::Audio { kind, .. } => kind_icon(*kind),
                };
                add(candidate, icon);
            }
        }
        let own = (self.people.iter())
            .find(|person| person.is_self)
            .map(person);
        for source in self.listed.iter().filter(|source| source.audio) {
            let info = &source.info;
            let mut iso = IsoSource::audio(&info.name, info.id.clone(), info.kind);
            if let Some((user, _)) = parse_source_id(info.id.as_str()) {
                // The user's own microphone; the others are there already.
                let own = own.clone().filter(|own| has_calls && own.user_id == user);
                let Some(own) = own else {
                    continue;
                };
                if !is_voice(info.id.as_str()) {
                    continue;
                }
                iso = iso.owned_by(own);
            }
            add(iso, kind_icon(info.kind));
        }
        for source in &self.setup.sources {
            if !found.iter().any(|other| same_media(&other.source, source)) {
                let icon = match &source.media {
                    IsoMedia::Video { source, .. } => source_icon(source),
                    IsoMedia::Audio { kind, .. } => kind_icon(*kind),
                };
                found.push(Candidate {
                    source: source.clone(),
                    icon,
                    is_missing: true,
                });
            }
        }
        found
    }

    /// The whole row is the check box.
    fn render_candidate(&self, candidate: Candidate, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let Candidate {
            source,
            icon: name,
            is_missing,
        } = candidate;
        let title = iso_title(&source);
        let mut chosen = self.setup.sources.iter();
        let is_on = chosen.any(|other| same_media(other, &source));
        let id = match &source.media {
            IsoMedia::Video { source, .. } => format!("iso-{source:?}"),
            IsoMedia::Audio { source, .. } => format!("iso-{source}"),
        };
        div()
            .id(SharedString::from(id))
            .role(Role::CheckBox)
            .aria_label(format!("Record {title} into its own file"))
            .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
            .test_support()
            .tab_index(0)
            .h(u(32.0))
            .w_full()
            .flex()
            .items_center()
            .gap(u(12.0))
            .px(u(ROW_INSET - 1.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .hover(|style| style.bg(tokens.hovered))
            .active(|style| style.bg(tokens.pressed))
            .child(icon(name, 16.0, tokens.text_secondary))
            .child(div().flex_1().min_w_0().truncate().child(if is_missing {
                format!("{title} (not here now)")
            } else {
                title
            }))
            .child(
                div()
                    .size(u(16.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .border_1()
                    .map(|this| {
                        if is_on {
                            this.border_color(tokens.accent)
                                .bg(tokens.accent)
                                .child(icon("check", 12.0, tokens.on_accent))
                        } else {
                            this.border_color(tokens.text_tertiary)
                        }
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let source = source.clone();
                let spec = match &source.media {
                    IsoMedia::Video { source, .. } if is_on => Some(source.clone()),
                    _ => None,
                };
                this.edit_setup(
                    |setup| {
                        setup.sources.retain(|other| !same_media(other, &source));
                        if !is_on {
                            setup.sources.push(source);
                        }
                    },
                    cx,
                );
                // The choice may have been kept only for this file.
                if let Some(spec) = spec {
                    this.forget_choice(&spec);
                }
            }))
            .into_any_element()
    }

    fn render_replay(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = &self.settings;
        let state = &self.state.replay;
        let field_state = &self.output.replay_seconds;
        let seconds = settings.replay_seconds.to_string();
        let is_typing = field_state.focus_handle(cx).is_focused(window);
        if !is_typing && field_state.read(cx).value() != seconds.as_str() {
            field_state.update(cx, |field, cx| field.set_value(seconds, window, cx));
        }
        let tokens = cx.tokens();
        let about = if state.active {
            format!(
                "Keeps the last {} s ready to save. It holds {} now.",
                settings.replay_seconds,
                bytes(state.bytes)
            )
        } else {
            "Keeps the last moments ready, so that you can save them after they happened.".into()
        };
        vec![
            SectionHeader::new("Instant replay").into_any_element(),
            field(
                "Keep a replay ready",
                Switch::new("replay")
                    .checked(state.active)
                    .accessibility_label("Keep a replay ready")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        if let Ok(recorder) = &this.recorder {
                            // A failure is told by the service.
                            if *on {
                                drop(recorder.start_replay());
                            } else {
                                drop(recorder.stop_replay());
                            }
                        }
                        cx.notify();
                    })),
            ),
            hint(about, cx),
            field(
                "Length",
                div().w(u(128.0)).child(
                    NumberInput::new(field_state)
                        .with_size(control_size(window))
                        .accessibility_label("Length of a replay in seconds")
                        .text_size(u(text::BODY))
                        .suffix(div().text_color(tokens.text_tertiary).child("s")),
                ),
            ),
            field(
                "Also separate files",
                Switch::new("replay-sources")
                    .checked(settings.replay_sources)
                    .accessibility_label("Keep separate files for the replay")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.replay_sources = *on, cx);
                    })),
            ),
            field(
                "Start with rizzy-deck",
                Switch::new("replay-on-start")
                    .checked(settings.replay_on_start)
                    .accessibility_label("Start the replay with rizzy-deck")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.replay_on_start = *on, cx);
                    })),
            ),
        ]
    }

    fn render_format(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        const QUALITIES: [(Quality, &str); 4] = [
            (Quality::Small, "Small files"),
            (Quality::Balanced, "Balanced"),
            (Quality::High, "High"),
            (Quality::Best, "Best"),
        ];
        let settings = &self.settings;
        let tokens = cx.tokens();
        let codecs = VideoCodec::ALL
            .map(|codec| (codec, codec.name().into()))
            .into();
        let containers = vec![
            (Container::Mkv, "MKV".into()),
            (Container::Mp4, "MP4".into()),
        ];
        let found = self.output.encoders.get(&settings.codec);
        let encoders = encoder_options(
            found.and_then(|found| found.as_ref().ok()),
            settings.encoder,
        );
        let note = match found {
            None => Some("Trying which encoders work\u{2026}".to_owned()),
            Some(Err(error)) => Some(format!("No encoder was found: {error}")),
            Some(Ok(list)) if list.is_empty() => Some(format!(
                "Nothing on this computer encodes {}. Choose another format.",
                settings.codec
            )),
            Some(Ok(list)) => {
                let is_there = settings.encoder == EncoderPreference::Auto
                    || list
                        .iter()
                        .any(|encoder| preference(encoder.backend) == settings.encoder);
                (!is_there).then(|| {
                    format!(
                        "{} does not work here. {} is used instead.",
                        preference_name(settings.encoder),
                        list[0]
                    )
                })
            }
        };
        let folder = settings.output_folder();
        let mut rows = vec![
            SectionHeader::new("Files").into_any_element(),
            field(
                "Video format",
                div()
                    .flex()
                    .gap(u(4.0))
                    .child(choice(
                        "codec",
                        "Video format",
                        codecs,
                        &settings.codec,
                        |page, codec, cx| {
                            page.change_settings(|settings| settings.codec = codec, cx);
                        },
                        cx,
                    ))
                    .child(choice(
                        "container",
                        "File type",
                        containers,
                        &settings.container,
                        |page, container, cx| {
                            page.change_settings(|settings| settings.container = container, cx);
                        },
                        cx,
                    )),
            ),
            field(
                "Encoder",
                choice(
                    "encoder",
                    "Encoder",
                    encoders,
                    &settings.encoder,
                    |page, encoder, cx| {
                        page.change_settings(|settings| settings.encoder = encoder, cx);
                    },
                    cx,
                ),
            ),
        ];
        rows.extend(note.map(|note| hint(note, cx)));
        rows.push(field(
            "Quality",
            choice(
                "quality",
                "Quality",
                QUALITIES
                    .map(|(quality, name)| (quality, name.into()))
                    .into(),
                &settings.quality,
                |page, quality, cx| {
                    page.change_settings(|settings| settings.quality = quality, cx);
                },
                cx,
            ),
        ));
        let shown = folder.display().to_string();
        rows.push(
            div()
                .flex()
                .flex_col()
                .gap(u(4.0))
                .px(u(ROW_INSET))
                .py(u(4.0))
                .child("Folder")
                .child(
                    div()
                        .id("output-folder")
                        .role(Role::Label)
                        .aria_label(shown.clone())
                        .test_support()
                        .w_full()
                        .truncate()
                        .text_color(tokens.text_secondary)
                        .child(shown),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(u(4.0))
                        .child(
                            Button::new("choose-folder")
                                .outline()
                                .small()
                                .title("Change\u{2026}")
                                .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
                        )
                        .child(
                            Button::new("open-folder")
                                .outline()
                                .small()
                                .title("Open")
                                .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                        )
                        .child(
                            Button::new("more-settings")
                                .outline()
                                .small()
                                .title("More settings")
                                .on_click(|_, _, cx| {
                                    let request =
                                        Request::OpenSetting(Some("recorder.name_template".into()));
                                    Services::global(cx).request(request);
                                }),
                        ),
                )
                .into_any_element(),
        );
        if let Some(free) = self.state.disk_free {
            rows.push(hint(format!("{} free", bytes(free)), cx));
        }
        rows
    }

    fn open_folder(&self, cx: &mut Context<Self>) {
        let folder = self.settings.output_folder();
        let open = move |opener: &dyn Opener| {
            std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
            let opened = opener.open_path(&folder);
            opened.map_err(|error| error.to_string())
        };
        self.hand_over("The folder could not be opened", open, cx);
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Record here".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        let path = path.to_string_lossy().into_owned();
                        this.change_settings(|settings| settings.output_dir = path, cx);
                    }
                }
                Ok(Err(error)) => {
                    let notify = &this.services.notify;
                    notify.error("The folder dialog could not be opened", error);
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    fn render_camera(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let camera = &self.services.camera;
        let is_on = camera.is_on();
        let is_switching = self.output.is_switching;
        let usable = self
            .output
            .cameras
            .iter()
            .find(|backend| backend.availability.is_available());
        let mut rows = vec![
            SectionHeader::new("Virtual camera").into_any_element(),
            field(
                "Use the scene as a camera",
                Switch::new("virtual-camera")
                    .checked(is_on)
                    .disabled(is_switching || (!is_on && usable.is_none()))
                    .accessibility_label("Use the scene as a camera")
                    .on_change(cx.listener(|this, on: &bool, _, cx| this.switch_camera(*on, cx))),
            ),
        ];
        let status = match (camera.status(), usable) {
            _ if is_switching => "Switching\u{2026}".to_owned(),
            (Ok(status), _) => {
                let watchers = match status.consumers {
                    Some(0) => "nobody watches".to_owned(),
                    Some(1) => "1 program watches".to_owned(),
                    Some(count) => format!("{count} programs watch"),
                    None => "on".to_owned(),
                };
                format!(
                    "\u{201c}{}\u{201d} through {}, {watchers}.",
                    status.device.name,
                    status.backend.title()
                )
            }
            (Err(_), Some(backend)) => format!(
                "Uses {}, seen by {}",
                backend.kind.title(),
                backend.kind.consumers()
            ),
            (Err(_), None) if self.output.cameras.is_empty() => {
                "Looking for a way to show it\u{2026}".to_owned()
            }
            (Err(_), None) => "This computer has no virtual camera yet.".to_owned(),
        };
        rows.push(
            div()
                .id("camera-status")
                .role(Role::Status)
                .aria_label(status.clone())
                .test_support()
                .child(hint(status, cx))
                .into_any_element(),
        );
        // Why it did not start, or ended.
        let is_known = |problem: &str| {
            self.output.cameras.iter().any(|backend| {
                matches!(&backend.availability, Availability::Unavailable { reason, .. }
                    if problem.contains(reason.trim_end_matches('.')))
            })
        };
        for problem in &self.problems {
            if problem.service != ServiceId::VirtualCamera || is_on || is_known(&problem.problem) {
                continue;
            }
            let id = SharedString::from(format!("camera-{}", problem.key));
            let (text, fix) = (problem.problem.clone(), problem.fix.clone().map(Into::into));
            rows.push(note(id, Tone::Problem, text, fix, None, cx));
        }
        let missing: Vec<&BackendInfo> = (self.output.cameras.iter())
            .filter(|backend| !backend.availability.is_available())
            .collect();
        let shows_ways = self.output.shows_ways;
        let has_one = is_on || usable.is_some();
        let hidden = if has_one {
            &missing[..]
        } else if let Some((best, others)) = missing.split_first() {
            // The first is the one that works with the most programs.
            rows.push(self.render_way(best, Tone::Problem, cx));
            others
        } else {
            &[]
        };
        if !hidden.is_empty() {
            let title = match hidden {
                [only] if has_one => format!(
                    "To use it in {}, set up {}",
                    only.kind.consumers(),
                    only.kind.title()
                ),
                _ => "Other ways".to_owned(),
            };
            let sign = if shows_ways {
                icon("chevron-down", 14.0, cx.tokens().text_secondary)
            } else {
                icon("chevron-right", 14.0, cx.tokens().text_secondary)
            };
            rows.push(
                div()
                    .px(u(ROW_INSET - 8.0))
                    .child(
                        div()
                            .id("other-ways")
                            .role(Role::Button)
                            .aria_label(title.clone())
                            .aria_expanded(shows_ways)
                            .test_support()
                            .tab_index(0)
                            .w_full()
                            .min_h(u(28.0))
                            .px(u(7.0))
                            .py(u(4.0))
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .rounded(px(radius::CONTROL))
                            .border_1()
                            .border_color(cx.tokens().accent.opacity(0.0))
                            .focus_visible(|style| style.border_color(cx.tokens().accent))
                            .hover(|style| style.bg(cx.tokens().hovered))
                            .active(|style| style.bg(cx.tokens().pressed))
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(cx.tokens().text_secondary)
                            .child(div().flex_1().min_w_0().child(title))
                            .child(sign)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.output.shows_ways = !this.output.shows_ways;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
            if shows_ways {
                rows.extend(hidden.iter().map(|way| {
                    let way = self.render_way(way, Tone::Info, cx);
                    div().pt(u(4.0)).child(way).into_any_element()
                }));
            }
        }
        rows
    }
}

/// The steps, and `button`, which does them.
fn render_setup(setup: &Setup, button: Option<Button>, cx: &App) -> AnyElement {
    let lines = setup.commands.iter().map(|line| line.clone().into());
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(u(8.0))
        .children(button)
        .when(!setup.commands.is_empty(), |this| {
            this.child(commands(lines, cx))
        })
        .child(copy_button(
            "copy-setup",
            "Copy the steps",
            setup.to_string(),
            cx,
        ))
        .into_any_element()
}

/// "Automatic (NVENC)", then what works, and what is set even if it does not.
fn encoder_options(
    found: Option<&Vec<Encoder>>,
    set: EncoderPreference,
) -> Vec<(EncoderPreference, SharedString)> {
    let best = found.and_then(|found| found.first());
    let auto = match best {
        Some(best) => format!("Automatic ({})", best.backend.name()),
        None => "Automatic".to_owned(),
    };
    let mut options = vec![(EncoderPreference::Auto, auto.into())];
    for encoder in found.into_iter().flatten() {
        let preference = preference(encoder.backend);
        if !options.iter().any(|(other, _)| *other == preference) {
            options.push((preference, encoder.backend.name().into()));
        }
    }
    if !options.iter().any(|(other, _)| *other == set) {
        options.push((set, preference_name(set).into()));
    }
    options
}

/// Whether two record the same source, whatever their names.
fn same_media(a: &IsoSource, b: &IsoSource) -> bool {
    match (&a.media, &b.media) {
        (IsoMedia::Video { source: a, .. }, IsoMedia::Video { source: b, .. }) => a == b,
        (IsoMedia::Audio { source: a, .. }, IsoMedia::Audio { source: b, .. }) => a == b,
        _ => false,
    }
}

/// Whether a separate file has this picture.
pub fn shows(file: &IsoSource, spec: &SourceSpec) -> bool {
    matches!(&file.media, IsoMedia::Video { source, .. } if source == spec)
}

fn iso_title(source: &IsoSource) -> String {
    let Some(owner) = &source.owner else {
        return source.name.clone();
    };
    let what = match &source.media {
        IsoMedia::Video {
            source: SourceSpec::DiscordCamera { .. },
            ..
        } => "camera",
        IsoMedia::Video { .. } => "stream",
        IsoMedia::Audio { .. } => "voice",
    };
    format!("{}\u{2019}s {what}", owner.name)
}

fn person(participant: &Participant) -> Person {
    Person {
        user_id: participant.user_id.clone(),
        name: participant.name.clone(),
        avatar: avatar_hash(&participant.avatar_url),
        is_self: participant.is_self,
    }
}

/// What can be recorded of somebody in the call.
fn of_person(participant: &Participant) -> Vec<IsoSource> {
    let id = &participant.user_id;
    let owner = person(participant);
    let sound = |kind| SourceId::from(source_id(id, kind));
    let mut sources = vec![IsoSource::audio(
        &participant.name,
        sound(SourceType::Voice),
        deck_core::media::SourceKind::DiscordUserAudio,
    )];
    if participant.camera {
        let user_id = id.clone();
        let spec = SourceSpec::DiscordCamera { user_id };
        sources.push(IsoSource::video(&participant.name, spec));
    }
    if participant.streaming {
        let user_id = id.clone();
        let spec = SourceSpec::DiscordStream { user_id };
        let video = IsoSource::video(&participant.name, spec);
        sources.push(video.with_audio(sound(SourceType::Stream)));
    }
    sources
        .into_iter()
        .map(|source| source.owned_by(owner.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_recorder::Backend;

    fn encoder(backend: Backend) -> Encoder {
        Encoder {
            backend,
            codec: VideoCodec::H264,
            device: None,
        }
    }

    #[test]
    fn offers_the_encoders_that_work_and_the_one_that_is_set() {
        let found = vec![
            encoder(Backend::Nvenc),
            encoder(Backend::Vaapi),
            encoder(Backend::Vaapi),
            encoder(Backend::Software),
        ];
        let titles = |set| -> Vec<String> {
            let options = encoder_options(Some(&found), set);
            options.iter().map(|(_, title)| title.to_string()).collect()
        };
        let all = ["Automatic (NVENC)", "NVENC", "VAAPI", "Software"];
        assert_eq!(titles(EncoderPreference::Auto), all);
        assert_eq!(titles(EncoderPreference::Qsv).last().unwrap(), "Quick Sync");
        assert_eq!(encoder_options(None, EncoderPreference::Auto).len(), 1);
    }

    #[test]
    fn a_person_has_a_file_for_everything_they_share() {
        let person = Participant {
            user_id: "42".into(),
            name: "Ann".into(),
            avatar_url: "https://cdn.discordapp.com/avatars/42/abc.png?size=128".into(),
            streaming: true,
            ..Participant::default()
        };
        let sources = of_person(&person);
        let titles: Vec<_> = sources.iter().map(iso_title).collect();
        assert_eq!(titles, ["Ann\u{2019}s voice", "Ann\u{2019}s stream"]);
        let IsoMedia::Video { audio, .. } = &sources[1].media else {
            panic!("a stream is a video");
        };
        assert_eq!(audio, &[SourceId::from("discord:42:stream")]);
        let owner = sources[0].owner.as_ref().unwrap();
        assert_eq!(owner.avatar.as_deref(), Some("abc"));
    }
}
