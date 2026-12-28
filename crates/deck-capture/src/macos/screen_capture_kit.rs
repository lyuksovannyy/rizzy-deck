//! Displays and windows through ScreenCaptureKit.
//!
//! The window server scales on the GPU, so the stream is configured with the final size. When a
//! window is resized, the frames say how much it was scaled to fit, from which its new size
//! follows, and the stream gets a new configuration.

use super::{Handover, Picture, duration, frame_duration, parts};
use crate::convert::Layout;
use crate::error::CaptureError;
use crate::ffmpeg::{Area, FfmpegInput};
use crate::mac_geometry::{Placement, Rect, display_names, display_scale, window_scale};
use crate::source::{CaptureOptions, CaptureSource, Size, SourceSpec, match_window};
use crate::still::{ScreenPlace, Still, StillRequest, first_frame, screen_at};
use crate::stream::{Backend, CaptureStream, Sink, StopSignal, spawn};
use block2::RcBlock;
use deck_core::media::{LossySender, lossy_channel};
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_core_foundation::{CFDictionary, CGPoint, CGRect};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayIsBuiltin,
    CGDisplayMode, CGDisplayModelNumber, CGDisplaySerialNumber, CGDisplayVendorNumber, CGError,
    CGEvent, CGGetActiveDisplayList, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    CGRectMakeWithDictionaryRepresentation, CGRequestScreenCaptureAccess, CGWindowID,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGColorSpaceSRGB,
};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::kCVPixelFormatType_32BGRA;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamErrorCode, SCStreamErrorDomain, SCStreamFrameInfoContentRect,
    SCStreamFrameInfoContentScale, SCStreamFrameInfoScaleFactor, SCStreamFrameInfoStatus,
    SCStreamOutput, SCStreamOutputType, SCWindow,
};
use std::time::Duration;

/// How long the window server may take for one answer.
const PATIENCE: Duration = Duration::from_secs(10);
/// How often to look whether a window that sends nothing still exists.
const CHECK: Duration = Duration::from_secs(1);
/// Frames the window server may work ahead with; three is the least it takes.
const QUEUE: isize = 4;

fn denied() -> CaptureError {
    CaptureError::PermissionDenied {
        what: "the screen".into(),
        hint: "allow it in System Settings > Privacy & Security > Screen Recording, \
               then start this program again"
            .into(),
    }
}

fn explain(context: &str, error: &NSError) -> CaptureError {
    let (domain, code, text) = parts(error);
    // SAFETY: a constant of the framework.
    if domain != unsafe { SCStreamErrorDomain }.to_string() {
        return CaptureError::backend(context, text);
    }
    match SCStreamErrorCode(code) {
        SCStreamErrorCode::UserDeclined => denied(),
        // In the menu bar.
        SCStreamErrorCode::UserStopped => CaptureError::Stopped,
        SCStreamErrorCode::SystemStoppedStream => {
            CaptureError::Ended("macOS stopped the capture".into())
        }
        SCStreamErrorCode::NoCaptureSource => {
            CaptureError::Ended("the source does not exist any more".into())
        }
        _ => CaptureError::backend(context, format!("{text} ({code})")),
    }
}

/// Calls something that answers through a completion handler with an optional error, and waits.
fn wait_for(
    context: &str,
    start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<(), CaptureError> {
    let (tx, rx) = flume::bounded(1);
    let name = context.to_owned();
    let handler = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: the handler gets a valid error or none.
        let result = match unsafe { error.as_ref() } {
            Some(error) => Err(explain(&name, error)),
            None => Ok(()),
        };
        let _ = tx.try_send(result);
    });
    start(&handler);
    rx.recv_timeout(PATIENCE)
        .unwrap_or_else(|_| Err(CaptureError::backend(context, "macOS does not answer")))
}

/// What the window server lets us capture. Fails without the permission instead of asking for it.
fn content(on_screen_only: bool) -> Result<Retained<SCShareableContent>, CaptureError> {
    // Connects to the window server. Without it, ScreenCaptureKit aborts programs without a user
    // interface.
    CGMainDisplayID();
    if !CGPreflightScreenCaptureAccess() {
        return Err(denied());
    }
    let (tx, rx) = flume::bounded(1);
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: the handler gets valid objects or null pointers.
            let result = match unsafe { (Retained::retain(content), error.as_ref()) } {
                (Some(content), _) => Ok(Handover(content)),
                (None, Some(error)) => Err(explain("listing displays and windows", error)),
                (None, None) => Err(CaptureError::backend(
                    "listing displays and windows",
                    "no answer and no error",
                )),
            };
            let _ = tx.try_send(result);
        },
    );
    // SAFETY: the handler has the signature that the method asks for.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true,
            on_screen_only,
            &handler,
        );
    }
    match rx.recv_timeout(PATIENCE) {
        Ok(result) => result.map(|content| content.0),
        Err(_) => Err(CaptureError::backend(
            "listing displays and windows",
            "macOS does not answer",
        )),
    }
}

