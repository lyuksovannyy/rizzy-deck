use super::*;
use crate::ffmpeg::Ffmpeg;
use crate::manifest::{MANIFEST_FILE, ManifestTrack, TrackKind};
use crate::settings::RecorderSettings;
use crate::takes::draw::difference;
use crate::takes::fake::{FakeFile, FakeMedia, FakeWriter};
use crate::takes::{
    DrawAsk, EDITS_FILE, FfmpegMedia, FfmpegWriter, OpenedTake, PictureAsk, TextLayer, VideoDrawer,
};
use crate::{EncoderCatalog, EncoderPreference, VideoCodec};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;

const SECOND: Duration = Duration::from_secs(1);
const FILES: [&str; 4] = [
    "Screen/stream.mkv",
    "Screen 2/stream.mkv",
    "Microphone/audio.flac",
    "Music/stream audio.flac",
];

fn split() -> Manifest {
    let track = |id: &str, file: &str, kind: TrackKind| ManifestTrack {
        id: id.into(),
        kind,
        label: id.into(),
        user_id: None,
        file: file.into(),
        start_offset_ms: 0,
        file_start_ms: 0,
        duration_ms: 10_000,
        bytes: 0,
        width: None,
        height: None,
        fps: None,
        skips_unchanged: false,
        marks: Vec::new(),
        source: None,
    };
    let json = r#"{"kind": "recording", "call_type": "server", "date": "2026-12-26",
        "created_unix_ms": 7, "duration_ms": 10000, "full_audio": null, "tracks": []}"#;
    let mut manifest: Manifest = serde_json::from_str(json).unwrap();
    manifest.tracks = vec![
        track("Screen", FILES[0], TrackKind::StreamVideo),
        track("Screen 2", FILES[1], TrackKind::StreamVideo),
        track("Microphone", FILES[2], TrackKind::LocalMic),
        track("Music", FILES[3], TrackKind::StreamAudio),
    ];
    manifest
}

/// A recording of two videos and two sounds.
struct Rig {
    dir: tempfile::TempDir,
    folder: PathBuf,
    media: FakeMedia,
    writer: FakeWriter,
}

/// Every file below a folder, with what is in it.
fn everything(folder: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            // An empty folder counts as well.
            found.insert(path.clone(), String::new());
            found.extend(everything(&path));
        } else {
            let bytes = fs::read(&path).unwrap();
            found.insert(path, String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    found
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("take");
        let media = FakeMedia::default();
        for (n, name) in FILES.into_iter().enumerate() {
            let path = folder.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("original {n}")).unwrap();
            let file = match n {
                0 => FakeFile::video(1920, 1080),
                1 => FakeFile::video(1280, 720),
                _ => FakeFile::sound(),
            };
            media.add(path, file);
        }
        split().save(&folder).unwrap();
        Self {
            dir,
            folder,
            writer: FakeWriter::new(&media),
            media,
        }
    }

    fn open(&self) -> OpenedTake {
        TakeStore::open(&self.folder, false)
    }

    fn job(&self, edit: Edit, to: SaveTo) -> SaveJob {
        let manifest = Manifest::load(&self.folder).unwrap();
        SaveJob {
            store: self.open().store,
            take: Arc::new(Take::load(&self.folder, &manifest).unwrap()),
            copied: None,
            edit: Arc::new(edit),
            to,
        }
    }

    fn save_with(
        &self,
        job: &SaveJob,
        halt: &Halt,
        news: &mut dyn FnMut(SaveNews),
    ) -> Result<SaveEnd, RecorderError> {
        let settings = FileSettings::from(&RecorderSettings::default());
        save(&self.media, &self.writer, &settings, job, halt, news)
    }

    fn save(&self, edit: Edit, to: SaveTo) -> Saved {
        let job = self.job(edit, to);
        match self.save_with(&job, &Halt::default(), &mut |_| {}).unwrap() {
            SaveEnd::Saved(saved) => saved,
            SaveEnd::Cancelled => panic!("nobody stopped it"),
        }
    }

    fn elsewhere(&self, name: &str) -> SaveTo {
        SaveTo::Elsewhere {
            folder: self.dir.path().into(),
            name: name.into(),
        }
    }

    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.folder.join(name)).unwrap_or_else(|_| "nothing".into())
    }
}

fn trim(start_ms: u64, end_ms: u64) -> Edit {
    Edit {
        start_ms,
        end_ms: Some(end_ms),
        ..Edit::default()
    }
}

