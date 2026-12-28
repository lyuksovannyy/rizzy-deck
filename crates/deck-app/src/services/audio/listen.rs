//! A few seconds of sound for recognizing a song.
//!
//! [`Audio::open_listener`] opens the source and [`Audio::listen_sources`] lists what else there is to
//! choose. Nothing is opened before that, and all of it is closed when the listener is dropped. The sound is
//! in memory only.
//!
//! | Source | How it is recorded |
//! |---|---|
//! | What I hear, on Linux and Windows | What the default output plays. If the monitor mix plays on another output, that mix as well |
//! | What I hear, on macOS | The sound of every other application, and the monitor mix |
//! | A channel or a mix of the mixer | A tap of the running mixer |
//! | A microphone or another input | The device |
//! | One application, on Linux and Windows | Its copy, as the recorder does it. The application goes on playing where it does |
//!
//! Devices are opened by an engine of its own, also while the mixer runs. So it works with the mixer off, and
//! no channel, output or stream of the mixer changes. That engine never gets a configuration, so it plays
//! into no output.
//!
//! No output is made or removed for what the user hears, a channel or a microphone. That matters because the
//! session manager of Linux pauses the media players that play into an output which goes away.
//!
//! Run on Linux, in a PipeWire session for tests. Not run on Windows and macOS yet.

use super::own::Guarded;
use super::{APP_PREFIX, Audio, DESKTOP, INPUT_PREFIX, is_named, parse_tap};
use crate::services::DiscordChannels;
use crate::services::routing::{Copied, SoundCopy};
use crate::services::state::lock;
use deck_audio::{
    AudioEngine, Backend, ChannelId, DESKTOP_SOUND, DeviceId, DeviceList, DeviceSelection,
    Direction, Endpoint, EngineConfig, MixId, MixerHandle, SourceConfig, StreamState, TapPoint,
};
use deck_core::media::{AudioRx, SourceId, SourceInfo, SourceKind};
use deck_core::platform::Platform;
use deck_songs::{Access, Sound, SoundError, SoundStatus, WHAT_I_HEAR};

/// How the engine begins when the system refuses a device. Behind it is what to do.
const DENIED: &str = "access to the audio device was denied: ";

impl Audio {
    /// What can be listened to besides [`WHAT_I_HEAR`]: the mixes and channels, applications that play now, and
    /// microphones. While the mixer is off, only microphones.
    ///
    /// Opens nothing. While the mixer is off it asks the audio system, which can take a moment, so call it on a
    /// worker thread.
    pub fn listen_sources(&self) -> Vec<SourceInfo> {
        let Ok(mixer) = self.mixer() else {
            return self.microphones_without_mixer();
        };
        let config = mixer.config();
        let mut sources = self.tap_sources();
        sources.retain_mut(|source| {
            if source.id.as_str() == DESKTOP {
                return false;
            }
            let Some(TapPoint::ChannelPreFader(id)) = parse_tap(&source.id) else {
                return true;
            };
            // Not what only recordings from before still ask for.
            let Some(channel) = config.channel(id) else {
                return false;
            };
            if let SourceConfig::Push { key } = &channel.source
                && DiscordChannels::is_played(key)
            {
                source.kind = SourceKind::DiscordUserAudio;
            }
            // The sound of the routes never enters the mixer, so there is nothing to hear in that channel.
            !channel.source.is_outside()
        });
        sources
    }

    /// The application that a source of this id is the sound of.
    pub(crate) fn app_of(source: &str) -> Option<&str> {
        source.strip_prefix(APP_PREFIX)
    }

    /// What kind of source this is, as far as its id says.
    pub(crate) fn kind_of(source: &str) -> SourceKind {
        if source == WHAT_I_HEAR {
            SourceKind::SystemAudio
        } else if source.starts_with(INPUT_PREFIX) {
            SourceKind::Microphone
        } else if source.starts_with(APP_PREFIX) {
            SourceKind::AppAudio
        } else {
            SourceKind::Mix
        }
    }

