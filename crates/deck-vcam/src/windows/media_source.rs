//! The camera as Windows 11 sees it: a Media Foundation media source, for the DLL that the camera
//! service loads.
//!
//! Not run on this OS yet. It follows Microsoft's `SimpleMediaSource` sample.
//!
//! The DLL is the example target `rizzy_deck_camera_source` of this crate, which only exports the
//! functions of this module. It has to be registered once by an administrator with `regsvr32`, from
//! a directory that services can read. Then [`VirtualCamera`](crate::VirtualCamera) asks Windows to
//! make a camera from it. The service runs as another user in another session, so frames arrive
//! through shared memory that this side makes, as programs of normal users must not make memory
//! that is visible in all sessions.
//!
//! The camera offers the size and rate of [`VcamConfig`](crate::VcamConfig) and a few common ones.
//! The program is told which one was chosen and scales its frames.

use super::mapping::Mapping;
use super::{TimerPrecision, registry};
use crate::shared_memory::FrameChannel;
use crate::{Converter, Fit, OutputFormat, Pacer, placeholder};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER,
    ERROR_SET_NOT_FOUND, HMODULE, S_OK,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSCAMERAPROFILE_HighFrameRate, KSCAMERAPROFILE_Legacy,
    KSIDENTIFIER, PINNAME_VIDEO_CAPTURE,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IClassFactory, IClassFactory_Impl,
};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::{
    BOOL, ComObject, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result,
    implement, w,
};

/// The class of the camera.
pub const CLSID: GUID = GUID::from_u128(0xba86e33b_21bc_4006_bf20_dc5024933e9e);
/// The same as text, as in the registry.
pub(super) const CLSID_TEXT: &str = "{BA86E33B-21BC-4006-BF20-DC5024933E9E}";
/// What cargo names the DLL.
pub(super) const DLL_NAME: &str = "rizzy_deck_camera_source.dll";
/// Shared memory with a [`FrameChannel`]. `Global` makes it visible in all sessions.
pub(super) const CHANNEL_NAME: PCWSTR = w!("Global\\RizzyDeckCameraFrames");

/// Attributes that the program sets on its camera: width in the upper half and height in the lower
/// half of a number, and frames per second.
pub(super) const ATTRIBUTE_SIZE: GUID = GUID::from_u128(0x11872716_5a52_46bf_8221_5ec6755cbbd5);
pub(super) const ATTRIBUTE_FPS: GUID = GUID::from_u128(0x4a48d0cf_fa68_4d0b_aa04_5202ee7b617b);

const STREAM_ID: u32 = 0;
/// Samples that may be on their way through the camera service at once.
const SAMPLES: u32 = 10;
const COMMON_SIZES: [(u32, u32); 4] = [(1920, 1080), (1280, 720), (960, 540), (640, 480)];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing here leaves a value half changed.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

/// The size and rate of a media type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mode {
    width: u32,
    height: u32,
    fps: u32,
}

impl Mode {
    /// What the camera offers, with what the program asked for first.
    fn offered(first: Self) -> Vec<Self> {
        let mut modes = Vec::new();
        let sizes = std::iter::once((first.width, first.height)).chain(COMMON_SIZES);
        for (width, height) in sizes {
            // Programs that know nothing about camera profiles get at most 30.
            for fps in [first.fps, first.fps.min(30)] {
                let mode = Self { width, height, fps };
                if !modes.contains(&mode) {
                    modes.push(mode);
                }
            }
        }
        modes
    }

    fn from_attributes(attributes: &IMFAttributes) -> Self {
        // SAFETY: a valid interface and keys.
        let (size, fps) = unsafe {
            (
                attributes.GetUINT64(&ATTRIBUTE_SIZE).unwrap_or_default(),
                attributes.GetUINT32(&ATTRIBUTE_FPS).unwrap_or(30),
            )
        };
        let (width, height) = ((size >> 32) as u32, size as u32);
        let fps = fps.clamp(1, 240);
        if FrameChannel::fits(width, height) {
            return Self { width, height, fps };
        }
        Self {
            width: 1280,
            height: 720,
            fps,
        }
    }

    fn from_type(media_type: &IMFMediaType) -> Result<Self> {
        // SAFETY: a valid interface and keys.
        let (size, rate) = unsafe {
            (
                media_type.GetUINT64(&MF_MT_FRAME_SIZE)?,
                media_type.GetUINT64(&MF_MT_FRAME_RATE)?,
            )
        };
        let (width, height) = ((size >> 32) as u32, size as u32);
        let (frames, seconds) = ((rate >> 32) as u32, rate as u32);
        let fps = frames.checked_div(seconds).unwrap_or(0);
        if !FrameChannel::fits(width, height) || !(1..=240).contains(&fps) {
            return Err(MF_E_INVALIDMEDIATYPE.into());
        }
        Ok(Self { width, height, fps })
    }

