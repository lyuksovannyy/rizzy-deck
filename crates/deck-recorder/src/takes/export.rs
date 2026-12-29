//! Saving an edited take: every video and sound that is not left out as a file of its own.
//!
//! [`save`] decides which files there will be and where they go, and [`write_file`] makes each of them. A sound
//! that lies in the file of its video stays there. Whoever wants
//! the videos together in one takes [`save_film`](super::save_film).

use super::edit::Edit;
use super::media::{Halt, Media};
use super::plan::Plan;
use super::store::{Replacing, Stage, TakeStore, VERSION_FILE, Version, rename};
use super::take::Take;
use super::write::{FileSettings, FileWriter, Way, write_file};
use crate::disk;
use crate::error::RecorderError;
use crate::manifest::Manifest;
use crate::naming::sanitize;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// How long it runs before it says how long it will take.
const LOOK_AHEAD: Duration = Duration::from_secs(3);

/// Where the files go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveTo {
    /// Into a new version, with the next number.
    NewVersion,
    /// Over the files of the recording, or of this version. The old ones are gone afterwards. Until all new
    /// files are finished, nothing is touched.
    InPlace {
        /// [`EditsFile::base`](super::EditsFile::base).
        version: Option<u32>,
    },
    /// Somewhere else, without a manifest. One file is saved as `folder/name.ext`; several go into a new
    /// folder `folder/name`. " (2)" is added if there is one already.
    Elsewhere {
        /// The folder the user chose.
        folder: PathBuf,
        /// The name, without an extension.
        name: String,
    },
}

/// Everything about one save. It has copies, so the user can go on editing meanwhile.
#[derive(Debug, Clone)]
pub struct SaveJob {
    /// The files beside the recording.
    pub store: TakeStore,
    /// The recording itself, which `edit` counts from, also when a version is replaced.
    pub take: Arc<Take>,
    /// The version that `take` is, if it is one, and not the recording: for a copy of it as it is.
    pub copied: Option<Version>,
    /// The changes.
    pub edit: Arc<Edit>,
    /// Where it goes.
    pub to: SaveTo,
}

/// How far a save is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SaveProgress {
    /// From 0 to 1, over all files.
    pub done: f32,
    /// How long it will take still, once that can be said.
    pub left: Option<Duration>,
}

impl SaveProgress {
    /// For something that has `done` so much of it since it was `begun`.
    pub(super) fn since(begun: Instant, done: f64) -> Self {
        let spent = begun.elapsed();
        let left = (spent >= LOOK_AHEAD && done > 0.02)
            .then(|| spent.mul_f64((1.0 - done).max(0.0) / done));
        Self {
            done: done.min(1.0) as f32,
            left,
        }
    }
}

/// What a save tells on its way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SaveNews {
    /// A few times a second.
    Progress(SaveProgress),
    /// The new files are complete, and take the places of the old ones once this was heard. Whoever has files of
    /// the recording open closes them before it returns, as open files cannot be replaced on Windows.
    Replacing,
}

/// What was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The new version, or the one that was replaced.
    pub version: Option<u32>,
    /// The files, for showing them in their folder.
    pub files: Vec<PathBuf>,
    /// The first file that could not all be read, and what was wrong with it. Something is missing in the new ones,
    /// so the user should be told, and keep the old ones.
    pub damage: Option<(PathBuf, String)>,
}

/// How a save ended, if nothing went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveEnd {
    /// Everything is there.
    Saved(Saved),
    /// It was stopped. No file is left of it, and nothing has changed.
    Cancelled,
}

