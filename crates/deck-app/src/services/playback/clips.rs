//! Saving a changed film or song: one of the [`Exports`](crate::services::Exports), as it may take long, with the places
//! and the trash of [`Edits`], as for a picture.

use super::Playback;
use crate::services::state::lock;
use crate::services::{Edits, ExportId, ExportWork, NotSaved, PlaybackError, Saved};
use deck_core::flume::{self, Receiver};
use deck_media::save::{NewFile, empty_beside};
use deck_media::{ContentId, FileEdit};
use deck_recorder::takes::{
    ClipFormat, Edit, FileSave, FileSettings, Halt, SaveEnd, SaveProgress, Written, save_file,
};
use deck_recorder::{RecorderError, RecorderSettings};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long it runs before it says how long it will take.
const LOOK_AHEAD: Duration = Duration::from_secs(3);

/// Where a changed film or song goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipTo {
    /// Beside the original, with the next number.
    Version,
    /// Over the original, or over the version that the edit began with.
    InPlace,
    /// Where the user wants it. The file may be there.
    Elsewhere(PathBuf),
}

/// A changed film or song to be saved.
#[derive(Clone)]
pub struct ClipJob {
    /// The file that the changes count from.
    pub original: PathBuf,
    /// What it was like when the edit began.
    pub content: ContentId,
    /// What is changed.
    pub edit: Edit,
    /// The version that the edit began with.
    pub base: Option<u32>,
    /// Where it goes.
    pub to: ClipTo,
    /// What it becomes.
    pub format: ClipFormat,
    /// From [`Edits::take_turn`], when it was asked for.
    pub turn: u64,
    /// The user has agreed that a file that another program has changed is replaced.
    pub may_replace_changed: bool,
    /// The user has agreed that the old file is gone for good.
    pub may_lose: bool,
    /// What was made already, if only its place was refused. By default nothing is.
    pub made: Made,
}

/// A finished file that has no place yet. It is gone with the last clone.
#[derive(Clone, Default)]
pub struct Made(Arc<Mutex<Option<(NewFile, Written)>>>);

/// How it ended.
pub enum ClipEnd {
    /// It is there.
    Saved(Box<Saved>),
    /// It is not. The job can be tried again, after the user has agreed to something.
    Refused(NotSaved),
    /// The user did not want it any more. Nothing has changed.
    Cancelled,
}

/// One that is being saved.
pub struct SavingClip {
    /// Which of the exports it is.
    pub id: ExportId,
    /// How it ends. Closed without an answer if it was given up before it began.
    pub end: Receiver<ClipEnd>,
}

impl Playback {
    /// Saves a changed film or song in the background. `title` says what it is, for the user. How it goes on is told by
    /// the [exports](crate::services::Exports), and how it ends here.
    ///
    /// Before a file is replaced, everything that has it open here is ended ([`Self::close_files`]).
    pub fn save_clip(&self, edits: &Edits, title: impl Into<String>, job: ClipJob) -> SavingClip {
        let (sender, end) = flume::bounded(1);
        let what = job.original.clone();
        // It is in the queue that this has, so it must not keep it.
        let this = Arc::downgrade(&self.0);
        let edits = edits.clone();
        // Closed when the work is forgotten.
        let work: ExportWork = Arc::new(move |halt, progress| {
            let ended = match this.upgrade() {
                Some(this) => Self(this).write_clip(&edits, &job, halt, progress),
                None => ClipEnd::Cancelled,
            };
            // Nobody may wait for it any more.
            let _ = sender.send(ended);
            // Whoever waits for that says what became of it.
            Ok(SaveEnd::Cancelled)
        });
        SavingClip {
            id: self.0.exports.add_quietly(title, what, work),
            end,
        }
    }

    fn write_clip(
        &self,
        edits: &Edits,
        job: &ClipJob,
        halt: &Halt,
        progress: &mut dyn FnMut(SaveProgress),
    ) -> ClipEnd {
        let _busy = edits.begin();
        match self.try_clip(edits, job, halt, progress) {
            Ok(saved) => ClipEnd::Saved(Box::new(saved)),
            Err(_) if halt.is_set() => ClipEnd::Cancelled,
            Err(error) => ClipEnd::Refused(error),
        }
    }

    fn try_clip(
        &self,
        edits: &Edits,
        job: &ClipJob,
        halt: &Halt,
        progress: &mut dyn FnMut(SaveProgress),
    ) -> Result<Saved, NotSaved> {
        let original = job.original.as_path();
        let edit = FileEdit::Timed(job.edit.clone());
        // If it is not kept, saving says so later.
        let _ = edits.keep_draft(job.turn, original, &job.content, job.base, edit.clone());
        let place = match &job.to {
            ClipTo::Version => None,
            ClipTo::InPlace => Some(edits.place_over(original, job.base)?),
            ClipTo::Elsewhere(file) => Some(edits.place_at(original, file)?),
        };
        let beside = place.as_ref().map_or(original, |place| &place.file);
        let made = lock(&job.made.0).take();
        let (new, written) = match made {
            Some(made) => made,
            None => {
                let new = empty_beside(beside, job.format.ending())?;
                let written = self.make_clip(job, &new, halt, progress)?;
                (new, written)
            }
        };
        if halt.is_set() {
            return Err(PlaybackError::from(RecorderError::Closed).into());
        }
        let about = (original, &job.content);
        let saved = match place {
            None => {
                let own = original.extension().and_then(|ending| ending.to_str());
                let own = own.filter(|_| job.format.is_of(original));
                let format = (own.unwrap_or(job.format.ending()), job.format.name());
                edits.put_version(new, about, format, &edit)?
            }
            Some(place) => {
                let replaces = place.file.exists();
                if replaces && place.is_original() && written.damage.is_some() {
                    return Err(NotSaved::Damaged);
                }
                if replaces {
                    // Open files cannot be replaced on Windows, and whoever plays it would go on with another one.
                    let real = place.file.canonicalize();
                    self.close_files(real.as_deref().unwrap_or(&place.file));
                    self.close_files(&place.file);
                }
                let may = (job.may_replace_changed, job.may_lose);
                let put = edits.put(new, place, about, &edit, may, job.format.name());
                put.map_err(|(error, new)| {
                    // Making it took a while. It is still there if the user agrees now.
                    *lock(&job.made.0) = new.map(|new| (new, written.clone()));
                    error
                })?
            }
        };
        Ok(Saved {
            damage: written.damage,
            has_lost_cover: written.has_lost_cover,
            ..saved
        })
    }

    fn make_clip(
        &self,
        job: &ClipJob,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(SaveProgress),
    ) -> Result<Written, PlaybackError> {
        let system = self.system()?;
        let (media, writer) = ((system.media)()?, (system.writer)()?);
        let settings: RecorderSettings = self.0.settings.get();
        let save = FileSave {
            file: job.original.clone(),
            edit: Arc::new(job.edit.clone()),
            format: job.format,
            settings: FileSettings::from(&settings),
            is_for_others: matches!(job.to, ClipTo::Elsewhere(_)),
        };
        let begun = Instant::now();
        let mut tell = |done: f32| {
            let spent = begun.elapsed();
            let left = (spent >= LOOK_AHEAD && done > 0.02)
                .then(|| spent.mul_f64(f64::from((1.0 - done).max(0.0) / done)));
            progress(SaveProgress { done, left });
        };
        Ok(save_file(&*media, &*writer, &save, to, halt, &mut tell)?)
    }
}
