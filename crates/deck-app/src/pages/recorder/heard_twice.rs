//! What a recording has in its video twice, because two of its sounds have it.

use crate::services::{DiscordChannels, DiscordPlace, Media, Services};
use deck_recorder::AudioTrackSpec;

/// The sounds that are in the video, as far as one may have what another has.
#[derive(Debug, Clone, Default)]
pub struct Program {
    has_desktop: bool,
    has_stream: bool,
    has_monitor: bool,
    /// The voices and streams of a Discord call with a track of their own.
    discord: Vec<String>,
    /// Those that the stream mix has.
    discord_in_stream: Vec<String>,
    /// Where Discord itself plays.
    place: DiscordPlace,
    /// The sound of the desktop has what the mixer plays in it.
    desktop_has_mixer: bool,
    /// The stream mix has everything that the computer plays.
    stream_has_desktop: bool,
}

impl Program {
    /// What is in the video of a recording with these tracks.
    pub fn of(tracks: &[AudioTrackSpec], services: &Services) -> Self {
        let audio = &services.audio;
        let program = Self {
            desktop_has_mixer: audio.desktop_has_mixer(),
            stream_has_desktop: audio.has_desktop_channel(),
            ..Self::from_tracks(tracks)
        };
        if !services.media.discord().is_offered() {
            return Self {
                discord: Vec::new(),
                ..program
            };
        }
        Self {
            place: audio.discord_place(),
            discord_in_stream: audio.discord_in_stream(),
            ..program
        }
    }

    fn from_tracks(tracks: &[AudioTrackSpec]) -> Self {
        let heard = || tracks.iter().filter(|track| track.in_program);
        let has = |id: &str| heard().any(|track| track.source_id.as_str() == id);
        let discord = heard().filter(|track| DiscordChannels::is_played(track.source_id.as_str()));
        Self {
            has_desktop: heard().any(|track| Media::is_desktop_sound(&track.source_id)),
            has_stream: has("mixer:stream"),
            has_monitor: has("mixer:monitor"),
            discord: discord.map(|track| track.name.clone()).collect(),
            ..Self::default()
        }
    }

    /// Whether the video has the whole call as Discord plays it.
    pub fn has_call(&self) -> bool {
        let has_computer = self.has_desktop || self.stream_brings_desktop();
        (has_computer && self.place.on_desktop) || (self.has_stream && self.place.in_stream)
    }

    /// Whether the video has somebody whose voice the stream mix gets a second time.
    pub fn has_call_beside_stream(&self) -> bool {
        self.has_stream && self.has_call()
    }

    /// Whether the stream mix brings the sound of the desktop, so that this need not be added.
    pub fn stream_brings_desktop(&self) -> bool {
        self.has_stream && self.stream_has_desktop
    }

    /// What is heard twice, and what helps, for the user.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.has_desktop && self.has_monitor && self.desktop_has_mixer {
            warnings.push(
                "The Monitor Mix is part of the Desktop Audio, so it is heard twice in the video."
                    .to_owned(),
            );
        } else if self.has_desktop && self.stream_brings_desktop() {
            warnings.push(
                "The Stream Mix has everything that the computer plays from a channel of the \
                 mixer, so with the Desktop Audio it is heard twice in the video. Remove the \
                 Desktop Audio, or mute that channel in the Stream Mix."
                    .to_owned(),
            );
        } else if self.has_desktop && self.has_stream && self.desktop_has_mixer {
            warnings.push(
                "What is in both the Stream Mix and the Desktop Audio, such as the soundboard, is \
                 heard twice in the video."
                    .to_owned(),
            );
        }
        let mut names = Vec::new();
        if self.has_call() {
            names.extend(self.discord.iter());
            let in_stream = self.discord_in_stream.iter().filter(|_| self.has_stream);
            names.extend(in_stream.filter(|name| !self.discord.contains(name)));
        }
        if let Some(names) = joined(&names) {
            let whole = match self.has_desktop && self.place.on_desktop {
                true => "Desktop Audio",
                false => "Stream Mix",
            };
            warnings.push(format!(
                "The {whole} has the whole call as Discord plays it, so {names} can be heard \
                 twice in the video. Take these tracks out of the video, or mute these channels \
                 in the Stream Mix."
            ));
        }
        warnings
    }
}

