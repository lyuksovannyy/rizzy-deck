//! Loopback recording through WASAPI. Not run on this OS yet; type-checked for
//! `x86_64-pc-windows-gnu`.
//!
//! cpal can record an output, but its stream is quiet while nothing plays, which looks like a dead
//! device, and it knows nothing of processes. So these streams have a thread of their own here:
//! [`Client::endpoint`] opens an output with `AUDCLNT_STREAMFLAGS_LOOPBACK`, [`Client::process`]
//! goes through [`ActivateAudioInterfaceAsync`] with `AUDIOCLIENT_ACTIVATION_PARAMS`, as in
//! Microsoft's ApplicationLoopback sample. That one is documented from build 20348 on and has
//! worked since 19041, which is what other recorders rely on, too.

use super::{DESKTOP_SOUND, Gap, Process, Source, process_id_of, root_of, title_of};
use crate::device::{
    CaptureSink, DeviceId, DeviceInfo, Direction, OpenStream, StreamFault, StreamHealth,
    StreamRequest,
};
use crate::error::AudioError;
use deck_core::media::{AudioFormat, MediaClock};
use std::collections::BTreeMap;
use std::mem::ManuallyDrop;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, RPC_E_CHANGED_MODE, WAIT_EVENT, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, AudioSessionStateActive, AudioSessionStateExpired,
    DEVICE_STATE_ACTIVE, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole, eRender,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForMultipleObjects,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, HSTRING, IUnknown, Interface, PWSTR, Ref, implement};

/// Windows 10 2004.
const PROCESS_LOOPBACK_BUILD: u32 = 19_041;
/// The mixer's own format. The system converts to it.
const PROCESS_FORMAT: AudioFormat = AudioFormat::STEREO_48K;
/// How long the stream waits for a packet before it looks for a gap.
const WAIT_MS: u32 = 20;
/// How long an activation may take. The caller gives up earlier.
const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the system keeps audio for us, in units of 100 ns.
const BUFFER_HNS: i64 = 2_000_000;
/// Between looks whether the default output is still the same, in waits.
const DEFAULT_CHECK: u32 = 50;

/// COM on this thread, for as long as this exists.
struct Com(bool);

impl Com {
    fn enter() -> Result<Self, AudioError> {
        // SAFETY: no preconditions; undone in `drop` on the same thread if it succeeded.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // cpal has chosen the other model on this thread, which works as well.
        if result == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        result.ok().map_err(convert)?;
        Ok(Self(true))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: belongs to the successful call in `enter`.
            unsafe { CoUninitialize() };
        }
    }
}

/// A handle that is closed when it goes.
struct Handle(HANDLE);

// SAFETY: handles of events and processes may be used from any thread.
unsafe impl Send for Handle {}

