//! What has been recorded: the folders of the recorder, and those of the Discord call recorder.

use super::text::{ago, moment};
use deck_recorder::takes::{EDITS_FILE, EditsFile, Version, inside};
use deck_recorder::{MANIFEST_FILE, Manifest};
use deck_sunbird::SunbirdSettings;
use deck_sunbird::recordings::Library;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A recording in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// Its folder.
    pub folder: PathBuf,
    pub manifest: Manifest,
    /// Everything it takes on the disk that the manifest knows of.
    pub bytes: u64,
    /// Whether the Discord call recorder made it, which it belongs to.
    pub is_foreign: bool,
    /// Its versions, the oldest first.
    pub versions: Vec<Version>,
    /// The files that are there, by the name in the manifest, and their sizes.
    files: HashMap<String, u64>,
}

impl Session {
    pub(super) fn load(folder: PathBuf, is_foreign: bool) -> Result<Self, String> {
        let manifest = Manifest::load(&folder)
            .map_err(|error| format!("{} cannot be read: {error}", folder.display()))?;
        let program = manifest.program.iter().flat_map(|program| {
            let more = program.more_files.iter();
            std::iter::once(&program.file).chain(more)
        });
        let size = |name: &String| {
            let data = inside(&folder, name)?.metadata().ok()?;
            data.is_file().then(|| (name.clone(), data.len()))
        };
        let program: HashMap<String, u64> = program.filter_map(size).collect();
        let others = manifest.full_audio.iter();
        let others = others.chain(manifest.tracks.iter().map(|track| &track.file));
        // Without single sources, the program is listed as a track, too.
        let tracks = (manifest.tracks.iter()).filter(|track| !program.contains_key(&track.file));
        let tracks: u64 = tracks.map(|track| track.bytes).sum();
        let mut files: HashMap<String, u64> = others.filter_map(size).collect();
        let bytes = tracks + program.values().sum::<u64>();
        files.extend(program);
        // Only to list them. Whoever opens it finds out what is wrong with the file, and repairs it.
        let edits: Option<EditsFile> = deck_core::fs::load_json(folder.join(EDITS_FILE)).ok();
        let edits = edits.filter(|edits| edits.schema <= EditsFile::SCHEMA);
        Ok(Self {
            versions: edits.map_or_else(Vec::new, |edits| edits.versions),
            bytes,
            files,
            folder,
            manifest,
            is_foreign,
        })
    }

    /// Whether these are the same files, whatever versions there are of them.
    pub fn is_same(&self, other: &Self) -> bool {
        self.folder == other.folder
            && self.manifest == other.manifest
            && self.is_foreign == other.is_foreign
            && self.files == other.files
    }

    /// What it takes on the disk with all its versions.
    pub fn all_bytes(&self) -> u64 {
        self.bytes
            + self
                .versions
                .iter()
                .map(|version| version.bytes)
                .sum::<u64>()
    }

    /// The call it recorded, if it was one with a name.
    pub fn place(&self) -> Option<String> {
        let call = &self.manifest.call;
        let place = [&call.guild_name, &call.channel_name, &call.peer_username];
        let place: Vec<&str> = place
            .into_iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .collect();
        (!place.is_empty()).then(|| place.join(" / "))
    }

    /// What it is called: the call it recorded, or what it is and when it was made.
    pub fn title(&self, now: SystemTime) -> String {
        self.place().unwrap_or_else(|| {
            let made = moment(self.manifest.created_unix_ms, now);
            format!("{}, {made}", self.what())
        })
    }

    /// The same in two lines, for where there is little room.
    pub fn title_lines(&self, now: SystemTime) -> (String, String) {
        let created = self.manifest.created_unix_ms;
        match self.place() {
            Some(place) => (place, ago(created, &self.manifest.date, now)),
            None => (self.what().to_owned(), moment(created, now)),
        }
    }

