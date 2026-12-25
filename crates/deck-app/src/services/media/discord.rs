//! The Discord call: who is in it, and what can be seen and heard of them.
//!
//! The receiver runs in the background and connects to the plugin whenever Discord runs.

use super::MediaError;
use crate::pages::recorder::avatar_hash;
use crate::services::diagnostics::{Diagnostic, Diagnostics};
use crate::services::state::{ServiceError, ServiceId, Slot, lock};
use crate::services::{Factory, Lifecycle, STOP_LIMIT};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Selector};
use deck_core::media::SourceKind;
use deck_core::media::{AudioRx, SourceId, VideoRx};
use deck_core::settings::{Section as _, SettingsStore};
use deck_recorder::{
    CallInfo, CallType, IsoSource, ParticipantState, Person, RecorderHandle, SourceSpec,
};
use deck_sunbird::protocol::{Call, CallKind, Participant, SourceType, TapStatus, source_id};
use deck_sunbird::{DiscordSource, Event, Receiver as Link, Status, SunbirdSettings};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The Discord side of the media hub. Clones share it; any thread may use it, and nothing blocks.
///
/// Subscribe first, then read the state, and read it again after each event that matters.
#[derive(Clone)]
pub struct Discord(Arc<Inner>);

struct Inner {
    slot: Slot<Arc<Link>>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    events: Bus<Event>,
    /// Hears who is in the call and what can be recorded of them.
    recorder: Mutex<Option<RecorderHandle>>,
    /// Whether the application has this at all.
    offered: AtomicBool,
}

