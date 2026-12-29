//! Saving a changed picture: as a version, in place of the file, or somewhere else.

use super::super::files::WayBack;
use super::super::menu::Act;
use super::super::{LONG_NOTE, ViewerView};
use super::EditAct;
use crate::builtin_keys::{self as all, BuiltinKey};
use crate::services::viewer::Item;
use crate::services::{
    Level, NotSaved, Notice, SaveJob, SaveTo, Saved, Services, ViewerSettings, sentence,
};
use crate::shell;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{Segmented, confirm};
use deck_media::edit::{Part, PictureEdit, render};
use deck_media::save::{SaveError, is_same_file};
use deck_media::write::{
    Format, Keep, Location, Loss, Notes, Original, Output, QUALITIES, QUALITY, encode, losses,
};
use deck_media::{AnyPath, Source, names, write::SaveChoice};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Why nothing can be saved while something is.
const IS_SAVING: &str = "Wait until the last save is finished";
const NOTHING: &str = "Nothing is changed";

/// A way to save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveAct {
    /// Beside the original, with the next number.
    Version,
    /// Where the user wants it, and in which format.
    Elsewhere,
    /// Over the file that is edited.
    InPlace,
}

/// It as it is offered: for the button, its menu, the menu of the picture and its key.
#[derive(Debug, Clone)]
pub(in super::super) struct SaveOffer {
    pub title: String,
    pub act: SaveAct,
    /// Why it is impossible now.
    pub why_not: Option<String>,
}

impl SaveAct {
    pub fn key(self) -> Option<&'static BuiltinKey> {
        match self {
            Self::Version => Some(&all::SAVE_PICTURE),
            Self::Elsewhere => Some(&all::SAVE_PICTURE_AS),
            Self::InPlace => None,
        }
    }
}

/// What the new file does not have, in words.
fn loss_words(loss: Loss, original: &Original, format: Format) -> String {
    let own = original.notes.format_name;
    match loss {
        Loss::Xmp => "Ratings and captions in XMP are not kept.".to_owned(),
        Loss::Depth => "The finer steps between its colors are not kept.".to_owned(),
        Loss::DamagedExif => "What the camera noted is damaged, and is left out.".to_owned(),
        Loss::Exif => format!("What the camera noted is not kept in {}.", format.name()),
        Loss::MakerNote => "The camera maker's own notes are not kept.".to_owned(),
        Loss::Profile => {
            "Its color profile is not kept, so colors may look a little different.".to_owned()
        }
        Loss::Transparency => "What is transparent becomes white.".to_owned(),
        Loss::Unknown => format!("What else the {own} file says about itself is not kept."),
    }
}

/// What to know before the picture is saved like this. The first line says what becomes of the place where it was
/// taken.
pub(super) fn advice(original: &Original, output: Output) -> Vec<String> {
    let (lost, location) = losses(original, output);
    let location = match location {
        Location::None => None,
        Location::Kept => Some("This photo says where it was taken. That is kept."),
        Location::Removed => Some("This photo says where it was taken. That is removed."),
    };
    let lost = lost.into_iter();
    let lost = lost.map(|loss| loss_words(loss, original, output.format));
    location
        .map(str::to_owned)
        .into_iter()
        .chain(lost)
        .collect()
}

/// The same for a version.
pub(super) fn advice_for_version(original: &Original) -> Vec<String> {
    let format = original.format();
    let output = Output {
        format,
        quality: QUALITY,
        keep: Keep::All,
    };
    let mut advice = advice(original, output);
    advice.extend(other_format(original, format));
    if original.notes.pages > 1 {
        advice.push(pages(original.notes.pages));
    }
    advice
}

/// "HEIC can't be written. Versions are JPEG."
fn other_format(original: &Original, format: Format) -> Option<String> {
    let notes = &original.notes;
    (notes.format.is_none()).then(|| {
        let own = notes.format_name;
        format!("{own} can't be written. Versions are {}.", format.name())
    })
}