#[test]
fn a_version_is_played_like_the_recording() {
    let rig = Rig::new();
    let before = everything(&rig.folder);
    let store = rig.open().store;
    store
        .update_edits(|edits| edits.draft = trim(2000, 6000))
        .unwrap();
    let mut done = Vec::new();
    let job = rig.job(trim(2000, 6000), SaveTo::NewVersion);
    let end = rig.save_with(&job, &Halt::default(), &mut |news| match news {
        SaveNews::Progress(progress) => done.push(progress.done),
        SaveNews::Replacing => panic!("nothing is replaced"),
    });
    let SaveEnd::Saved(saved) = end.unwrap() else {
        panic!("it was not stopped");
    };
    assert_eq!((saved.version, saved.files.len()), (Some(2), 4));
    assert!(saved.files.iter().all(|file| file.is_file()));
    assert!(
        done.is_sorted() && done[0] == 0.0 && done.last() == Some(&1.0),
        "{done:?}"
    );
    for (path, text) in &before {
        assert_eq!(
            rig.text(path.to_str().unwrap()),
            if path.is_dir() { "nothing" } else { text }
        );
    }

    // All files begin and end at the same time.
    let asked = rig.writer.asked();
    assert_eq!(asked.len(), 4);
    assert!(
        asked
            .iter()
            .all(|(ask, _)| ask.range() == (2 * SECOND..6 * SECOND))
    );
    let opened = rig.open();
    let version = opened.edits.version(2).unwrap();
    assert_eq!(
        (version.duration_ms, version.edit.clone()),
        (4000, Some(trim(2000, 6000)))
    );
    let sizes = saved
        .files
        .iter()
        .map(|file| file.metadata().unwrap().len());
    assert_eq!(version.bytes, sizes.sum::<u64>());
    // The next Save in place is for it, and not for the recording.
    assert_eq!(opened.edits.base, Some(2));
    let (folder, manifest) = opened.store.version(version).unwrap();
    let take = Take::load(&folder, &manifest).unwrap();
    let recording = &job.take;
    let ids = |take: &Take| -> Vec<String> {
        let tiles = take.tiles.iter().map(|tile| tile.id.clone());
        tiles
            .chain(take.sounds.iter().map(|sound| sound.id.clone()))
            .collect()
    };
    assert_eq!((ids(&take), take.kind), (ids(recording), recording.kind));
    assert_eq!(
        (take.length, take.tiles[1].size()),
        (4 * SECOND, Some((1280, 720)))
    );

    assert_eq!(rig.save(trim(0, 5000), SaveTo::NewVersion).version, Some(3));
    // One without changes is a copy.
    let copy = rig.save(Edit::default(), SaveTo::NewVersion);
    assert_eq!(fs::read_to_string(&copy.files[2]).unwrap(), "original 2");
}

#[test]
fn a_version_is_replaced_by_itself() {
    let rig = Rig::new();
    rig.save(trim(2000, 6000), SaveTo::NewVersion);
    let mut edit = trim(1000, 9000);
    edit.change_track("Music", |track| track.is_left_out = true);
    let to = SaveTo::InPlace { version: Some(2) };
    let saved = rig.save(edit.clone(), to);
    assert_eq!((saved.version, saved.files.len()), (Some(2), 3));
    let opened = rig.open();
    assert_eq!(opened.edits.versions.len(), 1);
    assert_eq!(opened.edits.versions[0].edit, Some(edit));
    assert_eq!(rig.text("versions/v2/Music/stream audio.flac"), "nothing");
    // From the files of the recording, and not once more from its own.
    assert!(
        rig.text("versions/v2/Screen/stream.mkv")
            .starts_with("1000 to 9000 of ")
    );
    assert_eq!(rig.text(FILES[0]), "original 0");

    let job = rig.job(trim(1, 5000), SaveTo::InPlace { version: Some(7) });
    let error = rig
        .save_with(&job, &Halt::default(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, RecorderError::UnknownVersion(7)), "{error}");
}

#[test]
fn the_recording_is_replaced_by_itself() {
    let rig = Rig::new();
    rig.save(trim(2000, 6000), SaveTo::NewVersion);
    let mut edit = trim(3000, 7000);
    edit.change_track("Music", |track| track.is_left_out = true);
    let job = rig.job(edit.clone(), SaveTo::InPlace { version: None });
    let late = rig.job(edit, SaveTo::NewVersion);
    let heard = Cell::new(0);
    let end = rig.save_with(&job, &Halt::default(), &mut |news| {
        if news == SaveNews::Replacing {
            heard.set(heard.get() + 1);
            assert_eq!(rig.text(FILES[0]), "original 0", "nothing has happened yet");
        }
    });
    assert!(matches!(end.unwrap(), SaveEnd::Saved(saved) if saved.files.len() == 3));
    assert_eq!(heard.get(), 1);
    for name in &FILES[..3] {
        let wanted = format!("3000 to 7000 of {}", rig.folder.join(name).display());
        assert_eq!(rig.text(name), wanted);
    }
    assert!(!rig.folder.join("Music").exists() && !rig.folder.join(".saving").exists());
    let manifest = Manifest::load(&rig.folder).unwrap();
    assert_eq!((manifest.duration_ms, manifest.tracks.len()), (4000, 3));
    assert_eq!(manifest.created_unix_ms, 7);
    let opened = rig.open();
    assert_eq!(
        (opened.edits.draft, opened.edits.base),
        (Edit::default(), None)
    );
    // The version is still there, and what it was made of is not.
    assert_eq!(opened.edits.versions[0].edit, None);
    assert!(
        rig.text("versions/v2/Screen/stream.mkv")
            .starts_with("2000 to 6000")
    );
    // What was waiting meanwhile is for other files.
    let error = rig
        .save_with(&late, &Halt::default(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, RecorderError::Replaced), "{error}");
}