fn rect(rect: CGRect) -> Rect {
    Rect {
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    }
}

/// The active displays in the order that ffmpeg counts them in, with lasting names.
fn active_displays() -> Vec<(CGDirectDisplayID, String)> {
    let mut ids = [0; 32];
    let mut count = 0;
    // SAFETY: the array has room for as many numbers as it is said to.
    let result = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if result != CGError::Success {
        return Vec::new();
    }
    let ids = &ids[..ids.len().min(count as usize)];
    let numbers: Vec<[u32; 3]> = ids
        .iter()
        .map(|id| {
            [
                CGDisplayVendorNumber(*id),
                CGDisplayModelNumber(*id),
                CGDisplaySerialNumber(*id),
            ]
        })
        .collect();
    ids.iter().copied().zip(display_names(&numbers)).collect()
}

/// A display with its area in points and its pixels per point.
struct Display {
    display: Retained<SCDisplay>,
    number: CGDirectDisplayID,
    area: Rect,
    scale: f64,
}

fn displays(content: &SCShareableContent) -> Vec<Display> {
    // SAFETY: plain properties of valid objects, here and in the loop.
    unsafe { content.displays() }
        .iter()
        .map(|display| {
            let (number, area) = unsafe { (display.displayID(), rect(display.frame())) };
            let mode = CGDisplayCopyDisplayMode(number);
            let side = |value: usize| u32::try_from(value).unwrap_or(0);
            let pixels = Size::new(
                side(CGDisplayMode::pixel_width(mode.as_deref())),
                side(CGDisplayMode::pixel_height(mode.as_deref())),
            );
            Display {
                display,
                number,
                area,
                scale: display_scale(area, pixels),
            }
        })
        .collect()
}

/// Windows as a user understands them, with the objects to capture them.
fn windows(content: &SCShareableContent) -> Vec<(Retained<SCWindow>, CaptureSource)> {
    let scales: Vec<(Rect, f64)> = displays(content)
        .iter()
        .map(|display| (display.area, display.scale))
        .collect();
    // SAFETY: plain properties of valid objects, here and in the loop.
    unsafe { content.windows() }
        .iter()
        .filter_map(|window| {
            // Everything above layer 0 is a menu, a panel, the Dock or a cursor.
            let (layer, title, app, area, number) = unsafe {
                (
                    window.windowLayer(),
                    window.title()?.to_string(),
                    window.owningApplication()?,
                    rect(window.frame()),
                    window.windowID(),
                )
            };
            let size = area.pixels(window_scale(area, &scales));
            if layer != 0 || title.is_empty() || size.width < 32 || size.height < 32 {
                return None;
            }
            // SAFETY: as above.
            let (bundle, name) = unsafe {
                (
                    app.bundleIdentifier().to_string(),
                    app.applicationName().to_string(),
                )
            };
            let id = format!("window:{number}");
            let spec = SourceSpec::Window {
                id: id.clone(),
                app: if bundle.is_empty() {
                    name.clone()
                } else {
                    bundle
                },
                title: title.clone(),
            };
            let source = CaptureSource::new(spec, &id, title)
                .detail(name)
                .sized(size);
            Some((window, source))
        })
        .collect()
}

pub(super) fn sources() -> Result<Vec<CaptureSource>, CaptureError> {
    autoreleasepool(|_| {
        let content = content(true)?;
        let names = active_displays();
        let main = CGMainDisplayID();
        let displays = displays(&content);
        let mut sources: Vec<CaptureSource> = displays
            .iter()
            .enumerate()
            .filter_map(|(index, display)| {
                let id = &names
                    .iter()
                    .find(|(number, _)| *number == display.number)?
                    .1;
                let size = display.area.pixels(display.scale);
                let mut detail = size.to_string();
                if display.number == main {
                    detail.push_str(", primary");
                }
                let name = if CGDisplayIsBuiltin(display.number) {
                    "Built-in display".to_owned()
                } else {
                    format!("Display {}", index + 1)
                };
                let spec = SourceSpec::Display { id: id.clone() };
                Some(
                    CaptureSource::new(spec, id, name)
                        .detail(detail)
                        .sized(size),
                )
            })
            .collect();
        sources.extend(windows(&content).into_iter().map(|(_, source)| source));
        Ok(sources)
    })
}

