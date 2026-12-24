//! Cameras through Media Foundation.
//!
//! The source reader delivers the camera's own format, which this crate converts like on Linux.
//! Only for formats it does not know, such as H.264, Media Foundation decodes to RGB32.
//!
//! The source reader works asynchronously: it calls back with every sample, from a thread of its
//! own. Waiting for one can therefore be interrupted, even if the camera has stalled.

use super::{Com, explain, from_ticks, performance_now};
use crate::convert::{Layout, RawImage, YuvColor};
use crate::error::CaptureError;
use crate::ffmpeg::FfmpegInput;
use crate::generators::decode_jpeg_into;
use crate::source::{
    CameraEncoding, CameraFormat, CaptureOptions, CaptureSource, FrameRate, Size, SourceSpec,
};
use crate::stream::{Backend, CaptureStream, Sink, StopSignal, pts_from, spawn};
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaEvent, IMFMediaSource, IMFMediaType, IMFSample,
    IMFSourceReader, IMFSourceReaderCallback, IMFSourceReaderCallback_Impl,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_HW_MFT_FAILED_START_STREAMING,
    MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED, MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_SOURCE_READER_ASYNC_CALLBACK,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video,
    MFNominalRange_0_255, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFVideoFormat_I420,
    MFVideoFormat_L8, MFVideoFormat_MJPG, MFVideoFormat_NV12, MFVideoFormat_RGB24,
    MFVideoFormat_RGB32, MFVideoFormat_UYVY, MFVideoFormat_YUY2, MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, HRESULT, PWSTR, Ref, implement};

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// How long to wait for a reader that is asked to give up what it is doing.
const FLUSH_TIME: Duration = Duration::from_millis(500);

const ENCODINGS: [(GUID, CameraEncoding); 8] = [
    (MFVideoFormat_MJPG, CameraEncoding::Mjpeg),
    (MFVideoFormat_YUY2, CameraEncoding::Yuyv),
    (MFVideoFormat_UYVY, CameraEncoding::Uyvy),
    (MFVideoFormat_NV12, CameraEncoding::Nv12),
    (MFVideoFormat_I420, CameraEncoding::I420),
    (MFVideoFormat_RGB32, CameraEncoding::Bgra),
    (MFVideoFormat_RGB24, CameraEncoding::Bgr),
    (MFVideoFormat_L8, CameraEncoding::Gray),
];

fn failed(context: &'static str) -> impl Fn(windows::core::Error) -> CaptureError {
    move |error| match error.code() {
        MF_E_HW_MFT_FAILED_START_STREAMING | MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED => {
            CaptureError::Busy("the camera".into())
        }
        MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED => {
            CaptureError::Ended("the camera was unplugged".into())
        }
        _ => explain(context, "Camera", error),
    }
}

/// Media Foundation, started for as long as this lives.
struct MediaFoundation {
    _com: Com,
}

impl MediaFoundation {
    fn new() -> Result<Self, CaptureError> {
        let com = Com::new();
        // SAFETY: balanced by `drop`.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(|error| {
            // The N editions of Windows come without it.
            CaptureError::backend(
                "Media Foundation is missing; install the Media Feature Pack",
                error,
            )
        })?;
        Ok(Self { _com: com })
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: matches the successful start. All objects were made after and dropped before.
        let _ = unsafe { MFShutdown() };
    }
}

struct Camera {
    activate: IMFActivate,
    /// The symbolic link of the device, which survives a restart.
    id: String,
    name: String,
}

fn attributes(size: u32) -> windows::core::Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: writes one pointer to a local variable.
    unsafe { MFCreateAttributes(&mut attributes, size) }?;
    attributes.ok_or_else(windows::core::Error::empty)
}

fn string(attributes: &IMFAttributes, key: &GUID) -> Option<String> {
    let mut value = PWSTR::null();
    let mut len = 0;
    // SAFETY: on success `value` is a zero-terminated string that belongs to us and is freed
    // after it was copied.
    unsafe {
        attributes
            .GetAllocatedString(key, &mut value, &mut len)
            .ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.as_ptr().cast_const().cast()));
        text
    }
}