    fn microphones_without_mixer(&self) -> Vec<SourceInfo> {
        let devices = self.audio_system().and_then(|mut system| {
            let devices = system.devices();
            devices.map_err(|error| SoundError::Device(error.to_string()))
        });
        let devices = devices.unwrap_or_else(|error| {
            log::warn!("no microphones to listen to: {error}");
            DeviceList::default()
        });
        let own = lock(&self.0.own).clone();
        let inputs = devices.of(Direction::Input);
        let inputs = inputs.filter(|input| {
            !input.is_loopback && !is_named(input, &own) && !self.0.inputs.is_own(input)
        });
        let inputs = inputs.map(|input| {
            let id = format!("{INPUT_PREFIX}{}", input.id.as_str());
            SourceInfo::new(id, SourceKind::Microphone, input.name.clone()).with_detail("Input")
        });
        inputs.collect()
    }

    /// Starts to listen to [`WHAT_I_HEAR`] or one of [`Self::listen_sources`]. Dropping the result closes
    /// everything that was opened for it, which can take a moment.
    ///
    /// A source that is gone is an error: no other one takes its place, least of all a microphone.
    pub fn open_listener(&self, source: &str) -> Result<Box<dyn Sound>, SoundError> {
        let listener = if source == WHAT_I_HEAR {
            self.hear_all()
        } else if let Some(input) = source.strip_prefix(INPUT_PREFIX) {
            let device = DeviceId::new(input);
            self.record(
                DeviceSelection::Id(device.clone()),
                Watched::Microphone(device),
            )
        } else if let Some(app) = source.strip_prefix(APP_PREFIX) {
            self.hear_app(app)
        } else {
            self.hear_mixer(&SourceId::new(source))
        };
        Ok(Box::new(listener?))
    }

    /// The audio system for a listener, which cannot record the deck's microphone.
    fn audio_system(&self) -> Result<Guarded, SoundError> {
        let open = lock(&self.0.open).clone();
        let open = open.ok_or_else(|| {
            let text = "the audio service of Rizzy Deck does not run";
            SoundError::Device(text.into())
        })?;
        let system = open().map_err(|error| SoundError::Device(error.to_string()))?;
        Ok(self.guarded(system))
    }

    /// Records a device with an engine of its own.
    fn record(&self, device: DeviceSelection, watched: Watched) -> Result<Listener, SoundError> {
        let system = Box::new(self.audio_system()?);
        let engine = AudioEngine::start_with(EngineConfig::default(), system).map_err(failed)?;
        let mixer = engine.handle();
        let access = match watched {
            Watched::Microphone(_) => Access::Input,
            _ => Access::OtherApps,
        };
        let tap = mixer.capture_device(device).map_err(failed)?;
        Ok(Listener {
            endpoint: tap.endpoint(),
            taps: vec![tap.into_receiver()],
            mixer,
            watched,
            access,
            _engine: Some(engine),
            _copy: None,
        })
    }

    fn hear_all(&self) -> Result<Listener, SoundError> {
        #[cfg(target_os = "macos")]
        if !deck_macos::tap::is_supported() {
            let text = "hearing other applications needs macOS 14.6. Choose a microphone or a \
                        mixer channel";
            return Err(SoundError::Unsupported(text.into()));
        }
        let mixer = self.mixer().ok();
        let monitor = mixer.as_ref().and_then(|mixer| {
            let status = mixer.stream_status(Endpoint::Mix(MixId::Monitor));
            match status.state {
                StreamState::Running { device, .. } => Some(device),
                _ => None,
            }
        });
        let devices = mixer.as_ref().map(MixerHandle::devices).unwrap_or_default();
        let output = devices.default_device(Direction::Output);
        let output = output.map(|output| &output.id);
        let (device, needs_mix) = what_is_heard(Platform::current(), monitor.as_ref(), output);
        let mut listener = self.record(device, Watched::Everything)?;
        if let Some(mixer) = mixer.filter(|_| needs_mix) {
            match mixer.tap(TapPoint::Mix(MixId::Monitor)) {
                Ok(tap) => listener.taps.push(tap.into_receiver()),
                Err(error) => log::warn!("the monitor mix is not listened to: {error}"),
            }
        }
        Ok(listener)
    }