    fn to_type(self) -> Result<IMFMediaType> {
        let bits = OutputFormat::Nv12.frame_len(self.width, self.height) as u64 * 8;
        let bitrate = u32::try_from(bits * u64::from(self.fps)).unwrap_or(u32::MAX);
        // SAFETY: a valid interface and keys.
        unsafe {
            let media_type = MFCreateMediaType()?;
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            media_type.SetUINT64(&MF_MT_FRAME_SIZE, pair(self.width, self.height))?;
            media_type.SetUINT64(&MF_MT_FRAME_RATE, pair(self.fps, 1))?;
            media_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            media_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            for (key, value) in [
                (&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0),
                (&MF_MT_ALL_SAMPLES_INDEPENDENT, 1),
                (&MF_MT_DEFAULT_STRIDE, self.width as i32),
                // What `Converter` makes.
                (&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0),
                (&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
                (&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
                (&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0),
            ] {
                media_type.SetUINT32(key, value as u32)?;
            }
            Ok(media_type)
        }
    }
}

/// What the threads of the camera service and the delivery thread share.
struct Stream {
    state: Mutex<StreamState>,
    changed: Condvar,
    descriptor: IMFStreamDescriptor,
    attributes: IMFAttributes,
}

// SAFETY: Media Foundation's own objects may be used from any thread, and the media source is ours
// and has only fields behind locks.
unsafe impl Send for Stream {}
// SAFETY: as above.
unsafe impl Sync for Stream {}

struct StreamState {
    /// `None` after shutdown.
    events: Option<IMFMediaEventQueue>,
    /// `None` after shutdown, which breaks the circle of references.
    source: Option<IMFMediaSource>,
    allocator: Option<IMFVideoSampleAllocator>,
    media_type: Option<IMFMediaType>,
    state: MF_STREAM_STATE,
    /// The token of every sample that was asked for and not delivered.
    requests: VecDeque<Option<IUnknown>>,
    /// Changes with every start and stop, which ends older delivery threads.
    run: u64,
}

impl StreamState {
    fn events(&self) -> Result<IMFMediaEventQueue> {
        self.events.clone().ok_or(MF_E_SHUTDOWN.into())
    }

    fn halt(&mut self, state: MF_STREAM_STATE) {
        self.state = state;
        self.run += 1;
        self.requests.clear();
    }
}

impl Stream {
    fn new(modes: &[Mode]) -> Result<Self> {
        let types = modes
            .iter()
            .map(|mode| mode.to_type().map(Some))
            .collect::<Result<Vec<_>>>()?;
        // SAFETY: valid interfaces and keys.
        unsafe {
            let descriptor = MFCreateStreamDescriptor(STREAM_ID, &types)?;
            let handler = descriptor.GetMediaTypeHandler()?;
            handler.SetCurrentMediaType(types.first().and_then(Option::as_ref))?;
            let attributes = new_attributes()?;
            for store in [&attributes, &descriptor.cast()?] {
                store.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
                store.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, STREAM_ID)?;
                store.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
                store.SetUINT32(
                    &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                    MFFrameSourceTypes_Color.0 as u32,
                )?;
            }
            Ok(Self {
                state: Mutex::new(StreamState {
                    events: Some(MFCreateEventQueue()?),
                    source: None,
                    allocator: None,
                    media_type: None,
                    state: MF_STREAM_STATE_STOPPED,
                    requests: VecDeque::new(),
                    run: 0,
                }),
                changed: Condvar::new(),
                descriptor,
                attributes,
            })
        }
    }

    /// Starts, or changes to another media type. `None` goes on with the last one.
    fn start(self: &Arc<Self>, media_type: Option<IMFMediaType>) -> Result<()> {
        let mut state = lock(&self.state);
        state.events()?;
        let media_type = media_type
            .or_else(|| state.media_type.clone())
            .ok_or(MF_E_INVALIDREQUEST)?;
        let mode = Mode::from_type(&media_type)?;
        let allocator = state.allocator.clone().ok_or(MF_E_NOT_INITIALIZED)?;
        // Before anything changes: what can fail.
        let delivery = Delivery::new(mode, allocator.clone())?;
        // SAFETY: valid interfaces.
        unsafe { allocator.InitializeSampleAllocator(SAMPLES, &media_type) }?;
        state.halt(MF_STREAM_STATE_RUNNING);
        state.media_type = Some(media_type);
        let run = state.run;
        let stream = Arc::clone(self);
        std::thread::Builder::new()
            .name("rizzy-deck-camera".to_owned())
            .spawn(move || stream.deliver(delivery, run))
            .inspect_err(|_| state.halt(MF_STREAM_STATE_STOPPED))?;
        self.changed.notify_all();
        Ok(())
    }

    fn stop(&self, state: MF_STREAM_STATE) {
        lock(&self.state).halt(state);
        self.changed.notify_all();
    }

    fn shutdown(&self) {
        let mut state = lock(&self.state);
        state.halt(MF_STREAM_STATE_STOPPED);
        let source = state.source.take();
        let allocator = state.allocator.take();
        let events = state.events.take();
        drop(state);
        self.changed.notify_all();
        // Outside of the lock, because the last reference may be among them.
        drop((source, allocator));
        if let Some(events) = events {
            // SAFETY: a valid interface.
            let _ = unsafe { events.Shutdown() };
        }
    }

    fn queue(&self, event: MF_EVENT_TYPE) -> Result<()> {
        let events = lock(&self.state).events()?;
        // SAFETY: a valid interface; an event may have no value.
        unsafe {
            events.QueueEventParamVar(event.0 as u32, &GUID::zeroed(), S_OK, std::ptr::null())
        }
    }

    /// The delivery thread: answers one request per frame interval.
    fn deliver(&self, mut delivery: Delivery, run: u64) {
        // SAFETY: balanced below if it succeeded.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let _precision = TimerPrecision::new();
        let mut pacer = Pacer::new(delivery.mode.fps, Instant::now());
        let mut state = lock(&self.state);
        while state.run == run {
            if state.requests.is_empty() {
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            let now = Instant::now();
            // The program's frames come at the same rate but at other times. Waiting a little for
            // one that is almost there keeps the two from drifting past each other, which would
            // repeat some frames and drop others.
            let deadline = pacer.deadline();
            let grace = pacer.interval() / 4;
            let early = now < deadline;
            if early || (delivery.expects_frame() && now < deadline + grace) {
                let wait = if early {
                    deadline - now
                } else {
                    Duration::from_millis(1)
                };
                state = self
                    .changed
                    .wait_timeout(state, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                continue;
            }
            if now < deadline + grace {
                pacer.delay(now - deadline);
            }
            pacer.advance(now);
            drop(state);
            let sample = delivery.sample();
            state = lock(&self.state);
            if state.run != run {
                break;
            }
            match sample {
                Ok(sample) => {
                    let token = state.requests.pop_front().flatten();
                    if let Err(error) = state.events().and_then(|events| {
                        // SAFETY: valid interfaces.
                        unsafe {
                            if let Some(token) = token {
                                sample.SetUnknown(&MFSampleExtension_Token, &token)?;
                            }
                            events.QueueEventParamUnk(
                                MEMediaSample.0 as u32,
                                &GUID::zeroed(),
                                S_OK,
                                &sample,
                            )
                        }
                    }) {
                        self.fail(&mut state, error);
                    }
                }
                // All samples are still with the consumer. The request waits for the next interval.
                Err(error) if error.code() == MF_E_SAMPLEALLOCATOR_EMPTY => {}
                Err(error) => self.fail(&mut state, error),
            }
        }
        drop(state);
        drop(delivery);
        if com {
            // SAFETY: initialized above on this thread.
            unsafe { CoUninitialize() };
        }
    }

    /// Tells the consumer that no more frames come.
    fn fail(&self, state: &mut StreamState, error: windows::core::Error) {
        state.halt(MF_STREAM_STATE_STOPPED);
        if let Some(events) = &state.events {
            // SAFETY: a valid interface; an event may have no value.
            let _ = unsafe {
                events.QueueEventParamVar(
                    MEError.0 as u32,
                    &GUID::zeroed(),
                    error.code(),
                    std::ptr::null(),
                )
            };
        }
    }
}

fn new_attributes() -> Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: the result has a valid place.
    unsafe { MFCreateAttributes(&mut attributes, 8) }?;
    attributes.ok_or(E_FAIL.into())
}

/// Takes frames from the program and makes samples of them.
struct Delivery {
    mode: Mode,
    allocator: IMFVideoSampleAllocator,
    channel: FrameChannel,
    /// What `channel` points into.
    _memory: Mapping,
    /// The last frame, or the placeholder.
    picture: Vec<u8>,
    /// Its number, zero for the placeholder.
    number: u32,
    repeats: u32,
}

// SAFETY: Media Foundation's allocator may be used from any thread, and so may shared memory.
unsafe impl Send for Delivery {}

impl Delivery {
    fn new(mode: Mode, allocator: IMFVideoSampleAllocator) -> Result<Self> {
        let memory = Mapping::create_for_users(CHANNEL_NAME, FrameChannel::SIZE)?;
        // SAFETY: the mapping has the size asked for, is aligned to 64 KiB, and lives in the same
        // value as the channel.
        let channel = unsafe { FrameChannel::new(memory.base()) };
        channel.request(mode.width, mode.height, mode.fps);
        let mut picture = Vec::new();
        Converter::new(mode.width, mode.height, Fit::Stretch)
            .convert(
                &placeholder(mode.width, mode.height),
                OutputFormat::Nv12,
                &mut picture,
            )
            .map_err(|_| E_FAIL)?;
        Ok(Self {
            mode,
            allocator,
            channel,
            _memory: memory,
            picture,
            number: 0,
            repeats: 0,
        })
    }

    /// Whether the program has been sending, so that waiting for its next frame is worth it.
    fn expects_frame(&self) -> bool {
        self.number != 0 && self.repeats < 3 && self.channel.latest() == self.number
    }

    fn sample(&mut self) -> Result<IMFSample> {
        let Mode { width, height, fps } = self.mode;
        let latest = self.channel.latest();
        // Also when there is nothing new, because reading tells the program that it is watched.
        if self.channel.read(width, height, &mut self.picture) && latest != self.number {
            self.number = latest;
            self.repeats = 0;
        } else {
            self.repeats = self.repeats.saturating_add(1);
        }
        // SAFETY: valid interfaces.
        unsafe {
            let sample = self.allocator.AllocateSample()?;
            let buffer: IMF2DBuffer2 = sample.GetBufferByIndex(0)?.cast()?;
            self.fill(&buffer)?;
            sample.SetSampleTime(MFGetSystemTime())?;
            sample.SetSampleDuration(10_000_000 / i64::from(fps))?;
            Ok(sample)
        }
    }

    fn fill(&self, buffer: &IMF2DBuffer2) -> Result<()> {
        let width = self.mode.width as usize;
        // The rows of both planes, which have the same length.
        let rows = self.mode.height as usize / 2 * 3;
        let (mut first, mut start) = (std::ptr::null_mut(), std::ptr::null_mut());
        let (mut pitch, mut len) = (0, 0);
        // SAFETY: all results have valid places. Rows are only written inside of the buffer, and
        // before it is unlocked.
        unsafe {
            buffer.Lock2DSize(
                MF2DBuffer_LockFlags_Write,
                &mut first,
                &mut pitch,
                &mut start,
                &mut len,
            )?;
            let pitch = usize::try_from(pitch).unwrap_or(0);
            let room = (len as usize).saturating_sub(first.offset_from(start).unsigned_abs());
            let fits = pitch >= width && first >= start && pitch * (rows - 1) + width <= room;
            if fits {
                for (row, data) in self.picture.chunks_exact(width).take(rows).enumerate() {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), first.add(row * pitch), width);
                }
            }
            buffer.Unlock2D()?;
            if fits { Ok(()) } else { Err(E_FAIL.into()) }
        }
    }
}

