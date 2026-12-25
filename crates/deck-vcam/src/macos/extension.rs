//! The camera itself: the program inside of the system extension, which macOS starts and which
//! every program that uses the camera talks to.
//!
//! Not run on this OS yet.
//!
//! It has a stream that programs read and one that only the application may write to. It passes on
//! what arrives, and shows a placeholder while nothing does.

use super::ffi::{CMClockGetHostTimeClock, CMClockGetTime};
use super::frames::Frames;
use crate::camera_identity as identity;
use crate::{Converter, Fit, OutputFormat, VcamError, placeholder};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFDictionary, CFRetained, CFRunLoop};
use objc2_core_media::{CMSampleBuffer, CMTime, CMVideoFormatDescriptionCreate};
use objc2_core_media_io::{
    CMIOExtensionClient, CMIOExtensionDevice, CMIOExtensionDeviceProperties,
    CMIOExtensionDeviceSource, CMIOExtensionProperty, CMIOExtensionPropertyDeviceModel,
    CMIOExtensionPropertyProviderManufacturer, CMIOExtensionPropertyStreamActiveFormatIndex,
    CMIOExtensionPropertyStreamFrameDuration, CMIOExtensionPropertyStreamSinkBufferQueueSize,
    CMIOExtensionPropertyStreamSinkBuffersRequiredForStartup, CMIOExtensionProvider,
    CMIOExtensionProviderProperties, CMIOExtensionProviderSource, CMIOExtensionScheduledOutput,
    CMIOExtensionStream, CMIOExtensionStreamClockType, CMIOExtensionStreamDirection,
    CMIOExtensionStreamDiscontinuityFlags, CMIOExtensionStreamFormat,
    CMIOExtensionStreamProperties, CMIOExtensionStreamSource,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSSet, NSString, NSUUID,
};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

const MODEL: &str = "Rizzy Deck";
/// The rate that programs are told. Frames are passed on as they come.
const FPS: i32 = 30;
/// How many frames may wait. More would only be a delay.
const QUEUE: i32 = 2;
/// How often to look for frames after there was none.
const TICK: Duration = Duration::from_millis(5);
/// How long after the last frame the placeholder comes.
const SILENCE: u64 = 500_000_000;
/// The time between two placeholders. It does not move, so a few are enough.
const PLACEHOLDER_EVERY: u64 = 100_000_000;

/// Nanoseconds of the clock that frames are timed by.
fn now() -> u64 {
    // SAFETY: the clock always exists.
    let time = unsafe { CMClockGetTime(CMClockGetHostTimeClock()) };
    let scale = i128::from(time.timescale.max(1));
    u64::try_from(i128::from(time.value) * 1_000_000_000 / scale).unwrap_or_default()
}

/// An object of the framework that several threads use.
struct Shared<T>(T);

// SAFETY: these are the streams and clients of Core Media IO. The framework calls back on queues of
// its own, and its streams take samples from any thread.
unsafe impl<T> Send for Shared<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for Shared<T> {}

/// What both streams know about each other.
#[derive(Default)]
struct Camera {
    source: OnceLock<Shared<Retained<CMIOExtensionStream>>>,
    sink: OnceLock<Shared<Retained<CMIOExtensionStream>>>,
    /// The application, once it asked to send.
    sender: Mutex<Option<Shared<Retained<CMIOExtensionClient>>>>,
    /// A program reads from the camera.
    is_watched: AtomicBool,
    /// The application sends.
    is_fed: AtomicBool,
    /// The framework was asked for the next frame and has not answered.
    is_asked: AtomicBool,
    last_frame: AtomicU64,
}

impl Camera {
    fn show(&self, sample: &CMSampleBuffer, gap: CMIOExtensionStreamDiscontinuityFlags) {
        if let Some(Shared(source)) = self.source.get()
            && self.is_watched.load(Ordering::Acquire)
        {
            // SAFETY: a valid sample in the format of the stream.
            unsafe {
                source.sendSampleBuffer_discontinuity_hostTimeInNanoseconds(sample, gap, now());
            }
        }
    }

