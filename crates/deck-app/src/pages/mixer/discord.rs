//! People of the Discord call as channels of the mixer. What feeds the channels is
//! [`crate::services::DiscordChannels`].

use crate::services::DiscordChannels;
use deck_audio::{DeviceInfo, DeviceList, Direction};
use deck_sunbird::protocol::SourceType;
use deck_sunbird::{DiscordSource, Status};

/// Whether a pushed channel with this key is somebody in a Discord call.
pub fn is_channel_key(key: &str) -> bool {
    DiscordChannels::source_of(key).is_some()
}

/// What can become a channel: everything with sound, except the user's own microphone, which has a
/// channel of its own.
pub fn offered(mut sources: Vec<DiscordSource>) -> Vec<DiscordSource> {
    sources.retain(|source| source.kind.has_audio() && source.kind != SourceType::Microphone);
    sources
}

/// The icon for a voice or a stream.
pub const fn icon_of(kind: SourceType) -> &'static str {
    match kind {
        SourceType::Stream => "monitor",
        _ => "messages-square",
    }
}

/// Why there is nobody to add.
pub fn why_nobody(status: Option<&Status>, in_call: bool) -> &'static str {
    match status {
        None => "Discord is off in Settings",
        Some(Status::Searching { .. }) => "Start Discord with the Sunbird plugin first",
        Some(Status::Incompatible { .. }) => "Update Rizzy Deck and its Sunbird plugin first",
        Some(Status::Connected { .. }) if in_call => "Nobody else is in the call",
        Some(Status::Connected { .. }) => "Join a call to add its voices",
    }
}

/// The input with everything Discord plays, for where the plugin cannot get at single voices. There
/// is one on Windows, once Discord has made a sound.
pub fn whole_call(devices: &DeviceList) -> Option<&DeviceInfo> {
    let mut inputs = devices.of(Direction::Input);
    inputs.find(|device| {
        let id = device.id.as_str();
        let program = id.strip_prefix("wasapi-process:");
        program.is_some_and(|program| program.contains("discord"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_audio::DeviceId;

    #[test]
    fn the_sound_of_discord_is_found() {
        let input = |id: &str| DeviceInfo {
            id: DeviceId::new(id),
            name: id.into(),
            direction: Direction::Input,
            is_default: false,
            is_loopback: true,
            format: None,
        };
        let mut list = DeviceList(vec![
            input("wasapi:{0.0.0.00000000}.{discord}"),
            input("wasapi-process:spotify.exe"),
        ]);
        assert_eq!(whole_call(&list), None);
        list.0.push(input("wasapi-process:discordphoenix.exe"));
        assert_eq!(whole_call(&list), list.0.last());
    }
}
