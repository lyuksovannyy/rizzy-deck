//! Editing a picture: what is changed is kept as a list of wishes, and the file is never touched before it is saved.
//!
//! | Module | What it has |
//! |---|---|
//! | `crop` | Choosing what is left of the picture, with the mouse and in numbers |
//! | `tools` | Drawing on the picture and covering parts of it, with the mouse |
//! | `marks` | The controls for that, and the list of what is on the picture |
//! | `panel` | The controls beside the picture |
//! | `clip` | Changing a video or a sound, with the player of the recordings |
//! | `save` | Saving as a version, in place of the file or somewhere else |
//!
//! What is not saved is written down half a second after each change, so leaving never asks.

pub(super) mod clip;
pub(super) mod crop;
pub(super) mod marks;
mod panel;
pub(super) mod save;
pub(super) mod tools;

use super::animation::Playing;
use super::menu::Act;
use super::picture::{Placement, size_of};
use super::{LONG_NOTE, State, ViewerView, bring_to_front};
use crate::services::viewer::{Shown, to_shown};
use crate::services::{Edits, Playback, Services, StillFailed, sentence};
use crate::ui::{Act as Then, History, choose};
use clip::{ClipBegun, of_clip};
use crop::Cropping;
use deck_media::edit::{Look, MOST_EDITED, Part, PictureEdit, Shape, halved, render};
use deck_media::names::highest_version;
use deck_media::picture::MOST_DECODED;
use deck_media::write::{EditError, Original};
use deck_media::{ContentId, EditDoc, FileEdit, Levels, PictureError, Source, StoreError, Turn};
use deck_recorder::takes::Halt;
use gpui_kit::*;
use image::RgbaImage;
use panel::Fields;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tools::{MarkAct, Marking, Tool};

/// How long after a change it is written down.
const KEEP_AFTER: Duration = Duration::from_millis(500);
/// The most pixels of the copy that is changed at once while something is dragged. A finer one follows.
const QUICK: u64 = 4_000_000;

/// Why a file that a newer version of the application has edited is left alone.
pub(super) const OF_NEWER: &str = "A newer version of the app has edited this file.";
/// Why pictures that move are left alone.
const OTHER_ANIMATION: &str = "Of the pictures that move, only GIFs can be edited.";
const ELSEWHERE: &str = "This file is being edited in another window.";

/// Something the user does while editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditAct {
    /// Begins to choose what is left of the picture, or is done with it.
    Crop,
    /// Leaves only what was chosen.
    Apply,
    /// Leaves the crop as it was.
    Cancel,
    /// Lets left and right change places.
    Flip,
    /// What a drag on the picture does from now on.
    Tool(Tool),
    /// Something with the mark or the cover that is chosen.
    Mark(MarkAct),
    /// Removes the picture that is edited from the clipboard history.
    RemoveOriginal,
    Undo,
    Redo,
    Save(save::SaveAct),
    /// Asks where a film of the GIF goes, in place of a new GIF.
    AsFilm,
    /// Gives up the save that goes on, of a video or a sound.
    StopSaving,
}

/// What the picture on the stage was made of.
#[derive(Debug, Clone, PartialEq)]
struct Drawn {
    edit: PictureEdit,
    part: Part,
    /// Which copy, the largest one first.
    copy: usize,
}

/// What is changed about a picture.
pub(super) struct Editing {
    /// The file whose pixels are changed. It need not be the one that was shown: that may be a version of it. `None`
    /// for a picture of the clipboard history, about which nothing is written down.
    pub original: Option<PathBuf>,
    source: Arc<Original>,
    /// Each half as large as the one before. The first one is half of the original.
    copies: Arc<Vec<RgbaImage>>,
    /// The number of the next version, as far as that is known.
    next: u32,
    /// The version that the edit began with.
    base: Option<u32>,
    edit: PictureEdit,
    /// What is in the file of that version, or nothing for the original.
    saved: PictureEdit,
    history: History<PictureEdit>,
    /// What the pointer drags, whose changes are one step until it lets go.
    held: Option<&'static str>,
    pub cropping: Option<Cropping>,
    pub marking: Marking,
    /// Shows the light and the colors of the original.
    is_comparing: bool,
    /// Whether the width and the height change together.
    is_locked: bool,
    pub shown: Option<Arc<Shown>>,
    drawn: Option<Drawn>,
    drawing: Option<Task<()>>,
    /// Made when they are drawn first.
    fields: Option<Fields>,
    /// The fields show something else now, whatever is typed into them.
    is_new: bool,
    keeper: Keeper,
    is_saving: bool,
    /// Nothing can be changed, as the pixels that it counts from are about to be others.
    is_replacing: bool,
    /// What was copied or saved last of a picture that is in no file.
    copied: Option<PictureEdit>,
    /// The file that was saved last, which is shown afterwards.
    pub result: Option<PathBuf>,
}

