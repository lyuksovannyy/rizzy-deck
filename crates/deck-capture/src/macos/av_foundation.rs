//! Cameras through AVFoundation, which decodes and converts every format to BGRA itself.

use super::{Handover, Picture, duration, frame_duration, parts};
use crate::convert::Layout;
use crate::error::CaptureError;
use crate::ffmpeg::FfmpegInput;
use crate::mac_geometry::{encoding, rate};
use crate::source::{CameraFormat, CaptureOptions, CaptureSource, FrameRate, Size, SourceSpec};
use crate::stream::{Backend, CaptureStream, Sink, Stage, StopSignal, spawn};
use block2::RcBlock;
use deck_core::media::{LossySender, lossy_channel};
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceFormat,
    AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVError, AVFrameRateRange, AVMediaType,
    AVMediaTypeVideo,
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA};
use objc2_foundation::{NSBundle, NSDictionary, NSError, NSNumber, NSString, ns_string};
use std::time::{Duration, Instant};

/// How often to look whether a camera that sends nothing is still there.
const CHECK: Duration = Duration::from_secs(1);

fn denied() -> CaptureError {
    CaptureError::PermissionDenied {
        what: "the camera".into(),
        hint: "allow it in System Settings > Privacy & Security > Camera".into(),
    }
}

fn explain(context: &str, error: &NSError) -> CaptureError {
    let (_, code, text) = parts(error);
    match AVError(code) {
        AVError::ApplicationIsNotAuthorizedToUseDevice => denied(),
        AVError::DeviceInUseByAnotherApplication | AVError::DeviceAlreadyUsedByAnotherSession => {
            CaptureError::Busy("the camera".into())
        }
        AVError::DeviceNotConnected | AVError::DeviceWasDisconnected => {
            CaptureError::Ended("the camera was unplugged".into())
        }
        _ => CaptureError::backend(context, format!("{text} ({code})")),
    }
}

fn video() -> Result<&'static AVMediaType, CaptureError> {
    // SAFETY: a constant of the framework.
    unsafe { AVMediaTypeVideo }.ok_or_else(|| CaptureError::backend("cameras", "no AVFoundation"))
}

/// All cameras, those of other programs and the Continuity Camera included.
fn devices() -> Result<Vec<Retained<AVCaptureDevice>>, CaptureError> {
    // Its replacement wants a list of camera types, and the constants for external cameras exist
    // from macOS 14 on only: older versions would refuse to load a program that mentions them.
    #[allow(deprecated)]
    // SAFETY: a valid media type.
    let devices = unsafe { AVCaptureDevice::devicesWithMediaType(video()?) };
    Ok(devices.to_vec())
}

fn find(id: &str) -> Result<Retained<AVCaptureDevice>, CaptureError> {
    // SAFETY: takes any string.
    unsafe { AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id)) }
        .ok_or_else(|| CaptureError::NotFound("the camera".into()))
}

/// A mode as macOS knows it.
struct Mode {
    format: Retained<AVCaptureDeviceFormat>,
    range: Retained<AVFrameRateRange>,
    /// With the highest frame rate of the range.
    description: CameraFormat,
}

fn modes(device: &AVCaptureDevice) -> Vec<Mode> {
    let mut modes = Vec::new();
    // SAFETY: plain properties of valid objects.
    unsafe {
        for format in device.formats() {
            let description = format.formatDescription();
            let size = CMVideoFormatDescriptionGetDimensions(&description);
            let size = Size::new(
                u32::try_from(size.width).unwrap_or(0),
                u32::try_from(size.height).unwrap_or(0),
            );
            for range in format.videoSupportedFrameRateRanges() {
                let shortest = range.minFrameDuration();
                let Some(frame_rate) = rate(shortest.value, shortest.timescale) else {
                    continue;
                };
                modes.push(Mode {
                    description: CameraFormat {
                        size,
                        frame_rate,
                        encoding: encoding(description.media_sub_type()),
                    },
                    format: format.clone(),
                    range,
                });
            }
        }
    }
    modes.retain(|mode| mode.description.size.pixels() > 0);
    modes
}

pub(super) fn cameras() -> Result<Vec<CaptureSource>, CaptureError> {
    autoreleasepool(|_| {
        Ok(devices()?
            .iter()
            .map(|device| {
                let mut formats: Vec<CameraFormat> = Vec::new();
                for mode in modes(device) {
                    if !formats.contains(&mode.description) {
                        formats.push(mode.description);
                    }
                }
                formats.sort_by_key(|format| std::cmp::Reverse(format.size.pixels()));
                // SAFETY: plain properties of a valid object.
                let (id, name) = unsafe {
                    (
                        device.uniqueID().to_string(),
                        device.localizedName().to_string(),
                    )
                };
                let spec = SourceSpec::Camera { id: id.clone() };
                CaptureSource::new(spec, &id, name).formats(formats)
            })
            .collect())
    })
}