/// The error of camera drivers for controls they do not have.
fn no_control<T>() -> Result<T> {
    Err(ERROR_SET_NOT_FOUND.to_hresult().into())
}

macro_rules! no_controls {
    ($object:ident) => {
        impl IKsControl_Impl for $object {
            fn KsProperty(
                &self,
                _property: *const KSIDENTIFIER,
                _property_len: u32,
                _data: *mut c_void,
                _data_len: u32,
                _returned: *mut u32,
            ) -> Result<()> {
                no_control()
            }

            fn KsMethod(
                &self,
                _method: *const KSIDENTIFIER,
                _method_len: u32,
                _data: *mut c_void,
                _data_len: u32,
                _returned: *mut u32,
            ) -> Result<()> {
                no_control()
            }

            fn KsEvent(
                &self,
                _event: *const KSIDENTIFIER,
                _event_len: u32,
                _data: *mut c_void,
                _data_len: u32,
                _returned: *mut u32,
            ) -> Result<()> {
                no_control()
            }
        }
    };
}

/// Passes the calls on to a queue, which is cloned so that no lock is held: `GetEvent` waits.
macro_rules! event_generator {
    ($object:ident) => {
        impl IMFMediaEventGenerator_Impl for $object {
            fn GetEvent(
                &self,
                flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
            ) -> Result<IMFMediaEvent> {
                // SAFETY: a valid interface.
                unsafe { self.events()?.GetEvent(flags.0) }
            }

            fn BeginGetEvent(
                &self,
                callback: Ref<IMFAsyncCallback>,
                context: Ref<IUnknown>,
            ) -> Result<()> {
                // SAFETY: a valid interface, and arguments from the caller.
                unsafe {
                    self.events()?
                        .BeginGetEvent(callback.as_ref(), context.as_ref())
                }
            }

            fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
                // SAFETY: a valid interface, and arguments from the caller.
                unsafe { self.events()?.EndGetEvent(result.as_ref()) }
            }

            fn QueueEvent(
                &self,
                event: u32,
                extended: *const GUID,
                status: HRESULT,
                value: *const PROPVARIANT,
            ) -> Result<()> {
                // SAFETY: a valid interface, and arguments from the caller.
                unsafe {
                    self.events()?
                        .QueueEventParamVar(event, extended, status, value)
                }
            }
        }
    };
}