    /// Asks for the next frame of the application. Each frame asks for the one after it.
    fn take(self: &Arc<Self>) {
        if !self.is_fed.load(Ordering::Acquire) || self.is_asked.swap(true, Ordering::AcqRel) {
            return;
        }
        let sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
        let sender = sender.as_ref().map(|Shared(client)| client.clone());
        let (Some(client), Some(Shared(sink))) = (sender, self.sink.get()) else {
            self.is_asked.store(false, Ordering::Release);
            return;
        };
        let this = self.clone();
        let answer = RcBlock::new(
            move |sample: *mut CMSampleBuffer,
                  number: u64,
                  gap: CMIOExtensionStreamDiscontinuityFlags,
                  _more: Bool,
                  _error: *mut NSError| {
                this.is_asked.store(false, Ordering::Release);
                // SAFETY: null or a sample that is valid during the call.
                let Some(sample) = (unsafe { sample.as_ref() }) else {
                    // The queue is empty; the thread asks again.
                    return;
                };
                let time = now();
                this.last_frame.store(time, Ordering::Release);
                this.show(sample, gap);
                if let Some(Shared(sink)) = this.sink.get() {
                    // SAFETY: plain numbers; tells the application that its frame was shown.
                    unsafe {
                        let output = CMIOExtensionScheduledOutput::scheduledOutputWithSequenceNumber_hostTimeInNanoseconds(number, time);
                        sink.notifyScheduledOutputChanged(&output);
                    }
                }
                this.take();
            },
        );
        // SAFETY: valid objects, and a handler of the right type, which the framework copies.
        unsafe { sink.consumeSampleBufferFromClient_completionHandler(&client, &answer) };
    }
}

/// Asks for frames, and shows the placeholder while there are none.
fn run_clock(camera: &Arc<Camera>, frames: &Frames, placeholder: &[u8]) {
    let mut last_placeholder = 0;
    loop {
        std::thread::sleep(TICK);
        camera.take();
        let time = now();
        let is_silent = time.saturating_sub(camera.last_frame.load(Ordering::Acquire)) > SILENCE;
        if is_silent
            && camera.is_watched.load(Ordering::Acquire)
            && time.saturating_sub(last_placeholder) > PLACEHOLDER_EVERY
        {
            last_placeholder = time;
            match frames.sample(placeholder) {
                Ok(sample) => {
                    // SAFETY: `Frames` makes samples, and this one lives until the end of the block.
                    let sample = unsafe { &*sample.0.cast::<CMSampleBuffer>() };
                    camera.show(sample, CMIOExtensionStreamDiscontinuityFlags::None);
                }
                Err(error) => eprintln!("no placeholder: {error}"),
            }
        }
    }
}

define_class!(
    // SAFETY: NSObject has no requirements for subclasses, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "RizzyDeckCameraProvider"]
    struct ProviderSource;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for ProviderSource {}

    // SAFETY: the signatures are those of the protocol.
    unsafe impl CMIOExtensionProviderSource for ProviderSource {
        #[unsafe(method(connectClient:error:))]
        fn connect(&self, _client: &CMIOExtensionClient, _error: *mut *mut NSError) -> Bool {
            Bool::YES
        }

        #[unsafe(method(disconnectClient:))]
        fn disconnect(&self, _client: &CMIOExtensionClient) {}

        #[unsafe(method_id(availableProperties))]
        fn available(&self) -> Retained<NSSet<CMIOExtensionProperty>> {
            // SAFETY: a constant of the framework.
            NSSet::from_slice(&[unsafe { CMIOExtensionPropertyProviderManufacturer }])
        }

        #[unsafe(method_id(providerPropertiesForProperties:error:))]
        fn properties(
            &self,
            _wanted: &NSSet<CMIOExtensionProperty>,
            _error: *mut *mut NSError,
        ) -> Option<Retained<CMIOExtensionProviderProperties>> {
            // SAFETY: valid objects.
            unsafe {
                let nothing = NSDictionary::new();
                let properties =
                    CMIOExtensionProviderProperties::providerPropertiesWithDictionary(&nothing);
                properties.setManufacturer(Some(&NSString::from_str(MODEL)));
                Some(properties)
            }
        }

        #[unsafe(method(setProviderProperties:error:))]
        fn set_properties(
            &self,
            _properties: &CMIOExtensionProviderProperties,
            _error: *mut *mut NSError,
        ) -> Bool {
            Bool::YES
        }
    }
);

define_class!(
    // SAFETY: as above.
    #[unsafe(super(NSObject))]
    #[name = "RizzyDeckCameraDevice"]
    struct DeviceSource;

    // SAFETY: as above.
    unsafe impl NSObjectProtocol for DeviceSource {}

    // SAFETY: the signatures are those of the protocol.
    unsafe impl CMIOExtensionDeviceSource for DeviceSource {
        #[unsafe(method_id(availableProperties))]
        fn available(&self) -> Retained<NSSet<CMIOExtensionProperty>> {
            // SAFETY: a constant of the framework.
            NSSet::from_slice(&[unsafe { CMIOExtensionPropertyDeviceModel }])
        }

        #[unsafe(method_id(devicePropertiesForProperties:error:))]
        fn properties(
            &self,
            _wanted: &NSSet<CMIOExtensionProperty>,
            _error: *mut *mut NSError,
        ) -> Option<Retained<CMIOExtensionDeviceProperties>> {
            // SAFETY: valid objects.
            unsafe {
                let nothing = NSDictionary::new();
                let properties =
                    CMIOExtensionDeviceProperties::devicePropertiesWithDictionary(&nothing);
                properties.setModel(Some(&NSString::from_str(MODEL)));
                Some(properties)
            }
        }

        #[unsafe(method(setDeviceProperties:error:))]
        fn set_properties(
            &self,
            _properties: &CMIOExtensionDeviceProperties,
            _error: *mut *mut NSError,
        ) -> Bool {
            Bool::YES
        }
    }
);

