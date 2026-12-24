//! From what Discord's gateway says, sent by the JavaScript half, and what the media tap sees to
//! the state the app gets.

use std::collections::BTreeMap;

use deck_sunbird::{
    avatar_url,
    protocol::{Call, Participant, Snapshot, Source, SourceType, TapState, TapStatus, source_id},
};
use serde::Deserialize;

use crate::config::Config;

/// The argument of `rd_call_state`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CallState {
    pub call: Option<Call>,
    pub participants: Vec<Person>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Person {
    pub user_id: String,
    pub name: String,
    /// Avatar hash.
    pub avatar: Option<String>,
    pub is_self: bool,
    pub muted: bool,
    pub deafened: bool,
    pub streaming: bool,
    pub camera: bool,
}

/// How the media of a source is doing, by source id. Missing means not received.
pub type Received = BTreeMap<String, Health>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]
pub enum Health {
    Good,
    /// Pictures arrive, but stay in video memory; or the microphone does not work.
    Unreadable,
}

/// Whether capturing the microphone is written for this system.
const MICROPHONE: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));

pub fn snapshot(
    config: &Config,
    state: &CallState,
    received: &Received,
    tap: &TapStatus,
) -> Snapshot {
    let Some(call) = &state.call else {
        return Snapshot {
            tap: tap.clone(),
            ..Snapshot::default()
        };
    };
    let mut participants = Vec::new();
    let mut sources = Vec::new();
    for p in &state.participants {
        participants.push(Participant {
            user_id: p.user_id.clone(),
            name: p.name.clone(),
            avatar_url: avatar_url(&p.user_id, p.avatar.as_deref()),
            is_self: p.is_self,
            muted: p.muted,
            deafened: p.deafened,
            streaming: p.streaming,
            camera: p.camera,
        });
        let kinds: &[(bool, SourceType)] = if p.is_self {
            // Discord does not send the user's own stream and camera back to them.
            &[(config.microphone && MICROPHONE, SourceType::Microphone)]
        } else {
            &[
                (config.voices, SourceType::Voice),
                (config.streams && p.streaming, SourceType::Stream),
                (config.cameras && p.camera, SourceType::Camera),
            ]
        };
        for (_, kind) in kinds.iter().filter(|(on, _)| *on) {
            let id = source_id(&p.user_id, *kind);
            let (live, note) = judge(*kind, received.get(&id).copied(), tap);
            sources.push(Source {
                id,
                kind: *kind,
                user_id: p.user_id.clone(),
                live,
                note: note.to_owned(),
            });
        }
    }
    participants.sort_by(|a, b| a.user_id.cmp(&b.user_id));
    sources.sort_by(|a, b| a.id.cmp(&b.id));
    Snapshot {
        call: Some(call.clone()),
        participants,
        sources,
        tap: tap.clone(),
    }
}

/// Whether media can flow, and what to tell the user about it.
fn judge(kind: SourceType, health: Option<Health>, tap: &TapStatus) -> (bool, &str) {
    if kind == SourceType::Microphone {
        return match health {
            Some(Health::Unreadable) => (
                false,
                "Your microphone cannot be recorded. Check that parec (PulseAudio utilities) or \
                 FFmpeg is installed and which microphone is chosen in the plugin's settings.",
            ),
            _ => (true, ""),
        };
    }
    match tap.state {
        TapState::Ready => {}
        TapState::AudioOnly if kind == SourceType::Voice => {}
        TapState::AudioOnly if kind == SourceType::Stream => {
            // Its sound is there.
            return (health.is_some(), &tap.message);
        }
        _ => return (false, &tap.message),
    }
    match (health, kind) {
        (Some(Health::Good), _) => (true, ""),
        (Some(Health::Unreadable), _) => (
            false,
            "Its pictures stay in video memory. Close it in Discord and open it again.",
        ),
        (None, SourceType::Stream) => (false, "Watch the stream in Discord to receive it."),
        (None, SourceType::Camera) => (false, "Open the call in Discord to receive the camera."),
        (None, _) => (false, "Discord has received nothing from them yet."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> CallState {
        serde_json::from_str(
            r#"{"call": {"kind": "server", "guild_id": "1", "guild_name": "Birds",
                         "channel_id": "2", "channel_name": "Nest"},
                "participants": [
                  {"user_id": "30", "name": "Ann", "avatar": "ab", "streaming": true, "camera": true},
                  {"user_id": "10", "name": "me", "is_self": true, "streaming": true}]}"#,
        )
        .unwrap()
    }

    fn tap(state: TapState) -> TapStatus {
        TapStatus {
            state,
            message: "why".into(),
        }
    }

    #[test]
    fn sources_follow_settings_and_reception() {
        let received = Received::from([
            ("discord:30:voice".into(), Health::Good),
            ("discord:30:camera".into(), Health::Unreadable),
        ]);
        let all = snapshot(
            &Config::default(),
            &state(),
            &received,
            &tap(TapState::Ready),
        );
        let names: Vec<_> = all.participants.iter().map(|p| &*p.name).collect();
        assert_eq!(names, ["me", "Ann"]);
        assert!(
            all.participants[1]
                .avatar_url
                .contains("/avatars/30/ab.png")
        );
        let mut sources: Vec<_> = all.sources.iter().map(|s| (&*s.id, s.live)).collect();
        sources.retain(|s| s.0 != "discord:10:microphone");
        assert_eq!(
            sources,
            [
                ("discord:30:camera", false),
                ("discord:30:stream", false),
                ("discord:30:voice", true),
            ]
        );
        assert_eq!(all.sources.len(), 3 + usize::from(MICROPHONE));
        assert!(all.sources.iter().all(|s| s.live == s.note.is_empty()));

        let config = Config {
            voices: false,
            microphone: false,
            cameras: false,
            ..Config::default()
        };
        let some = snapshot(&config, &state(), &received, &tap(TapState::NeedsRestart));
        assert_eq!(some.sources.len(), 1);
        assert_eq!(
            (some.sources[0].live, &*some.sources[0].note),
            (false, "why")
        );
        assert_eq!(some.participants.len(), 2);
    }

    #[test]
    fn no_call_means_nothing() {
        let state = CallState {
            call: None,
            ..state()
        };
        let none = snapshot(
            &Config::default(),
            &state,
            &Received::new(),
            &tap(TapState::Ready),
        );
        assert!(none.participants.is_empty() && none.sources.is_empty());
        assert_eq!(none.tap.state, TapState::Ready);
    }
}