#[test]
fn only_what_changes_is_replaced() {
    let rig = Rig::new();
    let mut edit = Edit::default();
    edit.change_track("Screen 2", |track| track.is_left_out = true);
    rig.save(edit, SaveTo::InPlace { version: None });
    assert_eq!(rig.writer.asked().len(), 0);
    assert_eq!(rig.text(FILES[0]), "original 0");
    assert_eq!(rig.text(FILES[1]), "nothing");
    let manifest = Manifest::load(&rig.folder).unwrap();
    assert_eq!((manifest.duration_ms, manifest.tracks.len()), (10_000, 3));
}

#[test]
fn a_text_changes_only_the_file_of_its_video() {
    let rig = Rig::new();
    let mut edit = Edit::default();
    let text = TextLayer::new("Screen 2", SECOND, 10 * SECOND);
    edit.texts.push(text.clone());
    // On a video that is gone, or left out, it is in no file.
    edit.texts.push(TextLayer {
        tile: "Screen 3".into(),
        ..text
    });
    let saved = rig.save(edit.clone(), SaveTo::NewVersion);
    let asked = rig.writer.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0.file, rig.folder.join(FILES[1]));
    assert_eq!(asked[0].0.video, "Screen 2");
    let read = |file: &PathBuf| fs::read_to_string(file).unwrap();
    assert_eq!(read(&saved.files[0]), "original 0");
    assert_ne!(read(&saved.files[1]), "original 1");
    // The version knows its texts, so it can be edited again.
    let opened = rig.open();
    assert_eq!(opened.edits.versions[0].edit.as_ref(), Some(&edit));

    // In place the file with the text is another one, and what is drawn is no change any more.
    rig.save(edit, SaveTo::InPlace { version: None });
    assert_eq!(rig.text(FILES[0]), "original 0");
    assert_ne!(rig.text(FILES[1]), "original 1");
    assert!(rig.open().edits.draft.is_empty());
}

/// The whole folder is the same afterwards, whichever file fails or is the one at which the user gives up.
#[test]
fn nothing_changes_when_a_save_fails_or_is_stopped() {
    let rig = Rig::new();
    rig.save(trim(2000, 6000), SaveTo::NewVersion);
    let store = rig.open().store;
    store
        .update_edits(|edits| edits.draft = trim(5, 500))
        .unwrap();
    let all = everything(rig.dir.path());
    let targets = [
        SaveTo::NewVersion,
        SaveTo::InPlace { version: Some(2) },
        SaveTo::InPlace { version: None },
        rig.elsewhere("Copy"),
    ];
    for to in targets {
        for file in 1..=4 {
            let edit = trim(1000, 5000);
            let writer = FakeWriter::new(&rig.media);
            writer.fail_at(file);
            let broken = Rig {
                writer,
                dir: tempfile::tempdir().unwrap(),
                folder: rig.folder.clone(),
                media: rig.media.clone(),
            };
            let job = broken.job(edit.clone(), to.clone());
            let mut heard = |news| assert_ne!(news, SaveNews::Replacing);
            let error = broken
                .save_with(&job, &Halt::default(), &mut heard)
                .unwrap_err();
            assert!(matches!(error, RecorderError::Ffmpeg { .. }), "{error}");
            assert_eq!(everything(rig.dir.path()), all, "{to:?} failed at {file}");

            broken.writer.repair();
            let halt = Halt::default();
            broken
                .writer
                .stop_at(broken.writer.asked().len() + file, &halt);
            let end = broken.save_with(&job, &halt, &mut heard).unwrap();
            assert_eq!(end, SaveEnd::Cancelled);
            assert_eq!(everything(rig.dir.path()), all, "{to:?} stopped at {file}");
        }
        // One that writes nonsense without an error.
        rig.writer.write_wrong();
        let job = rig.job(trim(1000, 5000), to.clone());
        let error = rig
            .save_with(&job, &Halt::default(), &mut |_| {})
            .unwrap_err();
        assert!(matches!(error, RecorderError::BadFile { .. }), "{error}");
        assert_eq!(everything(rig.dir.path()), all, "{to:?}");
        rig.writer.repair();
        // Stopped before it begins.
        let halt = Halt::default();
        halt.set();
        let end = rig.save_with(&job, &halt, &mut |_| {}).unwrap();
        assert_eq!(end, SaveEnd::Cancelled);
        assert_eq!(everything(rig.dir.path()), all, "{to:?}");
    }
    // A video that cannot be read is no reason to delete it.
    rig.media.change(&rig.folder.join(FILES[1]), |file| {
        file.broken = Some("Oh no".into())
    });
    let job = rig.job(trim(1000, 5000), SaveTo::InPlace { version: None });
    assert!(rig.save_with(&job, &Halt::default(), &mut |_| {}).is_err());
    assert_eq!(everything(rig.dir.path()), all);
}