impl Discord {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            slot: Slot::new(ServiceId::Discord, states.clone()),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            events: Bus::with_capacity(1024),
            recorder: Mutex::default(),
            offered: AtomicBool::new(false),
        }))
    }

    /// Whether calls can be recorded: [`super::super::ExperimentalSettings::discord`] as it was at the
    /// start. If not, nothing of Discord is to be shown.
    pub fn is_offered(&self) -> bool {
        self.0.offered.load(Ordering::Acquire)
    }

    pub(in crate::services) fn offer(&self) {
        self.0.offered.store(true, Ordering::Release);
    }

    pub(in crate::services) fn start(&self, open: &Factory<Link>, lifecycle: &Lifecycle) {
        let changes = self.0.settings.subscribe();
        let mut events = self.follow_settings(open);
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let open = open.clone();
        let worker = std::thread::Builder::new()
            .name("discord".into())
            .spawn(move || {
                enum Next {
                    Event(Event),
                    Closed,
                    Settings(String),
                    End,
                }
                loop {
                    let mut selector = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(&changes, |change| {
                            change.map_or(Next::End, |change| Next::Settings(change.section))
                        });
                    if let Some(events) = &events {
                        selector =
                            selector.recv(events, |event| event.map_or(Next::Closed, Next::Event));
                    }
                    match selector.wait() {
                        Next::Event(event) => this.on_event(event),
                        Next::Closed => events = None,
                        Next::Settings(section) if section == SunbirdSettings::NAME => {
                            let enabled = this.0.settings.get::<SunbirdSettings>().enabled;
                            if enabled != this.0.slot.get().is_ok() {
                                events = this.follow_settings(&open);
                            }
                        }
                        Next::Settings(_) => {}
                        Next::End => break,
                    }
                }
            });
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Discord, STOP_LIMIT, move || {
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the Discord thread panicked");
            }
            // Its threads end with it.
            this.0.slot.stop();
        });
    }

    fn follow_settings(&self, open: &Factory<Link>) -> Option<Receiver<Event>> {
        let slot = &self.0.slot;
        if !self.0.settings.get::<SunbirdSettings>().enabled {
            slot.off();
            self.0.diagnostics.clear(ServiceId::Discord, "link");
            self.tell_recorder();
            return None;
        }
        slot.starting();
        match open() {
            Ok(link) => {
                let events = link.events();
                let status = link.status();
                self.0.diagnostics.clear_failure(ServiceId::Discord);
                let _ = slot.ready(Arc::new(link));
                self.review(&status);
                self.tell_recorder();
                Some(events)
            }
            Err(error) => {
                self.0.diagnostics.report_failure(&error);
                slot.failed(error);
                None
            }
        }
    }

    fn on_event(&self, event: Event) {
        match &event {
            Event::Status(status) => self.review(status),
            Event::CallStarted(_)
            | Event::CallChanged(_)
            | Event::CallEnded(_)
            | Event::ParticipantJoined(_)
            | Event::ParticipantChanged(_)
            | Event::ParticipantLeft(_)
            | Event::Muted { .. }
            | Event::Deafened { .. } => self.tell_recorder(),
            _ => {}
        }
        self.0.events.publish(event);
    }

    fn review(&self, status: &Status) {
        // Waiting for Discord is the usual state and no problem.
        if let Status::Incompatible { message } = status {
            let problem = Diagnostic::warning(ServiceId::Discord, "link", message.clone());
            self.0
                .diagnostics
                .report(problem.with_fix("Update Rizzy Deck and its Sunbird plugin together."));
        } else {
            self.0.diagnostics.clear(ServiceId::Discord, "link");
        }
    }

    pub(in crate::services) fn set_recorder(&self, recorder: RecorderHandle) {
        recorder.set_calls(self.is_offered());
        *lock(&self.0.recorder) = Some(recorder);
        self.tell_recorder();
    }

    fn tell_recorder(&self) {
        if let Some(recorder) = &*lock(&self.0.recorder) {
            let people = self.participants();
            recorder.set_call(self.call().map(|call| call_info(&call, &people)));
            recorder.set_participants(people.iter().map(participant_state).collect());
        }
    }

    /// Whether the plugin is connected, and what is in the way if not.
    pub fn status(&self) -> Result<Status, ServiceError> {
        Ok(self.0.slot.get()?.status())
    }

    /// Whether sound and pictures can be had, with a hint for the user.
    pub fn tap(&self) -> Result<TapStatus, ServiceError> {
        Ok(self.0.slot.get()?.tap())
    }

    /// The call the user is in.
    pub fn call(&self) -> Option<Call> {
        self.0.slot.get().ok()?.call()
    }

    /// Who is in the call, the user included.
    pub fn participants(&self) -> Vec<Participant> {
        let link = self.0.slot.get();
        link.map(|link| link.participants()).unwrap_or_default()
    }

    /// The ids of those who speak now.
    pub fn speaking(&self) -> BTreeSet<String> {
        let link = self.0.slot.get();
        link.map(|link| link.speaking()).unwrap_or_default()
    }

    /// Voices, streams and cameras. Open them with [`super::Media`].
    pub fn sources(&self) -> Vec<DiscordSource> {
        let link = self.0.slot.get();
        link.map(|link| link.sources()).unwrap_or_default()
    }

    /// What happens in the call.
    pub fn subscribe(&self) -> Receiver<Event> {
        self.0.events.subscribe()
    }

    pub(super) fn open_video(&self, id: &SourceId) -> Result<VideoRx, MediaError> {
        let link = self.0.slot.get()?;
        let opened = link.open_video(id);
        opened.map_err(|error| MediaError::Failed(error.to_string()))
    }

    pub(super) fn open_audio(&self, id: &SourceId) -> Result<AudioRx, MediaError> {
        let link = self.0.slot.get()?;
        let opened = link.open_audio(id);
        opened.map_err(|error| MediaError::Failed(error.to_string()))
    }
}