    fn hear_app(&self, app: &str) -> Result<Listener, SoundError> {
        if cfg!(target_os = "macos") {
            let text = "macOS lets Rizzy Deck hear one application only on a mixer channel. \
                        Choose that channel, or What I hear";
            return Err(SoundError::Unsupported(text.into()));
        }
        self.mixer().map_err(|_| mixer_is_off())?;
        if !self.0.routing.can_copy_apps() {
            let text = "hearing one application needs the virtual audio devices, which are off or \
                        not available here. Choose What I hear";
            return Err(SoundError::Unsupported(text.into()));
        }
        let mut playing = self.0.routing.playing().into_iter();
        if !playing.any(|playing| playing.key == app) {
            return Err(SoundError::Gone(format!("{app} is not playing now")));
        }
        if cfg!(windows) {
            let device = DeviceId::new(format!("wasapi-process:{app}"));
            return self.record(DeviceSelection::Id(device), Watched::Other);
        }
        let copy = self.0.routing.copy(Copied::App(app.to_owned()));
        let copy = copy.ok_or_else(|| {
            SoundError::Device("the sound of the application could not be copied".into())
        })?;
        // There a moment later; the engine waits for it.
        let device = DeviceId::new(format!("pulseaudio:{}", copy.monitor));
        let mut listener = self.record(DeviceSelection::Id(device), Watched::Other)?;
        listener._copy = Some(copy);
        Ok(listener)
    }

    /// Listens to a mix or a channel.
    fn hear_mixer(&self, source: &SourceId) -> Result<Listener, SoundError> {
        let unknown = || SoundError::Gone("the chosen source is not there any more".into());
        let point = parse_tap(source).ok_or_else(unknown)?;
        let mixer = self.mixer().map_err(|_| mixer_is_off())?;
        let mut watched = Watched::Other;
        let mut has_device = false;
        let mut access = Access::OtherApps;
        if let TapPoint::ChannelPreFader(id) = point {
            let channel = mixer.channel(id).ok_or_else(unknown)?;
            if channel.muted {
                let text = format!("\"{}\" is muted in the mixer", channel.name);
                return Err(SoundError::Device(text));
            }
            if channel.source.is_microphone() {
                access = Access::Input;
            }
            has_device = match &channel.source {
                SourceConfig::Device { device } => *device != DeviceSelection::None,
                source if source.is_outside() => {
                    let text = format!(
                        "the sound of \"{}\" does not pass the mixer. Choose What I hear",
                        channel.name
                    );
                    return Err(SoundError::Unsupported(text));
                }
                _ => false,
            };
            watched = Watched::Channel(id, channel.name);
        }
        let tap = mixer.tap(point).map_err(failed)?;
        Ok(Listener {
            endpoint: tap.endpoint().filter(|_| has_device),
            taps: vec![tap.into_receiver()],
            mixer,
            watched,
            access,
            _engine: None,
            _copy: None,
        })
    }
}

/// What has to be recorded for "What I hear", and whether the monitor mix has to be listened to as well.
/// `monitor` is the output that mix plays on, if it does, and `default` is the default output.
///
/// The louder one is recognized then. They are never added up: a song with a delayed copy of itself is another
/// song for the fingerprint.
fn what_is_heard(
    system: Platform,
    monitor: Option<&DeviceId>,
    default: Option<&DeviceId>,
) -> (DeviceSelection, bool) {
    match system {
        // It is without this program, so the soundboard is only in the mix.
        Platform::MacOs => {
            let everything = DeviceSelection::Id(DeviceId::new(DESKTOP_SOUND));
            (everything, monitor.is_some())
        }
        Platform::Linux | Platform::Windows => {
            let is_elsewhere = monitor.is_some() && monitor != default;
            (DeviceSelection::DefaultLoopback, is_elsewhere)
        }
    }
}

fn failed(error: deck_audio::AudioError) -> SoundError {
    SoundError::Device(error.to_string())
}

fn mixer_is_off() -> SoundError {
    let text =
        "the mixer does not run, and this source needs it. Choose What I hear or a microphone";
    SoundError::Gone(text.into())
}

/// What a [`Listener`] looks after, for its messages.
#[derive(Debug)]
enum Watched {
    /// What the user hears.
    Everything,
    /// An input that was chosen.
    Microphone(DeviceId),
    /// A channel of the mixer, by its id and name.
    Channel(ChannelId, String),
    /// Something that says all there is to say by itself.
    Other,
}