/// Asks for the permission, which shows a dialog the first time. macOS applies the answer only
/// when the program starts again, so there is nothing to wait for.
fn require_access() -> Result<(), CaptureError> {
    if CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() {
        Ok(())
    } else {
        Err(denied())
    }
}

pub(super) fn ffmpeg_input(id: &str) -> Result<FfmpegInput, CaptureError> {
    // Without the permission ffmpeg would record the desktop picture and nothing else.
    require_access()?;
    active_displays()
        .iter()
        .position(|(_, name)| name == id)
        .map(|index| FfmpegInput::MacScreen { index })
        .ok_or_else(|| CaptureError::NotFound(format!("the display {id}")))
}

pub(super) fn open_display(
    id: &str,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let id = id.to_owned();
    open(options, Layout::Bgrx, move || {
        let number = active_displays().into_iter().find(|(_, name)| *name == id);
        let number = number.map(|(number, _)| number);
        let missing = || CaptureError::NotFound(format!("the display {id}"));
        whole_display(number.ok_or_else(missing)?, false)?.ok_or_else(missing)
    })
}

/// What captures a display, if there still is one with this number. Without the windows of this process if
/// it `hides_ours`.
fn whole_display(
    number: CGDirectDisplayID,
    hides_ours: bool,
) -> Result<Option<Target>, CaptureError> {
    let content = content(true)?;
    let mut displays = displays(&content).into_iter();
    let Some(display) = displays.find(|it| it.number == number) else {
        return Ok(None);
    };
    let ours = i64::from(std::process::id());
    // SAFETY: plain properties of valid objects. An empty list leaves nothing out.
    let filter = unsafe {
        let applications = match hides_ours {
            true => content.applications().to_vec(),
            false => Vec::new(),
        };
        let ours: Vec<_> = (applications.into_iter())
            .filter(|application| i64::from(application.processID()) == ours)
            .collect();
        SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            &display.display,
            &NSArray::from_retained_slice(&ours),
            &NSArray::new(),
        )
    };
    Ok(Some(Target {
        filter,
        size: display.area.pixels(display.scale),
        window: None,
    }))
}

/// One picture of the display that the pointer is on. The permission is asked for the first time, and holds
/// from the next start of the program on.
pub(super) fn still(request: &StillRequest, timeout: Duration) -> Result<Still, CaptureError> {
    let displays = active_displays();
    let main = CGMainDisplayID();
    let area = |number| {
        let area = rect(CGDisplayBounds(number));
        Area {
            x: area.x as i32,
            y: area.y as i32,
            size: area.pixels(1.0),
        }
    };
    let screens: Vec<_> = (displays.iter())
        .map(|&(number, _)| (area(number), number == main))
        .collect();
    let event = CGEvent::new(None);
    let at = event.map_or_else(CGPoint::default, |event| CGEvent::location(Some(&event)));
    // Both begin at the upper left corner of the main display.
    let index = screen_at(&screens, (at.x.floor() as i32, at.y.floor() as i32));
    let missing = || CaptureError::NotFound("a display".into());
    let index = index.ok_or_else(missing)?;
    let (number, corner) = (displays[index].0, (screens[index].0.x, screens[index].0.y));
    let hides_ours = request.hide_own_windows;
    let frame = first_frame(timeout, |options| {
        open(options, Layout::Bgrx, move || {
            whole_display(number, hides_ours)?.ok_or_else(missing)
        })
    })?;
    let screen = ScreenPlace {
        corner: Some(corner),
        ..ScreenPlace::named(number.to_string())
    };
    Ok(Still::of_screen(frame, Some(screen)))
}

pub(super) fn open_window(
    id: &str,
    app: &str,
    title: &str,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let (id, app, title) = (id.to_owned(), app.to_owned(), title.to_owned());
    // Windows have round, transparent corners.
    open(options, Layout::Bgra, move || {
        // Windows on other desktops can be captured too.
        let windows = windows(&*content(false)?);
        let sources: Vec<CaptureSource> =
            windows.iter().map(|(_, source)| source.clone()).collect();
        let found = match_window(&sources, &id, &app, &title);
        let (window, size) = found
            .and_then(|found| {
                let (window, _) = windows.iter().find(|(_, source)| source == found)?;
                Some((window, found.size?))
            })
            .ok_or_else(|| CaptureError::NotFound(format!("the window \"{title}\"")))?;
        // SAFETY: a valid window.
        let (filter, number) = unsafe {
            (
                SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), window),
                window.windowID(),
            )
        };
        Ok(Target {
            filter,
            size,
            window: Some(number),
        })
    })
}

