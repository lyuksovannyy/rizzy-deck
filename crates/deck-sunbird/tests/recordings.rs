//! The library reader against folders laid out as the call recorder does.

use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

use deck_sunbird::{
    protocol::CallKind,
    recordings::{Library, Recording, RecordingError, RecordingKind, TrackKind},
};

fn write(root: &Path, dir: &str, manifest: &str, files: &[&str]) {
    let dir = root.join(dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("manifest.json"), manifest).unwrap();
    for file in files {
        fs::write(dir.join(file), b"media").unwrap();
    }
}

const SERVER: &str = r#"{
  "kind": "recording", "call_type": "server",
  "guild_id": "100", "guild_name": "Birds", "guild_icon": "abc",
  "channel_id": "200", "channel_name": "Nest", "peer_user_id": null, "peer_username": "",
  "date": "2026-12-22", "created_unix_ms": 2000000, "duration_ms": 60000,
  "full_audio": "full_audio.opus",
  "tracks": [
    {"id": "user-1", "kind": "user_audio", "label": "ann", "user_id": "1", "file": "ann.opus",
     "start_offset_ms": 250, "duration_ms": 59000, "bytes": 5,
     "marks": [{"kind": "speaking", "user_id": "1", "label": "ann", "event": "start",
                "start_ms": 300, "end_ms": 900, "title": "ann starts speaking"}]},
    {"id": "stream-2", "kind": "stream_video", "label": "bob", "user_id": "2", "file": "bob.mkv",
     "start_offset_ms": 0, "duration_ms": 60000, "bytes": 5},
    {"id": "evil", "kind": "hologram", "label": "", "user_id": null, "file": "../../../secret",
     "start_offset_ms": 0, "duration_ms": 0, "bytes": 0},
    {"id": "gone", "kind": "camera_video", "label": "", "user_id": null, "file": "gone.mkv",
     "start_offset_ms": 0, "duration_ms": 0, "bytes": 0}
  ],
  "marks": [],
  "participants": [
    {"user_id": "1", "name": "ann", "avatar": "ff", "is_self": true,
     "present": [{"start_ms": 0, "end_ms": 60000}], "states": [{"at_ms": 5, "muted": true}]},
    {"user_id": "3", "name": "cid"}
  ]
}"#;

/// Without the fields older recorders did not know.
const OLD_REPLAY: &str = r#"{
  "kind": "replay", "call_type": "dm", "guild_id": null, "guild_name": "", "channel_id": "300",
  "channel_name": "", "peer_user_id": "2", "peer_username": "bob", "date": "2026-12-23",
  "created_unix_ms": 3000000, "duration_ms": 1000, "full_audio": null, "tracks": []
}"#;

#[test]
fn reads_the_documented_layout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("secret"), "s").unwrap();
    write(
        root,
        "Server Birds (100)/Nest (200)/2026-12-22 14-46-38",
        SERVER,
        &["ann.opus", "bob.mkv", "full_audio.opus"],
    );
    write(root, "DM bob (2)/2026-12-23 10-00-00", OLD_REPLAY, &[]);
    let group = OLD_REPLAY
        .replace("\"dm\"", "\"dm_group\"")
        .replace("3000000", "1000000")
        .replace("\"channel_name\": \"\"", "\"channel_name\": \"Trio\"");
    write(root, "DM Group Trio (300)/2026-12-21 10-00-00", &group, &[]);
    write(root, ".staging/x", SERVER, &[]);
    write(root, "DM broken (4)/2026-12-20 10-00-00", "{\"kind\":", &[]);

    let listing = Library::at(root).list();
    let titles: Vec<_> = listing.recordings.iter().map(Recording::title).collect();
    assert_eq!(titles, ["bob", "Birds / Nest", "Trio"], "newest first");
    assert!(matches!(
        listing.damaged[..],
        [RecordingError::Manifest { .. }]
    ));

    let at = |ms| SystemTime::UNIX_EPOCH + Duration::from_millis(ms);
    let replay = &listing.recordings[0];
    assert_eq!(replay.manifest.kind, RecordingKind::Replay);
    assert_eq!(replay.started(), at(2_999_000), "stamped at its end");
    assert_eq!(replay.full_audio_file(), None);

    let server = &listing.recordings[1];
    assert_eq!(server.started(), at(2_000_000));
    assert_eq!(server.duration(), Duration::from_secs(60));
    assert_eq!(server.manifest.call_type, CallKind::Server);
    assert_eq!(
        server.people().into_iter().collect::<Vec<_>>(),
        ["1", "2", "3"]
    );
    let tracks = &server.manifest.tracks;
    assert_eq!(tracks[0].marks[0].event.as_deref(), Some("start"));
    assert!(tracks[1].kind.is_video());
    assert_eq!(tracks[2].kind, TrackKind::Unknown);
    let files: Vec<_> = tracks.iter().map(|t| server.track_file(t)).collect();
    assert!(files[0].as_ref().unwrap().ends_with("ann.opus"));
    assert!(files[1].is_some());
    assert_eq!(files[2], None, "outside of the recording");
    assert_eq!(files[3], None, "missing");
    assert!(server.full_audio_file().is_some());
    let ann = &server.manifest.participants[0];
    assert!(ann.is_self && ann.states[0].muted && !ann.states[0].deafened);

    // A single one can be opened by its folder or its manifest.
    assert_eq!(&Recording::open(&server.dir).unwrap(), server);
    let manifest = server.dir.join("manifest.json");
    assert_eq!(&Recording::open(manifest).unwrap(), server);
}

#[test]
fn a_library_that_does_not_exist_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let listing = Library::at(dir.path().join("nothing")).list();
    assert!(listing.recordings.is_empty() && listing.damaged.is_empty());
}
