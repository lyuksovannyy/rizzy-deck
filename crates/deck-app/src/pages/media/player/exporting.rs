//! Making one file of a recording: the only thing that can be done with a recording that is edited. Nothing is ever
//! written into the recording for it.
//!
//! What is in the file is what is played: the videos that are turned on, laid out as they are, and all sounds mixed, with
//! the changes to them while they are edited. A version that is watched is exported as it is.

use super::keys::{Press, hint};
use super::{RecordingPlayer, Status};
use crate::pages::recorder::text::clock;
use crate::pages::recorder::widgets::{Titled as _, choice};
use crate::services::Services;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::number;
use deck_recorder::takes::{
    Edit, FileSettings, FilmFormat, FilmSave, FilmSupport, film_rate, film_size, film_tiles,
};
use deck_recorder::{CanvasSize, FrameRate, Quality, RecorderSettings, VideoCodec};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// What it is called on the button, in every menu, and in what is said about it.
pub(in super::super) const EXPORT: &str = "Export\u{2026}";
/// The rates to choose from beside that of the recording.
const RATES: [FrameRate; 6] = [
    FrameRate::whole(24),
    FrameRate::whole(25),
    FrameRate::FPS_30,
    FrameRate::whole(50),
    FrameRate::FPS_60,
    FrameRate::whole(120),
];
const QUALITIES: [(Quality, &str); 4] = [
    (Quality::Small, "Small file"),
    (Quality::Balanced, "Balanced"),
    (Quality::High, "High"),
    (Quality::Best, "Best"),
];

/// "60", "29.97".
fn rate_words(rate: FrameRate) -> String {
    number((rate.as_f64() * 100.0).round() / 100.0)
}