fn list(_running: &MediaFoundation) -> Result<Vec<Camera>, CaptureError> {
    let fail = failed("listing cameras");
    let filter = attributes(1).map_err(&fail)?;
    let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the OS allocates an array of `count` interface pointers, each with a reference that
    // is moved out here, and the array itself is freed afterwards.
    let devices: Vec<IMFActivate> = unsafe {
        filter
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .and_then(|()| MFEnumDeviceSources(&filter, &mut array, &mut count))
            .map_err(&fail)?;
        if array.is_null() {
            return Ok(Vec::new());
        }
        let devices = (0..count as usize)
            .filter_map(|index| array.add(index).read())
            .collect();
        CoTaskMemFree(Some(array.cast_const().cast()));
        devices
    };
    Ok(devices
        .into_iter()
        .filter_map(|activate| {
            let id = string(
                &activate,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            )?;
            let name = string(&activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                .unwrap_or_else(|| "Camera".into());
            Some(Camera { activate, id, name })
        })
        .collect())
}

fn find(running: &MediaFoundation, id: &str) -> Result<Camera, CaptureError> {
    list(running)?
        .into_iter()
        .find(|camera| camera.id == id)
        .ok_or_else(|| CaptureError::NotFound("the camera".into()))
}

/// What the reader answers to one `ReadSample`.
struct Read {
    status: HRESULT,
    flags: u32,
    time: i64,
    sample: Option<IMFSample>,
}

// SAFETY: samples and their buffers are free-threaded objects of Media Foundation, which itself
// creates them on one thread and hands them over on another. The rest are numbers.
unsafe impl Send for Read {}

enum Event {
    Read(Read),
    Flushed,
}

/// Forwards the reader's calls to the capture thread. At most one `ReadSample` is outstanding, so
/// the channel holds at most one picture.
#[implement(IMFSourceReaderCallback)]
struct Callback {
    events: flume::Sender<Event>,
}

impl IMFSourceReaderCallback_Impl for Callback_Impl {
    fn OnReadSample(
        &self,
        status: HRESULT,
        _stream: u32,
        flags: u32,
        time: i64,
        sample: Ref<'_, IMFSample>,
    ) -> windows::core::Result<()> {
        // Nobody listens any more while the camera is being closed.
        let _ = self.events.send(Event::Read(Read {
            status,
            flags,
            time,
            sample: sample.cloned(),
        }));
        Ok(())
    }

    fn OnFlush(&self, _stream: u32) -> windows::core::Result<()> {
        let _ = self.events.send(Event::Flushed);
        Ok(())
    }

    fn OnEvent(&self, _stream: u32, _event: Ref<'_, IMFMediaEvent>) -> windows::core::Result<()> {
        Ok(())
    }
}

/// An open camera. Shut down when dropped, which turns off its light.
struct OpenCamera {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    events: flume::Receiver<Event>,
}

impl OpenCamera {
    fn new(camera: &Camera) -> Result<Self, CaptureError> {
        let (tx, events) = flume::unbounded();
        let callback: IMFSourceReaderCallback = Callback { events: tx }.into();
        let fail = failed("opening the camera");
        // SAFETY: calls on valid objects.
        unsafe {
            let source: IMFMediaSource = camera.activate.ActivateObject().map_err(&fail)?;
            let options = attributes(2).map_err(&fail)?;
            let reader = options
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .and_then(|()| options.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback))
                .and_then(|()| MFCreateSourceReaderFromMediaSource(&source, &options));
            match reader {
                Ok(reader) => Ok(Self {
                    source,
                    reader,
                    events,
                }),
                Err(error) => {
                    let _ = source.Shutdown();
                    Err(fail(error))
                }
            }
        }
    }

    /// Asks for the next picture, which arrives as an [`Event`].
    fn request(&self) -> windows::core::Result<()> {
        // SAFETY: a reader with a callback takes no pointers and returns at once.
        unsafe { self.reader.ReadSample(STREAM, 0, None, None, None, None) }
    }

    /// Withdraws a request that has not been answered. Without that, shutting down a camera that
    /// has stalled could wait for it.
    fn flush(&self) {
        // SAFETY: a call on a valid object. With a callback it returns at once.
        if let Err(error) = unsafe { self.reader.Flush(STREAM) } {
            log::debug!("cannot flush the camera: {error}");
            return;
        }
        let deadline = Instant::now() + FLUSH_TIME;
        // A picture that was on its way comes first.
        while let Ok(Event::Read(_)) = self.events.recv_deadline(deadline) {}
    }

    /// The modes of the camera with the index of each.
    fn modes(&self) -> Vec<(IMFMediaType, CameraFormat)> {
        (0..512)
            .map_while(|index| {
                // SAFETY: an index past the end is an error.
                unsafe { self.reader.GetNativeMediaType(STREAM, index) }.ok()
            })
            .filter_map(|kind| {
                let format = format_of(&kind)?;
                Some((kind, format))
            })
            .collect()
    }
}