/// What was changed about a picture that is in no file.
pub(super) struct DrawnOn {
    source: Source,
    edit: PictureEdit,
    copied: Option<PictureEdit>,
}

impl DrawnOn {
    fn is_lost(&self) -> bool {
        !self.edit.is_empty() && self.copied.as_ref() != Some(&self.edit)
    }
}

/// Writes down what is not saved yet.
struct Keeper {
    edits: Edits,
    original: Option<PathBuf>,
    content: ContentId,
    /// What is still to be written.
    pending: Option<Pending>,
    soon: Option<Task<()>>,
}

struct Pending {
    turn: u64,
    base: Option<u32>,
    edit: FileEdit,
}

impl Keeper {
    fn new(edits: Edits, original: Option<PathBuf>, content: ContentId) -> Self {
        Self {
            edits,
            original,
            content,
            pending: None,
            soon: None,
        }
    }

    /// Writes this once nothing else has come for a moment. `find` finds this again.
    fn write_soon(
        &mut self,
        pending: Pending,
        cx: &mut Context<ViewerView>,
        find: impl Fn(&mut ViewerView) -> Option<&mut Self> + 'static,
    ) {
        self.pending = Some(pending);
        self.soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_AFTER).await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                // Not in this task, which ends with the next change.
                let write = find(this).and_then(Self::take);
                this.write_now(write, cx);
            });
        }));
    }

    /// What writes it, on a thread.
    fn take(&mut self) -> Option<impl FnOnce() -> Result<(), StoreError> + Send + use<>> {
        self.soon = None;
        let Pending { turn, base, edit } = self.pending.take()?;
        let (edits, original) = (self.edits.clone(), self.original.clone()?);
        let (content, busy) = (self.content.clone(), self.edits.begin());
        Some(move || {
            let _busy = busy;
            edits.keep_draft(turn, &original, &content, base, edit)
        })
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        // The window was closed, or shows something else.
        let Some(write) = self.take() else {
            return;
        };
        let write = move || {
            if let Err(error) = write() {
                log::warn!("what was changed about a file is not kept: {error}");
            }
        };
        let thread = std::thread::Builder::new().name("keep a draft".into());
        if let Err(error) = thread.spawn(write) {
            log::warn!("what was changed about a picture is not kept: {error}");
        }
    }
}

impl Editing {
    /// The size of the original.
    pub fn size(&self) -> (u32, u32) {
        self.source.pixels.dimensions()
    }

    /// The edit as it is seen, with a crop that is still being chosen.
    pub fn now(&self) -> PictureEdit {
        let cropping = self.cropping.as_ref();
        cropping
            .map_or(&self.edit, |cropping| &cropping.edit)
            .clone()
    }

    /// Whether something is changed that is not saved.
    fn is_changed(&self) -> bool {
        self.now() != self.saved
    }

    /// What is seen, how large it is in full, and how many pixels of it there are for one of the original.
    fn wanted(&self) -> (PictureEdit, Part, (u32, u32), f32) {
        let mut edit = self.now();
        if self.is_comparing {
            edit.look = Look::default();
        }
        let size = self.size();
        if self.cropping.is_some() {
            (edit.geometry.crop, edit.geometry.size) = (None, None);
            let frame = edit.geometry.frame(size);
            return (edit, Part::Frame, frame, 1.0);
        }
        let (area, full) = (edit.geometry.area(size), edit.geometry.size(size));
        let across = full.0 as f32 / area.width as f32;
        let down = full.1 as f32 / area.height as f32;
        (edit, Part::Result, full, across.max(down))
    }

    /// How many pixels this copy has.
    fn pixels(&self, copy: usize) -> u64 {
        let copy = match copy {
            0 => &self.source.pixels,
            copy => &self.copies[copy - 1],
        };
        u64::from(copy.width()) * u64::from(copy.height())
    }

    /// What is to be drawn next, unless what is there is good enough. `scale` is how many pixels of the screen one of
    /// the original gets.
    fn next_drawn(&self, scale: f32) -> Option<Drawn> {
        let (edit, part, ..) = self.wanted();
        let mut copy = 0;
        while copy < self.copies.len() && 0.5_f32.powi(copy as i32 + 1) >= scale * 0.999 {
            copy += 1;
        }
        let exact = Drawn { edit, part, copy };
        if let Some(drawn) = &self.drawn
            && (&drawn.edit, drawn.part) == (&exact.edit, part)
        {
            return (drawn.copy > copy).then_some(exact);
        }
        let mut quick = copy;
        while quick < self.copies.len() && self.pixels(quick) > QUICK {
            quick += 1;
        }
        Some(Drawn {
            copy: quick,
            ..exact
        })
    }