/// The COM side of a [`Stream`].
#[implement(IMFMediaStream2, IKsControl)]
struct MediaStream(Arc<Stream>);

impl MediaStream {
    fn events(&self) -> Result<IMFMediaEventQueue> {
        lock(&self.0.state).events()
    }
}

event_generator!(MediaStream_Impl);
no_controls!(MediaStream_Impl);

impl IMFMediaStream_Impl for MediaStream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        let state = lock(&self.0.state);
        state.source.clone().ok_or(MF_E_SHUTDOWN.into())
    }

    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        self.events()?;
        Ok(self.0.descriptor.clone())
    }

    fn RequestSample(&self, token: Ref<IUnknown>) -> Result<()> {
        let mut state = lock(&self.0.state);
        state.events()?;
        if state.state != MF_STREAM_STATE_RUNNING {
            return Err(MF_E_INVALIDREQUEST.into());
        }
        state.requests.push_back(token.cloned());
        drop(state);
        self.0.changed.notify_all();
        Ok(())
    }
}

impl IMFMediaStream2_Impl for MediaStream_Impl {
    fn SetStreamState(&self, value: MF_STREAM_STATE) -> Result<()> {
        let now = self.GetStreamState()?;
        match value {
            _ if value == now => Ok(()),
            MF_STREAM_STATE_RUNNING => self.0.start(None),
            MF_STREAM_STATE_STOPPED => {
                self.0.stop(value);
                Ok(())
            }
            MF_STREAM_STATE_PAUSED if now == MF_STREAM_STATE_RUNNING => {
                self.0.stop(value);
                Ok(())
            }
            _ => Err(MF_E_INVALID_STATE_TRANSITION.into()),
        }
    }

    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        let state = lock(&self.0.state);
        state.events()?;
        Ok(state.state)
    }
}

