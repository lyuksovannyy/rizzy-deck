//! What a recording is made of and where it goes: the program, separate files, instant replay, the
//! encoder, the folder, and the virtual camera.

use super::RecorderPage;
use super::sources::is_voice;
use super::text::{
    avatar_hash, bytes, item_name, kind_icon, preference, preference_name, source_icon,
};
use super::widgets::{Titled as _, choice, control_size, field, hint, line, problem};
use crate::services::{Request, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ROW_INSET, SectionHeader, Segmented, icon};
use deck_core::media::SourceId;
use deck_recorder::{
    Container, Encoder, EncoderPreference, IsoMedia, IsoSource, Person, Quality, SourceSpec,
    VideoCodec,
};
use deck_sunbird::protocol::{Participant, SourceType, parse_source_id, source_id};
use deck_vcam::{Availability, BackendInfo};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, InputState, NumberInput};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

const REPLAY_SECONDS: std::ops::RangeInclusive<u32> = 5..=3600;

/// What the panel has found out, and its widgets.
pub struct OutputPanel {
    /// The encoders that work, by codec, as soon as they were tried.
    encoders: HashMap<VideoCodec, Result<Vec<Encoder>, String>>,
    is_trying: Option<VideoCodec>,
    cameras: Vec<BackendInfo>,
    /// The virtual camera is being turned on or off.
    is_switching: bool,
    replay_seconds: Entity<InputState>,
}

/// Something that can be recorded into a file of its own.
struct Candidate {
    source: IsoSource,
    icon: &'static str,
    /// It is not there now, but was chosen before.
    is_missing: bool,
}

impl OutputPanel {
    pub fn new(window: &mut Window, cx: &mut Context<RecorderPage>) -> Self {
        let (min, max) = (*REPLAY_SECONDS.start(), *REPLAY_SECONDS.end());
        let replay_seconds = cx.new(|cx| {
            InputState::new(window, cx)
                .min(f64::from(min))
                .max(f64::from(max))
                .step(5.0)
        });
        cx.subscribe(&replay_seconds, |page, field, event, cx| match event {
            InputEvent::Change => {
                let typed = field.read(cx).value().trim().parse::<u32>();
                if let Ok(seconds) = typed
                    && REPLAY_SECONDS.contains(&seconds)
                    && seconds != page.settings.replay_seconds
                {
                    page.change_settings(|settings| settings.replay_seconds = seconds, cx);
                }
            }
            InputEvent::Blur | InputEvent::PressEnter { .. } => cx.notify(),
            InputEvent::Focus => {}
        })
        .detach();
        Self {
            encoders: HashMap::new(),
            is_trying: None,
            cameras: Vec::new(),
            is_switching: false,
            replay_seconds,
        }
    }
}