/// The file with the ending of the format, if it has another one or none.
fn with_ending(file: PathBuf, format: Format) -> PathBuf {
    if Format::by_name(&file) == Some(format) {
        return file;
    }
    if deck_media::kind::by_name(&file).is_some() {
        return file.with_extension(format.ending());
    }
    let mut name = file.into_os_string();
    name.push(".");
    name.push(format.ending());
    name.into()
}

impl ViewerView {
    /// The ways to save, the main one first.
    pub(in super::super) fn save_offers(&self) -> Vec<SaveOffer> {
        if self.clip_editing.is_some() {
            return self.clip_save_offers();
        }
        let Some(editing) = &self.editing else {
            return Vec::new();
        };
        let busy = editing.is_saving.then(|| IS_SAVING.to_owned());
        let unchanged = (!editing.is_changed()).then(|| NOTHING.to_owned());
        let changed_only = busy.clone().or(unchanged);
        let elsewhere = SaveOffer {
            title: "Save as\u{2026}".to_owned(),
            act: SaveAct::Elsewhere,
            why_not: busy,
        };
        if editing.original.is_none() {
            // There is no file beside which a version could be, or that could be replaced.
            return vec![elsewhere];
        }
        let notes = &editing.source.notes;
        let in_place = match editing.base {
            Some(_) => None,
            None if notes.format.is_none() => {
                Some(format!("{} can't be written.", notes.format_name))
            }
            None if notes.pages > 1 => Some(pages(notes.pages)),
            None => None,
        };
        vec![
            SaveOffer {
                title: format!("Save as v{}", editing.next),
                act: SaveAct::Version,
                why_not: changed_only.clone(),
            },
            elsewhere,
            SaveOffer {
                title: format!("Replace \u{201c}{}\u{201d}", self.replaced_name()),
                act: SaveAct::InPlace,
                why_not: in_place.or(changed_only),
            },
        ]
    }

    /// The name of the file that saving in place replaces.
    fn replaced_name(&self) -> String {
        let Some(editing) = &self.editing else {
            return "the file".to_owned();
        };
        let doc = self.known().and_then(|known| known.doc.as_ref());
        let version = editing.base.and_then(|number| doc?.version(number));
        match (version, editing.base) {
            (Some(version), _) => names::shown(&version.path.0),
            (None, Some(number)) => format!("v{number}"),
            (None, None) => self.edited_name(),
        }
    }

    /// What the picture is called whose pixels are changed.
    pub(super) fn edited_name(&self) -> String {
        let original = self.editing.as_ref().and_then(|it| it.original.as_ref());
        let own = || self.name().unwrap_or_default().to_string();
        original.map_or_else(own, |file| names::shown(file))
    }

    pub(in super::super) fn save_with(
        &mut self,
        act: SaveAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_crop(true, cx);
        let offers = self.save_offers();
        // Where there is only one way, the key for the usual one is for that.
        let is_only = offers.len() == 1;
        let mut offers = offers.into_iter();
        let Some(offer) = offers.find(|offer| offer.act == act || is_only) else {
            return;
        };
        if let Some(why) = offer.why_not {
            return self.say(why, cx);
        }
        match offer.act {
            SaveAct::Version => self.save_to(SaveTo::Version, window, cx),
            SaveAct::InPlace => self.save_to(SaveTo::InPlace, window, cx),
            SaveAct::Elsewhere => self.ask_how(window, cx),
        }
    }

    fn save_to(&mut self, to: SaveTo, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        // The save writes it down itself.
        editing.keeper.pending = None;
        let job = SaveJob {
            original: editing.original.clone(),
            source: editing.source.clone(),
            edit: editing.edit.clone(),
            base: editing.base,
            to,
            turn: editing.keeper.edits.take_turn(),
            may_replace_changed: false,
            may_lose: false,
        };
        self.start_saving(job, window, cx);
    }