/// A file that ffmpeg reads only in part becomes one that looks good and has a gap.
#[test]
fn a_damaged_recording_is_not_overwritten() {
    let rig = Rig::new();
    rig.save(trim(2000, 6000), SaveTo::NewVersion);
    let all = everything(rig.dir.path());
    let edit = trim(1000, 5000);
    for version in [None, Some(2)] {
        let job = rig.job(edit.clone(), SaveTo::InPlace { version });
        let refused = |what: &str| {
            let mut heard = |news| assert_ne!(news, SaveNews::Replacing);
            let error = rig
                .save_with(&job, &Halt::default(), &mut heard)
                .unwrap_err();
            assert!(matches!(error, RecorderError::Damaged { .. }), "{error}");
            assert_eq!(everything(rig.dir.path()), all, "{version:?}: {what}");
        };
        for file in 1..=4 {
            rig.writer.find_damage_at(rig.writer.asked().len() + file);
            refused(&format!("file {file}"));
        }
        rig.writer.repair();
        // The end that was found is wrong, so it seems to be over before the start.
        let sound = rig.folder.join(FILES[2]);
        rig.media.change(&sound, |file| {
            (file.end, file.damage) = (SECOND / 2, Some("File ended prematurely".into()));
        });
        refused("one that ends too early");
        rig.media.change(&sound, |file| *file = FakeFile::sound());
    }

    // The recording stays when something else is made of it, and the user is told.
    rig.writer.find_damage_at(rig.writer.asked().len() + 2);
    let saved = rig.save(edit.clone(), SaveTo::NewVersion);
    let (file, problem) = saved.damage.unwrap();
    assert_eq!(file, rig.folder.join(FILES[1]));
    assert_eq!(problem, "File ended prematurely");
    rig.writer.repair();
    assert_eq!(rig.save(edit, SaveTo::NewVersion).damage, None);
}

/// What failed and is tried again later counts from files that may not be there any more.
#[test]
fn a_copy_is_made_only_of_the_files_it_was_asked_of() {
    let rig = Rig::new();
    rig.save(trim(2000, 6000), SaveTo::NewVersion);
    let whole = rig.job(trim(1000, 7000), rig.elsewhere("Copy"));
    let version = rig.open().edits.versions.remove(0);
    let (folder, manifest) = rig.open().store.version(&version).unwrap();
    let mut of_version = rig.job(Edit::default(), rig.elsewhere("Copy"));
    of_version.take = Arc::new(Take::load(&folder, &manifest).unwrap());
    of_version.copied = Some(version);
    let refused = |job: &SaveJob| {
        let error = rig
            .save_with(job, &Halt::default(), &mut |_| {})
            .unwrap_err();
        assert!(matches!(error, RecorderError::Replaced), "{error}");
        assert_eq!(fs::read_dir(rig.dir.path()).unwrap().count(), 1);
    };
    // A moment later, or they would be of the same millisecond.
    std::thread::sleep(Duration::from_millis(5));
    rig.save(trim(3000, 9000), SaveTo::InPlace { version: Some(2) });
    refused(&of_version);
    rig.save(trim(1000, 7000), SaveTo::InPlace { version: None });
    refused(&whole);
    rig.open().store.delete_version(2).unwrap();
    refused(&of_version);
}