impl Handle {
    fn event() -> Result<Self, AudioError> {
        // SAFETY: no security attributes and no name; an event that resets itself.
        let event = unsafe { CreateEventW(None, false, false, None) };
        event.map(Self).map_err(convert)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: ours, and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn convert(error: windows::core::Error) -> AudioError {
    match error.code() {
        AUDCLNT_E_DEVICE_IN_USE => AudioError::DeviceBusy,
        AUDCLNT_E_SERVICE_NOT_RUNNING => AudioError::HostUnavailable(
            "the Windows Audio service does not run; start it in Services".into(),
        ),
        _ => AudioError::Backend(error.to_string()),
    }
}

fn take_string(text: PWSTR) -> String {
    // SAFETY: the system returned this zero-terminated string and leaves it to us to free.
    unsafe {
        let string = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        string
    }
}

fn build() -> u32 {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure says how long it is.
    let status = unsafe { RtlGetVersion(&mut version) };
    if status.is_ok() {
        version.dwBuildNumber
    } else {
        0
    }
}

pub(super) fn has_process_loopback() -> bool {
    build() >= PROCESS_LOOPBACK_BUILD
}

fn enumerator() -> Result<IMMDeviceEnumerator, AudioError> {
    // SAFETY: a class id and an interface that belong together.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(convert)
}

fn default_output() -> Result<IMMDevice, AudioError> {
    // SAFETY: a plain COM call on a live interface.
    unsafe { enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(convert)
}

fn id_of(device: &IMMDevice) -> Result<String, AudioError> {
    // SAFETY: a plain COM call on a live interface.
    unsafe { device.GetId() }.map(take_string).map_err(convert)
}

fn processes() -> Vec<Process> {
    let mut list = Vec::new();
    // SAFETY: the handle is checked, and closed by `Handle`; the entry says how long it is.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(Handle) else {
            return list;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = Process32FirstW(snapshot.0, &mut entry);
        while found.is_ok() {
            let name = &entry.szExeFile;
            let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            list.push(Process {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                program: String::from_utf16_lossy(&name[..end]),
            });
            found = Process32NextW(snapshot.0, &mut entry);
        }
    }
    list
}

/// The processes that have something to play, those that play right now first.
fn playing() -> Result<Vec<u32>, AudioError> {
    let mut list = Vec::new();
    // SAFETY: plain COM calls on live interfaces.
    unsafe {
        let devices = enumerator()?
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(convert)?;
        for index in 0..devices.GetCount().map_err(convert)? {
            // A device or session that disappears meanwhile is skipped.
            let result = (|| -> windows::core::Result<()> {
                let manager: IAudioSessionManager2 =
                    devices.Item(index)?.Activate(CLSCTX_ALL, None)?;
                let sessions = manager.GetSessionEnumerator()?;
                for index in 0..sessions.GetCount()? {
                    let session = sessions.GetSession(index)?;
                    let state = session.GetState()?;
                    if state == AudioSessionStateExpired {
                        continue;
                    }
                    let id = session.cast::<IAudioSessionControl2>()?.GetProcessId()?;
                    // The system sounds belong to nobody.
                    if id != 0 {
                        list.push((state != AudioSessionStateActive, id));
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                log::debug!("skipping the applications of an output: {error}");
            }
        }
    }
    list.sort_unstable();
    Ok(list.into_iter().map(|(_, id)| id).collect())
}

/// The programs that played something since the start, by the name in their id. One that is quiet
/// closes its session, and would be found again only after its next sound has begun.
pub(crate) type Programs = BTreeMap<String, String>;

/// The inputs that Windows does not list: the desktop, the sound of every output in `outputs`, and
/// every program with sound.
pub(crate) fn devices(outputs: &[DeviceInfo], programs: &mut Programs) -> Vec<DeviceInfo> {
    let input = |id: String, name: String, format| DeviceInfo {
        id: DeviceId::new(id),
        name,
        direction: Direction::Input,
        is_default: false,
        is_loopback: true,
        format,
    };
    let mut list = Vec::new();
    let by_process = has_process_loopback();
    if by_process || !outputs.is_empty() {
        let format = match by_process {
            true => Some(PROCESS_FORMAT),
            false => outputs
                .iter()
                .find(|output| output.is_default)
                .and_then(|output| output.format),
        };
        list.push(input(DESKTOP_SOUND.into(), "Desktop sound".into(), format));
    }
    list.extend(outputs.iter().map(|output| {
        let name = format!("Sound of {}", output.name);
        input(output.id.as_str().to_owned(), name, output.format)
    }));
    if by_process {
        match Com::enter().and_then(|_com| playing()) {
            Ok(playing) => {
                let processes = processes();
                let own = root_of(std::process::id(), &processes);
                for id in playing {
                    if root_of(id, &processes) != own
                        && let Some(process) = processes.iter().find(|process| process.id == id)
                    {
                        programs
                            .entry(process.program.to_lowercase())
                            .or_insert_with(|| process.program.clone());
                    }
                }
                programs.retain(|program, _| {
                    processes
                        .iter()
                        .any(|process| process.program.to_lowercase() == *program)
                });
            }
            Err(error) => log::debug!("cannot list the applications with sound: {error}"),
        }
        list.extend(programs.values().map(|program| {
            let name = format!("Sound of {}", title_of(program));
            input(process_id_of(program), name, Some(PROCESS_FORMAT))
        }));
    }
    list
}

/// The format a stream of this source has.
pub(crate) fn format(source: &Source) -> Result<AudioFormat, AudioError> {
    let _com = Com::enter()?;
    match source {
        Source::Process(_) => Ok(PROCESS_FORMAT),
        Source::Desktop if has_process_loopback() => Ok(PROCESS_FORMAT),
        Source::Desktop => mix_format(&activate(&default_output()?)?).map(|mix| mix.format()),
        Source::Endpoint(id) => mix_format(&activate(&endpoint(id)?)?).map(|mix| mix.format()),
    }
}

fn endpoint(id: &str) -> Result<IMMDevice, AudioError> {
    let wide = HSTRING::from(id);
    // SAFETY: a plain COM call on a live interface; the string outlives it.
    unsafe { enumerator()?.GetDevice(&wide) }
        .map_err(|_| AudioError::DeviceNotFound(DeviceId::new(format!("wasapi:{id}"))))
}

fn activate(device: &IMMDevice) -> Result<IAudioClient, AudioError> {
    // SAFETY: a plain COM call on a live interface.
    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(convert)
}

/// The format of a shared output, in the memory the system gave.
struct MixFormat(*mut WAVEFORMATEX);

impl MixFormat {
    fn format(&self) -> AudioFormat {
        // SAFETY: valid until it is dropped. The structure is packed, so its fields are copied.
        let format = unsafe { self.0.read_unaligned() };
        AudioFormat::new(format.nSamplesPerSec, format.nChannels)
    }

    fn is_float(&self) -> bool {
        // SAFETY: valid until it is dropped, and an extensible format is as long as it says.
        unsafe {
            let format = self.0.read_unaligned();
            if format.wBitsPerSample != 32 {
                return false;
            }
            match u32::from(format.wFormatTag) {
                WAVE_FORMAT_IEEE_FLOAT => true,
                WAVE_FORMAT_EXTENSIBLE => {
                    let format = self.0.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned();
                    let kind = format.SubFormat;
                    kind == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
                }
                _ => false,
            }
        }
    }
}

impl Drop for MixFormat {
    fn drop(&mut self) {
        // SAFETY: allocated by GetMixFormat for us to free, once.
        unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
    }
}

fn mix_format(client: &IAudioClient) -> Result<MixFormat, AudioError> {
    // SAFETY: a plain COM call on a live interface.
    let format = unsafe { client.GetMixFormat() }
        .map(MixFormat)
        .map_err(convert)?;
    // Shared streams have been floats since Windows Vista.
    if format.is_float() {
        Ok(format)
    } else {
        Err(AudioError::UnsupportedFormat(
            "the output does not mix 32-bit floats".into(),
        ))
    }
}

/// Tells that the activation is over.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        // Nobody listens any more if it took too long.
        let _ = self.0.try_send(());
        Ok(())
    }
}

/// Activates the virtual device that plays what a process tree does, or everybody else.
fn activate_process(id: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient, AudioError> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: id,
                ProcessLoopbackMode: mode,
            },
        },
    };
    let blob = BLOB {
        cbSize: size_of_val(&params) as u32,
        pBlobData: (&raw mut params).cast(),
    };
    // Not dropped, because that would free the blob, which is on the stack.
    let variant = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { blob },
            }),
        },
    });
    let (tx, rx) = sync_channel(1);
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
    // SAFETY: the variant and the parameters outlive the operation: it is over when the handler was
    // called, and after a timeout the call has long copied them. The handler is agile, as asked for.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw const *variant),
            &handler,
        )
    }
    .map_err(convert)?;
    rx.recv_timeout(ACTIVATE_TIMEOUT)
        .map_err(|_| AudioError::Timeout("opening the sound of an application"))?;
    let mut result = HRESULT(0);
    let mut client: Option<IUnknown> = None;
    // SAFETY: both results outlive the call.
    unsafe { operation.GetActivateResult(&mut result, &mut client) }.map_err(convert)?;
    result.ok().map_err(convert)?;
    let client = client.ok_or_else(|| AudioError::Backend("there is no audio client".into()))?;
    client.cast().map_err(convert)
}