    fn start_saving(&mut self, job: SaveJob, window: &mut Window, cx: &mut Context<Self>) {
        // Another file may be shown by now, but what the user agreed to is about this one.
        if let Some(editing) = self.editing_of(&job) {
            if editing.is_saving {
                return;
            }
            editing.is_saving = true;
            editing.is_replacing = !matches!(job.to, SaveTo::Version);
        }
        let edits = Services::global(cx).edits.clone();
        let busy = edits.begin();
        let own = job.clone();
        let done = cx.background_spawn(async move {
            let _busy = busy;
            edits.save(&own)
        });
        let (view, window) = (cx.weak_entity(), window.window_handle());
        let work = async move |cx: &mut AsyncApp| {
            let done = Arc::new(done.await);
            // Both fail when the window is gone.
            let told = window.update(cx, |_, window, cx| {
                let done = done.clone();
                view.update(cx, |view, cx| view.saved(&job, &done, window, cx))
            });
            if matches!(told, Ok(Ok(()))) {
                return;
            }
            cx.update(|cx| {
                let notify = &Services::global(cx).notify;
                match &*done {
                    Ok(saved) => {
                        let (title, name) = ("The picture is saved", names::shown(&saved.file));
                        // The log has no names of files.
                        notify.show(Notice::private(Level::Success, "a picture", title, name));
                    }
                    Err(error) => {
                        notify.error("The picture is not saved", sentence(&error.to_string()));
                    }
                }
            });
        };
        shell::spawn_unseen(work, cx);
        cx.notify();
    }

    fn editing_of(&mut self, job: &SaveJob) -> Option<&mut super::Editing> {
        let editing = self.editing.as_mut()?;
        Arc::ptr_eq(&editing.source, &job.source).then_some(editing)
    }

