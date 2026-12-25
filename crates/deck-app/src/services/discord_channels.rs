//! Brings the sound of a Discord call into the channels of the mixer that ask for it.
//!
//! A channel asks with its source: [`SourceConfig::push`] with the id of a Discord source, such as
//! "discord:1234:voice". It stays silent while that person is not in the call, and sounds again with
//! the next call.

use super::state::ServiceId;
use super::{Audio, Lifecycle, Media, STOP_LIMIT, Stream};
use deck_audio::{ChannelId, PushSource, PushSpec, SourceConfig};
use deck_core::flume::{self, Receiver, RecvTimeoutError, Selector, Sender};
use deck_core::media::{AudioChunk, SourceId};
use deck_sunbird::protocol::{SourceType, parse_source_id};
use std::collections::BTreeMap;
use std::time::Duration;

/// How long to wait before a source that ended is opened again.
const RETRY: Duration = Duration::from_secs(1);
/// How often the channels are looked at without news.
const CHECK: Duration = Duration::from_secs(2);

/// Feeds the channels.
pub struct DiscordChannels;

impl DiscordChannels {
    /// The Discord source that a channel with this key takes its sound from.
    pub fn source_of(key: &str) -> Option<SourceId> {
        let (_, kind) = parse_source_id(key)?;
        kind.has_audio().then(|| SourceId::new(key))
    }

    /// Whether this is the sound of somebody in a call that Discord plays on this computer as well:
    /// a voice or a stream, but not the user's own microphone.
    pub fn is_played(key: &str) -> bool {
        parse_source_id(key)
            .is_some_and(|(_, kind)| kind.has_audio() && kind != SourceType::Microphone)
    }

    pub(super) fn start(audio: &Audio, media: &Media, lifecycle: &Lifecycle) {
        let (quit, ended) = flume::bounded::<()>(0);
        let news = audio.subscribe();
        let (audio, media) = (audio.clone(), media.clone());
        let worker = std::thread::Builder::new()
            .name("discord channels".into())
            .spawn(move || {
                let mut feeds: BTreeMap<(ChannelId, SourceId), Sender<()>> = BTreeMap::new();
                loop {
                    let wanted = wanted(&audio);
                    // Dropping the sender ends the thread of a channel that is gone.
                    feeds.retain(|feed, _| wanted.contains(feed));
                    for (channel, source) in wanted {
                        feeds
                            .entry((channel, source.clone()))
                            .or_insert_with(|| spawn(&audio, &media, channel, source));
                    }
                    let goes_on = Selector::new()
                        .recv(&ended, |_| false)
                        .recv(&news, |news| news.is_ok())
                        .wait_timeout(CHECK)
                        .unwrap_or(true);
                    if !goes_on {
                        return;
                    }
                    for _ in news.try_iter() {}
                }
            });
        match worker {
            Err(error) => log::error!("Discord cannot be heard in the mixer: {error}"),
            Ok(worker) => lifecycle.on_stop(ServiceId::Discord, STOP_LIMIT, move || {
                drop(quit);
                if worker.join().is_err() {
                    log::error!("the thread of the Discord channels panicked");
                }
            }),
        }
    }
}

/// The channels to feed, and from what.
fn wanted(audio: &Audio) -> Vec<(ChannelId, SourceId)> {
    // Without an engine there is nothing to push into.
    let channels = audio.mixer().map(|mixer| mixer.config().channels);
    (channels.unwrap_or_default().into_iter())
        .filter_map(|channel| match &channel.source {
            SourceConfig::Push { key } => Some((channel.id, DiscordChannels::source_of(key)?)),
            _ => None,
        })
        .collect()
}

/// Feeds one channel on a thread of its own, until the sender is dropped.
fn spawn(audio: &Audio, media: &Media, channel: ChannelId, source: SourceId) -> Sender<()> {
    let (alive, ended) = flume::bounded::<()>(0);
    let (audio, media) = (audio.clone(), media.clone());
    let spawned = std::thread::Builder::new()
        .name("discord channel".into())
        .spawn(move || {
            let mut out = None;
            loop {
                match media.open_audio(&source) {
                    Ok(stream) => {
                        if !pump(&audio, channel, &stream, &mut out, &ended) {
                            return;
                        }
                    }
                    Err(error) => log::debug!("{source} is not in the mixer yet: {error}"),
                }
                if !matches!(ended.recv_timeout(RETRY), Err(RecvTimeoutError::Timeout)) {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        log::error!("a Discord channel stays silent: {error}");
    }
    alive
}

/// Pushes what arrives. False once the channel is gone, true when the source ended.
fn pump(
    audio: &Audio,
    channel: ChannelId,
    stream: &Stream<AudioChunk>,
    out: &mut Option<PushSource>,
    ended: &Receiver<()>,
) -> bool {
    enum Next {
        Sound(AudioChunk),
        SourceEnded,
        End,
    }
    loop {
        let next = Selector::new()
            .recv(ended, |_| Next::End)
            .recv(stream.items(), |chunk| {
                chunk.map_or(Next::SourceEnded, Next::Sound)
            })
            .wait();
        let chunk = match next {
            Next::Sound(chunk) => chunk,
            Next::SourceEnded => return true,
            Next::End => return false,
        };
        // A new engine takes its sound through a new door, and so does another format.
        if (out.as_ref()).is_none_or(|out| out.is_closed() || out.format() != chunk.format()) {
            *out = audio.mixer().ok().and_then(|mixer| {
                mixer
                    .push_source(channel, PushSpec::live(chunk.format()))
                    .ok()
            });
        }
        if let Some(out) = out {
            out.push(chunk.samples());
        }
    }
}
