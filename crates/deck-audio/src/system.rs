//! The audio system of this computer: on Linux the sound server, and ALSA when there is none;
//! elsewhere what cpal offers.

use crate::cpal_backend::CpalBackend;
#[cfg(target_os = "linux")]
use crate::{
    device::{
        Backend, CaptureSink, DeviceId, DeviceList, Direction, OpenStream, PlaybackFeed,
        StreamRequest,
    },
    error::AudioError,
    pulse::PulseBackend,
};
#[cfg(target_os = "linux")]
use deck_core::media::AudioFormat;

/// The devices of the operating system.
#[cfg(not(target_os = "linux"))]
pub type SystemBackend = CpalBackend;

/// The devices of the operating system.
///
/// While a sound server answers, they are its devices. Without one they are ALSA's, and the server is
/// looked for with every listing.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct SystemBackend {
    pulse: PulseBackend,
    alsa: CpalBackend,
    /// Why ALSA is in use, if it is.
    fallback: Option<String>,
}

#[cfg(target_os = "linux")]
impl SystemBackend {
    /// Connects to nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    fn of(&mut self, id: &DeviceId) -> &mut dyn Backend {
        match PulseBackend::owns(id) {
            true => &mut self.pulse,
            false => &mut self.alsa,
        }
    }
}

#[cfg(target_os = "linux")]
impl Backend for SystemBackend {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        match self.pulse.devices() {
            Ok(devices) => {
                if self.fallback.take().is_some() {
                    log::info!("the sound server is back");
                }
                Ok(devices)
            }
            // A server that is only slow must not be mistaken for one that is gone.
            Err(error @ AudioError::Timeout(_)) => Err(error),
            Err(error) => {
                let reason = error.to_string();
                if self.fallback.as_ref() != Some(&reason) {
                    log::warn!("ALSA is used directly, without virtual devices: {reason}");
                    self.fallback = Some(reason);
                }
                self.alsa.devices()
            }
        }
    }

    fn is_delivering(&self, id: &DeviceId) -> bool {
        PulseBackend::owns(id) && self.pulse.is_delivering(id)
    }

    fn format(&mut self, id: &DeviceId, direction: Direction) -> Result<AudioFormat, AudioError> {
        self.of(id).format(id, direction)
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        self.of(id).open_input(id, request, sink)
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        self.of(id).open_output(id, request, feed)
    }
}