    fn what(&self) -> &'static str {
        if self.is_replay() {
            "Replay"
        } else {
            "Recording"
        }
    }

    /// The name of its folder.
    pub fn folder_name(&self) -> String {
        let name = self.folder.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    pub fn is_replay(&self) -> bool {
        self.manifest.kind == "replay"
    }

    /// Whether every source has a file of its own and nothing puts them together.
    pub fn is_split(&self) -> bool {
        !self.is_foreign && self.manifest.program.is_none() && !self.manifest.tracks.is_empty()
    }

    /// The file to open: the program, everybody's sound together, or the first track.
    pub fn main_file(&self) -> Option<PathBuf> {
        let program = self.manifest.program.as_ref().map(|program| &program.file);
        let audio = self.manifest.full_audio.as_ref();
        let tracks = self.manifest.tracks.iter().map(|track| &track.file);
        program
            .into_iter()
            .chain(audio)
            .chain(tracks)
            .find_map(|file| self.file(file))
    }

    /// The file of a track, if it was there when the list was made.
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        self.size(name)?;
        inside(&self.folder, name)
    }

    /// The size of a file.
    pub fn size(&self, name: &str) -> Option<u64> {
        self.files.get(name).copied()
    }
}

/// Every recording found, the newest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sessions {
    pub list: Vec<Session>,
    /// Folders that cannot be read, and why.
    pub problems: Vec<String>,
}

impl Sessions {
    /// Reads the folder of the recorder, and with these settings that of the Discord call recorder.
    /// Blocks.
    pub fn scan(output: &Path, sunbird: Option<&SunbirdSettings>) -> Self {
        let mut found = Self::default();
        found.add(&Library::at(output), false);
        let calls = sunbird.map(SunbirdSettings::library);
        // The recorder may write into the library of the other one.
        if let Some(calls) = calls.filter(|calls| !same_folder(calls.root(), output)) {
            found.add(&calls, true);
        }
        found
            .list
            .sort_by_key(|session| std::cmp::Reverse(session.manifest.created_unix_ms));
        found
    }