#[test]
fn a_copy_leaves_the_files_of_the_user_alone() {
    let rig = Rig::new();
    let place = |name: &str| rig.dir.path().join(name);
    let mut one = trim(1000, 5000);
    for id in ["Screen 2", "Microphone", "Music"] {
        one.change_track(id, |track| track.is_left_out = true);
    }
    fs::create_dir(place(".Film.part")).unwrap();
    let theirs = ["Film.part.mkv", ".Film.part/letter.txt"];
    for name in theirs {
        fs::write(place(name), "mine").unwrap();
    }
    let before = everything(rig.dir.path());

    // It fails, and then it works, with a file and with a folder that appear while it is written.
    let mut job = rig.job(one, rig.elsewhere("Film"));
    rig.writer.fail_at(1);
    assert!(rig.save_with(&job, &Halt::default(), &mut |_| {}).is_err());
    assert_eq!(everything(rig.dir.path()), before);
    rig.writer.repair();
    let end = rig.save_with(&job, &Halt::default(), &mut |_| {
        fs::write(place("Film.mkv"), "mine").unwrap();
    });
    let SaveEnd::Saved(saved) = end.unwrap() else {
        panic!("it was not stopped");
    };
    assert_eq!(saved.files, [place("Film (2).mkv")]);
    assert!(
        fs::read_to_string(&saved.files[0])
            .unwrap()
            .starts_with("1000 to 5000")
    );

    job.edit = Arc::new(trim(1000, 5000));
    let end = rig.save_with(&job, &Halt::default(), &mut |_| {
        fs::create_dir_all(place("Film")).unwrap();
        fs::write(place("Film/letter.txt"), "mine").unwrap();
    });
    assert!(matches!(end.unwrap(), SaveEnd::Saved(saved)
        if saved.files[0] == place("Film (2)").join("Screen.mkv")));
    for name in theirs.into_iter().chain(["Film.mkv", "Film/letter.txt"]) {
        assert_eq!(fs::read_to_string(place(name)).unwrap(), "mine", "{name}");
    }
    assert_eq!(fs::read_dir(place("")).unwrap().count(), 7);
}

/// The files that were moved already are put back when one of them cannot be.
#[cfg(unix)]
#[test]
fn an_exchange_that_fails_on_the_way_is_undone() {
    use std::os::unix::fs::PermissionsExt;
    let may_write = |folder: &Path, may: bool| {
        let mode = if may { 0o755 } else { 0o555 };
        fs::set_permissions(folder, PermissionsExt::from_mode(mode)).unwrap();
    };
    for locked in ["Screen 2", "Microphone", "Music"] {
        let rig = Rig::new();
        rig.save(trim(2000, 6000), SaveTo::NewVersion);
        let all = everything(&rig.folder);
        let folder = rig.folder.join(locked);
        let mut edit = trim(3000, 7000);
        edit.change_track("Music", |track| track.is_left_out = true);
        let job = rig.job(edit, SaveTo::InPlace { version: None });
        let result = rig.save_with(&job, &Halt::default(), &mut |news| {
            if news == SaveNews::Replacing {
                may_write(&folder, false);
            }
        });
        let is_root = fs::write(folder.join("test"), "").is_ok();
        may_write(&folder, true);
        if is_root {
            // Nothing is locked for that user.
            return;
        }
        assert!(
            matches!(result, Err(RecorderError::Io { .. })),
            "{result:?}"
        );
        assert_eq!(everything(&rig.folder), all, "{locked}");
        assert!(!rig.open().was_completed);
    }

    // The folder of the versions, for one of them.
    let rig = Rig::new();
    rig.save(trim(2000, 6000), SaveTo::NewVersion);
    let all = everything(&rig.folder);
    let edits = rig.folder.join(EDITS_FILE);
    let job = rig.job(trim(1000, 7000), SaveTo::InPlace { version: Some(2) });
    // What it knows about the version cannot be written, after the files were moved.
    let result = rig.save_with(&job, &Halt::default(), &mut |news| {
        if news == SaveNews::Replacing {
            may_write(&rig.folder, false);
        }
    });
    may_write(&rig.folder, true);
    assert!(result.is_err(), "{result:?}");
    assert!(edits.exists());
    assert_eq!(everything(&rig.folder), all);
}

