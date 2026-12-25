//! The sound of other applications, through Core Audio's process taps. Not run on this OS yet.
//!
//! A tap gets a mix of what a set of processes plays. To be read it has to be in an aggregate
//! device, which then has the tap's sound as its input: an ordinary input for whoever opens it, by
//! [`ProcessTap::uid`]. Tap and device are private, so only this process sees them, and macOS
//! removes them when it ends.
//!
//! A tap that mutes does so only while it is read. If the mixer is off or crashes, the
//! applications are heard as before.
//!
//! # Feedback
//!
//! A tap on "everything" that included this process would record the monitor mix, which has the
//! tap's sound in it. [`Scope::AllBut`] and [`Scope::Device`] therefore always leave this process
//! out, and fail when macOS does not know it yet.
//!
//! # Version
//!
//! The functions exist since macOS 14.2. cpal, which makes the same kind of device, reports that
//! reading one works from 14.6 on, so that is what [`check`] asks for.

use crate::{Access, Permission};
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_core_audio::{
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap,
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector, AudioObjectSetPropertyData, CATapDescription, CATapMuteBehavior,
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, kAudioTapPropertyDescription,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::ffi::{CStr, c_void};
use std::ptr::{NonNull, null};

/// What the UID of every device made here starts with.
const UID_PREFIX: &str = "rizzy-deck-tap/";

/// A process, as Core Audio numbers those that use sound. Never 0.
pub type ProcessId = AudioObjectID;

/// Why there is no tap. The texts are for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TapError {
    /// This macOS is too old.
    #[error("recording what applications play needs macOS 14.6 or newer")]
    TooOld,
    /// macOS has asked the user a moment ago; try again soon.
    #[error("macOS is asking whether Rizzy Deck may record the sound of other applications")]
    Asking,
    /// The user has refused.
    #[error("Rizzy Deck may not record what other applications play: {}", Permission::SystemAudio.advice())]
    Denied,
    /// This build cannot ask.
    #[error("{0}")]
    CannotAsk(String),
    /// Core Audio does not know this process yet, so it could not be left out.
    #[error("Core Audio is not ready to leave out the sound of Rizzy Deck itself")]
    NotReady,
    /// Core Audio refused.
    #[error("{call} failed with status {status}")]
    Os {
        /// The function.
        call: &'static str,
        /// Its result.
        status: i32,
    },
}

/// What a tap gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Only these processes, wherever they play.
    Only(Vec<ProcessId>),
    /// Every process except these and this one.
    AllBut(Vec<ProcessId>),
    /// What every process except this one plays on the output with this UID.
    Device(String),
}

/// Whether taps can be made now. Asks the user if nobody has yet, which is
/// [`TapError::Asking`] until they answer.
pub fn check() -> Result<(), TapError> {
    if !is_supported() {
        return Err(TapError::TooOld);
    }
    match Permission::SystemAudio.access() {
        Access::Granted | Access::Unknown => Ok(()),
        Access::Denied => Err(TapError::Denied),
        Access::NotAsked => {
            Permission::SystemAudio
                .request()
                .map_err(TapError::CannotAsk)?;
            Err(TapError::Asking)
        }
    }
}

/// Whether this macOS is new enough. Asks nobody.
pub fn is_supported() -> bool {
    objc2::available!(macos = 14.6)
}

/// Whether a device with this UID was made here. Devices of this kind are for whoever made them and
/// not for the user to choose.
pub fn is_tap(uid: &str) -> bool {
    uid.starts_with(UID_PREFIX)
}

/// A tap and the device to read it from. Both go when this is dropped; close whatever reads the
/// device before.
#[derive(Debug)]
pub struct ProcessTap {
    tap: AudioObjectID,
    device: AudioObjectID,
    uid: String,
}