    /// The text for how large the picture becomes: "4032 × 3024".
    fn size_words(&self) -> String {
        let geometry = self.now().geometry;
        let (width, height) = match self.cropping {
            Some(_) => {
                let area = geometry.area(self.size());
                (area.width, area.height)
            }
            None => geometry.size(self.size()),
        };
        format!("{width} \u{d7} {height}")
    }

    /// The edit for a file, from what was read of it.
    fn new(begun: Begun, edits: Edits) -> Self {
        let mut history = History::default();
        if let Some(kept) = begun.kept {
            history.record(kept, "", Instant::now());
        }
        let source = begun.source;
        let area = begun.edit.geometry.area(source.pixels.dimensions());
        let marking = Marking::new(source.pixels.dimensions());
        let is_locked = begun.edit.geometry.size.is_none_or(|(width, height)| {
            let wanted = f64::from(width) * f64::from(area.height) / f64::from(area.width);
            (wanted - f64::from(height)).abs() <= 1.0
        });
        Self {
            keeper: Keeper::new(edits, begun.original.clone(), source.content.clone()),
            original: begun.original,
            source,
            copies: begun.copies,
            next: begun.next,
            base: begun.base,
            edit: begun.edit,
            saved: begun.saved,
            history,
            held: None,
            cropping: None,
            marking,
            is_comparing: false,
            is_locked,
            shown: None,
            drawn: None,
            drawing: None,
            fields: None,
            is_new: true,
            is_saving: false,
            is_replacing: false,
            copied: None,
            result: None,
        }
    }
}

/// What was read to begin an edit.
struct Begun {
    original: Option<PathBuf>,
    source: Arc<Original>,
    copies: Arc<Vec<RgbaImage>>,
    next: u32,
    base: Option<u32>,
    edit: PictureEdit,
    saved: PictureEdit,
    /// What was changed and not saved, if the edit begins with something else.
    kept: Option<PictureEdit>,
    /// What was changed counts from other pixels than there are now.
    is_outdated: bool,
}

/// Why no edit began.
enum NotBegun {
    /// These words say it all.
    Because(String),
    Edit(EditError),
    Still(StillFailed),
    File(std::io::Error),
}

impl NotBegun {
    fn words(&self) -> String {
        match self {
            Self::Because(why) => why.clone(),
            Self::Edit(EditError::TooLarge { width, height }) => too_large((*width, *height)),
            Self::Edit(EditError::Moves) => OTHER_ANIMATION.to_owned(),
            Self::File(error) => {
                let why = sentence(&error.to_string());
                format!("The file can't be edited. {why}")
            }
            Self::Edit(error) => not_edited(error),
            Self::Still(StillFailed::Still(error)) => not_edited(error),
            Self::Still(StillFailed::Service(error)) => not_edited(error),
        }
    }
}

fn not_edited(why: &impl ToString) -> String {
    let why = sentence(&why.to_string());
    format!("The picture can't be edited. {why}")
}

/// Why a picture of this size is not edited.
fn too_large((width, height): (u32, u32)) -> String {
    let millions = (u64::from(width) * u64::from(height)).div_ceil(1_000_000);
    format!("This picture is too large to edit here ({millions} MP).")
}

fn of_picture(edit: &FileEdit) -> PictureEdit {
    match edit {
        FileEdit::Picture(edit) => edit.clone(),
        // The name was that of a film before.
        FileEdit::Timed(_) => PictureEdit::default(),
    }
}

fn read(file: &Path, playback: &Playback, halt: &Halt) -> Result<Original, NotBegun> {
    match Original::open(file) {
        Err(EditError::Picture(PictureError::NotHere(_))) => {
            let still = playback.still(file, MOST_DECODED, halt);
            let still = still.map_err(NotBegun::Still)?;
            // It has as many pixels as it says.
            let pixels = RgbaImage::from_raw(still.width, still.height, still.pixels);
            Original::of_pixels(file, pixels.unwrap_or_default())
        }
        opened => opened,
    }
    .map_err(NotBegun::Edit)
}

/// The smaller and smaller ones.
fn copies_of(source: &Original) -> Vec<RgbaImage> {
    let mut copies: Vec<RgbaImage> = Vec::new();
    while let Some(half) = halved(copies.last().unwrap_or(&source.pixels)) {
        copies.push(half);
    }
    copies
}

/// The same as [`begin`] for a picture that is in no file.
fn begin_in_memory(source: Source) -> Result<Begun, NotBegun> {
    let source = Original::read(source).map_err(NotBegun::Edit)?;
    Ok(Begun {
        original: None,
        copies: Arc::new(copies_of(&source)),
        source: Arc::new(source),
        next: EditDoc::FIRST,
        base: None,
        edit: PictureEdit::default(),
        saved: PictureEdit::default(),
        kept: None,
        is_outdated: false,
    })
}