impl RecordingPlayer {
    /// Why it cannot be exported, also not once the recording is read.
    pub fn why_not_export(&self) -> Option<&'static str> {
        self.has_failed().then_some("It cannot be played")
    }

    /// Why it is impossible now.
    fn why_not_now(&self) -> Option<&'static str> {
        let is_open = self.original.is_some() && self.status == Status::Ready;
        let not_open = || (!is_open).then_some("The recording is not open yet");
        self.why_not_export()
            .or_else(not_open)
            .or_else(|| self.why_nothing_is_in_it())
    }

    fn why_nothing_is_in_it(&self) -> Option<&'static str> {
        let (take, edit) = self.exported()?;
        if !take.tiles.is_empty() {
            let is_empty = film_tiles(&take, &edit, &self.view).is_empty();
            return is_empty.then_some("Turn a video on first");
        }
        let is_heard = take
            .sounds
            .iter()
            .any(|sound| self.is_heard(sound) && edit.is_kept(&sound.id, sound.in_tile.as_deref()));
        (!is_heard).then_some("Turn a sound on first")
    }

    /// Says why what was asked for is not done.
    pub(super) fn refuse_export(&self) {
        let why = self.why_not_now().unwrap_or("Try again");
        let notify = &self.services.notify;
        notify.error("Not exported", format!("{why}."));
    }

    /// What is exported: what is played, and the changes to it.
    fn exported(&self) -> Option<(Arc<deck_recorder::takes::Take>, Edit)> {
        match self.is_editing() {
            // An edit counts from the recording, also that of a version.
            true => Some((self.original.clone()?, self.edit.clone())),
            false => Some((self.take.clone()?, Edit::default())),
        }
    }

    /// Asks what it becomes and where it goes. False if it is impossible now.
    pub(super) fn ask_to_export(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.why_not_now().is_some() {
            return false;
        }
        let Some((take, edit)) = self.exported() else {
            return false;
        };
        let mut name = self.folder_name();
        if let Some(version) = self.version() {
            name = format!("{name} {}", self.title_of(version));
        }
        if self.is_editing() && self.is_changed() {
            name.push_str(" edited");
        }
        let output: RecorderSettings = self.services.settings.get();
        let folder = self.settings.save_folder.clone();
        let folder = folder.filter(|folder| folder.is_dir()).or_else(|| {
            // Beside the recordings, and not among them.
            Some(output.output_folder().parent()?.to_owned())
        });
        let folder = folder.unwrap_or_else(|| std::env::home_dir().unwrap_or_default());
        let usual = (self.settings.layout, self.settings.custom.as_ref());
        let has_pictures = !take.tiles.is_empty();
        let tiles = film_tiles(&take, &edit, &self.view);
        let own_rate = film_rate(&take, &tiles);
        let choice = self.settings.export.clone();
        let range = edit.range(take.length);
        let mut notes = Vec::new();
        if !self.is_editing() && self.has_leftover() {
            notes.push("Your changes are not in it. Go on editing to export them.");
        }
        if self.solo.is_some() && tiles.len() > 1 {
            notes.push("It has all videos that are turned on.");
        }
        let form = cx.new(|cx| ExportForm {
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            folder,
            has_pictures,
            size: film_size(&take, &edit, &self.view, usual),
            length: range.end - range.start,
            own_rate,
            rate: own_rate,
            format: match has_pictures {
                true => choice.film,
                false => FilmFormat::Sound(choice.sound),
            },
            codec: choice.codec.unwrap_or(output.codec),
            quality: choice.quality.unwrap_or(output.quality),
            support: None,
            notes,
            problem: None,
        });
        form.update(cx, |_, cx| ExportForm::look(&self.services, cx));
        let (player, focused) = (cx.weak_entity(), Cell::new(false));
        window.open_alert_dialog(cx, move |dialog, window, cx| {
            if !focused.replace(true) {
                let name = form.read(cx).name.clone();
                name.update(cx, |name, cx| {
                    name.focus(window, cx);
                    name.select_all(window, cx);
                });
            }
            let (player, asked) = (player.clone(), form.clone());
            dialog
                .title("Export")
                .confirm()
                .ok_text("Export")
                .cancel_text("Cancel")
                .child(form.clone())
                .on_ok(move |_, _, cx| {
                    let Some(answer) = asked.update(cx, ExportForm::answer) else {
                        return false;
                    };
                    // Fails when the player is gone, and then there is nothing to export.
                    let _ = player.update(cx, |player, cx| player.export(answer, cx));
                    true
                })
        });
        true
    }

    fn export(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Answer {
            folder,
            name,
            format,
            codec,
            quality,
            rate,
        } = answer;
        self.settings.save_folder = Some(folder.clone());
        let choice = &mut self.settings.export;
        match format {
            FilmFormat::Sound(sound) => choice.sound = sound,
            film => {
                choice.film = film;
                (choice.codec, choice.quality) = (Some(codec), Some(quality));
            }
        }
        self.unsaved.settings = true;
        let (Some(store), Some((take, edit))) = (self.store.clone(), self.exported()) else {
            return;
        };
        self.is_used = true;
        self.save();
        let output: RecorderSettings = self.services.settings.get();
        let mut settings = FileSettings::from(&output);
        (settings.video.codec, settings.video.quality) = (codec, quality);
        let job = FilmSave {
            store,
            take,
            edit: Arc::new(edit),
            view: self.view.clone(),
            usual: (self.settings.layout, self.settings.custom.clone()),
            format,
            rate,
            settings,
        };
        let title = format!("\u{201c}{name}\u{201d}");
        self.services.playback.export(title, job, folder, name);
        cx.emit(super::PlayerRequest::Changed);
        cx.notify();
    }

    /// The one button beside Undo and Redo.
    pub(super) fn render_export_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let why_not = self.why_not_now();
        let tooltip = match why_not {
            Some(why_not) => why_not.to_owned(),
            None => hint(
                "Makes one file. The recording stays as it is",
                Press::SaveVersion,
                cx,
            ),
        };
        Button::new("export")
            .primary()
            .small()
            .title(EXPORT)
            .disabled(why_not.is_some())
            .tooltip(tooltip)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    this.focus.focus(window, cx);
                }
                this.ask_to_export(window, cx);
            }))
            .into_any_element()
    }
}