/// What to capture.
struct Target {
    filter: Retained<SCContentFilter>,
    /// In pixels.
    size: Size,
    window: Option<CGWindowID>,
}

fn open(
    options: &CaptureOptions,
    layout: Layout,
    target: impl FnOnce() -> Result<Target, CaptureError> + Send + 'static,
) -> Result<CaptureStream, CaptureError> {
    let (cursor, limit) = (options.cursor, options.max_size);
    spawn(Backend::ScreenCaptureKit, options, move |sink, stop| {
        autoreleasepool(|_| {
            CGMainDisplayID();
            require_access()?;
            capture(&target()?, layout, cursor, limit, sink, stop)
        })
    })
}

/// A picture of the window server.
struct Frame {
    picture: Picture,
    placement: Option<Placement>,
}

struct ReceiverIvars {
    frames: LossySender<Frame>,
    ended: flume::Sender<CaptureError>,
}

define_class!(
    // SAFETY: NSObject has no requirements for subclasses, and the class has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = ReceiverIvars]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}

    // SAFETY: the signature is that of the protocol.
    unsafe impl SCStreamOutput for Receiver {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == SCStreamOutputType::Screen
                && let Some(frame) = read(sample)
            {
                let _ = self.ivars().frames.send(frame);
            }
        }
    }

    // SAFETY: the signature is that of the protocol.
    unsafe impl SCStreamDelegate for Receiver {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _: &SCStream, error: &NSError) {
            let _ = self.ivars().ended.try_send(explain("capturing", error));
        }
    }
);

impl Receiver {
    fn new(ivars: ReceiverIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        // SAFETY: `init` of NSObject takes nothing and always succeeds.
        unsafe { msg_send![super(this), init] }
    }
}

/// Takes the picture out of a sample. Samples that only say "nothing has changed" have none.
fn read(sample: &CMSampleBuffer) -> Option<Frame> {
    // SAFETY: a valid sample, only queried. The attachments of ScreenCaptureKit are one dictionary
    // from strings to objects per sample, and an array and a dictionary of Core Foundation are
    // the same objects as those of Foundation.
    unsafe {
        let attachments = sample.sample_attachments_array(false)?;
        let attachments = &*std::ptr::from_ref(&*attachments)
            .cast::<NSArray<NSDictionary<NSString, AnyObject>>>();
        let info = attachments.firstObject()?;
        let number = |key: &NSString| info.objectForKey(key)?.downcast::<NSNumber>().ok();
        let status = number(SCStreamFrameInfoStatus)?.integerValue();
        if SCFrameStatus(status) != SCFrameStatus::Complete {
            return None;
        }
        let placement = || {
            let dictionary = info
                .objectForKey(SCStreamFrameInfoContentRect)?
                .downcast::<NSDictionary>()
                .ok()?;
            let dictionary = &*Retained::as_ptr(&dictionary).cast::<CFDictionary>();
            let mut content = CGRect::default();
            CGRectMakeWithDictionaryRepresentation(Some(dictionary), &mut content).then_some(())?;
            Some(Placement {
                content: rect(content),
                content_scale: number(SCStreamFrameInfoContentScale)?.doubleValue(),
                scale_factor: number(SCStreamFrameInfoScaleFactor)?.doubleValue(),
            })
        };
        Some(Frame {
            picture: Picture {
                buffer: Handover(sample.image_buffer()?),
                taken: duration(sample.presentation_time_stamp()),
            },
            placement: placement(),
        })
    }
}

fn configure(configuration: &SCStreamConfiguration, size: Size) {
    // SAFETY: plain properties; the size is not zero.
    unsafe {
        configuration.setWidth(size.width.max(1) as usize);
        configuration.setHeight(size.height.max(1) as usize);
    }
}