    fn saved(
        &mut self,
        job: &SaveJob,
        done: &Result<Saved, NotSaved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editing) = self.editing_of(job) {
            (editing.is_saving, editing.is_replacing) = (false, false);
        }
        cx.notify();
        let saved = match done {
            Ok(saved) => saved,
            Err(error) => {
                // It was given to the save, which may not have got that far.
                if self.editing_of(job).is_some() {
                    self.keep_soon(cx);
                }
                return self.not_saved(job, error, window, cx);
            }
        };
        let own = (job.source.notes.format.is_none() && job.original.is_some())
            .then(|| job.source.notes.format_name.to_owned());
        let (item, words, has_way) = self.take_saved(saved, own);
        if let Some(editing) = self.editing_of(job).filter(|it| it.original.is_none()) {
            editing.copied = Some(job.edit.clone());
        }
        if saved.is_in_place {
            self.replaced(job, item, cx);
        } else if let Some(number) = saved.number {
            self.add_file(&item, self.position().unwrap_or(0));
            let result = self.as_listed(&saved.file);
            if let Some(editing) = self.editing_of(job) {
                editing.base = Some(number);
                editing.saved = job.edit.clone();
                editing.next = number + 1;
                editing.result = Some(result);
                if editing.is_changed() {
                    // Something was changed while it was saved, which goes on from the version now.
                    self.keep_soon(cx);
                }
            }
            self.look_up(cx);
        }
        match has_way {
            true => self.say_with_undo(words, cx),
            false => self.say_for(words, LONG_NOTE, cx),
        }
    }

    /// Remembers the way back after a file was saved. Returns that file, what is said about it, and whether there is a
    /// way back. `own` is the name of the format of the original, if that cannot be written.
    pub(super) fn take_saved(
        &mut self,
        saved: &Saved,
        own: Option<String>,
    ) -> (Item, String, bool) {
        let name = names::shown(&saved.file);
        // Links have another path.
        let current = self.file().filter(|_| saved.is_in_place);
        let current = current.filter(|current| is_same_file(current, &saved.file));
        let file = current.map_or_else(|| self.as_listed(&saved.file), Path::to_owned);
        let item = Item::from(Source::File(file));
        if let Some(problem) = &saved.problem {
            log::warn!("a saved picture is not noted: {problem}");
        }
        if let Some(undo) = &saved.replaced
            && undo.replaced.old.is_some()
        {
            self.ways.push(WayBack::Replaced {
                item: item.clone(),
                undo: Box::new(undo.clone()),
                is_beside: !saved.is_in_place,
            });
        }
        let has_way = saved
            .replaced
            .as_ref()
            .is_some_and(|undo| undo.replaced.old.is_some());
        let words = match (&saved.replaced, saved.number) {
            (Some(_), _) if has_way => {
                format!("Replaced \u{201c}{name}\u{201d}. The old file is in the trash.")
            }
            (Some(_), _) => format!("Replaced \u{201c}{name}\u{201d}."),
            (None, number) => match own.filter(|_| number.is_some()) {
                Some(own) => {
                    let format = saved.format;
                    format!("{own} can't be written. Saved as {format}: \u{201c}{name}\u{201d}.")
                }
                None => format!("Saved \u{201c}{name}\u{201d}"),
            },
        };
        let words = match &saved.problem {
            Some(_) => format!("{words} Its changes can't be edited later."),
            None => words,
        };
        (item, words, has_way)
    }

    /// The edits are in the file now, so there is nothing more to edit about it. It is shown as it is.
    fn replaced(&mut self, job: &SaveJob, item: Item, cx: &mut Context<Self>) {
        self.held.retain(|held| held.source != item.source);
        self.turns.retain(|(source, _)| *source != item.source);
        if self.editing_of(job).is_none() {
            return self.look_again(cx);
        }
        // What was changed since then counts from pixels that are gone.
        if let Some(editing) = &mut self.editing {
            editing.keeper.pending = None;
        }
        self.editing = None;
        self.show_beside(item, cx);
    }

    fn not_saved(
        &mut self,
        job: &SaveJob,
        error: &NotSaved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = match &job.to {
            SaveTo::Elsewhere { file, .. } => names::shown(file),
            _ => self.replaced_name(),
        };
        let (title, text, job) = match error {
            NotSaved::Save(SaveError::Changed) => (
                format!("Replace \u{201c}{name}\u{201d} anyway?"),
                "It was changed by another program. The changed file goes to the trash.",
                SaveJob {
                    may_replace_changed: true,
                    ..job.clone()
                },
            ),
            NotSaved::Save(SaveError::NoTrash) => (
                format!("Replace \u{201c}{name}\u{201d}?"),
                "This drive has no trash, so the old file can't be brought back.",
                SaveJob {
                    may_lose: true,
                    ..job.clone()
                },
            ),
            NotSaved::Save(SaveError::ReadOnlyFolder) => {
                let act = Act::Editor(EditAct::Save(SaveAct::Elsewhere));
                return self.say_with("This folder is read-only.", ("Save as\u{2026}", act), cx);
            }
            NotSaved::Pages(count) => return self.say_for(pages(*count), LONG_NOTE, cx),
            error => {
                log::warn!("a picture was not saved: {error}");
                let why = sentence(&error.to_string());
                return self.say_for(format!("Not saved. {why}"), LONG_NOTE, cx);
            }
        };
        let view = cx.weak_entity();
        confirm(title, text, "Replace", window, cx, move |window, cx| {
            // Fails when the viewer is gone.
            let _ = view.update(cx, |view, cx| {
                let turn = Services::global(cx).edits.take_turn();
                view.start_saving(
                    SaveJob {
                        turn,
                        ..job.clone()
                    },
                    window,
                    cx,
                );
            });
        });
    }

    // Somewhere else

    fn ask_how(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else {
            return;
        };
        let settings: ViewerSettings = Services::global(cx).settings.get();
        let form = cx.new(|_| SaveAs {
            original: editing.source.clone(),
            size: editing.size_words(),
            format: settings.save_as.format.unwrap_or(editing.source.format()),
            quality: settings.save_as.quality,
        });
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (view, asked) = (view.clone(), form.clone());
            dialog
                .title("Save as")
                .confirm()
                .ok_text("Choose Where\u{2026}")
                .cancel_text("Cancel")
                .child(form.clone())
                .on_ok(move |_, window, cx| {
                    let output = asked.read(cx).output();
                    // Fails when the viewer is gone, and then there is nothing to save.
                    let _ = view.update(cx, |view, cx| view.ask_where(output, window, cx));
                    true
                })
        });
    }

    /// The dialog of the system.
    fn ask_where(&mut self, output: Output, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else {
            return;
        };
        let (original, source) = (editing.original.clone(), editing.source.clone());
        let settings = Services::global(cx).settings.clone();
        let choice = settings.get::<ViewerSettings>().save_as;
        let last = choice.folder.map(|folder| folder.0);
        let folder = last.filter(|folder| folder.is_dir());
        let own = original.as_ref().and_then(|file| file.parent());
        let folder = folder
            .or_else(|| own.map(Path::to_owned))
            .or_else(std::env::home_dir);
        let stem = match &original {
            Some(file) => file
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            None => self.edited_name(),
        };
        let mut name = format!("{stem}.{}", output.format.ending());
        if !editing.edit.is_empty() {
            name = format!("{stem} edited.{}", output.format.ending());
        }
        let own_format = source.format();
        let answer = cx.prompt_for_new_path(&folder.unwrap_or_default(), Some(&name));
        let (view, window) = (cx.weak_entity(), window.window_handle());
        let work = async move |cx: &mut AsyncApp| {
            let file = match answer.await {
                Ok(Ok(Some(file))) => with_ending(file, output.format),
                Ok(Err(error)) => {
                    log::warn!("no file dialog: {error}");
                    // Fails when the viewer is gone.
                    let _ = view.update(cx, |view, cx| {
                        view.say_for("The file dialog could not be opened.", LONG_NOTE, cx);
                    });
                    return;
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
            };
            let folder = file.parent().map(|folder| AnyPath(folder.to_owned()));
            let kept = settings.update::<ViewerSettings>(|settings| {
                settings.save_as = SaveChoice {
                    format: (output.format != own_format).then_some(output.format),
                    quality: output.quality,
                    folder,
                };
            });
            if let Err(error) = kept {
                log::warn!("how a picture was saved is not kept: {error}");
            }
            // Both fail when the window is gone.
            let _ = window.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    let editing = view.editing.as_ref();
                    if editing.is_some_and(|editing| Arc::ptr_eq(&editing.source, &source)) {
                        view.save_to(SaveTo::Elsewhere { file, output }, window, cx);
                    }
                });
            });
        };
        shell::spawn_unseen(work, cx);
    }

    /// Copies the picture as it is seen, without anything that the file says about itself.
    pub(in super::super) fn copy_edited(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        let (source, edit) = (editing.source.clone(), editing.now());
        editing.copied = Some(edit.clone());
        let shows_secret = editing.original.is_none() && !edit.covers.is_empty();
        let png = cx.background_spawn(async move { Ok(png_of(&source, &edit)?) });
        let told = shows_secret.then_some((
            "Copied. The original is still in the clipboard history.",
            ("Remove It", Act::Editor(EditAct::RemoveOriginal)),
        ));
        self.copy_png(png, told, cx);
    }

    /// Removes the entry of the clipboard history that the picture is from.
    pub(super) fn remove_original(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.current.as_ref().and_then(|current| current.entry) else {
            return;
        };
        let engine = match Services::global(cx).clipboard.engine() {
            Ok(engine) => engine,
            Err(error) => {
                let why = sentence(&error.to_string());
                return self.say_for(format!("It could not be removed. {why}"), LONG_NOTE, cx);
            }
        };
        engine.remove(&[entry]);
        self.forget_entry(entry);
        self.say_for(
            "The original is removed from the clipboard history.",
            LONG_NOTE,
            cx,
        );
    }
}