#[test]
fn a_copy_goes_where_the_user_says() {
    let rig = Rig::new();
    let edit = trim(1000, 5000);
    let before = everything(&rig.folder);
    let names = |saved: &Saved| -> Vec<String> {
        let names = saved.files.iter().map(|file| {
            let name = file.strip_prefix(rig.dir.path()).unwrap();
            name.to_string_lossy().replace('\\', "/")
        });
        names.collect()
    };
    let saved = rig.save(edit.clone(), rig.elsewhere("My: film"));
    let wanted = [
        "Screen.mkv",
        "Screen 2.mkv",
        "Microphone.flac",
        "Music.flac",
    ];
    assert_eq!(names(&saved), wanted.map(|name| format!("My_ film/{name}")));
    assert!(!rig.dir.path().join("My_ film").join(MANIFEST_FILE).exists());
    let again = rig.save(edit.clone(), rig.elsewhere("My: film"));
    assert_eq!(names(&again)[0], "My_ film (2)/Screen.mkv");

    // A single file needs no folder.
    let mut one = edit.clone();
    for id in ["Screen 2", "Microphone", "Music"] {
        one.change_track(id, |track| track.is_left_out = true);
    }
    assert_eq!(
        names(&rig.save(one.clone(), rig.elsewhere("Film"))),
        ["Film.mkv"]
    );
    assert_eq!(
        names(&rig.save(one, rig.elsewhere("Film"))),
        ["Film (2).mkv"]
    );
    assert_eq!(everything(&rig.folder), before);

    for folder in [rig.folder.clone(), rig.folder.join("Screen")] {
        let name = "x".into();
        let job = rig.job(edit.clone(), SaveTo::Elsewhere { folder, name });
        let error = rig
            .save_with(&job, &Halt::default(), &mut |_| {})
            .unwrap_err();
        assert!(matches!(error, RecorderError::InsideRecording), "{error}");
    }

    // A recording of the call recorder can only be copied.
    let mut job = rig.job(edit, SaveTo::NewVersion);
    job.store = TakeStore::open(&rig.folder, true).store;
    let error = rig
        .save_with(&job, &Halt::default(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, RecorderError::NotKept), "{error}");
    job.to = rig.elsewhere("Call");
    assert!(rig.save_with(&job, &Halt::default(), &mut |_| {}).is_ok());
    assert_eq!(everything(&rig.folder), before);
}

// The test below runs ffmpeg on files that it makes itself in a temporary folder.

/// Two videos with 60 and 30 pictures a second that get brighter with every one, and two sounds that click once
/// a second. In the videos, the picture is white while there is a click.
fn real(folder: &Path) -> (FfmpegMedia, FfmpegWriter) {
    let ffmpeg = Ffmpeg::locate(None).unwrap();
    let flash = "drawbox=c=white:t=fill:enable='lt(mod(t+0.001,1),0.1)'";
    let click = "0.5*sin(2*PI*1000*t)*lt(mod(t,1),0.1)";
    for (n, name) in FILES.into_iter().enumerate() {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut command = ffmpeg.command();
        let source = match n {
            0 => format!("color=black:s=320x240:r=60:d=10,{flash}"),
            1 => format!("color=black:s=640x360:r=30:d=10,{flash}"),
            _ => format!("aevalsrc=exprs='{click}|{click}':s=48000:d=10"),
        };
        command.args(["-f", "lavfi", "-i", &source]);
        if n < 2 {
            command.args("-c:v libx264 -bf 3 -g 120 -pix_fmt yuv420p".split(' '));
        }
        assert!(command.arg(path).status().unwrap().success());
    }
    split().save(folder).unwrap();
    let encoders = EncoderCatalog::new(ffmpeg.clone());
    (FfmpegMedia::new(ffmpeg), FfmpegWriter::new(encoders))
}

/// When the first flash or click in each file of a take begins, in seconds, by reading it from its start.
fn first_events(media: &FfmpegMedia, take: &Take) -> Vec<f64> {
    use crate::takes::{SoundAsk, SoundInput};
    let mut found = Vec::new();
    for tile in &take.tiles {
        let part = &tile.parts[0];
        let rate = crate::FrameRate::whole(1000);
        let ask = PictureAsk {
            file: part.file.clone(),
            file_start: part.file_start,
            origin: part.origin,
            at: Duration::ZERO,
            rate,
            size: crate::CanvasSize::new(32, 24),
            use_hardware: false,
        };
        let mut pictures = media.pictures(&ask).unwrap();
        let at = loop {
            let picture = pictures.next().unwrap().unwrap();
            if picture.data()[32 * 12 + 16] > 128 {
                break picture.pts();
            }
        };
        found.push(at.as_secs_f64());
    }
    for sound in &take.sounds {
        let part = &sound.parts[0];
        let ask = SoundAsk {
            at: Duration::ZERO,
            sounds: vec![SoundInput {
                file: part.file.clone(),
                stream: part.stream,
                file_start: part.file_start,
                origin: part.origin,
            }],
        };
        let mut out = vec![0.0; 2 * 48_000];
        media.sounds(&ask).unwrap().read(&mut out).unwrap();
        let first = out
            .iter()
            .position(|sample: &f32| sample.abs() > 0.05)
            .unwrap();
        found.push((first / 2) as f64 / 48_000.0);
    }
    found
}