/// Saves. Blocks until it is through; `halt` ends it early. After an error, too, no file is left and nothing has
/// changed. Once the old files begin to give way to the new ones, which takes a moment, it is too late to stop
/// it.
///
/// A recording that is damaged is saved as far as it can be read ([`Saved::damage`]), but not in place: then more
/// would be lost than is already.
///
/// - [`SaveTo::NewVersion`] is what the user goes on with afterwards: the next [`SaveTo::InPlace`] is for
///   it, and no longer for what was edited before. That is so unless the draft was changed meanwhile.
/// - [`SaveTo::InPlace`] without a version changes the manifest of the recording. Everything that was opened of
///   it before, the [`TakeStore`] as well, has to be opened again.
pub fn save(
    media: &dyn Media,
    writer: &dyn FileWriter,
    settings: &FileSettings,
    job: &SaveJob,
    halt: &Halt,
    news: &mut dyn FnMut(SaveNews),
) -> Result<SaveEnd, RecorderError> {
    let saver = Saver {
        media,
        writer,
        job,
        halt,
        damage: RefCell::default(),
    };
    match saver.run(settings, news) {
        Err(_) if halt.is_set() => Ok(SaveEnd::Cancelled),
        result => result.map(SaveEnd::Saved),
    }
}

struct Saver<'a> {
    media: &'a dyn Media,
    writer: &'a dyn FileWriter,
    job: &'a SaveJob,
    halt: &'a Halt,
    damage: RefCell<Option<(PathBuf, String)>>,
}