fn png_of(source: &Original, edit: &PictureEdit) -> image::ImageResult<Vec<u8>> {
    let size = source.pixels.dimensions();
    let output = Output {
        format: Format::Png,
        quality: QUALITY,
        keep: Keep::Nothing,
    };
    let notes = Notes {
        // Or its colors would be others.
        profile: source.notes.profile.clone(),
        ..Notes::default()
    };
    encode(
        render(&source.pixels, size, edit, Part::Result),
        &notes,
        output,
    )
}

fn pages(count: u32) -> String {
    format!("This file has {count} pages. Save the first one as a version.")
}

/// The question in which format a copy is saved.
struct SaveAs {
    original: Arc<Original>,
    size: String,
    format: Format,
    quality: u8,
}

impl SaveAs {
    fn output(&self) -> Output {
        Output {
            format: self.format,
            quality: self.quality,
            keep: Keep::WithoutLocation,
        }
    }
}

impl Render for SaveAs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.tokens().text_secondary;
        let row = |name: &'static str, control: AnyElement| {
            let name = div().w(u(64.0)).flex_none().text_color(color).child(name);
            let row = div().flex().items_center().gap(u(8.0));
            row.child(name).child(control)
        };
        let formats = Format::ALL.map(|format| format.name().into()).to_vec();
        let at = Format::ALL.iter().position(|format| *format == self.format);
        let format = Segmented::new("save-format", "Format", formats, at).on_change({
            let form = cx.weak_entity();
            move |at, _, cx| {
                // Fails when the question is gone.
                let _ = form.update(cx, |form, cx| {
                    form.format = Format::ALL[at];
                    cx.notify();
                });
            }
        });
        let quality = (self.format == Format::Jpeg).then(|| {
            let titles = QUALITIES.map(|quality| quality.to_string().into()).to_vec();
            let at = QUALITIES
                .iter()
                .position(|quality| *quality == self.quality);
            let form = cx.weak_entity();
            let quality = Segmented::new("save-quality", "Quality", titles, at);
            let quality = quality.on_change(move |at, _, cx| {
                // Fails when the question is gone.
                let _ = form.update(cx, |form, cx| {
                    form.quality = QUALITIES[at];
                    cx.notify();
                });
            });
            row("Quality", quality.into_any_element())
        });
        let size = div().child(self.size.clone()).into_any_element();
        let advice = advice(&self.original, self.output());
        let advice = (!advice.is_empty()).then(|| lines("save-advice", &advice, cx));
        div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .child(row("Format", format.into_any_element()))
            .children(quality)
            .child(row("Size", size))
            .children(advice)
    }
}

/// What to know, one below the other.
pub(super) fn lines(id: &'static str, lines: &[String], cx: &App) -> AnyElement {
    use gpui_kit::base::TestSupportExt as _;
    div()
        .id(id)
        .role(Role::Note)
        .aria_label(lines.join(" "))
        .test_support()
        .flex()
        .flex_col()
        .gap(u(4.0))
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(cx.tokens().text_secondary)
        .children(lines.iter().map(|line| div().child(line.clone())))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_name_gets_the_ending_of_its_format() {
        let named = |name: &str, format| with_ending(name.into(), format);
        assert_eq!(named("/a/b.jpeg", Format::Jpeg), Path::new("/a/b.jpeg"));
        assert_eq!(named("/a/b.png", Format::Jpeg), Path::new("/a/b.jpg"));
        assert_eq!(named("/a/b", Format::WebP), Path::new("/a/b.webp"));
        let dated = named("/a/2026.12.28", Format::Png);
        assert_eq!(dated, Path::new("/a/2026.12.28.png"));
    }
}
