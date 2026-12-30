//! Made-up recordings for the tests and the pictures of the player.

use deck_core::serde_json::{Value, json};
use deck_recorder::takes::fake::{FakeFile, FakeMedia, FakeWriter};
use deck_recorder::takes::{
    Edit, FileSettings, Halt, SaveEnd, SaveJob, SaveTo, Take, TakeStore, save,
};
use deck_recorder::{MANIFEST_FILE, Manifest, RecorderSettings};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

/// What a recording is made of.
pub struct Made<'a> {
    /// Names and sizes of its videos.
    pub videos: &'a [(&'a str, (u32, u32))],
    pub sounds: &'a [&'a str],
    /// One composed video as well, of this size.
    pub program: Option<(u32, u32)>,
    pub seconds: u64,
    /// When the user set a mark, in seconds.
    pub marks: &'a [u64],
    /// Who was in the call.
    pub people: &'a [&'a str],
}

impl Default for Made<'_> {
    fn default() -> Self {
        Self {
            videos: &[],
            sounds: &[],
            program: None,
            seconds: 10,
            marks: &[],
            people: &[],
        }
    }
}

/// Writes a recording into `folder`, with nonsense in its files.
pub fn write(folder: &Path, created_unix_ms: u64, made: &Made<'_>) {
    std::fs::create_dir_all(folder).unwrap();
    let length = made.seconds * 1000;
    let track = |name: &str, kind: &str, file: String, size: Option<(u32, u32)>| {
        let bytes = 1_300_000 + 90_000 * name.len();
        std::fs::write(folder.join(&file), vec![0; bytes]).unwrap();
        let mut track = json!({
            "id": name, "kind": kind, "label": name, "user_id": null, "file": file,
            "start_offset_ms": 0, "duration_ms": length, "bytes": bytes,
        });
        if let Some((width, height)) = size {
            track["width"] = width.into();
            track["height"] = height.into();
        }
        track
    };
    let videos = made.videos.iter().map(|(name, size)| {
        let kind = match name.contains("Camera") {
            true => "camera_video",
            false => "stream_video",
        };
        track(name, kind, format!("{name}.mkv"), Some(*size))
    });
    let sounds = made.sounds.iter().map(|name| {
        let kind = match name.contains("Microphone") {
            true => "local_mic",
            false => "stream_audio",
        };
        track(name, kind, format!("{name}.flac"), None)
    });
    let tracks: Vec<Value> = videos.chain(sounds).collect();
    let marks: Vec<Value> = made
        .marks
        .iter()
        .map(|second| {
            json!({
                "kind": "mark", "user_id": null, "label": "Mark", "title": "Mark",
                "start_ms": second * 1000, "end_ms": second * 1000,
            })
        })
        .collect();
    let program = made.program.map(|(width, height)| {
        std::fs::write(folder.join("program.mkv"), vec![0; 6_400_000]).unwrap();
        json!({
            "file": "program.mkv", "audio_streams": ["Mix"], "width": width, "height": height,
        })
    });
    let people = made.people.iter();
    let people: Vec<Value> = people
        .map(|name| json!({ "user_id": name, "name": name }))
        .collect();
    let manifest = json!({
        "kind": "recording", "call_type": "server", "date": "2026-12-24",
        "created_unix_ms": created_unix_ms, "duration_ms": length, "full_audio": null,
        "tracks": tracks, "marks": marks, "program": program, "complete": true,
        "participants": people,
    });
    std::fs::write(folder.join(MANIFEST_FILE), manifest.to_string()).unwrap();
}

/// Makes a version of a recording that has only these seconds of it. The program made them itself before it could
/// export, so there are some.
#[allow(dead_code, reason = "each user needs a part of it")]
pub fn write_version(folder: &Path, seconds: Range<u64>) {
    let manifest = Manifest::load(folder).unwrap();
    let take = Take::load(folder, &manifest).unwrap();
    let media = FakeMedia::of(&take);
    media.set_others(FakeFile {
        sounds: 1,
        ..FakeFile::video(1920, 1080)
    });
    let edit = Edit {
        start_ms: seconds.start * 1000,
        end_ms: Some(seconds.end * 1000),
        ..Edit::default()
    };
    let job = SaveJob {
        store: TakeStore::open(folder, false).store,
        copied: None,
        take: Arc::new(take),
        edit: Arc::new(edit),
        to: SaveTo::NewVersion,
    };
    let settings = FileSettings::from(&RecorderSettings::default());
    let (writer, halt) = (FakeWriter::new(&media), Halt::default());
    let end = save(&media, &writer, &settings, &job, &halt, &mut |_| {}).unwrap();
    assert!(matches!(end, SaveEnd::Saved(_)));
}