pub(super) fn ffmpeg_input(
    id: &str,
    options: &CaptureOptions,
) -> Result<FfmpegInput, CaptureError> {
    autoreleasepool(|_| {
        let device = find(id)?;
        let formats: Vec<_> = modes(&device).into_iter().map(|m| m.description).collect();
        Ok(FfmpegInput::MacCamera {
            // SAFETY: a plain property of a valid object.
            name: unsafe { device.localizedName() }.to_string(),
            format: options.ffmpeg_camera_mode(&formats),
        })
    })
}

/// Makes sure that the user allows the camera, asking if nobody has yet.
fn require_access(patience: Duration, sink: &Sink, stop: &StopSignal) -> Result<(), CaptureError> {
    let video = video()?;
    // SAFETY: a valid media type.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) } {
        AVAuthorizationStatus::Authorized => return Ok(()),
        AVAuthorizationStatus::NotDetermined => {}
        _ => return Err(denied()),
    }
    // A program outside of a bundle is asked for in the name of the terminal it was started from.
    let bundle = NSBundle::mainBundle();
    if bundle.bundleIdentifier().is_some()
        && bundle
            .objectForInfoDictionaryKey(ns_string!("NSCameraUsageDescription"))
            .is_none()
    {
        // macOS would end the process.
        return Err(CaptureError::PermissionDenied {
            what: "the camera".into(),
            hint: "this build has no NSCameraUsageDescription in its Info.plist".into(),
        });
    }
    // From here on a missing answer is that of the user, also for whoever waits for the stream.
    sink.stage(Stage::Picker);
    let (tx, answer) = flume::bounded(1);
    let handler = RcBlock::new(move |granted: Bool| {
        let _ = tx.try_send(granted.as_bool());
    });
    // SAFETY: a valid media type and a handler of the right signature.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &handler) };
    let deadline = Instant::now() + patience;
    loop {
        match answer.try_recv() {
            Ok(true) => return Ok(()),
            Ok(false) => return Err(denied()),
            Err(_) if stop.wait(Duration::from_millis(50)) => {
                return Err(CaptureError::Ended("opening was given up".into()));
            }
            Err(_) if Instant::now() > deadline => {
                return Err(CaptureError::Timeout {
                    stage: Stage::Picker,
                    waited: patience,
                });
            }
            Err(_) => {}
        }
    }
}

struct ReceiverIvars {
    pictures: LossySender<Picture>,
}

define_class!(
    // SAFETY: NSObject has no requirements for subclasses, and the class has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = ReceiverIvars]
    struct CameraReceiver;

    unsafe impl NSObjectProtocol for CameraReceiver {}

    // SAFETY: the signature is that of the protocol.
    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for CameraReceiver {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn output(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            // SAFETY: a valid sample, only queried.
            let (buffer, taken) =
                unsafe { (sample.image_buffer(), sample.presentation_time_stamp()) };
            if let Some(buffer) = buffer {
                let _ = self.ivars().pictures.send(Picture {
                    buffer: Handover(buffer),
                    taken: duration(taken),
                });
            }
        }
    }
);

impl CameraReceiver {
    fn new(pictures: LossySender<Picture>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ReceiverIvars { pictures });
        // SAFETY: `init` of NSObject takes nothing and always succeeds.
        unsafe { msg_send![super(this), init] }
    }
}

pub(super) fn open(id: &str, options: &CaptureOptions) -> Result<CaptureStream, CaptureError> {
    let (id, options) = (id.to_owned(), options.clone());
    let chosen = options.clone();
    spawn(Backend::AvFoundation, &options, move |sink, stop| {
        autoreleasepool(|_| {
            require_access(chosen.timeout, sink, stop)?;
            capture(&*find(&id)?, &chosen, sink, stop)
        })
    })
}

/// A device that no other session can reconfigure.
struct Lock<'a>(&'a AVCaptureDevice);

impl<'a> Lock<'a> {
    fn new(device: &'a AVCaptureDevice) -> Result<Self, CaptureError> {
        // SAFETY: a valid device, unlocked by `drop`.
        unsafe { device.lockForConfiguration() }
            .map_err(|error| explain("setting the camera mode", &error))?;
        Ok(Self(device))
    }
}

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        // SAFETY: locked by `new`.
        unsafe { self.0.unlockForConfiguration() };
    }
}