/// Reads what an edit needs. Blocks.
fn begin(
    original: PathBuf,
    version: Option<u32>,
    doc: Option<EditDoc>,
    playback: &Playback,
    halt: &Halt,
) -> Result<Begun, NotBegun> {
    let source = read(&original, playback, halt)?;
    let copies = copies_of(&source);
    let began = begin_with(
        &original,
        version,
        doc.as_ref(),
        &source.content,
        of_picture,
    );
    Ok(Begun {
        next: began.next,
        saved: began.saved,
        original: Some(original),
        source: Arc::new(source),
        copies: Arc::new(copies),
        base: began.base,
        edit: began.edit,
        kept: began.kept,
        is_outdated: began.is_outdated,
    })
}

/// The same for a video or a sound, which the player reads. All of it may be large, so its hash is not made.
fn begin_clip(
    original: PathBuf,
    version: Option<u32>,
    doc: Option<&EditDoc>,
) -> Result<ClipBegun, NotBegun> {
    let content = ContentId::quick(&original).map_err(NotBegun::File)?;
    let began = begin_with(&original, version, doc, &content, of_clip);
    Ok(ClipBegun {
        original,
        content,
        began,
    })
}

/// What an edit begins with.
struct Began<E> {
    next: u32,
    base: Option<u32>,
    edit: E,
    saved: E,
    /// What was changed and not saved, if the edit begins with something else.
    kept: Option<E>,
    /// What was changed counts from other contents than there are now.
    is_outdated: bool,
}

/// Finds out what an edit of this file, or of this version of it, begins with. `of` takes out what is changed.
fn begin_with<E: Default>(
    original: &Path,
    version: Option<u32>,
    doc: Option<&EditDoc>,
    content: &ContentId,
    of: impl Fn(&FileEdit) -> E,
) -> Began<E> {
    let draft = doc.and_then(|doc| doc.draft.as_ref());
    let draft = draft.map(&of);
    let is_outdated = draft.is_some() && doc.is_some_and(|doc| !doc.content.is_same(content));
    let edit_of = |number: Option<u32>| {
        let version = doc.and_then(|doc| doc.version(number?));
        let edit = version.and_then(|version| version.edit.as_ref());
        edit.map(&of)
    };
    let begun_with = doc.and_then(|doc| doc.base);
    let (base, edit, kept) = match (version, draft) {
        (Some(_), Some(draft)) if version == begun_with => (version, draft, None),
        (Some(_), draft) => (version, edit_of(version).unwrap_or_default(), draft),
        (None, Some(draft)) => (begun_with, draft, None),
        (None, None) => (None, E::default(), None),
    };
    // With other pixels there is no version any more whose edits count.
    let base = base.filter(|_| !is_outdated);
    let known = doc.map_or(EditDoc::FIRST, |doc| doc.next_version);
    let highest = highest_version(original).ok().flatten();
    Began {
        next: known.max(highest.map_or(0, |number| number + 1)),
        saved: edit_of(base).unwrap_or_default(),
        base,
        edit,
        kept,
        is_outdated,
    }
}

/// What was read, whatever it is.
enum AnyBegun {
    Picture(Begun),
    Clip(ClipBegun),
}

impl AnyBegun {
    fn is_outdated(&self) -> bool {
        match self {
            Self::Picture(begun) => begun.is_outdated,
            Self::Clip(begun) => begun.began.is_outdated,
        }
    }

    fn original(&self) -> Option<&PathBuf> {
        match self {
            Self::Picture(begun) => begun.original.as_ref(),
            Self::Clip(begun) => Some(&begun.original),
        }
    }

    /// Forgets what was changed.
    fn start_again(&mut self) {
        match self {
            Self::Picture(begun) => begun.edit = PictureEdit::default(),
            Self::Clip(begun) => begun.began.edit = Default::default(),
        }
    }
}

/// The windows in which something was edited.
#[derive(Default)]
struct Editors(Vec<(WeakEntity<ViewerView>, AnyWindowHandle)>);

impl Global for Editors {}

impl ViewerView {
    /// Why the current picture cannot be edited, if somebody would expect that. `Err` if nobody would.
    pub(super) fn why_not_edit(&self) -> Result<Option<String>, ()> {
        let playing = self.playing.as_ref().filter(|playing| playing.moves());
        let is_still = matches!(self.state, State::Picture) && playing.is_none();
        let shown = self.shown.as_ref().filter(|_| is_still);
        let is_clip = matches!(self.state, State::Clip) && self.clip.is_some();
        if shown.is_none() && !is_clip && playing.is_none() {
            return Err(());
        }
        if playing.is_some_and(|playing| !playing.is_gif()) {
            return Ok(Some(OTHER_ANIMATION.to_owned()));
        }
        if playing.is_some() && self.file().is_none() {
            return Ok(Some("Only a GIF in a file can be edited.".to_owned()));
        }
        if let Some(why) = self.why_not_touch() {
            return Ok(Some(why.to_owned()));
        }
        if self.known().is_some_and(|known| known.is_newer) {
            return Ok(Some(OF_NEWER.to_owned()));
        }
        let Some(shown) = shown else {
            return Ok(None);
        };
        let pixels = u64::from(shown.size.0) * u64::from(shown.size.1);
        Ok((pixels > MOST_EDITED).then(|| too_large(shown.size)))
    }

