//! What the tests and the screenshots of the Recorder page start from.

use deck_core::serde_json::{Value, json};
use deck_recorder::MANIFEST_FILE;
use deck_sunbird::protocol::{
    Call, CallKind, Participant, Snapshot, Source, SourceType, source_id,
};
use deck_sunbird::sender::{Server, ServerConfig};
use deck_sunbird::{Endpoint, Receiver, ReceiverConfig, SunbirdSettings};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{Backends, PluginKit, PluginLibrary, ServiceError, ServiceId};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Services with this change of their back ends, as a user has them.
pub fn start(folder: &Path, change: impl FnOnce(Backends) -> Backends) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
    app.without_default_rules().unwrap();
    let backends = change(app.backends());
    app.run(backends).unwrap();
    app
}

/// The same with Discord sources, which are switched off so far. The recordings of Discord calls come
/// from "calls" in the folder, never from the user's own library.
pub fn start_with_calls(folder: &Path, change: impl FnOnce(Backends) -> Backends) -> Headless {
    let mut app = Headless::prepare(folder).unwrap();
    app.without_default_rules().unwrap();
    app.offer_discord().unwrap();
    let calls = folder.join("calls").display().to_string();
    app.services.settings.register::<SunbirdSettings>();
    app.services
        .settings
        .update::<SunbirdSettings>(|settings| settings.recordings = calls)
        .unwrap();
    let backends = change(app.backends());
    app.run(backends).unwrap();
    app
}

/// Where the Discord of this test is.
fn endpoint(folder: &Path) -> Endpoint {
    match folder.file_name() {
        // Only a pipe has an address there.
        Some(name) if cfg!(windows) => {
            let name = name.to_string_lossy();
            Endpoint::new(format!(r"\\.\pipe\rizzy-deck-recorder-{name}"))
        }
        _ => Endpoint::new(folder.join("sunbird.sock")),
    }
}

/// A Discord with the plugin, for [`with_discord`].
pub fn discord(folder: &Path) -> Server {
    let endpoint = endpoint(folder);
    let config = ServerConfig {
        endpoint,
        plugin: "1.0".into(),
    };
    Server::start(config, || {}).unwrap()
}

/// The Sunbird of the test, and a library for the plugin if this copy of the program has one.
#[allow(dead_code, reason = "not every user of this file has a plugin")]
pub fn with_plugin(folder: &Path, has_library: bool) -> impl FnOnce(Backends) -> Backends + use<> {
    let library = folder.join("plugin-library");
    std::fs::write(&library, "a library").unwrap();
    let home = folder.join("sunbird");
    std::fs::create_dir_all(&home).unwrap();
    let searching = with_discord(folder);
    move |backends| Backends {
        plugin: Some(PluginKit {
            home,
            library: has_library.then_some(PluginLibrary::File(library)),
        }),
        ..searching(backends)
    }
}

/// Connects to that Discord.
pub fn with_discord(folder: &Path) -> impl FnOnce(Backends) -> Backends + use<> {
    let endpoint = endpoint(folder);
    move |backends| Backends {
        discord: Some(Arc::new(move || {
            Receiver::start(ReceiverConfig {
                endpoint: endpoint.clone(),
                client: "test".into(),
                retry: Duration::from_millis(20),
            })
            .map_err(|error| ServiceError::unavailable(ServiceId::Discord, error))
        })),
        ..backends
    }
}

fn participant(id: &str, name: &str) -> Participant {
    Participant {
        user_id: id.into(),
        name: name.into(),
        ..Participant::default()
    }
}

/// A call of four, in which Ann streams and Ben has his camera on.
pub fn call() -> Snapshot {
    let mut ann = participant("1001", "Ann");
    ann.streaming = true;
    let mut ben = participant("1002", "Ben");
    ben.camera = true;
    let mut own = participant("1000", "Robin");
    own.is_self = true;
    let clara = participant("1003", "Clara");
    let source = |user: &str, kind: SourceType| Source {
        id: source_id(user, kind),
        kind,
        user_id: user.into(),
        live: true,
        audio_live: kind != SourceType::Camera,
        video_live: matches!(kind, SourceType::Camera | SourceType::Stream),
        note: String::new(),
    };
    Snapshot {
        call: Some(Call {
            kind: CallKind::Server,
            guild_id: Some("7".into()),
            guild_name: "Game night".into(),
            channel_id: "8".into(),
            channel_name: "Lobby".into(),
        }),
        participants: vec![own, ann, ben, clara],
        sources: vec![
            source("1000", SourceType::Microphone),
            source("1001", SourceType::Voice),
            source("1001", SourceType::Stream),
            source("1002", SourceType::Voice),
            source("1002", SourceType::Camera),
            source("1003", SourceType::Voice),
        ],
        ..Snapshot::default()
    }
}

/// Puts a recording into `folder` with a program file, and one track for each `(kind, label)`.
pub fn recording(
    folder: &Path,
    kind: &str,
    created_unix_ms: u64,
    guild: &str,
    tracks: &[(&str, &str)],
    people: &[&str],
) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("program.mkv"), vec![0; 3_400_000]).unwrap();
    let tracks: Vec<Value> = tracks
        .iter()
        .enumerate()
        .map(|(index, (kind, label))| {
            let file = format!("{index}.mka");
            std::fs::write(folder.join(&file), vec![0; 640_000]).unwrap();
            json!({
                "id": index.to_string(), "kind": kind, "label": label, "user_id": null,
                "file": file, "start_offset_ms": 0, "duration_ms": 754_000, "bytes": 640_000,
            })
        })
        .collect();
    let people: Vec<Value> = people
        .iter()
        .enumerate()
        .map(|(index, name)| {
            json!({
                "user_id": (1000 + index).to_string(), "name": name, "avatar": null,
                "is_self": index == 0,
            })
        })
        .collect();
    let manifest = json!({
        "kind": kind, "call_type": "server", "guild_name": guild, "date": "2026-12-24",
        "created_unix_ms": created_unix_ms, "duration_ms": 754_000, "full_audio": null,
        "tracks": tracks, "participants": people,
        "program": {
            "file": "program.mkv", "audio_streams": ["Mix"], "width": 1920, "height": 1080,
        },
    });
    std::fs::write(folder.join(MANIFEST_FILE), manifest.to_string()).unwrap();
}