impl Drop for OpenCamera {
    fn drop(&mut self) {
        // SAFETY: a call on a valid object, which nobody reads from any more.
        let _ = unsafe { self.source.Shutdown() };
    }
}

/// Two 32-bit numbers that Media Foundation packs into one attribute.
fn pair(kind: &IMFMediaType, key: &GUID) -> Option<(u32, u32)> {
    // SAFETY: a query.
    let value = unsafe { kind.GetUINT64(key) }.ok()?;
    Some(((value >> 32) as u32, value as u32))
}

fn format_of(kind: &IMFMediaType) -> Option<CameraFormat> {
    // SAFETY: a query.
    let subtype = unsafe { kind.GetGUID(&MF_MT_SUBTYPE) }.ok()?;
    let (width, height) = pair(kind, &MF_MT_FRAME_SIZE)?;
    let (num, den) = pair(kind, &MF_MT_FRAME_RATE).unwrap_or((30, 1));
    Some(CameraFormat {
        size: Size::new(width, height),
        frame_rate: FrameRate::new(num, den),
        encoding: encoding_of(&subtype),
    })
}

fn encoding_of(subtype: &GUID) -> CameraEncoding {
    ENCODINGS
        .iter()
        .find(|(guid, _)| guid == subtype)
        .map(|(_, encoding)| encoding.clone())
        // The first field of the other formats is their four-character code.
        .unwrap_or_else(|| {
            let code = subtype.data1.to_le_bytes();
            CameraEncoding::Other(String::from_utf8_lossy(&code).trim().to_owned())
        })
}

pub(super) fn cameras() -> Result<Vec<CaptureSource>, CaptureError> {
    let running = MediaFoundation::new()?;
    Ok(list(&running)?
        .iter()
        .map(|camera| {
            // A camera that is in use is listed without its modes.
            let mut formats = Vec::new();
            if let Ok(open) = OpenCamera::new(camera) {
                for (_, format) in open.modes() {
                    if !formats.contains(&format) {
                        formats.push(format);
                    }
                }
            }
            formats.sort_by_key(|format| std::cmp::Reverse(format.size.pixels()));
            let spec = SourceSpec::Camera {
                id: camera.id.clone(),
            };
            CaptureSource::new(spec, &camera.id, camera.name.clone()).formats(formats)
        })
        .collect())
}

pub(super) fn ffmpeg_input(
    id: &str,
    options: &CaptureOptions,
) -> Result<FfmpegInput, CaptureError> {
    let running = MediaFoundation::new()?;
    let camera = find(&running, id)?;
    // A camera that is in use does not tell its modes, but then ffmpeg cannot open it either.
    let formats: Vec<CameraFormat> = OpenCamera::new(&camera)
        .map(|open| open.modes().into_iter().map(|(_, format)| format).collect())
        .unwrap_or_default();
    let format = options.ffmpeg_camera_mode(&formats).map(|mut format| {
        if options.camera_format.as_ref() != Some(&format) {
            // Media Foundation also lists what it converts itself, which DirectShow does not
            // know. Size and rate are enough for ffmpeg to find a mode, whatever its encoding.
            format.encoding = CameraEncoding::Other("any".into());
        }
        format
    });
    Ok(FfmpegInput::DirectShow {
        name: camera.name,
        format,
    })
}