/// An initialized client and what ends its stream.
struct Client {
    audio: IAudioClient,
    capture: IAudioCaptureClient,
    ready: Handle,
    format: AudioFormat,
    /// The program that is recorded. A new one with the same name has another process.
    process: Option<Handle>,
    /// The default output that is recorded in place of the desktop.
    default: Option<String>,
}

impl Client {
    fn open(source: &Source) -> Result<Self, AudioError> {
        match source {
            Source::Endpoint(id) => Self::endpoint(&endpoint(id)?),
            Source::Desktop if has_process_loopback() => {
                let own = root_of(std::process::id(), &processes());
                Self::process(own, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)
            }
            Source::Desktop => {
                let output = default_output()?;
                let mut client = Self::endpoint(&output)?;
                client.default = Some(id_of(&output)?);
                Ok(client)
            }
            Source::Process(program) => {
                let processes = processes();
                let runs = |id: &u32| {
                    let mut all = processes.iter();
                    all.any(|p| p.id == *id && p.program.to_lowercase() == *program)
                };
                let playing = playing()?.into_iter().find(runs);
                // Quiet at the moment.
                let any = || processes.iter().map(|p| p.id).find(runs);
                let id = playing.or_else(any).ok_or_else(|| {
                    AudioError::DeviceNotFound(DeviceId::new(process_id_of(program)))
                })?;
                let root = root_of(id, &processes);
                let mut client =
                    Self::process(root, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)?;
                // SAFETY: no preconditions; the handle is owned below. It is refused for programs
                // that run as administrator, whose end is then noticed by their missing session.
                let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, root) };
                client.process = process.ok().map(Handle);
                Ok(client)
            }
        }
    }

    fn endpoint(device: &IMMDevice) -> Result<Self, AudioError> {
        let audio = activate(device)?;
        let mix = mix_format(&audio)?;
        Self::start(audio, mix.0, mix.format(), 0)
    }

    fn process(id: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<Self, AudioError> {
        let audio = activate_process(id, mode)?;
        let AudioFormat {
            sample_rate,
            channels,
        } = PROCESS_FORMAT;
        let frame = channels * size_of::<f32>() as u16;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * u32::from(frame),
            nBlockAlign: frame,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // The virtual device has no format of its own and cannot be asked for one.
        Self::start(
            audio,
            &format,
            PROCESS_FORMAT,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        )
    }

    fn start(
        audio: IAudioClient,
        wave: *const WAVEFORMATEX,
        format: AudioFormat,
        flags: u32,
    ) -> Result<Self, AudioError> {
        let ready = Handle::event()?;
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | flags;
        // SAFETY: the format is valid during the call, and the event lives as long as the client.
        let capture = unsafe {
            audio
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_HNS, 0, wave, None)
                .and_then(|()| audio.SetEventHandle(ready.0))
                .and_then(|()| audio.GetService::<IAudioCaptureClient>())
        };
        let capture = capture.map_err(convert)?;
        // SAFETY: a plain COM call on a live interface.
        unsafe { audio.Start() }.map_err(convert)?;
        Ok(Self {
            audio,
            capture,
            ready,
            format,
            process: None,
            default: None,
        })
    }

    /// Delivers until `stop` is set or the stream breaks.
    fn run(&self, stop: HANDLE, sink: &mut CaptureSink) -> Option<StreamFault> {
        let mut handles = [stop, self.ready.0, HANDLE::default()];
        let handles = match &self.process {
            Some(process) => {
                handles[2] = process.0;
                &handles[..]
            }
            None => &handles[..2],
        };
        let silence = Silence::new(self.format);
        let mut gap = Gap::new(MediaClock::now());
        let mut rounds = 0u32;
        let mut position = Clock::new();
        loop {
            // SAFETY: the handles are open for as long as this runs.
            let event = unsafe { WaitForMultipleObjects(handles, false, WAIT_MS) };
            const READY: WAIT_EVENT = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
            const ENDED: WAIT_EVENT = WAIT_EVENT(WAIT_OBJECT_0.0 + 2);
            match event {
                WAIT_OBJECT_0 => return None,
                READY => match self.drain(sink, &silence, &mut position) {
                    Ok(true) => gap.delivered(MediaClock::now()),
                    Ok(false) => {}
                    Err(error) => return Some(fault_of(error.code())),
                },
                ENDED => return Some(StreamFault::DeviceLost),
                WAIT_TIMEOUT => {}
                WAIT_FAILED => return Some(StreamFault::Error),
                _ => return Some(StreamFault::Error),
            }
            if let Some(quiet) = gap.missing(MediaClock::now()) {
                silence.write(sink, self.format.frames_in(quiet), quiet);
            }
            rounds = rounds.wrapping_add(1);
            if rounds.is_multiple_of(DEFAULT_CHECK)
                && let Some(default) = &self.default
                && let Ok(now) = default_output().and_then(|output| id_of(&output))
                && now != *default
            {
                return Some(StreamFault::Invalidated);
            }
        }
    }

    /// Passes on the packets that are there, and says whether there were any.
    fn drain(
        &self,
        sink: &mut CaptureSink,
        silence: &Silence,
        clock: &mut Clock,
    ) -> windows::core::Result<bool> {
        let channels = usize::from(self.format.channels);
        let mut any = false;
        loop {
            // SAFETY: a plain COM call on a live interface.
            if unsafe { self.capture.GetNextPacketSize() }? == 0 {
                return Ok(any);
            }
            let mut data = std::ptr::null_mut();
            let (mut frames, mut flags, mut captured) = (0, 0, 0);
            // SAFETY: all results outlive the call.
            unsafe {
                let captured = Some(&raw mut captured);
                (self.capture).GetBuffer(&mut data, &mut frames, &mut flags, None, captured)
            }?;
            if frames == 0 {
                return Ok(any);
            }
            let is = |flag: i32| flags & flag as u32 != 0;
            // Set on the first packet as well, which is no loss.
            if any_loss(clock, is(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0)) {
                sink.health().report_xrun();
            }
            let count = frames as usize;
            let length = self.format.duration_of(count);
            let stamp = (!is(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0)).then_some(captured);
            let age = clock.age(stamp).unwrap_or(length).max(length);
            if is(AUDCLNT_BUFFERFLAGS_SILENT.0) || data.is_null() {
                silence.write(sink, count, age);
            } else {
                // SAFETY: the packet has `frames` frames of the format the client was opened with,
                // which is aligned for floats, and stays until it is released below.
                let samples =
                    unsafe { std::slice::from_raw_parts(data.cast::<f32>(), count * channels) };
                sink.write(samples, MediaClock::now(), age, |sample| sample);
            }
            any = true;
            // SAFETY: the packet from above, whose samples are not used any more.
            unsafe { self.capture.ReleaseBuffer(frames) }?;
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: a plain COM call on a live interface.
        let _ = unsafe { self.audio.Stop() };
    }
}