/// The frame duration to ask for. Any value outside of the range makes AVFoundation throw an
/// exception, so the ends of the range are passed on exactly as they came.
fn duration_within(range: &AVFrameRateRange, wanted: FrameRate) -> CMTime {
    // SAFETY: plain properties of a valid object.
    unsafe {
        if wanted.fps() >= range.maxFrameRate() {
            range.minFrameDuration()
        } else if wanted.fps() <= range.minFrameRate() {
            range.maxFrameDuration()
        } else {
            frame_duration(wanted.interval())
        }
    }
}

/// A session that is stopped when dropped, which turns off the light of the camera.
struct Session(Retained<AVCaptureSession>);

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: a valid session. Stopping one that does not run does nothing.
        unsafe { self.0.stopRunning() };
    }
}

fn capture(
    device: &AVCaptureDevice,
    options: &CaptureOptions,
    sink: &mut Sink,
    stop: &StopSignal,
) -> Result<(), CaptureError> {
    let modes = modes(device);
    let formats: Vec<CameraFormat> = modes.iter().map(|mode| mode.description.clone()).collect();
    let mode = options
        .camera_mode(&formats)
        .and_then(|chosen| modes.iter().find(|mode| mode.description == chosen))
        .ok_or_else(|| CaptureError::NoUsableFormat {
            source_name: "the camera".into(),
            detail: "it lists no video modes".into(),
        })?;

    let (tx, pictures) = lossy_channel(1);
    let receiver = CameraReceiver::new(tx);
    let queue = DispatchQueue::new("rizzy-deck.camera", DispatchQueueAttr::SERIAL);
    // SAFETY: valid objects, and only things the session says it can add are added. The settings
    // are a pixel format that AVFoundation converts to on every Mac. The format and the frame
    // duration are the device's own, set while it is locked; it stays locked until the session
    // runs, because starting would choose another format otherwise. The queue and the receiver
    // live until after the session has stopped.
    let session = unsafe {
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(device)
            .map_err(|error| explain("opening the camera", &error))?;
        let output = AVCaptureVideoDataOutput::new();
        output.setAlwaysDiscardsLateVideoFrames(true);
        let key = &*std::ptr::from_ref(kCVPixelBufferPixelFormatTypeKey).cast::<NSString>();
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let format: &AnyObject = &format;
        output.setVideoSettings(Some(&NSDictionary::from_slices(&[key], &[format])));
        output.setSampleBufferDelegate_queue(
            Some(ProtocolObject::from_ref(&*receiver)),
            Some(&queue),
        );

        let session = Session(AVCaptureSession::new());
        session.0.beginConfiguration();
        let possible = session.0.canAddInput(&input) && session.0.canAddOutput(&output);
        if possible {
            session.0.addInput(&input);
            session.0.addOutput(&output);
        }
        session.0.commitConfiguration();
        if !possible {
            return Err(CaptureError::Busy("the camera".into()));
        }
        let _lock = Lock::new(device)?;
        device.setActiveFormat(&mode.format);
        let interval = duration_within(&mode.range, options.frame_rate);
        device.setActiveVideoMinFrameDuration(interval);
        device.setActiveVideoMaxFrameDuration(interval);
        session.0.startRunning();
        session
    };
    sink.describe(mode.description.to_string(), mode.description.size);
    sink.ready();

    let result = loop {
        if stop.is_set() {
            break Ok(());
        }
        let picture = flume::Selector::new()
            .recv(stop.receiver(), |_| None)
            .recv(&pictures, Result::ok)
            .wait_timeout(CHECK);
        let picture = match picture {
            Ok(Some(picture)) => picture,
            Ok(None) => continue,
            // SAFETY: plain properties of valid objects.
            Err(_) if unsafe { !device.isConnected() } => {
                break Err(CaptureError::Ended("the camera was unplugged".into()));
            }
            Err(_) if unsafe { !session.0.isRunning() } => {
                break Err(CaptureError::Ended("macOS stopped the camera".into()));
            }
            Err(_) => continue,
        };
        let pts = picture.pts();
        if sink.too_early(pts) {
            continue;
        }
        match autoreleasepool(|_| picture.send(Layout::Bgrx, None, pts, sink)) {
            Ok(()) => sink.schedule(pts),
            Err(error) => {
                log::debug!("unreadable picture: {error}");
                sink.damaged();
            }
        }
    };
    drop(session);
    drop(receiver);
    result
}