pub(super) fn open(id: &str, options: &CaptureOptions) -> Result<CaptureStream, CaptureError> {
    let (id, chosen) = (id.to_owned(), options.clone());
    spawn(Backend::MediaFoundation, options, move |sink, stop| {
        let running = MediaFoundation::new()?;
        let camera = OpenCamera::new(&find(&running, &id)?)?;
        select_mode(&camera, &chosen)?;
        sink.ready();
        let result = stream(&camera, sink, stop);
        camera.flush();
        result
    })
}

/// Switches the camera to the best mode, and the reader to deliver it unchanged if we can read it.
fn select_mode(camera: &OpenCamera, options: &CaptureOptions) -> Result<(), CaptureError> {
    let modes = camera.modes();
    let formats: Vec<CameraFormat> = modes.iter().map(|(_, format)| format.clone()).collect();
    let chosen = options
        .camera_mode(&formats)
        .ok_or_else(|| CaptureError::NoUsableFormat {
            source_name: "the camera".into(),
            detail: "it lists no video modes".into(),
        })?;
    let Some((native, _)) = modes.iter().find(|(_, format)| *format == chosen) else {
        return Err(CaptureError::Invalid("the camera mode is gone".into()));
    };
    let fail = failed("setting the camera mode");
    // SAFETY: calls on valid objects.
    unsafe {
        if !matches!(chosen.encoding, CameraEncoding::Other(_)) {
            return camera
                .reader
                .SetCurrentMediaType(STREAM, None, native)
                .map_err(fail);
        }
        let output = MFCreateMediaType().map_err(&fail)?;
        output
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .and_then(|()| output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32))
            .and_then(|()| {
                let size = chosen.size;
                let packed = u64::from(size.width) << 32 | u64::from(size.height);
                output.SetUINT64(&MF_MT_FRAME_SIZE, packed)
            })
            .and_then(|()| camera.reader.SetCurrentMediaType(STREAM, None, &output))
            .map_err(fail)
    }
}

/// How to read the samples.
struct SampleFormat {
    size: Size,
    /// `None` for MJPEG.
    layout: Option<Layout>,
    /// Bytes per row; negative for pictures that start with the lowest one.
    stride: i32,
}

fn sample_format(reader: &IMFSourceReader, sink: &Sink) -> Result<SampleFormat, CaptureError> {
    let fail = failed("reading the camera mode");
    // SAFETY: queries on valid objects.
    unsafe {
        let kind = reader.GetCurrentMediaType(STREAM).map_err(&fail)?;
        let format = format_of(&kind).ok_or_else(|| CaptureError::NoUsableFormat {
            source_name: "the camera".into(),
            detail: "it does not tell its picture size".into(),
        })?;
        let color = YuvColor {
            bt709: kind.GetUINT32(&MF_MT_YUV_MATRIX) == Ok(MFVideoTransferMatrix_BT709.0 as u32),
            full_range: kind.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE)
                == Ok(MFNominalRange_0_255.0 as u32),
        };
        let layout = match &format.encoding {
            CameraEncoding::Mjpeg => None,
            CameraEncoding::Yuyv => Some(Layout::Yuyv(color)),
            CameraEncoding::Uyvy => Some(Layout::Uyvy(color)),
            CameraEncoding::Nv12 => Some(Layout::Nv12(color)),
            CameraEncoding::I420 => Some(Layout::I420(color)),
            CameraEncoding::Bgra | CameraEncoding::Rgba => Some(Layout::Bgrx),
            CameraEncoding::Bgr | CameraEncoding::Rgb => Some(Layout::Bgr),
            CameraEncoding::Gray => Some(Layout::Gray),
            CameraEncoding::Other(name) => {
                return Err(CaptureError::NoUsableFormat {
                    source_name: "the camera".into(),
                    detail: format!("it sends {name}"),
                });
            }
        };
        let packed = layout.map_or(0, |layout| layout.min_stride(format.size.width)) as i32;
        let stride = kind
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|stride| stride as i32)
            .unwrap_or(match format.encoding {
                // Uncompressed RGB is bottom-up unless it says otherwise, aligned to 4 bytes.
                CameraEncoding::Bgra | CameraEncoding::Bgr => {
                    -((packed as u32).next_multiple_of(4) as i32)
                }
                _ => packed,
            });
        sink.describe(format!("{format}"), format.size);
        Ok(SampleFormat {
            size: format.size,
            layout,
            stride,
        })
    }
}