struct StreamState {
    camera: Arc<Camera>,
    /// This is the one that the application writes to.
    is_sink: bool,
    format: Shared<Retained<CMIOExtensionStreamFormat>>,
}

define_class!(
    // SAFETY: as above.
    #[unsafe(super(NSObject))]
    #[name = "RizzyDeckCameraStream"]
    #[ivars = StreamState]
    struct StreamSource;

    // SAFETY: as above.
    unsafe impl NSObjectProtocol for StreamSource {}

    // SAFETY: the signatures are those of the protocol.
    unsafe impl CMIOExtensionStreamSource for StreamSource {
        #[unsafe(method_id(formats))]
        fn formats(&self) -> Retained<NSArray<CMIOExtensionStreamFormat>> {
            NSArray::from_slice(&[&*self.ivars().format.0])
        }

        #[unsafe(method_id(availableProperties))]
        fn available(&self) -> Retained<NSSet<CMIOExtensionProperty>> {
            // SAFETY: constants of the framework.
            let all = unsafe {
                [
                    CMIOExtensionPropertyStreamActiveFormatIndex,
                    CMIOExtensionPropertyStreamFrameDuration,
                    CMIOExtensionPropertyStreamSinkBufferQueueSize,
                    CMIOExtensionPropertyStreamSinkBuffersRequiredForStartup,
                ]
            };
            // The last two are about what comes in.
            NSSet::from_slice(if self.ivars().is_sink {
                &all
            } else {
                &all[..2]
            })
        }

        #[unsafe(method_id(streamPropertiesForProperties:error:))]
        fn properties(
            &self,
            _wanted: &NSSet<CMIOExtensionProperty>,
            _error: *mut *mut NSError,
        ) -> Option<Retained<CMIOExtensionStreamProperties>> {
            // SAFETY: valid objects of the types that the properties have. A dictionary of Core
            // Foundation is one of Foundation too.
            unsafe {
                let nothing = NSDictionary::new();
                let properties =
                    CMIOExtensionStreamProperties::streamPropertiesWithDictionary(&nothing);
                properties.setActiveFormatIndex(Some(&NSNumber::new_i32(0)));
                if let Some(duration) = CMTime::new(1, FPS).as_dictionary(None) {
                    let duration: CFRetained<CFDictionary> = duration;
                    let duration = &*CFRetained::as_ptr(&duration)
                        .as_ptr()
                        .cast::<NSDictionary>();
                    properties.setFrameDuration(Some(duration));
                }
                if self.ivars().is_sink {
                    properties.setSinkBufferQueueSize(Some(&NSNumber::new_i32(QUEUE)));
                    properties.setSinkBuffersRequiredForStartup(Some(&NSNumber::new_i32(1)));
                }
                Some(properties)
            }
        }

        /// There is one format, and frames come at the rate of the application.
        #[unsafe(method(setStreamProperties:error:))]
        fn set_properties(
            &self,
            _properties: &CMIOExtensionStreamProperties,
            _error: *mut *mut NSError,
        ) -> Bool {
            Bool::YES
        }

        #[unsafe(method(authorizedToStartStreamForClient:))]
        fn is_authorized(&self, client: &CMIOExtensionClient) -> Bool {
            let state = self.ivars();
            if !state.is_sink {
                return Bool::YES;
            }
            // SAFETY: a valid object.
            let name = unsafe { client.signingID() };
            // No other program may put pictures into the user's camera.
            if name.is_none_or(|name| name.to_string() != identity::APPLICATION) {
                return Bool::NO;
            }
            let sender = state.camera.sender.lock();
            *sender.unwrap_or_else(PoisonError::into_inner) = Some(Shared(client.into()));
            Bool::YES
        }

        #[unsafe(method(startStreamAndReturnError:))]
        fn start(&self, _error: *mut *mut NSError) -> Bool {
            self.set_running(true);
            Bool::YES
        }

        #[unsafe(method(stopStreamAndReturnError:))]
        fn stop(&self, _error: *mut *mut NSError) -> Bool {
            self.set_running(false);
            Bool::YES
        }
    }
);