impl ProcessTap {
    /// Makes a tap whose device has the UID `uid(name)` and is called `title`. `mute` keeps the
    /// sound from the speakers while the tap is read.
    pub fn new(name: &str, title: &str, scope: &Scope, mute: bool) -> Result<Self, TapError> {
        check()?;
        autoreleasepool(|_| {
            let description = describe(scope)?;
            // SAFETY: setters of a valid object.
            unsafe {
                description.setName(&NSString::from_str(title));
                description.setPrivate(true);
                description.setMuteBehavior(match mute {
                    true => CATapMuteBehavior::MutedWhenTapped,
                    false => CATapMuteBehavior::Unmuted,
                });
            }
            let mut tap = 0;
            // SAFETY: a valid description, and a place for the result.
            let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut tap) };
            succeed("AudioHardwareCreateProcessTap", status)?;
            let uid = uid(name);
            // SAFETY: a getter of a valid object.
            let tap_uid = unsafe { description.UUID() }.UUIDString();
            match aggregate(&uid, title, &tap_uid) {
                Ok(device) => Ok(Self { tap, device, uid }),
                Err(error) => {
                    // SAFETY: made above, and not used any more.
                    unsafe { AudioHardwareDestroyProcessTap(tap) };
                    Err(error)
                }
            }
        })
    }

    /// The UID of the device to read.
    pub fn uid(&self) -> &str {
        &self.uid
    }

    /// Changes whose sound the tap gets, without a gap for those that stay. A tap on a
    /// [`Scope::Device`] cannot become another kind, nor the other way round.
    pub fn set_scope(&self, scope: &Scope) -> Result<(), TapError> {
        autoreleasepool(|_| {
            let wanted = describe(scope)?;
            let mut description: *mut CATapDescription = std::ptr::null_mut();
            let mut size = size_of_val(&description) as u32;
            let address = address(kAudioTapPropertyDescription);
            // SAFETY: the property is an object, of which the buffer takes one reference.
            let status = unsafe {
                AudioObjectGetPropertyData(
                    self.tap,
                    NonNull::from(&address),
                    0,
                    null(),
                    NonNull::from(&mut size),
                    NonNull::from(&mut description).cast(),
                )
            };
            succeed("AudioObjectGetPropertyData", status)?;
            // SAFETY: the reference from above, which is ours to release.
            let current = unsafe { Retained::from_raw(description) };
            let current = current.ok_or(TapError::Os {
                call: "AudioObjectGetPropertyData",
                status: 0,
            })?;
            // SAFETY: getters and setters of valid objects.
            unsafe {
                current.setProcesses(&wanted.processes());
                current.setExclusive(wanted.isExclusive());
            }
            let current: *const CATapDescription = &*current;
            // SAFETY: the property takes a reference to an object, which lives through the call.
            let status = unsafe {
                AudioObjectSetPropertyData(
                    self.tap,
                    NonNull::from(&address),
                    0,
                    null(),
                    size_of_val(&current) as u32,
                    NonNull::from(&current).cast(),
                )
            };
            succeed("AudioObjectSetPropertyData", status)
        })
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        // SAFETY: both were made by `new` and are destroyed once, the reader first.
        let results = unsafe {
            [
                AudioHardwareDestroyAggregateDevice(self.device),
                AudioHardwareDestroyProcessTap(self.tap),
            ]
        };
        if results != [0, 0] {
            log::warn!("the tap {} was not removed: {results:?}", self.uid);
        }
    }
}

/// The UID that the device of a tap with this name has. A crashed run leaves none behind, but
/// another one may still be ending, so the process is in it.
fn uid(name: &str) -> String {
    format!("{UID_PREFIX}{}/{name}", std::process::id())
}

fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn succeed(call: &'static str, status: i32) -> Result<(), TapError> {
    match status {
        0 => Ok(()),
        status => Err(TapError::Os { call, status }),
    }
}