fn any_loss(clock: &mut Clock, discontinuous: bool) -> bool {
    std::mem::replace(&mut clock.started, true) && discontinuous
}

fn fault_of(code: HRESULT) -> StreamFault {
    match code {
        AUDCLNT_E_DEVICE_INVALIDATED => StreamFault::DeviceLost,
        AUDCLNT_E_RESOURCES_INVALIDATED => StreamFault::Invalidated,
        _ => StreamFault::Error,
    }
}

/// Zeros to deliver, made before the stream starts.
struct Silence {
    zeros: Vec<f32>,
    format: AudioFormat,
}

impl Silence {
    fn new(format: AudioFormat) -> Self {
        let frames = format.frames_in(Duration::from_millis(100)).max(1);
        Self {
            zeros: vec![0.0; frames * usize::from(format.channels)],
            format,
        }
    }

    /// Delivers `frames` frames, of which the first is `age` old.
    fn write(&self, sink: &mut CaptureSink, mut frames: usize, mut age: Duration) {
        let channels = usize::from(self.format.channels);
        while frames > 0 {
            let part = frames.min(self.zeros.len() / channels);
            sink.write(
                &self.zeros[..part * channels],
                MediaClock::now(),
                age,
                |s| s,
            );
            frames -= part;
            age = age.saturating_sub(self.format.duration_of(part));
        }
    }
}

