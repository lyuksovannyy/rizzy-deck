//! What recording on macOS needs beyond cpal: the user's consent to the microphone, and the sound
//! that other applications play. Not run on this OS yet.
//!
//! Without consent a microphone delivers silence and no error, so the permission is looked at before
//! every attempt to open one.
//!
//! cpal can record an output device, but only together with what this process plays on it, which is
//! the monitor mix: a channel with that sound would feed itself. So the taps are made here, without
//! this process, and cpal opens the input device that belongs to each.

use crate::cpal_backend::SYSTEM_SOUND;
use crate::device::{DeviceId, DeviceList, Direction};
use crate::error::AudioError;
use deck_core::platform::PlatformError;
use deck_macos::tap::{ProcessTap, Scope, TapError, is_tap};
use deck_macos::{Access, Permission};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

/// What the names of the taps made here start with. Others belong to `deck-routing`.
const TAP_NAME: &str = "loopback-";

/// Whether this device only exists while a stream made here is open.
pub(crate) fn is_internal(uid: &str) -> bool {
    let name = uid.rsplit('/').next();
    is_tap(uid) && name.is_some_and(|name| name.starts_with(TAP_NAME))
}

/// Which inputs have to be made before they can be recorded.
#[derive(Default)]
pub(crate) struct Loopbacks {
    outputs: HashSet<DeviceId>,
    /// The tap that was made to ask for its format, for the stream that is opened next.
    prepared: Option<(DeviceId, ProcessTap)>,
}

impl Loopbacks {
    /// Remembers which entries of the list are outputs.
    pub fn remember(&mut self, devices: &DeviceList) {
        let taps = devices.of(Direction::Input).filter(|d| d.is_loopback);
        // Taps of the routing can be recorded like microphones.
        let made = taps.filter(|d| !is_tap(d.id.name()));
        self.outputs = made.map(|device| device.id.clone()).collect();
    }

    /// The device to open for this input. Asks the user for their consent where nobody has.
    pub fn prepare(&mut self, id: &DeviceId) -> Result<DeviceId, AudioError> {
        if is_tap(id.name()) {
            return Ok(id.clone());
        }
        if !self.outputs.contains(id) {
            return check_microphone().map(|()| id.clone());
        }
        if self.prepared.as_ref().is_none_or(|(of, _)| of != id) {
            self.prepared = None;
            self.prepared = Some((id.clone(), make(id)?));
        }
        let (_, tap) = self.prepared.as_ref().ok_or(AudioError::EngineBusy)?;
        Ok(DeviceId::new(format!("coreaudio:{}", tap.uid())))
    }

    /// The tap that has to exist as long as the stream for `id`.
    pub fn take(&mut self, id: &DeviceId) -> Option<ProcessTap> {
        let (_, tap) = self.prepared.take_if(|(of, _)| of == id)?;
        Some(tap)
    }
}

fn make(id: &DeviceId) -> Result<ProcessTap, AudioError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let scope = match id.as_str() {
        SYSTEM_SOUND => Scope::AllBut(Vec::new()),
        _ => Scope::Device(id.name().to_owned()),
    };
    let name = format!("{TAP_NAME}{number}");
    ProcessTap::new(&name, "Rizzy Deck: system sound", &scope, false).map_err(convert)
}

fn convert(error: TapError) -> AudioError {
    match error {
        TapError::TooOld => {
            PlatformError::unsupported("Recording system sound", "update to macOS 14.6 or newer")
                .into()
        }
        TapError::Asking => AudioError::PermissionPending {
            what: "record the sound of other applications",
        },
        TapError::Denied => AudioError::PermissionDenied {
            hint: Permission::SystemAudio.advice(),
        },
        error => AudioError::Backend(error.to_string()),
    }
}

/// Fails while the microphone would deliver nothing but silence.
fn check_microphone() -> Result<(), AudioError> {
    match Permission::Microphone.access() {
        Access::Granted | Access::Unknown => Ok(()),
        Access::Denied => Err(AudioError::PermissionDenied {
            hint: Permission::Microphone.advice(),
        }),
        Access::NotAsked => {
            let asked = Permission::Microphone.request();
            asked.map_err(|hint| AudioError::PermissionDenied { hint })?;
            Err(AudioError::PermissionPending {
                what: "use the microphone",
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_own_taps_are_internal() {
        assert!(is_internal("rizzy-deck-tap/7/loopback-3"));
        assert!(!is_internal("rizzy-deck-tap/7/rizzy_deck.channel.music"));
        assert!(!is_internal("BuiltInSpeakerDevice"));
    }
}