impl Saver<'_> {
    /// Something of this file cannot be read. Whoever saves in place would give up the only one there is.
    fn found_damage(&self, file: PathBuf, problem: String) -> Result<(), RecorderError> {
        if matches!(self.job.to, SaveTo::InPlace { .. }) {
            return Err(RecorderError::Damaged { file, problem });
        }
        self.damage.borrow_mut().get_or_insert((file, problem));
        Ok(())
    }

    /// Whether the files are still those that the changes were made for. Once they were trimmed, the same times are
    /// other places in them.
    fn check_current(&self) -> Result<(), RecorderError> {
        let SaveJob { store, copied, .. } = self.job;
        // Where nothing is kept beside the recording, nothing of it is replaced either.
        let is_current = !store.keeps_edits()
            || match copied {
                Some(version) => store.is_current()? && store.has_version(version)?,
                None => store.is_current()?,
            };
        match is_current {
            true => Ok(()),
            false => Err(RecorderError::Replaced),
        }
    }

    fn run(
        &self,
        settings: &FileSettings,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<Saved, RecorderError> {
        let SaveJob {
            store,
            take,
            edit,
            to,
            ..
        } = self.job;
        if !matches!(to, SaveTo::Elsewhere { .. }) && !store.keeps_edits() {
            return Err(RecorderError::NotKept);
        }
        self.check_current()?;
        // Nobody clears away what is made now.
        let _saving = store.begin_saving();
        let mut take = Take::clone(take);
        let unreadable = take.measure(self.media, self.halt);
        let left_out = |id: &str| edit.track(id).is_left_out;
        let unreadable = unreadable.into_iter().find(|(id, _)| !left_out(id));
        if let Some((_, error)) = unreadable {
            return Err(error);
        }
        let mut plan = Plan::new(&take, edit, settings, self.media, self.halt)?;
        if let Some((file, problem)) = plan.damage.take() {
            self.found_damage(file, problem)?;
        }
        let mut saved = match to {
            SaveTo::NewVersion => self.new_version(&plan, news),
            SaveTo::InPlace { version: None } => self.replace_recording(&plan, news),
            SaveTo::InPlace {
                version: Some(number),
            } => self.replace_version(&plan, *number, news),
            SaveTo::Elsewhere { folder, name } => self.elsewhere(&plan, folder, name, news),
        }?;
        saved.damage = self.damage.take();
        Ok(saved)
    }

    /// Writes the files of a plan, each to the place that `to` says. Those without one are not written.
    fn write(
        &self,
        plan: &Plan,
        to: impl Fn(usize) -> Option<PathBuf>,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<(), RecorderError> {
        let weights = plan.weights();
        let wanted = |n: &usize| to(*n).is_some();
        let total: f64 = (0..plan.files.len())
            .filter(wanted)
            .map(|n| weights[n])
            .sum();
        let mut before = 0.0;
        let begun = Instant::now();
        news(SaveNews::Progress(SaveProgress::default()));
        for (n, file) in plan.files.iter().enumerate() {
            let Some(path) = to(n) else { continue };
            if let Some(folder) = path.parent() {
                let failed = RecorderError::io(format!("cannot make {}", folder.display()));
                std::fs::create_dir_all(folder).map_err(failed)?;
            }
            let mut progress = |part: f32| {
                let done = (before + weights[n] * f64::from(part)) / total.max(f64::MIN_POSITIVE);
                news(SaveNews::Progress(SaveProgress::since(begun, done)));
            };
            let written = write_file(
                self.media,
                self.writer,
                &file.ask,
                &path,
                self.halt,
                &mut progress,
            )?;
            if let Some(problem) = written.damage {
                self.found_damage(file.ask.file.clone(), problem)?;
            }
            before += weights[n];
        }
        match self.halt.is_set() {
            true => Err(RecorderError::Closed),
            false => Ok(()),
        }
    }

    /// Writes all files of a version, with its manifest, into its stage.
    fn fill_version(
        &self,
        plan: &Plan,
        stage: &Stage,
        number: u32,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<Version, RecorderError> {
        disk::require(&stage.folder, plan.estimate())?;
        let path = |n: usize| Some(stage.folder.join(&plan.files[n].new));
        self.write(plan, path, news)?;
        let old = Manifest::load(self.job.store.folder())?;
        let size = |name: &str| size_of(&stage.folder.join(name));
        let manifest = plan.manifest(&old, size);
        deck_core::fs::save_json(stage.folder.join(VERSION_FILE), &manifest)?;
        let names = plan.files.iter().map(|file| file.new.as_str());
        Ok(Version {
            number,
            name: None,
            folder: String::new(),
            created_unix_ms: unix_ms(),
            bytes: names.map(size).sum(),
            duration_ms: plan.length_ms(),
            edit: Some(Edit::clone(&self.job.edit)),
        })
    }

    fn new_version(
        &self,
        plan: &Plan,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<Saved, RecorderError> {
        let store = &self.job.store;
        let stage = store.stage_version(None)?;
        let version = self.fill_version(plan, &stage, 0, news)?;
        let number = store.add_version(&stage, version)?;
        Ok(self.saved_version(plan, number))
    }

    fn replace_version(
        &self,
        plan: &Plan,
        number: u32,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<Saved, RecorderError> {
        let store = &self.job.store;
        let stage = store.stage_version(Some(number))?;
        let version = self.fill_version(plan, &stage, number, news)?;
        news(SaveNews::Replacing);
        store.replace_version(&stage, version)?;
        Ok(self.saved_version(plan, number))
    }

    fn saved_version(&self, plan: &Plan, number: u32) -> Saved {
        let folder = self.job.store.folder().join(super::VERSIONS_FOLDER);
        let folder = folder.join(format!("v{number}"));
        Saved {
            version: Some(number),
            files: plan
                .files
                .iter()
                .map(|file| folder.join(&file.new))
                .collect(),
            damage: None,
        }
    }

    fn replace_recording(
        &self,
        plan: &Plan,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<Saved, RecorderError> {
        let store = &self.job.store;
        let old = Manifest::load(store.folder())?;
        // What is not changed stays where it is.
        let is_new = |n: usize| plan.files[n].ask.way() != Way::Keep;
        let stage = store.stage_recording()?;
        disk::require(store.folder(), plan.estimate())?;
        let path = |n: usize| is_new(n).then(|| stage.folder.join(&plan.files[n].new));
        self.write(plan, path, news)?;
        let new: Vec<_> = (0..plan.files.len()).filter(|n| is_new(*n)).collect();
        let size = |name: &str| {
            let is_staged = new.iter().any(|n| plan.files[*n].new == name);
            let folder = if is_staged {
                &stage.folder
            } else {
                store.folder()
            };
            size_of(&folder.join(name))
        };
        let manifest = plan.manifest(&old, size);
        // Those of which nothing is left, and those whose copy has another name.
        let renamed = plan.files.iter().map(|file| &file.old);
        let is_used = |name: &String| plan.files.iter().any(|file| file.new == *name);
        let remove = plan.gone.iter().chain(renamed);
        let remove = remove.filter(|name| !is_used(name)).cloned().collect();
        let files = new.iter().map(|n| plan.files[*n].new.clone()).collect();
        news(SaveNews::Replacing);
        let replacing = Replacing {
            files,
            remove,
            manifest,
        };
        store.replace_recording(&stage, replacing)?;
        let files = plan.files.iter();
        Ok(Saved {
            version: None,
            files: files.map(|file| store.folder().join(&file.new)).collect(),
            damage: None,
        })
    }

    fn elsewhere(
        &self,
        plan: &Plan,
        folder: &Path,
        name: &str,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<Saved, RecorderError> {
        let failed = RecorderError::io(format!("cannot save in {}", folder.display()));
        let real = folder.canonicalize().map_err(failed)?;
        let own = self.job.store.folder().canonicalize();
        if own.is_ok_and(|own| real.starts_with(own)) {
            return Err(RecorderError::InsideRecording);
        }
        disk::require(folder, plan.estimate())?;
        let name = sanitize(name);
        let names = file_names(plan);
        let stage = Stage::at(free(folder, &format!(".{name}.part"), ""))?;
        let path = |n: usize| Some(stage.folder.join(&names[n]));
        self.write(plan, path, news)?;
        // The names are looked for now, as it took a while.
        let files = match names.as_slice() {
            [only] => vec![place_file(
                &stage.folder.join(only),
                folder,
                &name,
                &extension(only),
            )?],
            _ => {
                // A folder never takes the place of one with something in it.
                let place = free(folder, &name, "");
                rename(&stage.folder, &place)?;
                names.iter().map(|name| place.join(name)).collect()
            }
        };
        Ok(Saved {
            version: None,
            files,
            damage: None,
        })
    }
}

fn size_of(file: &Path) -> u64 {
    file.metadata().map_or(0, |data| data.len())
}

fn unix_ms() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX))
}

/// With its dot, or nothing.
fn extension(name: &str) -> String {
    let extension = Path::new(name).extension();
    extension.map_or_else(String::new, |own| format!(".{}", own.to_string_lossy()))
}

/// A place that is not taken: `name`, or `name (2)` and so on.
fn free(folder: &Path, name: &str, extension: &str) -> PathBuf {
    let names = (1_u32..).map(|n| match n {
        1 => format!("{name}{extension}"),
        n => format!("{name} ({n}){extension}"),
    });
    let mut places = names.map(|name| folder.join(name));
    // A link to nowhere is something, too.
    let place = places.find(|place| std::fs::symlink_metadata(place).is_err());
    place.unwrap_or_else(|| folder.join(name))
}

/// Moves a file into a folder of the user, under a name that nobody has. Renaming takes the place of whatever is
/// there, so the name is taken before, with an empty file.
pub(super) fn place_file(
    file: &Path,
    folder: &Path,
    name: &str,
    extension: &str,
) -> Result<PathBuf, RecorderError> {
    let place = loop {
        let place = free(folder, name, extension);
        let made = File::options().write(true).create_new(true).open(&place);
        match made {
            Ok(_) => break place,
            // Somebody was faster.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => {
                let what = format!("cannot write {}", place.display());
                return Err(RecorderError::io(what)(error));
            }
        }
    };
    if let Err(error) = rename(file, &place) {
        // It is the empty one.
        let _ = std::fs::remove_file(&place);
        return Err(error);
    }
    Ok(place)
}

/// What the files are called in a folder of the user: as their videos and sounds are.
fn file_names(plan: &Plan) -> Vec<String> {
    let mut taken: HashSet<String> = HashSet::new();
    let mut names = Vec::new();
    for file in &plan.files {
        let label = sanitize(&file.label);
        let extension = extension(&file.new);
        let mut name = format!("{label}{extension}");
        let mut n = 2;
        // Some file systems do not tell large letters from small ones.
        while !taken.insert(name.to_lowercase()) {
            name = format!("{label} ({n}){extension}");
            n += 1;
        }
        names.push(name);
    }
    names
}

#[cfg(test)]
mod tests;