fn stream(camera: &OpenCamera, sink: &mut Sink, stop: &StopSignal) -> Result<(), CaptureError> {
    let mut format = sample_format(&camera.reader, sink)?;
    let mut pixels = Vec::new();
    while !stop.is_set() {
        camera.request().map_err(failed("reading the camera"))?;
        let event = flume::Selector::new()
            .recv(stop.receiver(), |_| None)
            .recv(&camera.events, Result::ok)
            .wait();
        let read = match event {
            Some(Event::Read(read)) => read,
            // Time to stop. Only that asks for a flush, too.
            Some(Event::Flushed) | None => return Ok(()),
        };
        read.status.ok().map_err(failed("reading the camera"))?;
        let has = |flag: i32| read.flags & flag as u32 != 0;
        if has(MF_SOURCE_READERF_ERROR.0) || has(MF_SOURCE_READERF_ENDOFSTREAM.0) {
            return Err(CaptureError::Ended("the camera stopped".into()));
        }
        if has(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0) {
            format = sample_format(&camera.reader, sink)?;
        }
        let Some(sample) = read.sample else {
            continue;
        };
        let pts = pts_from(performance_now(), from_ticks(read.time));
        if sink.too_early(pts) {
            continue;
        }
        match deliver(&sample, &format, &mut pixels, sink, pts) {
            Ok(()) => sink.schedule(pts),
            Err(error) => {
                log::debug!("damaged picture: {error}");
                sink.damaged();
            }
        }
    }
    Ok(())
}

fn deliver(
    sample: &IMFSample,
    format: &SampleFormat,
    pixels: &mut Vec<u8>,
    sink: &mut Sink,
    pts: Duration,
) -> Result<(), CaptureError> {
    let fail = failed("reading a picture");
    let (mut start, mut len) = (std::ptr::null_mut(), 0);
    // SAFETY: calls on valid objects with pointers to local variables.
    let buffer = unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(&fail)?;
        buffer
            .Lock(&mut start, None, Some(&mut len))
            .map_err(&fail)?;
        buffer
    };
    let data = if start.is_null() {
        &[]
    } else {
        // SAFETY: a locked buffer has `len` bytes at `start` until it is unlocked below.
        unsafe { std::slice::from_raw_parts(start.cast_const(), len as usize) }
    };
    let result = match format.layout {
        None => decode_jpeg_into(data, pixels)
            .map_err(|error| CaptureError::backend("MJPEG", error))
            .and_then(|(size, _)| {
                sink.send(&RawImage::packed(pixels, size, Layout::Bgra), None, pts)
            }),
        Some(layout) => {
            // Making a buffer contiguous may drop the padding that the mode speaks of.
            let stride = format.stride.unsigned_abs() as usize;
            let min = layout.min_stride(format.size.width);
            let fits = stride >= min && stride * format.size.height as usize <= data.len();
            let stride = if fits { stride } else { min };
            let mut image = RawImage::with_stride(data, format.size, stride, layout);
            image.bottom_up = format.stride < 0;
            sink.send(&image, None, pts)
        }
    };
    // SAFETY: locked above, and `data` is not used any more.
    let _ = unsafe { buffer.Unlock() };
    result
}