fn some(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

fn call_info(call: &Call, people: &[Participant]) -> CallInfo {
    let mut others = people.iter().filter(|person| !person.is_self);
    let peer = others.next().filter(|_| call.kind == CallKind::Dm);
    CallInfo {
        call_type: match call.kind {
            CallKind::Server => CallType::Server,
            CallKind::Dm => CallType::Dm,
            CallKind::DmGroup => CallType::DmGroup,
        },
        guild_id: call.guild_id.clone(),
        guild_name: call.guild_name.clone(),
        channel_id: some(&call.channel_id),
        channel_name: call.channel_name.clone(),
        peer_user_id: peer.map(|peer| peer.user_id.clone()),
        peer_username: peer.map(|peer| peer.name.clone()).unwrap_or_default(),
        ..CallInfo::default()
    }
}

fn participant_state(participant: &Participant) -> ParticipantState {
    ParticipantState {
        muted: participant.muted,
        deafened: participant.deafened,
        person: person(participant),
        sources: sources_of(participant),
    }
}

/// Somebody in the call, as the recorder knows them.
pub fn person(participant: &Participant) -> Person {
    Person {
        user_id: participant.user_id.clone(),
        name: participant.name.clone(),
        avatar: avatar_hash(&participant.avatar_url),
        is_self: participant.is_self,
    }
}

/// What can be recorded of somebody in the call now. Discord does not receive the user's own camera
/// and stream, so of them it is only the microphone.
pub fn sources_of(participant: &Participant) -> Vec<IsoSource> {
    let id = &participant.user_id;
    let owner = person(participant);
    let sound = |kind| SourceId::from(source_id(id, kind));
    let (kind, media) = if participant.is_self {
        (SourceKind::Microphone, SourceType::Microphone)
    } else {
        (SourceKind::DiscordUserAudio, SourceType::Voice)
    };
    let mut sources = vec![IsoSource::audio(&participant.name, sound(media), kind)];
    if participant.camera && !participant.is_self {
        let user_id = id.clone();
        let spec = SourceSpec::DiscordCamera { user_id };
        sources.push(IsoSource::video(&participant.name, spec));
    }
    if participant.streaming && !participant.is_self {
        let user_id = id.clone();
        let spec = SourceSpec::DiscordStream { user_id };
        let video = IsoSource::video(&participant.name, spec);
        sources.push(video.with_audio(sound(SourceType::Stream)));
    }
    sources
        .into_iter()
        .map(|source| source.owned_by(owner.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_recorder::IsoMedia;

    fn participant(name: &str, is_self: bool) -> Participant {
        Participant {
            user_id: format!("id of {name}"),
            name: name.into(),
            is_self,
            ..Participant::default()
        }
    }

    #[test]
    fn a_person_has_a_source_for_everything_they_share() {
        let mut ann = Participant {
            avatar_url: "https://cdn.discordapp.com/avatars/42/abc.png?size=128".into(),
            streaming: true,
            ..participant("Ann", false)
        };
        ann.user_id = "42".into();
        let sources = sources_of(&ann);
        let [voice, stream] = &sources[..] else {
            panic!("{sources:?}");
        };
        assert!(matches!(&voice.media, IsoMedia::Audio { source, .. }
            if source.as_str() == "discord:42:voice"));
        let IsoMedia::Video { audio, .. } = &stream.media else {
            panic!("a stream is a video");
        };
        assert_eq!(audio, &[SourceId::from("discord:42:stream")]);
        let owner = voice.owner.as_ref().unwrap();
        assert_eq!(owner.avatar.as_deref(), Some("abc"));

        ann.is_self = true;
        let own = sources_of(&ann);
        assert_eq!(own.len(), 1);
        assert!(matches!(&own[0].media, IsoMedia::Audio { source, .. }
            if source.as_str() == source_id("42", SourceType::Microphone)));
    }

    #[test]
    fn a_direct_message_names_the_other_person() {
        let people = [participant("me", true), participant("Ann", false)];
        let mut call = Call {
            kind: CallKind::Dm,
            ..Call::default()
        };
        assert_eq!(call_info(&call, &people).peer_username, "Ann");
        call.kind = CallKind::Server;
        call.channel_id = "7".into();
        let info = call_info(&call, &people);
        assert_eq!(info.peer_user_id, None);
        assert_eq!(info.channel_id.as_deref(), Some("7"));
    }
}