/// The clock of the time stamps.
struct Clock {
    /// Ticks per second.
    frequency: i64,
    /// Whether a packet has arrived.
    started: bool,
}

impl Clock {
    fn new() -> Self {
        let mut frequency = 0;
        // SAFETY: the result outlives the call, which has not failed since Windows XP.
        let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
        Self {
            frequency,
            started: false,
        }
    }

    /// The age of a time stamp in units of 100 ns.
    fn age(&self, stamp: Option<u64>) -> Option<Duration> {
        let stamp = i128::from(stamp.filter(|stamp| *stamp != 0)?);
        let mut now = 0;
        // SAFETY: the result outlives the call.
        unsafe { QueryPerformanceCounter(&mut now) }.ok()?;
        if self.frequency <= 0 {
            return None;
        }
        let now = i128::from(now) * 10_000_000 / i128::from(self.frequency);
        // More than a second is a clock that is not ours.
        let age = u64::try_from(now - stamp)
            .ok()
            .filter(|age| *age < 10_000_000)?;
        Some(Duration::from_nanos(age * 100))
    }
}

/// A running stream with its thread.
struct Stream {
    stop: Handle,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the event is open until this is gone.
        let told = unsafe { SetEvent(self.stop.0) };
        if let Err(error) = told {
            log::error!("a loopback stream cannot be ended: {error}");
            return;
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("a loopback stream crashed");
        }
    }
}

