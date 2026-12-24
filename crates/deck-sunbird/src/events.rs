//! What happens in a call, worked out from two consecutive states.

use std::time::Duration;

use deck_core::media::{SourceId, SourceInfo, SourceKind};

use crate::{
    protocol::{Call, Participant, Snapshot, Source, SourceType, TapStatus},
    receiver::Status,
};

/// Something that happened in Discord or to the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The connection to the plugin changed.
    Status(Status),
    /// Whether the plugin can read Discord's media changed.
    Tap(TapStatus),
    /// The user joined a call. Everybody in it follows as `ParticipantJoined`.
    CallStarted(Call),
    /// The call's channel or server was renamed.
    CallChanged(Call),
    /// The user left the call, or Discord is gone. Everybody left before that.
    CallEnded(Call),
    /// Somebody is in the call now.
    ParticipantJoined(Participant),
    /// Somebody has a new name or picture.
    ParticipantChanged(Participant),
    /// Somebody is not in the call any more.
    ParticipantLeft(Participant),
    /// Somebody muted or unmuted themselves, or was by the server.
    Muted {
        /// Who.
        user_id: String,
        /// Whether they are muted now.
        muted: bool,
    },
    /// Somebody deafened or undeafened themselves, or was by the server.
    Deafened {
        /// Who.
        user_id: String,
        /// Whether they are deafened now.
        deafened: bool,
    },
    /// Somebody began or stopped speaking.
    ///
    /// Worked out from the sound Discord receives, whether or not anybody opened it here and
    /// whether or not the plugin passes voices on. There are limits: it needs a plugin that can
    /// read Discord's media, see [`TapStatus`]. The user's own speaking comes from recording the
    /// microphone next to Discord, so it is missing if "Your microphone" is turned off in the
    /// plugin's settings or the microphone cannot be recorded.
    Speaking {
        /// Who.
        user_id: String,
        /// Whether they speak now.
        speaking: bool,
        /// When, by `MediaClock`.
        at: Duration,
    },
    /// Somebody went live.
    StreamStarted {
        /// Who.
        user_id: String,
    },
    /// Somebody's Go Live stream ended.
    StreamStopped {
        /// Who.
        user_id: String,
    },
    /// Somebody turned the camera on.
    CameraStarted {
        /// Who.
        user_id: String,
    },
    /// Somebody turned the camera off.
    CameraStopped {
        /// Who.
        user_id: String,
    },
    /// There is a new source.
    SourceAdded(DiscordSource),
    /// A source has a new name, or began or stopped being received.
    SourceChanged(DiscordSource),
    /// A source is gone. Channels opened for it stay open and continue when it is back.
    SourceRemoved(SourceId),
}

/// Something of the call that can be captured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordSource {
    /// For lists of sources. The id is the same in every call.
    pub info: SourceInfo,
    /// Whose it is.
    pub user_id: String,
    /// What it is.
    pub kind: SourceType,
    /// Whether anything of it can be received right now: its sound, its pictures or both.
    pub live: bool,
    /// Whether [`Receiver::open_audio`](crate::Receiver::open_audio) has something to give now.
    pub audio_live: bool,
    /// Whether [`Receiver::open_video`](crate::Receiver::open_video) has something to give now.
    pub video_live: bool,
    /// Why it is not live, or why only one half of it is, for the user; or empty.
    pub note: String,
}