/// With the processor, and with every graphics card there is. Where there is none, it is the processor again.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_split_recording_is_saved_replaced_and_stopped_for_real() {
    use EncoderPreference::{Nvenc, Software, Vaapi};
    for (encoder, codec) in [
        (Software, VideoCodec::H264),
        (Nvenc, VideoCodec::Hevc),
        (Vaapi, VideoCodec::H264),
    ] {
        saved_for_real(encoder, codec);
    }
}

fn saved_for_real(encoder: EncoderPreference, codec: VideoCodec) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("take");
    let (media, writer) = real(&folder);
    let settings = FileSettings::from(&RecorderSettings {
        encoder,
        codec,
        ..RecorderSettings::default()
    });
    let job = |edit: &Edit, to: SaveTo| SaveJob {
        store: TakeStore::open(&folder, false).store,
        take: Arc::new(Take::load(&folder, &Manifest::load(&folder).unwrap()).unwrap()),
        copied: None,
        edit: Arc::new(edit.clone()),
        to,
    };
    let run = |job: &SaveJob, halt: &Halt, news: &mut dyn FnMut(SaveNews)| {
        save(&media, &writer, &settings, job, halt, news).unwrap()
    };
    // The next event is at 3 s, which is 0.65 s after the start.
    let check = |take: &Take| {
        assert_eq!(take.length, 5150 * SECOND / 1000);
        for file in take.tiles.iter().flat_map(|tile| &tile.parts) {
            let args = ["-loglevel", "info", "-i"].map(std::ffi::OsString::from);
            let args = args.into_iter().chain([file.file.clone().into_os_string()]);
            let said = media
                .ffmpeg()
                .ask("looking", args, 9 * SECOND, |_| {})
                .unwrap();
            let said = said
                .stderr
                .lines()
                .find(|line| line.contains("Lavc"))
                .map(str::to_owned);
            println!("{encoder:?} {codec}: {}", said.unwrap_or_default().trim());
            let end = media
                .probe(&file.file, &Halt::default())
                .unwrap()
                .end
                .unwrap();
            assert!(end.abs_diff(take.length) < SECOND / 20, "{end:?}");
        }
        for file in take.sounds.iter().flat_map(|sound| &sound.parts) {
            let end = media
                .probe(&file.file, &Halt::default())
                .unwrap()
                .end
                .unwrap();
            assert!(end.abs_diff(take.length) <= SECOND / 100, "{end:?}");
        }
        let found = first_events(&media, take);
        assert_eq!(found.len(), 4);
        for at in &found {
            assert!((at - 0.65).abs() < 0.002, "they are not in sync: {found:?}");
        }
    };
    let edit = trim(2350, 7500);
    let before = everything(&folder);
    let end = run(
        &job(&edit, SaveTo::NewVersion),
        &Halt::default(),
        &mut |_| {},
    );
    let SaveEnd::Saved(saved) = end else {
        panic!("it was not stopped");
    };
    assert_eq!((saved.version, saved.files.len()), (Some(2), 4));
    let opened = TakeStore::open(&folder, false);
    let (place, manifest) = opened.store.version(&opened.edits.versions[0]).unwrap();
    check(&Take::load(&place, &manifest).unwrap());
    opened.store.delete_version(2).unwrap();
    fs::remove_file(folder.join(EDITS_FILE)).unwrap();
    assert_eq!(everything(&folder), before, "the recording is as it was");

    // Stopped in the second of its files.
    let halt = Halt::default();
    let in_place = job(&edit, SaveTo::InPlace { version: None });
    let end = run(&in_place, &halt, &mut |news| {
        if matches!(news, SaveNews::Progress(progress) if progress.done > 0.4) {
            halt.set();
        }
    });
    assert_eq!(end, SaveEnd::Cancelled);
    assert_eq!(everything(&folder), before, "the recording is as it was");

    run(&in_place, &Halt::default(), &mut |_| {});
    check(&Take::load(&folder, &Manifest::load(&folder).unwrap()).unwrap());
    let names: Vec<_> = everything(&folder)
        .into_keys()
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(
        names.len(),
        6,
        "four files, the manifest and the edits: {names:?}"
    );

    // Once more, from files that this encoder made: nothing in them is taken for damage.
    run(
        &job(&trim(500, 4000), SaveTo::InPlace { version: None }),
        &Halt::default(),
        &mut |_| {},
    );
    assert_eq!(Manifest::load(&folder).unwrap().duration_ms, 3500);
}