/// Reports a fault should its thread end without one.
struct Watch(std::sync::Arc<StreamHealth>);

impl Drop for Watch {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.report_fault(StreamFault::Error);
        }
    }
}

/// Starts recording. Blocks until the stream runs.
pub(crate) fn open(
    source: Source,
    request: StreamRequest,
    mut sink: CaptureSink,
) -> Result<OpenStream, AudioError> {
    let stop = Handle::event()?;
    // `Stream` closes the event, after the thread has ended.
    let raw = ManuallyDrop::new(Handle(stop.0));
    let (tx, rx) = sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("audio-loopback".into())
        .spawn(move || {
            let stop = raw;
            let _watch = Watch(sink.health().clone());
            let result = Com::enter().and_then(|com| {
                let client = Client::open(&source)?;
                if client.format != request.format {
                    // It changed since it was asked; the next attempt will know.
                    return Err(AudioError::UnsupportedFormat(format!(
                        "the output switched to {} Hz with {} channels",
                        client.format.sample_rate, client.format.channels
                    )));
                }
                Ok((com, client))
            });
            // The one bound last goes first: the client before COM.
            let (_com, client) = match result {
                Ok(opened) => opened,
                Err(error) => {
                    let _ = tx.send(Err(error));
                    return;
                }
            };
            crate::priority::promote_current(Duration::from_millis(10));
            let _ = tx.send(Ok(()));
            if let Some(fault) = client.run(stop.0, &mut sink) {
                sink.health().report_fault(fault);
            }
        });
    let stream = Stream {
        stop,
        thread: Some(thread?),
    };
    match rx.recv() {
        Ok(result) => result.map(|()| OpenStream::new(stream)),
        Err(_) => Err(AudioError::Backend(
            "a panic while opening the sound of the computer".into(),
        )),
    }
}