/// "A", "A and B" or "A, B and 3 others".
fn joined(names: &[&String]) -> Option<String> {
    Some(match names {
        [] => return None,
        [one] => (*one).clone(),
        [one, other] => format!("{one} and {other}"),
        [one, other, third] => format!("{one}, {other} and {third}"),
        [one, other, more @ ..] => format!("{one}, {other} and {} others", more.len()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(ids: &[&str]) -> Program {
        let mut tracks: Vec<_> = (ids.iter())
            .map(|id| AudioTrackSpec::new(*id, id.replace("discord:1:voice", "Ann")))
            .collect();
        let mut muted = AudioTrackSpec::new("discord:2:voice", "Ben");
        muted.in_program = false;
        tracks.push(muted);
        Program {
            place: DiscordPlace {
                on_desktop: true,
                in_stream: false,
            },
            ..Program::from_tracks(&tracks)
        }
    }

    #[test]
    fn a_new_recording_has_everything_once() {
        assert!(
            program(&["mixer:stream", "mixer:desktop"])
                .warnings()
                .is_empty()
        );
        let alone = Program {
            stream_has_desktop: true,
            desktop_has_mixer: true,
            ..program(&["mixer:stream"])
        };
        assert!(alone.warnings().is_empty());
        // The voices alone, without what the computer plays.
        assert!(program(&["discord:1:voice"]).warnings().is_empty());
    }

    #[test]
    fn a_desktop_in_the_stream_mix_is_heard_twice_on_every_system() {
        let twice = Program {
            stream_has_desktop: true,
            ..program(&["mixer:stream", "mixer:desktop"])
        };
        let [warning] = &twice.warnings()[..] else {
            panic!("{:?}", twice.warnings());
        };
        assert!(warning.contains("Remove the Desktop Audio"), "{warning}");
        let without = Program {
            has_stream: false,
            ..twice
        };
        assert!(without.warnings().is_empty());
    }

    #[test]
    fn a_desktop_with_the_mixer_in_it_is_told_apart() {
        for (mix, part) in [
            ("mixer:monitor", "The Monitor Mix is part"),
            ("mixer:stream", "such as the soundboard"),
        ] {
            let twice = Program {
                desktop_has_mixer: true,
                ..program(&[mix, "mixer:desktop"])
            };
            assert!(twice.warnings()[0].contains(part), "{mix}");
        }
    }

    #[test]
    fn somebody_in_a_call_is_heard_from_discord_as_well() {
        let own_track = program(&["mixer:desktop", "discord:1:voice"]).warnings();
        assert_eq!(own_track.len(), 1);
        assert!(own_track[0].contains("so Ann can be heard"));
        assert!(!own_track[0].contains("Ben"), "not in the video");
        // Nobody plays the user's own microphone.
        let own_voice = program(&["mixer:desktop", "discord:3:microphone"]);
        assert!(own_voice.warnings().is_empty());

        let in_mixer = |ids: &[&str]| {
            let program = Program {
                discord_in_stream: vec!["Clara".into()],
                ..program(ids)
            };
            program.warnings()
        };
        assert!(in_mixer(&["mixer:stream", "mixer:desktop"])[0].contains("so Clara can be heard"));
        assert!(in_mixer(&["mixer:desktop"]).is_empty());
        assert!(in_mixer(&["mixer:stream"]).is_empty());
    }

    #[test]
    fn a_discord_on_a_channel_is_only_where_that_is() {
        let voice = |ids: &[&str], in_stream| {
            let place = DiscordPlace {
                on_desktop: false,
                in_stream,
            };
            Program {
                place,
                ..program(ids)
            }
        };
        let ids = ["mixer:stream", "mixer:desktop", "discord:1:voice"];
        assert!(voice(&ids, true).warnings()[0].starts_with("The Stream Mix has the whole call"));
        assert!(voice(&ids, false).warnings().is_empty());
        assert!(voice(&ids[1..], true).warnings().is_empty());
    }

    #[test]
    fn many_names_are_cut_short() {
        let names = ["A", "B", "C", "D"].map(str::to_owned);
        let joined = |count: usize| joined(&names.iter().take(count).collect::<Vec<_>>());
        assert_eq!(joined(0), None);
        assert_eq!(joined(2).unwrap(), "A and B");
        assert_eq!(joined(3).unwrap(), "A, B and C");
        assert_eq!(joined(4).unwrap(), "A, B and 2 others");
    }
}
