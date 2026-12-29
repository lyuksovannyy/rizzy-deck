//! The version of the driver of VB-CABLE, from the list of devices that Windows keeps (the Configuration
//! Manager, as the Device Manager shows it). Reading it needs no rights and changes nothing. Not run on
//! this OS yet.
//!
//! An audio endpoint has a driver of Windows' own. The one of the cable belongs to the sound device behind
//! it, which has the name that stands in brackets in the name of the endpoint.

use super::VB_CABLE;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_DriverVersion, DEVPKEY_Device_FriendlyName,
    DEVPROP_TYPE_STRING, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::w;
use windows_core::PCWSTR;

/// How long an answer counts. The graph is read every second, and a driver hardly ever changes.
const KEEP: Duration = Duration::from_secs(60);

/// The last answer, and when it was asked for.
static KNOWN: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);

/// The version of the installed driver, such as "3.5.2.0". `None` if there is none or Windows does not tell.
pub(super) fn version() -> Option<String> {
    let mut known = KNOWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((at, version)) = &*known
        && at.elapsed() < KEEP
    {
        return version.clone();
    }
    let version = sound_devices().into_iter().find_map(|id| {
        let device = locate(&id)?;
        let names = [DEVPKEY_Device_FriendlyName, DEVPKEY_Device_DeviceDesc];
        let mut names = names.iter().filter_map(|key| text(device, key));
        names
            .any(|name| name.to_lowercase().contains(VB_CABLE))
            .then(|| text(device, &DEVPKEY_Device_DriverVersion))?
    });
    *known = Some((Instant::now(), version.clone()));
    version
}

/// The ids of the sound devices that are present, each with its terminating zero.
fn sound_devices() -> Vec<Vec<u16>> {
    // The class "Sound, video and game controllers".
    let class = w!("{4d36e96c-e325-11ce-bfc1-08002be10318}");
    let filter = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let mut length = 0;
    // SAFETY: the length outlives the call, and the string is static and terminated.
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut length, class, filter) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut buffer = vec![0u16; length as usize];
    // SAFETY: as above; the function is told how long the buffer is.
    if buffer.is_empty()
        || unsafe { CM_Get_Device_ID_ListW(class, &mut buffer, filter) } != CR_SUCCESS
    {
        return Vec::new();
    }
    let ids = buffer.split(|unit| *unit == 0).filter(|id| !id.is_empty());
    ids.map(|id| id.iter().copied().chain([0]).collect())
        .collect()
}

/// The handle of a device. `id` is terminated.
fn locate(id: &[u16]) -> Option<u32> {
    let mut device = 0;
    // SAFETY: the id is terminated, and both outlive the call.
    let result =
        unsafe { CM_Locate_DevNodeW(&mut device, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) };
    (result == CR_SUCCESS).then_some(device)
}

/// A property of a device that is a text.
fn text(device: u32, key: &DEVPROPKEY) -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut size = size_of_val(&buffer) as u32;
    let mut kind = DEVPROPTYPE::default();
    // SAFETY: the function is told the size of the buffer in bytes, and everything outlives the call.
    let result = unsafe {
        let buffer = Some(buffer.as_mut_ptr().cast());
        CM_Get_DevNode_PropertyW(device, key, &mut kind, buffer, &mut size, 0)
    };
    if result != CR_SUCCESS || kind != DEVPROP_TYPE_STRING {
        return None;
    }
    let text = buffer.split(|unit| *unit == 0).next()?;
    Some(String::from_utf16_lossy(text)).filter(|text| !text.is_empty())
}