impl StreamSource {
    fn new(
        camera: &Arc<Camera>,
        is_sink: bool,
        format: &Retained<CMIOExtensionStreamFormat>,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(StreamState {
            camera: camera.clone(),
            is_sink,
            format: Shared(format.clone()),
        });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn set_running(&self, is_running: bool) {
        let state = self.ivars();
        let flag = match state.is_sink {
            true => &state.camera.is_fed,
            false => &state.camera.is_watched,
        };
        flag.store(is_running, Ordering::Release);
        if state.is_sink && !is_running {
            // An answer that never comes must not keep the next start from asking.
            state.camera.is_asked.store(false, Ordering::Release);
        }
    }
}

fn format() -> Result<Retained<CMIOExtensionStreamFormat>, VcamError> {
    let (width, height) = identity::SIZE;
    let mut description = std::ptr::null();
    // SAFETY: the pointer is valid for the call, and the result is ours.
    let status = unsafe {
        CMVideoFormatDescriptionCreate(
            None,
            super::ffi::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            width as i32,
            height as i32,
            None,
            NonNull::from(&mut description),
        )
    };
    let action = "cannot describe the format of the camera";
    super::frames::check(status, action)?;
    let description = NonNull::new(description.cast_mut())
        .ok_or_else(|| VcamError::backend(action, "no result"))?;
    // SAFETY: a valid object with a reference that is ours, and plain numbers.
    unsafe {
        let description = CFRetained::from_raw(description);
        Ok(CMIOExtensionStreamFormat::streamFormatWithFormatDescription_maxFrameDuration_minFrameDuration_validFrameDurations(
            &description,
            CMTime::new(1, 1),
            CMTime::new(1, identity::MAX_FPS as i32),
            None,
        ))
    }
}

/// Runs the camera. Only macOS can start the program that does this, and it does not come back
/// unless something is wrong.
pub fn run() -> Result<(), VcamError> {
    let (width, height) = identity::SIZE;
    let mut converter = Converter::new(width, height, Fit::default());
    let mut picture = Vec::new();
    converter.convert(
        &placeholder(width, height),
        OutputFormat::Nv12,
        &mut picture,
    )?;

    let refused = |error: Retained<NSError>| {
        VcamError::backend("cannot set up the camera", error.localizedDescription())
    };
    let id = |text: &str| {
        NSUUID::from_string(&NSString::from_str(text))
            .ok_or(VcamError::Internal("a wrong id of the camera"))
    };
    let (device_id, source_id, sink_id) = (
        id(identity::DEVICE_ID)?,
        id(identity::SOURCE_ID)?,
        id(identity::SINK_ID)?,
    );
    let format = format()?;
    let camera = Arc::new(Camera::default());
    // The framework refers to these three without owning them. They live as long as the process.
    // SAFETY: `init` of NSObject.
    let device_source: Retained<DeviceSource> =
        unsafe { msg_send![super(DeviceSource::alloc().set_ivars(())), init] };
    // SAFETY: as above.
    let provider_source: Retained<ProviderSource> =
        unsafe { msg_send![super(ProviderSource::alloc().set_ivars(())), init] };
    let output = StreamSource::new(&camera, false, &format);
    let input = StreamSource::new(&camera, true, &format);
    // SAFETY: valid objects, which the framework keeps or which live as long as the process. The
    // application counts on the order of the streams.
    unsafe {
        let device = CMIOExtensionDevice::deviceWithLocalizedName_deviceID_source(
            &NSString::from_str(identity::NAME),
            &device_id,
            ProtocolObject::from_ref(&*device_source),
        );
        let stream = |name: &str, id: &NSUUID, direction, source: &StreamSource| {
            CMIOExtensionStream::streamWithLocalizedName_streamID_direction_clockType_source(
                &NSString::from_str(name),
                id,
                direction,
                CMIOExtensionStreamClockType::HostTime,
                ProtocolObject::from_ref(source),
            )
        };
        let source = stream(
            "Rizzy Deck Camera",
            &source_id,
            CMIOExtensionStreamDirection::Source,
            &output,
        );
        let sink = stream(
            "Rizzy Deck Camera Input",
            &sink_id,
            CMIOExtensionStreamDirection::Sink,
            &input,
        );
        device.addStream_error(&source).map_err(refused)?;
        device.addStream_error(&sink).map_err(refused)?;
        let _ = camera.source.set(Shared(source));
        let _ = camera.sink.set(Shared(sink));
        let provider = CMIOExtensionProvider::providerWithSource_clientQueue(
            ProtocolObject::from_ref(&*provider_source),
            None,
        );
        provider.addDevice_error(&device).map_err(refused)?;
        CMIOExtensionProvider::startServiceWithProvider(&provider);

        std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || match Frames::new(width, height, FPS as u32) {
                Ok(frames) => run_clock(&camera, &frames, &picture),
                Err(error) => eprintln!("the camera has no memory: {error}"),
            })
            .map_err(|error| VcamError::io("cannot start the camera", error))?;
        CFRunLoop::run();
    }
    Ok(())
}