/// A text on the second video is in its file as the player shows it, and in no other.
#[test]
#[ignore = "needs ffmpeg and a font on the system; private: only files it makes itself"]
fn a_text_is_only_in_the_file_of_its_video_for_real() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("take");
    let (media, writer) = real(&folder);
    let halt = Halt::default();
    let mut take = Take::load(&folder, &Manifest::load(&folder).unwrap()).unwrap();
    assert!(take.measure(&media, &halt).is_empty());
    let mut edit = trim(1500, 9000);
    let mut text = TextLayer::new("Screen 2", 2 * SECOND, take.length);
    (text.text, text.end_ms) = ("Only here".into(), 4000);
    edit.texts.push(text);
    let job = SaveJob {
        store: TakeStore::open(&folder, false).store,
        take: Arc::new(take.clone()),
        copied: None,
        edit: Arc::new(edit.clone()),
        to: SaveTo::NewVersion,
    };
    let settings = FileSettings::from(&RecorderSettings {
        encoder: EncoderPreference::Software,
        ..RecorderSettings::default()
    });
    let end = save(&media, &writer, &settings, &job, &halt, &mut |_| {}).unwrap();
    assert!(matches!(end, SaveEnd::Saved(Saved { damage: None, .. })));
    let opened = TakeStore::open(&folder, false);
    let (place, manifest) = opened.store.version(&opened.edits.versions[0]).unwrap();
    let mut new = Take::load(&place, &manifest).unwrap();
    assert!(new.measure(&media, &halt).is_empty());

    let look = |take: &Take, tile: usize, edit: &Edit, millis: u64| {
        let at = Duration::from_millis(millis);
        let video = take.tiles[tile].video_at(at).unwrap();
        let size = video.canvas(edit);
        let part = &take.tiles[tile].parts[0];
        let ask = PictureAsk {
            file: part.file.clone(),
            file_start: part.file_start,
            origin: part.origin,
            at,
            rate: crate::FrameRate::FPS_30,
            size,
            use_hardware: false,
        };
        let picture = media.pictures(&ask).unwrap().next().unwrap().unwrap();
        let length = take.length;
        let ask = DrawAsk {
            edit,
            video,
            size,
            length,
            at,
        };
        VideoDrawer::new().draw(&ask, &picture).unwrap()
    };
    let nothing = Edit::default();
    for (at, has_text) in [(1700, false), (2500, true), (3900, true), (4500, false)] {
        for tile in 0..2 {
            let shown = look(&take, tile, &edit, at);
            let saved = look(&new, tile, &nothing, at - 1500);
            let (_, mean) = difference(&shown, &saved);
            assert!(mean < 1.0, "video {tile} at {at}: {mean}");
            // Everything but the text is black then.
            let bright = saved.data().as_chunks::<4>().0.iter();
            let bright = bright.filter(|pixel| pixel[1] > 200).count();
            assert_eq!(bright > 100, has_text && tile == 1, "video {tile} at {at}");
        }
    }
}

/// In each of these files a part is overwritten, or the end is missing. ffmpeg calls all of that a success.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_damaged_recording_is_not_overwritten_for_real() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("take");
    let (media, writer) = real(&folder);
    let settings = FileSettings::from(&RecorderSettings {
        encoder: EncoderPreference::Software,
        ..RecorderSettings::default()
    });
    let run = |edit: Edit, to: SaveTo| {
        let job = SaveJob {
            store: TakeStore::open(&folder, false).store,
            take: Arc::new(Take::load(&folder, &Manifest::load(&folder).unwrap()).unwrap()),
            copied: None,
            edit: Arc::new(edit),
            to,
        };
        save(
            &media,
            &writer,
            &settings,
            &job,
            &Halt::default(),
            &mut |_| {},
        )
    };
    for name in FILES {
        let path = folder.join(name);
        let good = fs::read(&path).unwrap();
        let (len, middle) = (good.len(), good.len() / 2);
        let mut overwritten = good.clone();
        overwritten[middle..middle + len / 10].fill(0);
        for (what, bytes) in [
            ("overwritten", &overwritten[..]),
            ("cut off", &good[..middle]),
        ] {
            fs::write(&path, bytes).unwrap();
            let before = everything(&folder);
            let result = run(trim(1000, 9500), SaveTo::InPlace { version: None });
            let Err(error) = result else {
                panic!("{name}, {what}: {result:?}");
            };
            println!("{name}, {what}: {error}");
            assert!(matches!(error, RecorderError::Damaged { .. }), "{error}");
            assert!(
                everything(&folder) == before,
                "{name}, {what}: it has changed"
            );
        }
        // What can be read of it is saved beside it.
        let saved = run(trim(1000, 9500), SaveTo::NewVersion).unwrap();
        assert!(matches!(saved, SaveEnd::Saved(saved) if saved.damage.is_some()));
        fs::write(&path, good).unwrap();
    }
    let saved = run(trim(1000, 9500), SaveTo::InPlace { version: None }).unwrap();
    assert!(matches!(saved, SaveEnd::Saved(saved) if saved.damage.is_none()));
}