/// The camera, with one stream.
#[implement(IMFMediaSourceEx, IMFGetService, IKsControl, IMFSampleAllocatorControl)]
struct MediaSource {
    stream: Arc<Stream>,
    /// The COM side of `stream`. Has no reference back, only `stream` has one until shutdown.
    media_stream: IMFMediaStream,
    attributes: IMFAttributes,
    presentation: IMFPresentationDescriptor,
    state: Mutex<SourceState>,
}

struct SourceState {
    /// `None` after shutdown.
    events: Option<IMFMediaEventQueue>,
    started: bool,
    /// Whether the stream was announced to the consumer before.
    announced: bool,
}

impl MediaSource {
    fn create(settings: &IMFAttributes) -> Result<IMFMediaSource> {
        let modes = Mode::offered(Mode::from_attributes(settings));
        let stream = Arc::new(Stream::new(&modes)?);
        // SAFETY: valid interfaces, keys and strings.
        let (attributes, presentation, events) = unsafe {
            let attributes = new_attributes()?;
            settings.CopyAllItems(&attributes)?;
            let profiles = MFCreateSensorProfileCollection()?;
            // The first profile is mandatory: it is what programs get that know no profiles.
            let mut wanted = vec![(KSCAMERAPROFILE_Legacy, w!("((RES==;FRT<=30,1;SUT==))"))];
            if modes.iter().any(|mode| mode.fps >= 60) {
                wanted.push((
                    KSCAMERAPROFILE_HighFrameRate,
                    w!("((RES==;FRT>=60,1;SUT==))"),
                ));
            }
            for (kind, filter) in wanted {
                let profile = MFCreateSensorProfile(&kind, 0, PCWSTR::null())?;
                profile.AddProfileFilter(STREAM_ID, filter)?;
                profiles.AddProfile(&profile)?;
            }
            attributes.SetUnknown(&MF_DEVICEMFT_SENSORPROFILE_COLLECTION, &profiles)?;
            let descriptors = [Some(stream.descriptor.clone())];
            let presentation = MFCreatePresentationDescriptor(Some(&descriptors))?;
            presentation.SelectStream(0)?;
            (attributes, presentation, MFCreateEventQueue()?)
        };
        let source: IMFMediaSource = ComObject::new(Self {
            stream: Arc::clone(&stream),
            media_stream: ComObject::new(MediaStream(Arc::clone(&stream))).cast()?,
            attributes,
            presentation,
            state: Mutex::new(SourceState {
                events: Some(events),
                started: false,
                announced: false,
            }),
        })
        .cast()?;
        lock(&stream.state).source = Some(source.clone());
        Ok(source)
    }