fn configuration(size: Size, cursor: bool, interval: Duration) -> Retained<SCStreamConfiguration> {
    // SAFETY: plain properties with values in their range. The property that came with macOS 14 is
    // set only where it exists.
    unsafe {
        let configuration = SCStreamConfiguration::new();
        configure(&configuration, size);
        configuration.setMinimumFrameInterval(frame_duration(interval));
        configuration.setPixelFormat(kCVPixelFormatType_32BGRA);
        configuration.setColorSpaceName(kCGColorSpaceSRGB);
        configuration.setScalesToFit(true);
        configuration.setShowsCursor(cursor);
        configuration.setQueueDepth(QUEUE);
        if configuration.respondsToSelector(sel!(setIgnoreShadowsSingleWindow:)) {
            configuration.setIgnoreShadowsSingleWindow(true);
        }
        configuration
    }
}

/// Whether a window still exists, on whatever desktop.
fn window_exists(window: CGWindowID) -> bool {
    CGWindowListCopyWindowInfo(CGWindowListOption::OptionIncludingWindow, window)
        .is_some_and(|list| !list.is_empty())
}

/// Why the capture thread wakes up.
enum Event {
    Frame(Frame),
    Ended(CaptureError),
    Nothing,
}

fn capture(
    target: &Target,
    layout: Layout,
    cursor: bool,
    limit: Option<Size>,
    sink: &mut Sink,
    stop: &StopSignal,
) -> Result<(), CaptureError> {
    let fit = |size: Size| limit.map_or(size, |limit| size.fit(limit));
    let mut native = target.size;
    let configuration = configuration(fit(native), cursor, sink.interval());
    let (frame_tx, frames) = lossy_channel(1);
    let (ended_tx, ended) = flume::bounded(1);
    let receiver = Receiver::new(ReceiverIvars {
        frames: frame_tx,
        ended: ended_tx,
    });
    let queue = DispatchQueue::new("rizzy-deck.screen", DispatchQueueAttr::SERIAL);
    // SAFETY: valid objects. The stream refers to its receiver only weakly in some versions, and
    // the receiver lives until the end of this function, after the stream was stopped.
    let stream = unsafe {
        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &target.filter,
            &configuration,
            Some(ProtocolObject::from_ref(&*receiver)),
        );
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*receiver),
                SCStreamOutputType::Screen,
                Some(&queue),
            )
            .map_err(|error| explain("receiving frames", &error))?;
        stream
    };
    // SAFETY: a valid stream and a handler of the right signature.
    wait_for("starting the capture", |handler| unsafe {
        stream.startCaptureWithCompletionHandler(Some(handler));
    })?;
    sink.describe("ScreenCaptureKit BGRA", native);
    sink.ready();

    let result = loop {
        if stop.is_set() {
            break Ok(());
        }
        // Without a time limit the thread would never notice that a window is gone, which some
        // versions of macOS do not report.
        let event = flume::Selector::new()
            .recv(&ended, |error| error.map_or(Event::Nothing, Event::Ended))
            .recv(stop.receiver(), |_| Event::Nothing)
            .recv(&frames, |frame| frame.map_or(Event::Nothing, Event::Frame))
            .wait_timeout(CHECK);
        let frame = match event {
            Ok(Event::Frame(frame)) => frame,
            Ok(Event::Ended(error)) => break Err(error),
            Ok(Event::Nothing) => continue,
            Err(_) => match target.window {
                Some(window) if !window_exists(window) => {
                    break Err(CaptureError::Ended("the window was closed".into()));
                }
                _ => continue,
            },
        };
        autoreleasepool(|_| {
            let crop = frame.placement.map(|placement| placement.crop());
            let pts = frame.picture.pts();
            if let Err(error) = frame.picture.send(layout, crop, pts, sink) {
                log::debug!("unreadable frame: {error}");
                sink.damaged();
            }
            let size = frame.placement.and_then(|placement| placement.native());
            if let Some(size) = size
                // Rounding gives a pixel more or less now and then.
                && (size.width.abs_diff(native.width) > 1
                    || size.height.abs_diff(native.height) > 1)
            {
                native = size;
                sink.describe("ScreenCaptureKit BGRA", native);
                configure(&configuration, fit(native));
                // SAFETY: valid objects; no handler is needed, since the next frames show the
                // result.
                unsafe { stream.updateConfiguration_completionHandler(&configuration, None) };
            }
        });
    };
    // SAFETY: a valid stream and a handler of the right signature.
    let stopped = wait_for("stopping the capture", |handler| unsafe {
        stream.stopCaptureWithCompletionHandler(Some(handler));
    });
    // A stream that has ended by itself cannot be stopped again, and says so.
    if let (Err(error), Ok(())) = (stopped, &result) {
        log::debug!("{error}");
    }
    drop(receiver);
    result
}