impl RecorderPage {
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
                    // The panel says it as well, but the reason may be new.
                    log::warn!("the virtual camera does not start: {error}");
                }
                this.look_for_cameras(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_output(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .pb(u(12.0))
            .children(self.render_modes(cx))
            .child(section_line(cx))
            .children(self.render_replay(window, cx))
            .child(section_line(cx))
            .children(self.render_format(cx))
            .child(section_line(cx))
            .children(self.render_camera(cx))
            .into_any_element()
    }

    fn render_modes(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = &self.settings;
        let mut rows = vec![
            SectionHeader::new("Record").into_any_element(),
            field(
                "Program",
                Switch::new("record-program")
                    .checked(settings.record_program)
                    .accessibility_label("Record the program")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.record_program = *on, cx);
                    })),
            )
            .into_any_element(),
            hint("The canvas with the mix, as one video.", cx).into_any_element(),
            field(
                "Separate files",
                Switch::new("record-sources")
                    .checked(settings.record_sources)
                    .accessibility_label("Record separate files")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.record_sources = *on, cx);
                    })),
            )
            .into_any_element(),
            hint(
                "Every source you check gets a file of its own, in its own size.",
                cx,
            )
            .into_any_element(),
        ];
        let is_on = settings.record_sources || settings.replay_sources;
        if is_on {
            for (index, candidate) in self.candidates().into_iter().enumerate() {
                rows.push(self.render_candidate(index, candidate, cx));
            }
        }
        rows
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
        for person in self.people.iter().filter(|person| !person.is_self) {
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
                let Some(own) = own.clone().filter(|own| own.user_id == user) else {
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

    fn render_candidate(
        &self,
        index: usize,
        candidate: Candidate,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let Candidate {
            source,
            icon: name,
            is_missing,
        } = candidate;
        let title = iso_title(&source);
        let is_on = self
            .setup
            .sources
            .iter()
            .any(|chosen| same_media(chosen, &source));
        div()
            .h(u(28.0))
            .w_full()
            .flex()
            .items_center()
            .gap(u(8.0))
            .px(u(ROW_INSET))
            .child(icon(name, 14.0, tokens.text_tertiary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text_secondary)
                    .child(if is_missing {
                        format!("{title} (not here now)")
                    } else {
                        title.clone()
                    }),
            )
            .child(
                Checkbox::new(SharedString::from(format!("iso-{index}")))
                    .checked(is_on)
                    .accessibility_label(format!("Record {title} into its own file"))
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        let (on, source) = (*on, source.clone());
                        this.edit_setup(
                            |setup| {
                                setup.sources.retain(|other| !same_media(other, &source));
                                if on {
                                    setup.sources.push(source);
                                }
                            },
                            cx,
                        );
                    })),
            )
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
            )
            .into_any_element(),
            hint(about, cx).into_any_element(),
            field(
                "Length",
                div().w(u(128.0)).child(
                    NumberInput::new(field_state)
                        .with_size(control_size(window))
                        .accessibility_label("Length of a replay in seconds")
                        .text_size(u(text::BODY))
                        .suffix(div().text_color(tokens.text_tertiary).child("s")),
                ),
            )
            .into_any_element(),
            field(
                "Also separate files",
                Switch::new("replay-sources")
                    .checked(settings.replay_sources)
                    .accessibility_label("Keep separate files for the replay")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.replay_sources = *on, cx);
                    })),
            )
            .into_any_element(),
            field(
                "Start with rizzy-deck",
                Switch::new("replay-on-start")
                    .checked(settings.replay_on_start)
                    .accessibility_label("Start the replay with rizzy-deck")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.change_settings(|settings| settings.replay_on_start = *on, cx);
                    })),
            )
            .into_any_element(),
        ]
    }

    fn render_format(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        const QUALITIES: [Quality; 4] = [
            Quality::Small,
            Quality::Balanced,
            Quality::High,
            Quality::Best,
        ];
        let settings = &self.settings;
        let tokens = cx.tokens();
        let page = cx.entity();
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
            )
            .into_any_element(),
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
            )
            .into_any_element(),
        ];
        rows.extend(note.map(|note| hint(note, cx).into_any_element()));
        rows.push(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(u(4.0))
                .px(u(ROW_INSET))
                .py(u(4.0))
                .child("Quality")
                .child(
                    Segmented::new(
                        "quality",
                        "Quality",
                        ["Small", "Balanced", "High", "Best"].map(Into::into).into(),
                        QUALITIES
                            .iter()
                            .position(|quality| *quality == settings.quality),
                    )
                    .on_change(move |index, _, cx| {
                        page.update(cx, |page, cx| {
                            page.change_settings(
                                |settings| settings.quality = QUALITIES[index],
                                cx,
                            );
                        });
                    }),
                )
                .into_any_element(),
        );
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
                                .on_click(cx.listener(|this, _, _, _| this.open_folder())),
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
            rows.push(
                hint(format!("{} free", bytes(free)), cx)
                    .pt(u(4.0))
                    .into_any_element(),
            );
        }
        rows
    }

    fn open_folder(&self) {
        let folder = self.settings.output_folder();
        let opened = std::fs::create_dir_all(&folder)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                let opener = self.services.finder.opener();
                opener.open_path(&folder).map_err(|error| error.to_string())
            });
        if let Err(error) = opened {
            let notify = &self.services.notify;
            notify.error("The folder could not be opened", error);
        }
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
                "Show the program as a camera",
                Switch::new("virtual-camera")
                    .checked(is_on)
                    .disabled(is_switching || (!is_on && usable.is_none()))
                    .accessibility_label("Virtual camera")
                    .on_change(cx.listener(|this, on: &bool, _, cx| this.switch_camera(*on, cx))),
            )
            .into_any_element(),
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
        // What is missing for the best one that does not work, with the commands to run.
        for backend in &self.output.cameras {
            let Availability::Unavailable { reason, setup } = &backend.availability else {
                continue;
            };
            let title = format!("{}: {reason}", backend.kind.title());
            let fix = setup.as_ref().map(|setup| setup.summary.clone().into());
            let commands = setup.as_ref().map(ToString::to_string);
            let name = backend.kind.title();
            let copy = commands.clone().map(|commands| {
                Button::new("copy-setup")
                    .outline()
                    .small()
                    .icon(icon("copy", 12.0, cx.tokens().text_secondary))
                    .title("Copy the steps")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(commands.clone()));
                    })
            });
            let steps = setup.as_ref().map(|setup| {
                let tokens = cx.tokens();
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(u(8.0))
                    .when(!setup.commands.is_empty(), |this| {
                        this.child(
                            div()
                                .w_full()
                                .p(u(8.0))
                                .rounded(px(radius::SMALL))
                                .bg(tokens.window)
                                .text_color(tokens.text)
                                .children(
                                    setup
                                        .commands
                                        .iter()
                                        .map(|command| div().w_full().child(command.clone())),
                                ),
                        )
                    })
                    .children(copy)
                    .into_any_element()
            });
            rows.push(
                div()
                    .px(u(8.0))
                    .pt(u(4.0))
                    .child(problem(
                        SharedString::from(format!("camera-{name}")),
                        title,
                        fix,
                        steps,
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        rows
    }
}

fn section_line(cx: &App) -> Div {
    div().pt(u(8.0)).child(line(cx))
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