    fn events(&self) -> Result<IMFMediaEventQueue> {
        lock(&self.state).events.clone().ok_or(MF_E_SHUTDOWN.into())
    }

    fn check_stream(&self, id: u32) -> Result<()> {
        self.events()?;
        if id != STREAM_ID {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        Ok(())
    }
}

event_generator!(MediaSource_Impl);
no_controls!(MediaSource_Impl);

impl IMFMediaSource_Impl for MediaSource_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        self.events()?;
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        self.events()?;
        // SAFETY: a valid interface.
        unsafe { self.presentation.Clone() }
    }

    fn Start(
        &self,
        presentation: Ref<IMFPresentationDescriptor>,
        time_format: *const GUID,
        _position: *const PROPVARIANT,
    ) -> Result<()> {
        let presentation = presentation.ok()?;
        // SAFETY: a pointer from the caller, null or valid.
        if unsafe { time_format.as_ref() }.is_some_and(|format| *format != GUID::zeroed()) {
            return Err(MF_E_UNSUPPORTED_TIME_FORMAT.into());
        }
        let mut state = lock(&self.state);
        let events = state.events.clone().ok_or(MF_E_SHUTDOWN)?;
        let mut selected = BOOL::default();
        let mut descriptor = None;
        // SAFETY: valid interfaces, and results have valid places.
        unsafe {
            if presentation.GetStreamDescriptorCount()? != 1 {
                return Err(E_INVALIDARG.into());
            }
            presentation.GetStreamDescriptorByIndex(0, &mut selected, &mut descriptor)?;
            if !selected.as_bool() {
                return Err(E_INVALIDARG.into());
            }
            let descriptor = descriptor.ok_or(E_POINTER)?;
            let media_type = descriptor.GetMediaTypeHandler()?.GetCurrentMediaType()?;
            let event = if state.announced {
                MEUpdatedStream
            } else {
                MENewStream
            };
            events.QueueEventParamUnk(event.0 as u32, &GUID::zeroed(), S_OK, &self.media_stream)?;
            state.announced = true;
            self.stream.start(Some(media_type))?;
            self.stream.queue(MEStreamStarted)?;
            state.started = true;
            let time = PROPVARIANT::from(MFGetSystemTime());
            events.QueueEventParamVar(MESourceStarted.0 as u32, &GUID::zeroed(), S_OK, &time)
        }
    }

    fn Stop(&self) -> Result<()> {
        let mut state = lock(&self.state);
        let events = state.events.clone().ok_or(MF_E_SHUTDOWN)?;
        if !std::mem::take(&mut state.started) {
            return Err(MF_E_INVALID_STATE_TRANSITION.into());
        }
        self.stream.stop(MF_STREAM_STATE_STOPPED);
        self.stream.queue(MEStreamStopped)?;
        // SAFETY: valid interfaces.
        unsafe {
            let time = PROPVARIANT::from(MFGetSystemTime());
            events.QueueEventParamVar(MESourceStopped.0 as u32, &GUID::zeroed(), S_OK, &time)
        }
    }

    fn Pause(&self) -> Result<()> {
        // A live source cannot.
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> Result<()> {
        let events = lock(&self.state).events.take().ok_or(MF_E_SHUTDOWN)?;
        self.stream.shutdown();
        // SAFETY: a valid interface.
        unsafe { events.Shutdown() }
    }
}

impl IMFMediaSourceEx_Impl for MediaSource_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        self.events()?;
        Ok(self.attributes.clone())
    }

    fn GetStreamAttributes(&self, id: u32) -> Result<IMFAttributes> {
        self.check_stream(id)?;
        Ok(self.stream.attributes.clone())
    }

    fn SetD3DManager(&self, _manager: Ref<IUnknown>) -> Result<()> {
        // Frames are in memory.
        Err(E_NOTIMPL.into())
    }
}