/// An open source. The order of the fields is the order in which it ends.
struct Listener {
    /// The first is the source, and the second the monitor mix, which may end on its own.
    taps: Vec<AudioRx>,
    /// The mixer that has the first tap: the user's, or that of `_engine`.
    mixer: MixerHandle,
    /// The device behind the first tap, if there is one.
    endpoint: Option<Endpoint>,
    watched: Watched,
    /// What the system has to allow for that device.
    access: Access,
    _engine: Option<AudioEngine>,
    _copy: Option<SoundCopy>,
}

impl Listener {
    /// Says why there will be no sound, as far as that is known.
    fn problem(&self) -> Option<SoundError> {
        if let Watched::Channel(id, name) = &self.watched
            && self.mixer.channel(*id).is_none()
        {
            let text = format!("the channel \"{name}\" is not in the mixer any more");
            return Some(SoundError::Gone(text));
        }
        if self.taps[0].is_disconnected() {
            return Some(SoundError::Device("the audio engine was stopped".into()));
        }
        let Watched::Microphone(id) = &self.watched else {
            return None;
        };
        let devices = self.mixer.devices();
        // Before the first look at the devices there is none.
        let is_gone = !devices.0.is_empty() && devices.find(Direction::Input, id).is_none();
        is_gone.then(|| SoundError::Gone("the chosen microphone is not connected".into()))
    }

    /// What it means that the engine cannot open the device.
    fn waiting(&self, reason: String) -> SoundStatus {
        // The engine tells its errors as texts.
        if let Some(advice) = reason.strip_prefix(DENIED) {
            let what = match self.access {
                Access::OtherApps => "hear other applications",
                Access::Input => "use this input",
            };
            let system = Platform::current();
            let text = format!("{system} does not let Rizzy Deck {what}: {advice}");
            return SoundStatus::Failed(SoundError::NoPermission(self.access, text));
        }
        if !matches!(self.watched, Watched::Everything) {
            return SoundStatus::Opening(reason);
        }
        let devices = self.mixer.devices();
        let Some(output) = devices.default_device(Direction::Output) else {
            return SoundStatus::Opening("there is no sound output".into());
        };
        if cfg!(target_os = "linux") && devices.loopback_of(&output.id).is_none() {
            let text = "hearing what plays needs PipeWire with pipewire-pulse, or PulseAudio, and \
                        neither answers. Choose a microphone";
            return SoundStatus::Failed(SoundError::Unsupported(text.into()));
        }
        SoundStatus::Opening(reason)
    }
}

impl Sound for Listener {
    fn taps(&self) -> &[AudioRx] {
        &self.taps
    }

    fn status(&mut self) -> SoundStatus {
        if let Some(problem) = self.problem() {
            return SoundStatus::Failed(problem);
        }
        // The taps are silent until the device is open, so only the engine can tell.
        let Some(endpoint) = self.endpoint else {
            return SoundStatus::Open;
        };
        match self.mixer.stream_status(endpoint).state {
            StreamState::Running { .. } => SoundStatus::Open,
            StreamState::Waiting(reason) => self.waiting(reason),
            StreamState::Idle => SoundStatus::Opening("the audio device did not open".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_user_hears_depends_on_where_the_mixer_plays() {
        let [speakers, headphones] = ["a:speakers", "a:headphones"].map(DeviceId::new);
        let everything = DeviceSelection::Id(DeviceId::new(DESKTOP_SOUND));
        let output = DeviceSelection::DefaultLoopback;
        // The output of the monitor mix, and whether that mix is needed besides, on macOS and elsewhere.
        for (monitor, on_mac, elsewhere) in [
            (None, false, false),
            (Some(&speakers), true, false),
            (Some(&headphones), true, true),
        ] {
            for system in [Platform::Linux, Platform::Windows, Platform::MacOs] {
                let expected = match system {
                    Platform::MacOs => (everything.clone(), on_mac),
                    _ => (output.clone(), elsewhere),
                };
                let heard = what_is_heard(system, monitor, Some(&speakers));
                assert_eq!(heard, expected, "{system}, {monitor:?}");
            }
        }
    }

    #[test]
    fn a_refusal_of_the_engine_is_recognized() {
        let error = deck_audio::AudioError::PermissionDenied { hint: "x".into() };
        assert_eq!(error.to_string(), format!("{DENIED}x"));
    }
}