struct Answer {
    folder: PathBuf,
    name: String,
    format: FilmFormat,
    codec: VideoCodec,
    quality: Quality,
    rate: FrameRate,
}

/// The question what an export becomes.
struct ExportForm {
    name: Entity<InputState>,
    folder: PathBuf,
    has_pictures: bool,
    /// Of its pictures.
    size: Option<CanvasSize>,
    length: Duration,
    own_rate: FrameRate,
    rate: FrameRate,
    format: FilmFormat,
    codec: VideoCodec,
    quality: Quality,
    /// What can be written here, once it is known, or why nothing can.
    support: Option<Result<FilmSupport, String>>,
    notes: Vec<&'static str>,
    problem: Option<SharedString>,
}

impl ExportForm {
    /// Finds out which encoders work, which takes a moment the first time.
    fn look(services: &Services, cx: &mut Context<Self>) {
        let playback = services.playback.clone();
        let found = cx.background_spawn(async move {
            let support = playback.film_support();
            support.map_err(|error| crate::services::sentence(&error.to_string()))
        });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            // Fails when the question is gone.
            let _ = this.update(cx, |this, cx| {
                this.support = Some(found);
                this.settle();
                cx.notify();
            });
        })
        .detach();
    }

    fn known(&self) -> Option<&FilmSupport> {
        self.support.as_ref()?.as_ref().ok()
    }

    /// The formats to choose from: only those that can really be written, once that is known.
    fn formats(&self) -> Vec<FilmFormat> {
        match (self.known(), self.has_pictures) {
            (Some(support), has_pictures) => support.formats(has_pictures),
            (None, true) => FilmFormat::FILMS.into(),
            (None, false) => FilmFormat::SOUNDS.into(),
        }
    }

    fn codecs(&self) -> Vec<VideoCodec> {
        match self.known() {
            Some(support) => support.codecs_of(self.format),
            None => self.format.codecs().into(),
        }
    }

    /// Takes something that can be written if what is chosen cannot.
    fn settle(&mut self) {
        let formats = self.formats();
        if !formats.contains(&self.format)
            && let Some(first) = formats.first()
        {
            self.format = *first;
        }
        let codecs = self.codecs();
        if !codecs.contains(&self.codec)
            && let Some(first) = codecs.first()
        {
            self.codec = *first;
        }
    }

    /// Everything, if it is there.
    fn answer(&mut self, cx: &mut Context<Self>) -> Option<Answer> {
        let name = self.name.read(cx).value().trim().to_owned();
        let problem = if name.is_empty() {
            Some("Give it a name.".into())
        } else if !self.folder.is_dir() {
            Some("This folder is not there.".into())
        } else if let Some(Err(error)) = &self.support {
            Some(SharedString::from(error.clone()))
        } else if self.formats().is_empty() {
            Some("Nothing on this computer can encode it.".into())
        } else {
            None
        };
        let is_fine = problem.is_none();
        self.problem = problem;
        cx.notify();
        is_fine.then(|| Answer {
            folder: self.folder.clone(),
            name,
            format: self.format,
            codec: self.codec,
            quality: self.quality,
            rate: self.rate,
        })
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Export here".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = match answer.await {
                Ok(Ok(Some(mut folders))) => folders.pop(),
                Ok(Err(error)) => {
                    let problem = format!("The folders cannot be shown: {error}");
                    // Fails when the question is gone.
                    let _ = this.update(cx, |this, cx| {
                        this.problem = Some(problem.into());
                        cx.notify();
                    });
                    None
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => None,
            };
            if let Some(folder) = chosen {
                let _ = this.update(cx, |this, cx| {
                    (this.folder, this.problem) = (folder, None);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The rates to choose from, that of the recording first.
    fn rates(&self) -> Vec<(FrameRate, SharedString)> {
        let own = self.own_rate;
        let first = format!("{} fps, as recorded", rate_words(own));
        let others = RATES.into_iter().filter(|rate| *rate != own);
        let others = others.map(|rate| (rate, format!("{} fps", rate_words(rate)).into()));
        [(own, first.into())].into_iter().chain(others).collect()
    }

    /// What it becomes: "1920 × 1080, 0:08".
    fn about(&self) -> String {
        let length = clock(self.length);
        match self.size {
            Some(CanvasSize { width, height }) => format!("{width} \u{d7} {height}, {length}"),
            None => length,
        }
    }
}

impl Render for ExportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let (secondary, danger, raised) = (tokens.text_secondary, tokens.danger, tokens.raised);
        let folder = SharedString::from(self.folder.display().to_string());
        let small = |words: SharedString, color: Hsla| {
            div()
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(color)
                .child(words)
        };
        let row = |name: &'static str, controls: Vec<AnyElement>| {
            let name = div()
                .w(u(80.0))
                .flex_none()
                .text_color(secondary)
                .child(name);
            let controls = div().flex().flex_wrap().gap(u(4.0)).children(controls);
            div()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(name)
                .child(controls)
        };
        let formats = self.formats().into_iter();
        let formats = formats.map(|format| (format, format.name().into()));
        let format = choice(
            "export-format",
            "Format",
            formats.collect(),
            &self.format,
            |form: &mut Self, format, cx| {
                form.format = format;
                form.settle();
                cx.notify();
            },
            cx,
        );
        let codecs = self.codecs().into_iter();
        let codecs: Vec<_> = codecs.map(|codec| (codec, codec.name().into())).collect();
        let codec = self.has_pictures.then(|| {
            choice(
                "export-codec",
                "Video format",
                codecs,
                &self.codec,
                |form: &mut Self, codec, cx| {
                    form.codec = codec;
                    cx.notify();
                },
                cx,
            )
        });
        let pictures = self.has_pictures.then(|| {
            let rate = choice(
                "export-rate",
                "Frame rate",
                self.rates(),
                &self.rate,
                |form: &mut Self, rate, cx| {
                    form.rate = rate;
                    cx.notify();
                },
                cx,
            );
            let qualities = QUALITIES.map(|(quality, name)| (quality, name.into()));
            let quality = choice(
                "export-quality",
                "Quality",
                qualities.into(),
                &self.quality,
                |form: &mut Self, quality, cx| {
                    form.quality = quality;
                    cx.notify();
                },
                cx,
            );
            [row("Frame rate", vec![rate]), row("Quality", vec![quality])]
        });
        let state = match &self.support {
            None => Some("Trying which encoders work\u{2026}".to_owned()),
            Some(Err(error)) => Some(error.clone()),
            Some(Ok(_)) => None,
        };
        div()
            .id("export-form")
            .role(Role::Group)
            .aria_label("What it becomes")
            .test_support()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .child(
                Input::new(&self.name)
                    .id("export-name")
                    .aria_label("Name")
                    .text_size(u(text::BODY)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(u(28.0))
                            .px(u(8.0))
                            .rounded(px(radius::CONTROL))
                            .bg(raised)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .line_height(u(28.0))
                            .child(folder),
                    )
                    .child(
                        Button::new("choose-folder")
                            .outline()
                            .small()
                            .title("Choose folder\u{2026}")
                            .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                    ),
            )
            .child(row("Format", [format].into_iter().chain(codec).collect()))
            .children(pictures.into_iter().flatten())
            .child(small(
                format!("One file, {}.", self.about()).into(),
                secondary,
            ))
            .children(
                self.notes
                    .iter()
                    .map(|note| small((*note).into(), secondary)),
            )
            .children(state.map(|state| small(state.into(), secondary)))
            .children(self.problem.clone().map(|problem| small(problem, danger)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_recorder::takes::USUAL_RATES;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_rate_is_said_as_people_do() {
        assert_eq!(rate_words(FrameRate::FPS_60), "60");
        assert_eq!(rate_words(FrameRate::new(30_000, 1001).unwrap()), "29.97");
        assert!(RATES.iter().all(|rate| USUAL_RATES.contains(rate)));
    }
}
