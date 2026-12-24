//! From what Discord's gateway says, sent by the JavaScript half, and what the media tap sees to
//! the state the app gets.

use std::collections::BTreeMap;

use deck_sunbird::{
    avatar_url,
    protocol::{
        Call, Media, Participant, Snapshot, Source, SourceType, StreamKey, TapState, TapStatus,
        source_id,
    },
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

/// How each stream of media is doing. One that is not in here is not received.
pub type Received = BTreeMap<StreamKey, Health>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]
pub enum Health {
    Good,
    /// Pictures arrive, but stay in video memory; or the microphone does not work.
    Unreadable,
    /// The other half of the source has been there for a while, and this one should be.
    Missing,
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
            let health = |media| {
                let source = id.clone();
                received.get(&StreamKey { source, media }).copied()
            };
            let (audio, video) = (health(Media::Audio), health(Media::Video));
            let (audio_live, video_live, note) = judge(*kind, audio, video, tap);
            sources.push(Source {
                id,
                kind: *kind,
                user_id: p.user_id.clone(),
                live: audio_live || video_live,
                audio_live,
                video_live,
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

/// Whether sound and pictures can flow, and what to tell the user about it.
fn judge(
    kind: SourceType,
    audio: Option<Health>,
    video: Option<Health>,
    tap: &TapStatus,
) -> (bool, bool, &str) {
    const GOOD: Option<Health> = Some(Health::Good);
    if kind == SourceType::Microphone {
        return match audio {
            Some(Health::Unreadable) => (
                false,
                false,
                "Your microphone cannot be recorded. Check that parec (PulseAudio utilities) or \
                 FFmpeg is installed and which microphone is chosen in the plugin's settings.",
            ),
            _ => (true, false, ""),
        };
    }
    if !matches!(tap.state, TapState::Ready | TapState::AudioOnly) {
        return (false, false, &tap.message);
    }
    let (audio, pictures) = (
        kind.has_audio() && audio == GOOD,
        kind.has_video() && video == GOOD,
    );
    let audio_only = tap.state == TapState::AudioOnly;
    let note = match (kind, video) {
        _ if pictures => "",
        (SourceType::Camera, _) if audio_only => &tap.message,
        (SourceType::Camera, Some(Health::Unreadable)) => {
            "Its pictures stay in video memory. Close it in Discord and open it again."
        }
        (SourceType::Camera, _) => "Open the call in Discord to receive the camera.",
        (SourceType::Stream, _) if audio && audio_only => &tap.message,
        (SourceType::Stream, Some(Health::Unreadable)) if audio => {
            "Only its sound: its pictures stay in video memory. Close it in Discord and open it \
             again."
        }
        (SourceType::Stream, Some(Health::Unreadable)) => {
            "Its pictures stay in video memory. Close it in Discord and open it again."
        }
        (SourceType::Stream, Some(Health::Missing)) if audio => {
            "Only its sound arrives. Close it in Discord and open it again to get its pictures."
        }
        (SourceType::Stream, _) if !audio => "Watch the stream in Discord to receive it.",
        (SourceType::Voice, _) if !audio => "Discord has received nothing from them yet.",
        _ => "",
    };
    (audio, pictures, note)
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
            (StreamKey::audio("discord:30:voice"), Health::Good),
            (StreamKey::video("discord:30:camera"), Health::Unreadable),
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
    fn sound_and_pictures_of_a_stream_are_told_apart() {
        use Health::{Good, Missing, Unreadable};
        let [ready, audio_only, broken] =
            [TapState::Ready, TapState::AudioOnly, TapState::NeedsRestart].map(tap);
        let check = |audio, video, tap| {
            let (audio, video, note) = judge(SourceType::Stream, audio, video, tap);
            (audio, video, !note.is_empty())
        };
        assert_eq!(check(Some(Good), Some(Good), &ready), (true, true, false));
        // The first picture may take a moment.
        assert_eq!(check(Some(Good), None, &ready), (true, false, false));
        assert_eq!(
            check(Some(Good), Some(Missing), &ready),
            (true, false, true)
        );
        assert_eq!(
            check(Some(Good), Some(Unreadable), &ready),
            (true, false, true)
        );
        assert_eq!(check(None, Some(Unreadable), &ready), (false, false, true));
        assert_eq!(check(None, Some(Good), &ready), (false, true, false));
        assert_eq!(check(None, None, &ready), (false, false, true));
        assert_eq!(check(Some(Good), None, &audio_only), (true, false, true));
        assert_eq!(check(Some(Good), Some(Good), &broken), (false, false, true));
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