impl IMFGetService_Impl for MediaSource_Impl {
    fn GetService(
        &self,
        _service: *const GUID,
        _iid: *const GUID,
        _object: *mut *mut c_void,
    ) -> Result<()> {
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

impl IMFSampleAllocatorControl_Impl for MediaSource_Impl {
    fn SetDefaultAllocator(&self, id: u32, allocator: Ref<IUnknown>) -> Result<()> {
        self.check_stream(id)?;
        let allocator = allocator.ok()?.cast()?;
        let mut state = lock(&self.stream.state);
        if state.state == MF_STREAM_STATE_RUNNING {
            return Err(MF_E_INVALIDREQUEST.into());
        }
        state.allocator = Some(allocator);
        Ok(())
    }

    fn GetAllocatorUsage(
        &self,
        id: u32,
        input: *mut u32,
        usage: *mut MFSampleAllocatorUsage,
    ) -> Result<()> {
        self.check_stream(id)?;
        if input.is_null() || usage.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: results of the caller, which are not null.
        unsafe {
            input.write(id);
            usage.write(MFSampleAllocatorUsage_UsesProvidedAllocator);
        }
        Ok(())
    }
}

/// What the camera service creates first. It copies the attributes of the camera into it, then asks
/// for the source.
#[implement(IMFActivate)]
struct Activate {
    attributes: IMFAttributes,
}

/// Calls a method of the inner attributes with the arguments as they came.
macro_rules! inner {
    ($self:ident.$method:ident($($argument:expr),*)) => {{
        let attributes = &$self.attributes;
        // SAFETY: a valid interface, and arguments from a caller who follows the same contract.
        unsafe { (Interface::vtable(attributes).$method)(attributes.as_raw(), $($argument),*) }.ok()
    }};
}

fn raw<T: Interface>(object: &Ref<T>) -> *mut c_void {
    object
        .as_ref()
        .map_or(std::ptr::null_mut(), Interface::as_raw)
}

impl IMFActivate_Impl for Activate_Impl {
    fn ActivateObject(&self, iid: *const GUID, object: *mut *mut c_void) -> Result<()> {
        if iid.is_null() || object.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: arguments of the caller, which are not null.
        unsafe {
            object.write(std::ptr::null_mut());
            MediaSource::create(&self.attributes)?
                .query(iid, object)
                .ok()
        }
    }

    fn ShutdownObject(&self) -> Result<()> {
        // Sources belong to whoever asked for them.
        Ok(())
    }

    fn DetachObject(&self) -> Result<()> {
        Ok(())
    }
}

#[rustfmt::skip]
impl IMFAttributes_Impl for Activate_Impl {
    fn GetItem(&self, key: *const GUID, value: *mut PROPVARIANT) -> Result<()> {
        inner!(self.GetItem(key, value.cast()))
    }

    fn GetItemType(&self, key: *const GUID) -> Result<MF_ATTRIBUTE_TYPE> {
        let mut kind = MF_ATTRIBUTE_TYPE::default();
        inner!(self.GetItemType(key, &mut kind)).map(|()| kind)
    }

    fn CompareItem(&self, key: *const GUID, value: *const PROPVARIANT) -> Result<BOOL> {
        let mut equal = BOOL::default();
        inner!(self.CompareItem(key, value.cast(), &mut equal)).map(|()| equal)
    }

    fn Compare(&self, theirs: Ref<IMFAttributes>, how: MF_ATTRIBUTES_MATCH_TYPE) -> Result<BOOL> {
        let mut equal = BOOL::default();
        inner!(self.Compare(raw(&theirs), how, &mut equal)).map(|()| equal)
    }

    fn GetUINT32(&self, key: *const GUID) -> Result<u32> {
        let mut value = 0;
        inner!(self.GetUINT32(key, &mut value)).map(|()| value)
    }

    fn GetUINT64(&self, key: *const GUID) -> Result<u64> {
        let mut value = 0;
        inner!(self.GetUINT64(key, &mut value)).map(|()| value)
    }

    fn GetDouble(&self, key: *const GUID) -> Result<f64> {
        let mut value = 0.0;
        inner!(self.GetDouble(key, &mut value)).map(|()| value)
    }

    fn GetGUID(&self, key: *const GUID) -> Result<GUID> {
        let mut value = GUID::zeroed();
        inner!(self.GetGUID(key, &mut value)).map(|()| value)
    }

    fn GetStringLength(&self, key: *const GUID) -> Result<u32> {
        let mut len = 0;
        inner!(self.GetStringLength(key, &mut len)).map(|()| len)
    }

    fn GetString(&self, key: *const GUID, text: PWSTR, size: u32, len: *mut u32) -> Result<()> {
        inner!(self.GetString(key, text, size, len))
    }

    fn GetAllocatedString(&self, key: *const GUID, text: *mut PWSTR, len: *mut u32) -> Result<()> {
        inner!(self.GetAllocatedString(key, text, len))
    }

    fn GetBlobSize(&self, key: *const GUID) -> Result<u32> {
        let mut size = 0;
        inner!(self.GetBlobSize(key, &mut size)).map(|()| size)
    }

    fn GetBlob(&self, key: *const GUID, data: *mut u8, size: u32, len: *mut u32) -> Result<()> {
        inner!(self.GetBlob(key, data, size, len))
    }

    fn GetAllocatedBlob(&self, key: *const GUID, data: *mut *mut u8, len: *mut u32) -> Result<()> {
        inner!(self.GetAllocatedBlob(key, data, len))
    }

    fn GetUnknown(&self, key: *const GUID, iid: *const GUID, object: *mut *mut c_void) -> Result<()> {
        inner!(self.GetUnknown(key, iid, object))
    }

    fn SetItem(&self, key: *const GUID, value: *const PROPVARIANT) -> Result<()> {
        inner!(self.SetItem(key, value.cast()))
    }

    fn DeleteItem(&self, key: *const GUID) -> Result<()> {
        inner!(self.DeleteItem(key))
    }

    fn DeleteAllItems(&self) -> Result<()> {
        inner!(self.DeleteAllItems())
    }

    fn SetUINT32(&self, key: *const GUID, value: u32) -> Result<()> {
        inner!(self.SetUINT32(key, value))
    }

    fn SetUINT64(&self, key: *const GUID, value: u64) -> Result<()> {
        inner!(self.SetUINT64(key, value))
    }

    fn SetDouble(&self, key: *const GUID, value: f64) -> Result<()> {
        inner!(self.SetDouble(key, value))
    }

    fn SetGUID(&self, key: *const GUID, value: *const GUID) -> Result<()> {
        inner!(self.SetGUID(key, value))
    }

    fn SetString(&self, key: *const GUID, value: &PCWSTR) -> Result<()> {
        inner!(self.SetString(key, *value))
    }

    fn SetBlob(&self, key: *const GUID, data: *const u8, len: u32) -> Result<()> {
        inner!(self.SetBlob(key, data, len))
    }

    fn SetUnknown(&self, key: *const GUID, value: Ref<IUnknown>) -> Result<()> {
        inner!(self.SetUnknown(key, raw(&value)))
    }

    fn LockStore(&self) -> Result<()> {
        inner!(self.LockStore())
    }

    fn UnlockStore(&self) -> Result<()> {
        inner!(self.UnlockStore())
    }

    fn GetCount(&self) -> Result<u32> {
        let mut count = 0;
        inner!(self.GetCount(&mut count)).map(|()| count)
    }

    fn GetItemByIndex(&self, index: u32, key: *mut GUID, value: *mut PROPVARIANT) -> Result<()> {
        inner!(self.GetItemByIndex(index, key, value.cast()))
    }

    fn CopyAllItems(&self, target: Ref<IMFAttributes>) -> Result<()> {
        inner!(self.CopyAllItems(raw(&target)))
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if iid.is_null() || object.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: arguments of the caller, which are not null.
        unsafe {
            object.write(std::ptr::null_mut());
            if !outer.is_null() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let activate: IMFActivate = ComObject::new(Activate {
                attributes: new_attributes()?,
            })
            .to_interface();
            activate.query(iid, object).ok()
        }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        // The DLL stays loaded anyway.
        Ok(())
    }
}

/// What `DllGetClassObject` has to do.
///
/// # Safety
///
/// The contract of `DllGetClassObject`: `clsid` and `iid` point to identifiers, `object` to a place
/// for a pointer. Null pointers are refused.
pub unsafe fn get_class_object(
    clsid: *const GUID,
    iid: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || iid.is_null() || object.is_null() {
        return E_POINTER;
    }
    // SAFETY: not null, and valid as the caller promised.
    unsafe {
        object.write(std::ptr::null_mut());
        if *clsid != CLSID {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = ComObject::new(Factory).to_interface();
        factory.query(iid, object)
    }
}

/// What `DllRegisterServer` has to do: registers the DLL that this code is in, for all users. Needs
/// administrator rights.
pub fn register() -> HRESULT {
    own_path()
        .and_then(|path| registry::register(CLSID_TEXT, "Rizzy Deck Camera", &path))
        .into()
}

/// What `DllUnregisterServer` has to do.
pub fn unregister() -> HRESULT {
    registry::unregister(CLSID_TEXT).into()
}

/// The file that this code was loaded from.
fn own_path() -> Result<HSTRING> {
    let mut module = HMODULE::default();
    let mut path = [0u16; 1024];
    // SAFETY: the address is inside of this module, and the results have valid places.
    let len = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(own_path as *const () as *const u16),
            &mut module,
        )?;
        GetModuleFileNameW(Some(module), &mut path) as usize
    };
    if len == 0 || len == path.len() {
        return Err(E_FAIL.into());
    }
    Ok(HSTRING::from_wide(&path[..len]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_has_one_name() {
        assert_eq!(CLSID_TEXT, format!("{{{CLSID:?}}}"));
    }

    #[test]
    fn what_was_asked_for_comes_first() {
        let first = Mode {
            width: 1280,
            height: 720,
            fps: 60,
        };
        let modes = Mode::offered(first);
        assert_eq!(modes[0], first);
        assert_eq!(modes[1], Mode { fps: 30, ..first });
        assert_eq!(modes.len(), 2 * COMMON_SIZES.len());
    }
}