impl DiscordSource {
    /// `None` for kinds only a newer plugin knows.
    fn new(source: &Source, snapshot: &Snapshot) -> Option<Self> {
        let participant = snapshot
            .participants
            .iter()
            .find(|p| p.user_id == source.user_id);
        let name = participant
            .map(|p| p.name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Unknown user");
        let place = snapshot.call.as_ref().map_or_else(String::new, |call| {
            if call.guild_name.is_empty() {
                call.channel_name.clone()
            } else {
                format!("{} / {}", call.guild_name, call.channel_name)
            }
        });
        let (kind, name) = match source.kind {
            SourceType::Voice => (SourceKind::DiscordUserAudio, name.to_owned()),
            SourceType::Microphone => (SourceKind::DiscordUserAudio, "Your microphone".into()),
            SourceType::Stream => (SourceKind::DiscordStream, format!("{name}'s stream")),
            SourceType::Camera => (SourceKind::DiscordCamera, format!("{name}'s camera")),
            SourceType::Unknown => return None,
        };
        Some(Self {
            info: SourceInfo::new(source.id.as_str(), kind, name).with_detail(place),
            user_id: source.user_id.clone(),
            kind: source.kind,
            live: source.live,
            audio_live: source.audio_live,
            video_live: source.video_live,
            note: source.note.clone(),
        })
    }
}

/// The sources of a state, for the app.
pub(crate) fn sources(snapshot: &Snapshot) -> Vec<DiscordSource> {
    let sources = snapshot.sources.iter();
    sources
        .filter_map(|source| DiscordSource::new(source, snapshot))
        .collect()
}

/// Everything that happened between two states, in an order that makes sense: people leave
/// before their call ends and join after it started, and a source comes after its owner.
pub(crate) fn diff(old: &Snapshot, new: &Snapshot) -> Vec<Event> {
    let mut events = Vec::new();
    if old.tap != new.tap {
        events.push(Event::Tap(new.tap.clone()));
    }
    let same_call = match (&old.call, &new.call) {
        (Some(a), Some(b)) => a.channel_id == b.channel_id,
        (None, None) => true,
        _ => false,
    };
    // Everybody in another call is somebody else.
    let after = |user: &str| {
        let mut people = new.participants.iter().filter(|_| same_call);
        people.find(|p| p.user_id == user)
    };
    let before = |user: &str| {
        let mut people = old.participants.iter().filter(|_| same_call);
        people.find(|p| p.user_id == user)
    };

    let (old_sources, new_sources) = (sources(old), sources(new));
    for source in &old_sources {
        if !new_sources.iter().any(|s| s.info.id == source.info.id) {
            events.push(Event::SourceRemoved(source.info.id.clone()));
        }
    }
    let nobody = Participant::default();
    for p in &old.participants {
        if after(&p.user_id).is_none() {
            flags(p, &nobody, &p.user_id, &mut events);
            events.push(Event::ParticipantLeft(p.clone()));
        }
    }
    if !same_call {
        events.extend(old.call.clone().map(Event::CallEnded));
        events.extend(new.call.clone().map(Event::CallStarted));
    } else if old.call != new.call {
        events.extend(new.call.clone().map(Event::CallChanged));
    }
    for p in &new.participants {
        match before(&p.user_id) {
            None => {
                events.push(Event::ParticipantJoined(p.clone()));
                flags(&nobody, p, &p.user_id, &mut events);
            }
            Some(was) => {
                if (&was.name, &was.avatar_url) != (&p.name, &p.avatar_url) {
                    events.push(Event::ParticipantChanged(p.clone()));
                }
                if was.muted != p.muted {
                    events.push(Event::Muted {
                        user_id: p.user_id.clone(),
                        muted: p.muted,
                    });
                }
                if was.deafened != p.deafened {
                    events.push(Event::Deafened {
                        user_id: p.user_id.clone(),
                        deafened: p.deafened,
                    });
                }
                flags(was, p, &p.user_id, &mut events);
            }
        }
    }
    for source in new_sources {
        match old_sources.iter().find(|s| s.info.id == source.info.id) {
            None => events.push(Event::SourceAdded(source)),
            Some(was) if *was != source => events.push(Event::SourceChanged(source)),
            Some(_) => {}
        }
    }
    events
}

/// Stream and camera, which also count when somebody joins with them or leaves with them.
fn flags(old: &Participant, new: &Participant, user_id: &str, events: &mut Vec<Event>) {
    let user_id = user_id.to_owned();
    match (old.streaming, new.streaming) {
        (false, true) => events.push(Event::StreamStarted {
            user_id: user_id.clone(),
        }),
        (true, false) => events.push(Event::StreamStopped {
            user_id: user_id.clone(),
        }),
        _ => {}
    }
    match (old.camera, new.camera) {
        (false, true) => events.push(Event::CameraStarted { user_id }),
        (true, false) => events.push(Event::CameraStopped { user_id }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::source_id;

    fn person(id: &str, name: &str) -> Participant {
        Participant {
            user_id: id.into(),
            name: name.into(),
            ..Participant::default()
        }
    }

    fn voice(id: &str) -> Source {
        Source {
            id: source_id(id, SourceType::Voice),
            kind: SourceType::Voice,
            user_id: id.into(),
            live: true,
            audio_live: true,
            video_live: false,
            note: String::new(),
        }
    }

    fn state(channel: &str, people: &[Participant]) -> Snapshot {
        Snapshot {
            call: Some(Call {
                guild_name: "Guild".into(),
                channel_id: channel.into(),
                channel_name: format!("room {channel}"),
                ..Call::default()
            }),
            participants: people.to_vec(),
            sources: people.iter().map(|p| voice(&p.user_id)).collect(),
            tap: TapStatus::default(),
        }
    }

    #[test]
    fn a_call_from_start_to_end() {
        let (ann, bob) = (person("1", "Ann"), person("2", "Bob"));
        let none = Snapshot::default();
        let first = state("7", std::slice::from_ref(&ann));
        let events = diff(&none, &first);
        assert_eq!(events[0], Event::CallStarted(first.call.clone().unwrap()));
        assert_eq!(events[1], Event::ParticipantJoined(ann.clone()));
        let Event::SourceAdded(source) = &events[2] else {
            panic!("{events:?}");
        };
        assert_eq!(source.info.kind, SourceKind::DiscordUserAudio);
        assert_eq!(source.info.name, "Ann");
        assert_eq!(source.info.detail, "Guild / room 7");
        assert_eq!(events.len(), 3);
        assert!(diff(&first, &first).is_empty());

        let loud = Participant {
            streaming: true,
            muted: true,
            ..ann.clone()
        };
        let second = state("7", &[loud.clone(), bob.clone()]);
        let user_id = || "1".to_owned();
        let events = diff(&first, &second);
        assert_eq!(
            events[..3],
            [
                Event::Muted {
                    user_id: user_id(),
                    muted: true
                },
                Event::StreamStarted { user_id: user_id() },
                Event::ParticipantJoined(bob.clone()),
            ]
        );
        // Only the picture of a source goes missing.
        let mut third = second.clone();
        third.sources[0].video_live = true;
        assert!(matches!(
            &diff(&second, &third)[..],
            [Event::SourceChanged(source)] if source.video_live
        ));
        let events = diff(&second, &none);
        assert_eq!(events.last(), Some(&Event::CallEnded(first.call.unwrap())));
        assert!(events.contains(&Event::StreamStopped { user_id: user_id() }));
        assert!(events.contains(&Event::ParticipantLeft(loud)));
    }

    #[test]
    fn moving_to_another_channel_is_a_new_call() {
        let ann = person("1", "Ann");
        let (a, b) = (
            state("7", std::slice::from_ref(&ann)),
            state("8", std::slice::from_ref(&ann)),
        );
        let events = diff(&a, &b);
        assert_eq!(
            events[..4],
            [
                Event::ParticipantLeft(ann.clone()),
                Event::CallEnded(a.call.unwrap()),
                Event::CallStarted(b.call.unwrap()),
                Event::ParticipantJoined(ann),
            ]
        );
        assert!(
            matches!(&events[4..], [Event::SourceChanged(_)]),
            "the same source in a new place"
        );
    }
}
