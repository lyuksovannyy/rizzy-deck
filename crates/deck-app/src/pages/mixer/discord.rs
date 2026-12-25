//! People of the Discord call as channels of the mixer. What feeds the channels is
//! [`crate::services::DiscordChannels`].

use crate::services::DiscordChannels;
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