    fn add(&mut self, library: &Library, is_foreign: bool) {
        let listing = library.list();
        let damaged = listing.damaged.iter();
        self.problems.extend(damaged.map(ToString::to_string));
        for recording in listing.recordings {
            if self.list.iter().any(|known| known.folder == recording.dir) {
                continue;
            }
            match Session::load(recording.dir, is_foreign) {
                Ok(session) => self.list.push(session),
                Err(problem) => self.problems.push(problem),
            }
        }
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Deletes the folder of a recording for good. It has to have a manifest and be below `root`, so
/// that no mistake can delete anything else.
pub fn delete(folder: &Path, root: &Path) -> io::Result<()> {
    let refuse = |why: &str| {
        let problem = format!("{} is not deleted: {why}", folder.display());
        io::Error::other(problem)
    };
    if std::fs::symlink_metadata(folder)?.is_symlink() {
        return Err(refuse("it is a link"));
    }
    let (real, root) = (folder.canonicalize()?, root.canonicalize()?);
    if real == root || !real.starts_with(&root) {
        return Err(refuse("it is not in the folder for recordings"));
    }
    if !real.join(MANIFEST_FILE).is_file() {
        return Err(refuse("it is not a recording"));
    }
    std::fs::remove_dir_all(real)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use deck_recorder::{ManifestTrack, ProgramFile, TrackKind};

    /// A recording in `folder` that was made at `created` with a program file.
    pub(crate) fn write(folder: &Path, created: u64, guild: &str) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("program.mkv"), [0; 100]).unwrap();
        let mut manifest: Manifest = deck_core::serde_json::from_str(
            r#"{"kind": "recording", "call_type": "server", "date": "2026-12-24",
                "created_unix_ms": 0, "duration_ms": 65000, "full_audio": null, "tracks": []}"#,
        )
        .unwrap();
        manifest.created_unix_ms = created;
        guild.clone_into(&mut manifest.call.guild_name);
        manifest.program = Some(ProgramFile {
            file: "program.mkv".into(),
            audio_streams: vec!["Mix".into()],
            width: 1920,
            height: 1080,
            fps: None,
            file_start_ms: 0,
            more_files: Vec::new(),
            more_from_ms: Vec::new(),
        });
        manifest.save(folder).unwrap();
    }

    fn calls(folder: &Path) -> SunbirdSettings {
        SunbirdSettings {
            recordings: folder.display().to_string(),
            ..SunbirdSettings::default()
        }
    }

    #[test]
    fn lists_both_libraries_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let (own, other) = (dir.path().join("own"), dir.path().join("calls"));
        write(&own.join("first"), 1000, "");
        write(&own.join("Guild/nested"), 3000, "Guild");
        write(&other.join("call"), 2000, "Friends");
        std::fs::create_dir_all(own.join("broken")).unwrap();
        std::fs::write(own.join("broken").join(MANIFEST_FILE), "{").unwrap();

        let found = Sessions::scan(&own, Some(&calls(&other)));
        let titles: Vec<_> = found
            .list
            .iter()
            .map(|session| session.title(SystemTime::now()))
            .collect();
        assert_eq!(titles[..2], ["Guild", "Friends"]);
        // Without a call: what it is, and when it was made.
        assert!(titles[2].starts_with("Recording, "), "{titles:?}");
        assert_eq!(found.list[2].folder_name(), "first");
        let foreign: Vec<_> = found
            .list
            .iter()
            .map(|session| session.is_foreign)
            .collect();
        assert_eq!(foreign, [false, true, false]);
        assert_eq!(found.list[0].bytes, 100);
        assert!(found.list[0].main_file().unwrap().ends_with("program.mkv"));
        assert_eq!(found.problems.len(), 1);
        // What is there was looked up while the list was made, not while it is drawn.
        std::fs::remove_file(own.join("Guild/nested/program.mkv")).unwrap();
        assert_eq!(found.list[0].size("program.mkv"), Some(100));
        assert!(found.list[0].main_file().is_some());
        assert_eq!(found.list[0].size("other.mkv"), None);
        // The same folder for both is listed once, as our own.
        let found = Sessions::scan(&own, Some(&calls(&own)));
        assert_eq!(found.list.len(), 2);
        assert!(found.list.iter().all(|session| !session.is_foreign));
    }

    #[test]
    fn a_program_that_is_a_track_too_is_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), 1000, "");
        std::fs::write(dir.path().join("program_2.mkv"), [0; 30]).unwrap();
        let mut manifest = Manifest::load(dir.path()).unwrap();
        manifest.program.as_mut().unwrap().more_files = vec!["program_2.mkv".into()];
        let track = |file: &str, bytes: u64| ManifestTrack {
            id: file.into(),
            kind: TrackKind::StreamVideo,
            label: "Program".into(),
            user_id: None,
            file: file.into(),
            start_offset_ms: 0,
            file_start_ms: 0,
            duration_ms: 1,
            bytes,
            width: None,
            height: None,
            fps: None,
            marks: Vec::new(),
            source: None,
        };
        manifest.tracks = vec![
            track("program.mkv", 100),
            track("program_2.mkv", 30),
            track("camera.mkv", 5),
        ];
        manifest.save(dir.path()).unwrap();
        let session = Session::load(dir.path().to_owned(), false).unwrap();
        assert_eq!(session.bytes, 135);
        assert_eq!(session.size("program_2.mkv"), Some(30));
    }

    #[test]
    fn deletes_only_recordings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("own");
        write(&root.join("one"), 1, "");
        write(&dir.path().join("elsewhere"), 1, "");
        std::fs::create_dir_all(root.join("photos")).unwrap();
        assert!(delete(&root, &root).is_err());
        assert!(delete(&root.join("photos"), &root).is_err());
        assert!(delete(&root.join("one/.."), &root).is_err());
        assert!(delete(&dir.path().join("elsewhere"), &root).is_err());
        delete(&root.join("one"), &root).unwrap();
        assert!(!root.join("one").exists());
        assert!(root.join("photos").exists() && dir.path().join("elsewhere").exists());
    }
}