/// This process.
fn own_process() -> Result<ProcessId, TapError> {
    let id = std::process::id() as libc::pid_t;
    let address = address(kAudioHardwarePropertyTranslatePIDToProcessObject);
    let mut object: AudioObjectID = 0;
    let mut size = size_of_val(&object) as u32;
    // SAFETY: the qualifier is a process id and the result an object id; both have the size they
    // are said to have.
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&address),
            size_of_val(&id) as u32,
            (&raw const id).cast::<c_void>(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    succeed("AudioObjectGetPropertyData", status)?;
    match object {
        0 => Err(TapError::NotReady),
        object => Ok(object),
    }
}

fn describe(scope: &Scope) -> Result<Retained<CATapDescription>, TapError> {
    let numbers = |ids: &[ProcessId]| -> Retained<NSArray<NSNumber>> {
        let ids: Vec<_> = ids.iter().map(|id| NSNumber::new_u32(*id)).collect();
        NSArray::from_retained_slice(&ids)
    };
    let new = CATapDescription::alloc();
    // SAFETY: valid arguments for these initializers.
    Ok(unsafe {
        match scope {
            Scope::Only(ids) => CATapDescription::initStereoMixdownOfProcesses(new, &numbers(ids)),
            Scope::AllBut(ids) => {
                let mut ids = ids.clone();
                ids.push(own_process()?);
                CATapDescription::initStereoGlobalTapButExcludeProcesses(new, &numbers(&ids))
            }
            Scope::Device(uid) => CATapDescription::initExcludingProcesses_andDeviceUID_withStream(
                new,
                &numbers(&[own_process()?]),
                &NSString::from_str(uid),
                0,
            ),
        }
    })
}

/// Makes the device from which a tap can be read.
fn aggregate(uid: &str, title: &str, tap_uid: &NSString) -> Result<AudioObjectID, TapError> {
    type Entries = NSDictionary<NSString, AnyObject>;
    let key = |key: &CStr| NSString::from_str(&key.to_string_lossy());
    let yes = NSNumber::new_bool(true);
    let tap: Retained<Entries> = NSDictionary::from_slices(
        &[
            &*key(kAudioSubTapUIDKey),
            &*key(kAudioSubTapDriftCompensationKey),
        ],
        &[tap_uid.as_ref(), yes.as_ref()],
    );
    let taps = NSArray::from_retained_slice(&[tap]);
    let (uid, title) = (NSString::from_str(uid), NSString::from_str(title));
    let description: Retained<Entries> = NSDictionary::from_slices(
        &[
            &*key(kAudioAggregateDeviceUIDKey),
            &*key(kAudioAggregateDeviceNameKey),
            &*key(kAudioAggregateDeviceIsPrivateKey),
            &*key(kAudioAggregateDeviceTapAutoStartKey),
            &*key(kAudioAggregateDeviceTapListKey),
        ],
        &[
            uid.as_ref(),
            title.as_ref(),
            yes.as_ref(),
            yes.as_ref(),
            taps.as_ref(),
        ],
    );
    // SAFETY: Foundation's dictionary and Core Foundation's are the same type to macOS.
    let description = unsafe { &*(&raw const *description).cast::<CFDictionary>() };
    let mut device = 0;
    // SAFETY: a valid dictionary with the types that the keys ask for, and a place for the result.
    let status =
        unsafe { AudioHardwareCreateAggregateDevice(description, NonNull::from(&mut device)) };
    succeed("AudioHardwareCreateAggregateDevice", status)?;
    Ok(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_of_taps_are_known_by_their_uid() {
        assert!(is_tap(&uid("music")));
        assert!(!is_tap("BlackHole2ch_UID"));
    }

    #[test]
    #[ignore = "records what other applications play, and asks for the permission"]
    fn a_tap_can_be_made_and_changed() {
        let tap = ProcessTap::new("test", "Test", &Scope::Only(Vec::new()), false).unwrap();
        tap.set_scope(&Scope::AllBut(Vec::new())).unwrap();
    }
}