    /// Whether the file is edited.
    pub fn is_editing(&self) -> bool {
        self.editing.is_some() || self.clip_editing.is_some()
    }

    /// The file whose pixels are changed here.
    fn edited(&self) -> Option<&PathBuf> {
        let edited = self.editing.as_ref();
        let edited = edited.and_then(|editing| editing.original.as_ref());
        let clip = self.clip_editing.as_ref();
        let edited = edited.or(clip.map(|editing| &editing.original));
        edited.or(self.beginning.as_ref().and_then(|(file, _)| file.as_ref()))
    }

    pub(super) fn begin_editing(&mut self, handle: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.is_editing() || self.beginning.is_some() || self.is_moving {
            return;
        }
        match self.why_not_edit() {
            Ok(None) => {}
            Ok(Some(why)) => return self.say_for(why, LONG_NOTE, cx),
            Err(()) => return,
        }
        let Some(current) = self.current.clone() else {
            return;
        };
        self.note = None;
        let Some(file) = self.file().map(Path::to_owned) else {
            let source = current.source.clone();
            let read = cx.background_spawn(async move { begin_in_memory(source) });
            let work = cx.spawn(async move |this, cx| {
                let begun = read.await;
                // Fails when the viewer is gone.
                let _ = this.update(cx, |this, cx| {
                    this.beginning = None;
                    cx.notify();
                    match begun {
                        _ if this.current.as_ref() != Some(&current) => {}
                        Ok(mut begun) => {
                            let kept = this.drawn_on.take();
                            let kept = kept.filter(|kept| kept.source == current.source);
                            let (edit, copied) = kept
                                .map(|kept| (kept.edit, kept.copied))
                                .unwrap_or_default();
                            begun.edit = edit;
                            this.start_editing(begun, cx);
                            if let Some(editing) = &mut this.editing {
                                editing.copied = copied;
                            }
                        }
                        Err(why) => this.say_for(why.words(), LONG_NOTE, cx),
                    }
                });
            });
            self.beginning = Some((None, work));
            return cx.notify();
        };
        let services = Services::global(cx).clone();
        let (edits, playback) = (services.edits.clone(), services.playback.clone());
        let look = cx.background_spawn(async move {
            let known = edits.look_up(&file);
            if known.recording.is_some() {
                return Err(super::files::OF_RECORDING.to_owned());
            }
            edits.target_of(&file).map_err(|error| match error {
                StoreError::Newer => OF_NEWER.to_owned(),
                error => not_edited(&error),
            })
        });
        // A GIF is changed as a video is.
        let is_clip = self.clip.is_some() || self.playing.as_ref().is_some_and(Playing::moves);
        let halt = Halt::default();
        let stops = StopsReading(halt.clone());
        let work = cx.spawn(async move |this, cx| {
            let _stops = stops;
            let target = look.await;
            let begun = match target {
                Err(why) => Err(NotBegun::Because(why)),
                Ok(target) => {
                    // Fails when the viewer is gone.
                    let is_free = this.update(cx, |this, cx| {
                        this.claim(target.original.clone(), handle, cx)
                    });
                    if is_free.unwrap_or(false) {
                        cx.background_spawn(async move {
                            let version = target.version;
                            if is_clip {
                                let doc = target.doc.as_ref();
                                return begin_clip(target.original, version, doc)
                                    .map(AnyBegun::Clip);
                            }
                            begin(target.original, version, target.doc, &playback, &halt)
                                .map(AnyBegun::Picture)
                        })
                        .await
                    } else {
                        Err(NotBegun::Because(ELSEWHERE.to_owned()))
                    }
                }
            };
            // Both fail when the window is gone.
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.beginning = None;
                    cx.notify();
                    if this.current.as_ref() != Some(&current) {
                        return;
                    }
                    match begun {
                        Ok(begun) if begun.is_outdated() => {
                            this.ask_about_outdated(begun, window, cx)
                        }
                        Ok(begun) => this.start_any(begun, cx),
                        Err(why) => this.say_for(why.words(), LONG_NOTE, cx),
                    }
                });
            });
        });
        self.beginning = Some((None, work));
        cx.notify();
    }

    /// Takes this file for this window. If another one has it, that comes to the front.
    fn claim(
        &mut self,
        original: PathBuf,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> bool {
        let me = cx.weak_entity();
        let editors = &mut cx.default_global::<Editors>().0;
        editors.retain(|(view, _)| view.upgrade().is_some() && *view != me);
        let others = editors.clone();
        editors.push((me, window));
        let other = others.into_iter().find(|(view, _)| {
            let view = view.upgrade();
            view.is_some_and(|view| view.read(cx).edited() == Some(&original))
        });
        if let Some((_, other)) = other {
            cx.defer(move |cx| {
                // Fails when it was closed just now.
                let _ = other.update(cx, |_, window, _| bring_to_front(window, None));
            });
            return false;
        }
        if let Some((file, _)) = &mut self.beginning {
            *file = Some(original);
        }
        true
    }

    fn start_any(&mut self, begun: AnyBegun, cx: &mut Context<Self>) {
        match begun {
            AnyBegun::Picture(begun) => self.start_editing(begun, cx),
            AnyBegun::Clip(begun) => self.start_editing_clip(begun, cx),
        }
    }

    /// The contents that something was changed about are gone.
    fn ask_about_outdated(&mut self, begun: AnyBegun, window: &mut Window, cx: &mut Context<Self>) {
        let begun = Rc::new(RefCell::new(Some(begun)));
        let go_on = |starts_again: bool| -> Then {
            let (view, begun) = (cx.weak_entity(), begun.clone());
            Rc::new(move |_, cx| {
                let Some(mut begun) = begun.borrow_mut().take() else {
                    return;
                };
                if starts_again {
                    begun.start_again();
                }
                // Fails when the viewer is gone.
                let _ = view.update(cx, |view, cx| {
                    let is_it = |file: &Path| {
                        let original = begun.original();
                        original.is_some_and(|it| deck_media::save::is_same_file(file, it))
                    };
                    if !view.is_editing() && view.file().is_some_and(is_it) {
                        view.start_any(begun, cx);
                        // It counts from the new contents, or is gone, from now on.
                        view.keep_soon(cx);
                        view.keep_clip_soon(cx);
                    }
                });
            })
        };
        choose(
            "Use the edits anyway?",
            "This file has changed since you edited it.",
            ("Start Again".into(), go_on(true)),
            Some(("Use the Edits Anyway".into(), go_on(false))),
            window,
            cx,
        );
    }

    fn start_editing(&mut self, begun: Begun, cx: &mut Context<Self>) {
        let has_kept = begun.kept.is_some();
        self.editing = Some(Editing::new(begun, Services::global(cx).edits.clone()));
        self.placement = Placement::default();
        self.dragged = None;
        self.has_list = false;
        // The neighbors take memory that is needed now.
        let current = self.current.as_ref().map(|current| current.source.clone());
        self.held
            .retain(|held| Some(&held.source) == current.as_ref());
        for reading in &self.running {
            reading.halt.set();
        }
        // How it was turned while it was only looked at is the first change.
        let turn = current
            .as_ref()
            .map_or(Turn::NONE, |source| self.turn_of(source));
        if turn != Turn::NONE {
            self.turns
                .retain(|(source, _)| Some(source) != current.as_ref());
            self.change("", cx, |edit, size| edit.geometry.turn(turn, size));
        }
        if has_kept {
            let words = "Other changes were not saved. Undo brings them back.";
            self.say_for(words, LONG_NOTE, cx);
        }
        self.wake_bar(cx);
        cx.notify();
    }

    /// Remembers what is changed about a picture that is in no file, for as long as the window is there.
    pub(super) fn keep_drawing(&mut self) {
        let current = self.current.as_ref();
        let editing = self.editing.as_ref();
        let editing = editing.filter(|editing| editing.original.is_none());
        if let (Some(editing), Some(current)) = (editing, current) {
            self.drawn_on = Some(DrawnOn {
                source: current.source.clone(),
                edit: editing.now(),
                copied: editing.copied.clone(),
            });
        }
    }

    /// Whether closing the window would lose that.
    pub(super) fn would_lose_drawing(&mut self) -> bool {
        self.keep_drawing();
        self.drawn_on.as_ref().is_some_and(DrawnOn::is_lost)
    }

    /// Goes back to looking at the file, or at what was saved last. What is not saved is kept.
    pub(super) fn stop_editing(&mut self, cx: &mut Context<Self>) {
        if self.clip_editing.is_some() {
            return self.stop_editing_clip(cx);
        }
        self.finish_crop(true, cx);
        self.keep_drawing();
        let Some(mut editing) = self.editing.take() else {
            return;
        };
        let result = editing.result.take();
        self.write_now(editing.keeper.take(), cx);
        drop(editing);
        let shown = result.map(|file| deck_media::Source::File(file).into());
        if let Some(item) = shown.or_else(|| self.current.clone()) {
            self.show_beside(item, cx);
        }
        // It was not looked at meanwhile.
        self.look_again(cx);
    }

    /// Writes down what is not saved, on a thread.
    fn write_now(
        &self,
        write: Option<impl FnOnce() -> Result<(), StoreError> + Send + 'static>,
        cx: &mut Context<Self>,
    ) {
        let Some(write) = write else {
            return;
        };
        let written = cx.background_spawn(async move { write() });
        cx.spawn(async move |this, cx| {
            let written = written.await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = written {
                    this.not_kept(&error, cx);
                }
                if !this.is_editing() {
                    this.look_up(cx);
                }
            });
        })
        .detach();
    }

    fn not_kept(&mut self, error: &StoreError, cx: &mut Context<Self>) {
        log::warn!("what was changed about a picture is not kept: {error}");
        let why = sentence(&error.to_string());
        self.say_for(format!("Your changes are not kept. {why}"), LONG_NOTE, cx);
    }

    /// Changes something about the picture. Changes of the same kind that follow each other at once are undone
    /// together.
    pub(super) fn change(
        &mut self,
        kind: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut PictureEdit, (u32, u32)),
    ) {
        let editing = self.editing.as_mut();
        let Some(editing) = editing.filter(|editing| !editing.is_replacing) else {
            return;
        };
        let size = editing.size();
        let is_held = editing.held.is_some_and(|held| held == kind);
        editing.held = editing.held.filter(|_| is_held);
        let (edit, history) = match &mut editing.cropping {
            Some(cropping) => (&mut cropping.edit, &mut cropping.history),
            None => (&mut editing.edit, &mut editing.history),
        };
        let before = edit.clone();
        change(edit, size);
        if *edit != before {
            editing.is_comparing = false;
            if !is_held {
                history.record(before, kind, Instant::now());
            }
            self.keep_soon(cx);
        }
    }

    /// The next change is undone alone.
    pub(super) fn end_step(&mut self) {
        if let Some(editing) = &mut self.editing {
            editing.held = None;
            match &mut editing.cropping {
                Some(cropping) => cropping.history.end_step(),
                None => editing.history.end_step(),
            }
        }
    }

    fn step(&mut self, is_back: bool, cx: &mut Context<Self>) {
        let editing = self.editing.as_mut();
        let Some(editing) = editing.filter(|editing| !editing.is_replacing) else {
            return;
        };
        let (edit, history) = match &mut editing.cropping {
            Some(cropping) => (&mut cropping.edit, &mut cropping.history),
            None => (&mut editing.edit, &mut editing.history),
        };
        let other = match is_back {
            true => history.undo(edit),
            false => history.redo(edit),
        };
        let Some(other) = other else {
            return;
        };
        let geometry = other.geometry;
        *edit = other;
        editing.held = None;
        if let Some(cropping) = &mut editing.cropping {
            cropping.level = geometry;
        }
        // At its place there may be another one now.
        editing.marking.chosen = None;
        editing.is_new = true;
        self.keep_soon(cx);
    }

    /// Whether there is something to undo, and to do again.
    pub(super) fn can_step(&self) -> (bool, bool) {
        let Some(editing) = &self.editing else {
            return (false, false);
        };
        let history = match &editing.cropping {
            Some(cropping) => &cropping.history,
            None => &editing.history,
        };
        (history.can_undo(), history.can_redo())
    }

    /// Writes down what is changed, once nothing has changed for a moment.
    fn keep_soon(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(editing) = &mut self.editing else {
            return;
        };
        if editing.original.is_none() {
            return;
        }
        let pending = Pending {
            turn: editing.keeper.edits.take_turn(),
            base: editing.base,
            edit: editing.now().into(),
        };
        editing.keeper.write_soon(pending, cx, |this| {
            this.editing.as_mut().map(|editing| &mut editing.keeper)
        });
    }

    pub(super) fn perform_edit(
        &mut self,
        act: EditAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.clip_editing.is_some() {
            return self.perform_clip_edit(act, window, cx);
        }
        match act {
            EditAct::Crop if self.is_cropping() => self.finish_crop(true, cx),
            EditAct::Crop => self.begin_crop(cx),
            EditAct::Apply => self.finish_crop(true, cx),
            EditAct::Cancel => self.finish_crop(false, cx),
            EditAct::Flip => {
                self.change("", cx, |edit, size| edit.geometry.flip(size));
                self.reshaped(false);
            }
            EditAct::Tool(tool) => self.take_tool(tool, cx),
            EditAct::Mark(act) => self.act_on_mark(act, cx),
            EditAct::RemoveOriginal => self.remove_original(cx),
            EditAct::Undo => self.step(true, cx),
            EditAct::Redo => self.step(false, cx),
            EditAct::Save(act) => self.save_with(act, window, cx),
            EditAct::StopSaving | EditAct::AsFilm => {}
        }
    }

    pub(super) fn turn_edited(&mut self, by: Turn, cx: &mut Context<Self>) {
        if let Some(clip) = self.clip.as_ref().filter(|_| self.clip_editing.is_some()) {
            let quarters = u8::from(by).into();
            return clip
                .player
                .update(cx, |player, cx| player.turn_file(quarters, cx));
        }
        self.change("", cx, |edit, size| edit.geometry.turn(by, size));
        self.reshaped(true);
        self.placement.turn(by);
    }

    /// Whether this is of no use while something is edited: it is about the file, or about others.
    pub(super) fn is_for_viewing(&self, act: Act) -> bool {
        // What is played while it is edited is the same file.
        if self.clip_editing.is_some() && matches!(act, Act::Clip(_) | Act::Sound(_) | Act::Loop) {
            return false;
        }
        use Act::{Again, Clip, Delete, Frame, Go, Loop, OpenInMedia, Play, Read, Rename, Sound};
        match act {
            Go(_) | Rename | Delete | OpenInMedia | Read(_) | Again => true,
            Clip(_) | Sound(_) | Play | Loop | Frame(_) | Act::Edit | Act::Versions => true,
            // The one about a file that was in the way of what is edited.
            Act::Undo => !self.ways.last().is_some_and(|way| way.is_beside()),
            _ => false,
        }
    }

    // Drawing

    /// What is on the stage: the picture with its changes, or the file.
    pub(super) fn picture_seen(&self) -> Option<&Arc<Shown>> {
        let editing = self.editing.as_ref();
        let changed = editing.and_then(|editing| editing.shown.as_ref());
        changed.or(self.shown.as_ref())
    }

    /// Makes the picture for the stage if something has changed. What is there stays until the new one is.
    pub(super) fn draw_changes(&mut self, cx: &mut Context<Self>) {
        let room = self.room();
        let placement = self.placement;
        let Some(editing) = &mut self.editing else {
            return;
        };
        if editing.drawing.is_some() {
            return;
        }
        let (_, _, full, resized) = editing.wanted();
        let scale = placement.scale((full.0 as f32, full.1 as f32), room) * resized;
        let Some(next) = editing.next_drawn(scale) else {
            return;
        };
        let (source, copies, size) = (
            editing.source.clone(),
            editing.copies.clone(),
            editing.size(),
        );
        let known: HashSet<_> = editing.marking.rooms.keys().cloned().collect();
        let own = next.clone();
        let work = cx.background_spawn(async move {
            let next = own;
            // How much room a text takes is known only with its letters.
            let words = next.edit.marks.iter().filter_map(|mark| match &mark.shape {
                Shape::Text(words) => Some(words),
                _ => None,
            });
            let rooms = words.map(|words| ((words.text.clone(), words.bold), words));
            let rooms = rooms.filter(|(key, _)| !known.contains(key));
            let rooms: Vec<_> = rooms
                .filter_map(|(key, words)| Some((key, words.room()?)))
                .collect();
            let from = match next.copy {
                0 => &source.pixels,
                copy => &copies[copy - 1],
            };
            let mut levels = Levels::cut(render(from, size, &next.edit, next.part));
            // It stands for the whole picture.
            levels.size = full;
            (Arc::new(to_shown(levels)), rooms)
        });
        editing.drawing = Some(cx.spawn(async move |this, cx| {
            let (shown, rooms) = work.await;
            // Fails when the viewer is gone.
            let _ = this.update(cx, |this, cx| {
                if let Some(editing) = &mut this.editing {
                    editing.marking.keep_rooms(rooms, &next.edit);
                    editing.shown = Some(shown);
                    editing.drawn = Some(next);
                    editing.drawing = None;
                }
                cx.notify();
            });
        }));
    }

    /// Whether the picture on the stage is not yet what it should be.
    pub(super) fn is_drawing_changes(&self) -> bool {
        let editing = self.editing.as_ref();
        self.beginning.is_some() || editing.is_some_and(|editing| editing.drawing.is_some())
    }

    /// The size of what is on the stage, in the numbers of its placement.
    pub(super) fn seen_size(&self) -> Option<(f32, f32)> {
        self.picture_seen().map(|shown| size_of(shown))
    }

    /// What the edit is now, for tests.
    pub fn edit(&self) -> Option<PictureEdit> {
        self.editing.as_ref().map(Editing::now)
    }
}

/// Gives up reading when nobody waits for it any more.
struct StopsReading(Halt);

impl Drop for StopsReading {
    fn drop(&mut self) {
        self.0.set();
    }
}

/// The title for a file with changes that are not saved.
pub(super) const UNSAVED: &str = "Edited, not saved";
