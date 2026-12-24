//! Receives video from a PipeWire node: what the desktop portal grants, or a camera.
//!
//! Only shared memory is negotiated, see the crate documentation for why not DMA-BUF: the offered
//! formats carry no modifier, and the buffer parameters allow `MemFd` and `MemPtr` only.

use super::cursor::{BITMAP_LEN, CURSOR_LEN, Cursor};
use super::monotonic_now;
use crate::convert::{Crop, Layout, Orientation, RawImage, YuvColor, to_bgra};
use crate::error::CaptureError;
use crate::generators::decode_jpeg_into;
use crate::source::{CameraEncoding, CameraFormat, CaptureOptions, FrameRate, Size};
use crate::stream::{Sink, Stage, StopSignal, pts_from};
use deck_core::media::MediaClock;
use pipewire as pw;
use pw::loop_::Timeout;
use pw::properties::properties;
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::format_utils::parse_format;
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, Value};
use pw::spa::sys as spa_sys;
use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle};
use pw::stream::{Stream, StreamBox, StreamFlags, StreamState};
use std::cell::RefCell;
use std::io::Cursor as IoCursor;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::Duration;

/// What to receive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    Screen {
        node: u32,
        /// Ignore the alpha channel.
        opaque: bool,
        /// The pointer comes as metadata and has to be drawn.
        draw_cursor: bool,
    },
    /// A camera by node name, or the first.
    Camera { name: Option<String> },
}

/// A PipeWire server to talk to.
pub(super) struct Remote {
    /// The connection the portal opened; the user's own session if `None`.
    pub fd: Option<OwnedFd>,
    pub target: Target,
}

/// Why the loop ends, shared with the callbacks.
type End = Rc<RefCell<Option<CaptureError>>>;

fn end_with(end: &End, error: CaptureError) {
    // The first reason is the real one; what follows are its consequences.
    end.borrow_mut().get_or_insert(error);
}

fn failed(context: &'static str) -> impl Fn(pw::Error) -> CaptureError {
    move |error| CaptureError::backend(format!("PipeWire: {context}"), error)
}

/// Receives until the source ends or the stream is dropped. `watch` gets a function to call from
/// any thread when the permission has ended.
pub(super) fn run(
    remote: Remote,
    options: &CaptureOptions,
    sink: &mut Sink,
    stop: &StopSignal,
    watch: impl FnOnce(Box<dyn Fn() + Send>),
) -> Result<(), CaptureError> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(failed("no loop"))?;
    let context = pw::context::ContextRc::new(&main_loop, None).map_err(failed("no context"))?;
    let core = match remote.fd {
        Some(fd) => context.connect_fd_rc(fd, None),
        None => context.connect_rc(None),
    }
    .map_err(failed("cannot connect"))?;

    let end = End::default();
    // Wakes the loop from other threads: true when the source has ended, false to stop.
    let (wake, woken) = pw::channel::channel::<bool>();
    let _woken = woken.attach(main_loop.loop_(), {
        let end = end.clone();
        move |closed| {
            if closed {
                end_with(&end, CaptureError::Ended("sharing was stopped".into()));
            }
        }
    });
    stop.on_stop({
        let wake = wake.clone();
        move || {
            let _ = wake.send(false);
        }
    });
    watch(Box::new(move || {
        let _ = wake.send(true);
    }));
    let _core_listener = core
        .add_listener_local()
        .error({
            let end = end.clone();
            move |id, _, _, message| {
                // Errors of the core end the connection; those of a stream come as its state.
                if id == pw::core::PW_ID_CORE {
                    end_with(
                        &end,
                        CaptureError::backend("PipeWire: the connection broke", message),
                    );
                }
            }
        })
        .register();
    let running = || !stop.is_set() && end.borrow().is_none();

    let (node, screen) = match remote.target {
        Target::Screen {
            node,
            opaque,
            draw_cursor,
        } => (
            node,
            Some(Screen {
                opaque,
                draw_cursor,
            }),
        ),
        Target::Camera { name } => {
            let cameras = list_cameras(&core, main_loop.loop_(), &running)?;
            let found = cameras.iter().find(|(_, own_name, description)| {
                name.as_ref()
                    .is_none_or(|name| name == own_name || name == description)
            });
            let Some((id, ..)) = found else {
                return Err(CaptureError::NotFound(match name {
                    Some(name) => format!("the PipeWire camera {name}"),
                    None => "a PipeWire camera".into(),
                }));
            };
            (*id, None)
        }
    };

    let stream = StreamBox::new(
        &core,
        "rizzy-deck capture",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => if screen.is_some() { "Screen" } else { "Camera" },
        },
    )
    .map_err(failed("no stream"))?;
    let receiver = Rc::new(RefCell::new(Receiver {
        sink,
        screen,
        mode: options.camera_format.clone().filter(|_| screen.is_none()),
        format: None,
        clean: Vec::new(),
        clean_size: Size::default(),
        cursor: Cursor::default(),
        jpeg: Vec::new(),
        useless: 0,
        end: end.clone(),
    }));
    let _listener = stream
        .add_local_listener_with_user_data(receiver.clone())
        .state_changed(|_, receiver, old, new| receiver.borrow_mut().state_changed(&old, &new))
        .param_changed(|stream, receiver, id, param| {
            if id == ParamType::Format.as_raw()
                && let Some(param) = param
            {
                let parameters = receiver.borrow_mut().format_changed(param);
                // Not while the receiver is borrowed: this may call back.
                if let Some(parameters) = parameters {
                    let mut pods: Vec<&Pod> = parameters
                        .iter()
                        .filter_map(|p| Pod::from_bytes(p))
                        .collect();
                    if let Err(error) = stream.update_params(&mut pods) {
                        log::warn!("PipeWire: cannot set buffer parameters: {error}");
                    }
                }
            }
        })
        .process(|stream, receiver| receiver.borrow_mut().process(stream))
        .register()
        .map_err(failed("no listener"))?;

    let formats = offered_formats(screen.is_some(), options)?;
    let mut pods: Vec<&Pod> = formats.iter().filter_map(|p| Pod::from_bytes(p)).collect();
    stream
        .connect(
            Direction::Input,
            Some(node),
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::DONT_RECONNECT,
            &mut pods,
        )
        .map_err(failed("cannot connect the stream"))?;

    while running() {
        let timeout = receiver
            .borrow()
            .sink
            .held_back_until()
            // The loop counts in whole milliseconds; rounding down would spin.
            .map_or(Timeout::Infinite, |due| {
                Timeout::Finite(due.saturating_sub(MediaClock::now()) + Duration::from_millis(1))
            });
        main_loop.loop_().iterate(timeout);
        receiver.borrow_mut().sink.flush(MediaClock::now());
    }
    let _ = stream.disconnect();
    end.take().map_or(Ok(()), Err)
}

/// Id, name and description of all camera nodes.
fn list_cameras(
    core: &pw::core::CoreRc,
    main_loop: &pw::loop_::Loop,
    running: &impl Fn() -> bool,
) -> Result<Vec<(u32, String, String)>, CaptureError> {
    let registry = core.get_registry_rc().map_err(failed("no registry"))?;
    let found = Rc::new(RefCell::new(Vec::new()));
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let found = found.clone();
            move |object| {
                let Some(properties) = object.props else {
                    return;
                };
                let get = |key: &str| properties.get(key).unwrap_or_default().to_owned();
                if get("media.class") == "Video/Source" && get("media.role") == "Camera" {
                    let camera = (object.id, get("node.name"), get("node.description"));
                    found.borrow_mut().push(camera);
                }
            }
        })
        .register();
    let done = Rc::new(RefCell::new(false));
    let _core_listener = core
        .add_listener_local()
        .done({
            let done = done.clone();
            move |id, _| {
                if id == pw::core::PW_ID_CORE {
                    *done.borrow_mut() = true;
                }
            }
        })
        .register();
    // The answer to this comes after all globals that exist now.
    core.sync(0).map_err(failed("cannot list cameras"))?;
    while running() && !*done.borrow() {
        main_loop.iterate(Timeout::Infinite);
    }
    Ok(found.take())
}

#[derive(Debug, Clone, Copy)]
struct Screen {
    opaque: bool,
    draw_cursor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    Raw { layout: Layout, size: Size },
    Jpeg,
}

/// The state behind the stream's callbacks, which all run on the thread of the loop.
struct Receiver<'a> {
    sink: &'a mut Sink,
    /// `None` for a camera.
    screen: Option<Screen>,
    /// The camera mode that was asked for.
    mode: Option<CameraFormat>,
    format: Option<Format>,
    /// The last picture without the pointer, only kept when we draw it.
    clean: Vec<u8>,
    clean_size: Size,
    cursor: Cursor,
    jpeg: Vec<u8>,
    /// Buffers in a row that cannot be read.
    useless: u32,
    end: End,
}

impl Receiver<'_> {
    fn state_changed(&mut self, old: &StreamState, new: &StreamState) {
        log::debug!("PipeWire stream: {old:?} -> {new:?}");
        match new {
            StreamState::Error(message) if self.format.is_none() => end_with(
                &self.end,
                // The usual message is "no more input formats".
                CaptureError::NoUsableFormat {
                    source_name: "the PipeWire source".into(),
                    detail: format!("{message} (shared-memory formats were asked for)"),
                },
            ),
            StreamState::Error(message) => {
                end_with(&self.end, CaptureError::Ended(message.clone()));
            }
            StreamState::Unconnected if *old != StreamState::Unconnected => end_with(
                &self.end,
                CaptureError::Ended("PipeWire disconnected it".into()),
            ),
            _ => {}
        }
    }

    /// Notes the agreed format, at the start and whenever a window changes its size. Returns the
    /// buffer parameters to answer with.
    fn format_changed(&mut self, param: &Pod) -> Option<Vec<Vec<u8>>> {
        let (kind, subtype) = parse_format(param).ok()?;
        if kind != MediaType::Video {
            return None;
        }
        let is_wanted_mode;
        let format = if subtype == MediaSubtype::Mjpg {
            // The size is not known before the first picture.
            is_wanted_mode =
                (self.mode.as_ref()).is_none_or(|mode| mode.encoding == CameraEncoding::Mjpeg);
            self.sink.describe("PipeWire MJPEG", Size::default());
            Format::Jpeg
        } else {
            let mut info = VideoInfoRaw::new();
            info.parse(param).ok()?;
            let size = Size::new(info.size().width, info.size().height);
            let opaque = self.screen.is_none_or(|screen| screen.opaque);
            let Some(layout) = layout_of(info.format().as_raw(), opaque, yuv_color(&info)) else {
                let detail = format!("it sends {:?}", info.format());
                end_with(
                    &self.end,
                    CaptureError::NoUsableFormat {
                        source_name: "the PipeWire source".into(),
                        detail,
                    },
                );
                return None;
            };
            is_wanted_mode = self.mode.as_ref().is_none_or(|mode| {
                mode.size == size && raw_format(&mode.encoding) == Some(info.format())
            });
            let rate = info.framerate();
            let mut description = format!("PipeWire {:?}", info.format());
            // Screens have a rate of zero: they send pictures when something changes.
            if rate.num != 0 && rate.denom != 0 {
                description += &format!(" {}", FrameRate::new(rate.num, rate.denom));
            }
            self.sink.describe(description, size);
            Format::Raw { layout, size }
        };
        if let Some(mode) = self.mode.as_ref().filter(|_| !is_wanted_mode) {
            log::warn!("the camera cannot do {mode}, using {format:?} instead");
        }
        self.format = Some(format);
        self.sink.stage(Stage::Negotiated);
        self.sink.ready();
        buffer_parameters(self.screen.is_some())
            .inspect_err(|error| end_with(&self.end, error.clone()))
            .ok()
    }

    /// Takes the newest picture out of the queue and gives all buffers back.
    fn process(&mut self, stream: &Stream) {
        let mut newest: Option<QueuedBuffer<'_>> = None;
        let mut pointer_changed = false;
        while let Some(buffer) = QueuedBuffer::dequeue(stream) {
            // Every buffer may have news about the pointer, also one without a picture.
            if self.screen.is_some_and(|screen| screen.draw_cursor)
                && let Some(meta) = buffer.meta(spa_sys::SPA_META_Cursor)
            {
                let layout_of = |format| layout_of(format, false, YuvColor::CAMERA);
                pointer_changed |= self.cursor.update(meta, layout_of);
            }
            if buffer.has_picture() {
                newest = Some(buffer);
            }
        }
        let result = match (&newest, self.format) {
            (Some(buffer), Some(format)) => self.show(buffer, format),
            _ if pointer_changed && !self.clean.is_empty() => {
                self.draw_clean_with_pointer(MediaClock::now())
            }
            _ => return,
        };
        match result {
            Ok(()) => self.useless = 0,
            Err(error) => {
                log::debug!("PipeWire: unreadable picture: {error}");
                self.sink.damaged();
                self.useless += 1;
                // A few are normal while a window changes its size.
                if self.useless > 60 {
                    end_with(&self.end, error);
                }
            }
        }
    }

    fn show(&mut self, buffer: &QueuedBuffer<'_>, format: Format) -> Result<(), CaptureError> {
        let picture = buffer.picture()?;
        let pts = match buffer.header() {
            Some(header) if header.pts > 0 => {
                pts_from(monotonic_now(), Duration::from_nanos(header.pts as u64))
            }
            _ => MediaClock::now(),
        };
        let (layout, size) = match format {
            Format::Raw { layout, size } => (layout, size),
            Format::Jpeg => {
                if self.sink.too_early(pts) {
                    return Ok(());
                }
                let (size, _) = decode_jpeg_into(picture.data, &mut self.jpeg)
                    .map_err(|error| CaptureError::backend("MJPEG", error))?;
                self.sink.schedule(pts);
                let image = RawImage::packed(&self.jpeg, size, Layout::Bgra);
                return self.sink.send(&image, None, pts);
            }
        };
        let stride = match picture.stride.unsigned_abs() as usize {
            0 => layout.min_stride(size.width),
            stride => stride,
        };
        let mut image = RawImage::with_stride(picture.data, size, stride, layout);
        image.bottom_up = picture.stride < 0;
        let crop = buffer.crop();
        let orientation = buffer.orientation();
        if self.screen.is_some_and(|screen| screen.draw_cursor) {
            let size = to_bgra(&image, crop, &mut self.clean)?;
            self.clean_size = orientation.undo(&mut self.clean, size);
            return self.draw_clean_with_pointer(pts);
        }
        if self.screen.is_none() && self.sink.too_early(pts) {
            return Ok(());
        }
        let frame = self.sink.convert_with(&image, crop, pts, |pixels, size| {
            orientation.undo(pixels, size)
        })?;
        self.sink.deliver_paced(frame);
        Ok(())
    }

    fn draw_clean_with_pointer(&mut self, pts: Duration) -> Result<(), CaptureError> {
        let frame = self.sink.draw(self.clean_size, pts, |out| {
            out.clear();
            out.extend_from_slice(&self.clean);
            self.cursor.draw(out, self.clean_size);
            Ok(())
        })?;
        self.sink.deliver_paced(frame);
        Ok(())
    }
}

/// A buffer taken from a stream's queue, given back when dropped.
struct QueuedBuffer<'a> {
    stream: &'a Stream,
    raw: std::ptr::NonNull<pw::sys::pw_buffer>,
}

struct Picture<'a> {
    data: &'a [u8],
    stride: i32,
}

impl<'a> QueuedBuffer<'a> {
    fn dequeue(stream: &'a Stream) -> Option<Self> {
        // SAFETY: called on the thread of the loop; the buffer goes back exactly once, on drop.
        let raw = unsafe { stream.dequeue_raw_buffer() };
        std::ptr::NonNull::new(raw).map(|raw| Self { stream, raw })
    }

    fn buffer(&self) -> &spa_sys::spa_buffer {
        // SAFETY: a dequeued `pw_buffer` always points to a `spa_buffer`, and both stay alive and
        // unchanged until the buffer is queued again.
        unsafe { &*(*self.raw.as_ptr()).buffer }
    }

    /// The bytes of a metadata block.
    fn meta(&self, kind: u32) -> Option<&[u8]> {
        let buffer = self.buffer();
        if buffer.metas.is_null() {
            return None;
        }
        // SAFETY: `metas` is an array of `n_metas` elements.
        let metas = unsafe { std::slice::from_raw_parts(buffer.metas, buffer.n_metas as usize) };
        let meta = metas
            .iter()
            .find(|meta| meta.type_ == kind && !meta.data.is_null())?;
        // SAFETY: `data` points to `size` bytes in the shared memory of the buffer, which the
        // other side does not write to while we have the buffer.
        Some(unsafe { std::slice::from_raw_parts(meta.data.cast(), meta.size as usize) })
    }

    /// A metadata block as the C struct it is.
    fn meta_struct<T: Copy>(&self, kind: u32) -> Option<T> {
        let bytes = self.meta(kind)?;
        // SAFETY: there are enough bytes, and the structs used here consist of integers, for
        // which every bit pattern is valid.
        (bytes.len() >= size_of::<T>())
            .then(|| unsafe { bytes.as_ptr().cast::<T>().read_unaligned() })
    }

    fn header(&self) -> Option<spa_sys::spa_meta_header> {
        self.meta_struct(spa_sys::SPA_META_Header)
    }

    fn crop(&self) -> Option<Crop> {
        let region: spa_sys::spa_meta_region = self.meta_struct(spa_sys::SPA_META_VideoCrop)?;
        let region = region.region;
        Some(Crop {
            x: u32::try_from(region.position.x).ok()?,
            y: u32::try_from(region.position.y).ok()?,
            size: Size::new(region.size.width, region.size.height),
        })
        .filter(|crop| crop.size.pixels() > 0)
    }

    fn orientation(&self) -> Orientation {
        self.meta_struct::<spa_sys::spa_meta_videotransform>(spa_sys::SPA_META_VideoTransform)
            .map(|meta| orientation_of(meta.transform))
            .unwrap_or_default()
    }

    fn data(&self) -> Option<&spa_sys::spa_data> {
        let buffer = self.buffer();
        // SAFETY: `datas` is an array of `n_datas` elements.
        (buffer.n_datas > 0 && !buffer.datas.is_null()).then(|| unsafe { &*buffer.datas })
    }

    fn chunk(&self) -> Option<&spa_sys::spa_chunk> {
        // SAFETY: a chunk pointer is valid for as long as its buffer, if it is there.
        self.data().and_then(|data| unsafe { data.chunk.as_ref() })
    }

    /// Whether there are new pixels. Compositors send buffers without any for a moved pointer.
    fn has_picture(&self) -> bool {
        let corrupted = self
            .header()
            .is_some_and(|header| header.flags & spa_sys::SPA_META_HEADER_FLAG_CORRUPTED != 0);
        !corrupted
            && self.chunk().is_some_and(|chunk| {
                chunk.size > 0 && chunk.flags & (spa_sys::SPA_CHUNK_FLAG_CORRUPTED as i32) == 0
            })
    }

    fn picture(&self) -> Result<Picture<'_>, CaptureError> {
        let (Some(data), Some(chunk)) = (self.data(), self.chunk()) else {
            return Err(CaptureError::backend("PipeWire", "an empty buffer"));
        };
        if data.data.is_null() {
            return Err(CaptureError::NoUsableFormat {
                source_name: "the PipeWire source".into(),
                detail: if data.type_ == spa_sys::SPA_DATA_DmaBuf {
                    "it sends DMA-BUF although shared memory was agreed on".into()
                } else {
                    format!("its buffers cannot be mapped (type {})", data.type_)
                },
            });
        }
        let offset = chunk.offset.min(data.maxsize);
        let len = chunk.size.min(data.maxsize - offset) as usize;
        // SAFETY: `data` is a mapping of `maxsize` bytes, which `offset + len` does not exceed,
        // and the producer does not write to it while we have the buffer.
        let data = unsafe {
            let start = data.data.cast::<u8>().cast_const().add(offset as usize);
            std::slice::from_raw_parts(start, len)
        };
        Ok(Picture {
            data,
            stride: chunk.stride,
        })
    }
}

impl Drop for QueuedBuffer<'_> {
    fn drop(&mut self) {
        // SAFETY: the pointer came from this stream, and nothing refers to the buffer any more.
        unsafe { self.stream.queue_raw_buffer(self.raw.as_ptr()) };
    }
}

fn orientation_of(transform: u32) -> Orientation {
    match transform {
        0..=7 => Orientation {
            quarter_turns: (transform % 4) as u8,
            flipped: transform >= 4,
        },
        _ => Orientation::default(),
    }
}

fn yuv_color(info: &VideoInfoRaw) -> YuvColor {
    YuvColor {
        bt709: info.color_matrix() == spa_sys::SPA_VIDEO_COLOR_MATRIX_BT709,
        full_range: info.color_range() == spa_sys::SPA_VIDEO_COLOR_RANGE_0_255,
    }
}

/// How to read a SPA video format.
fn layout_of(format: u32, opaque: bool, color: YuvColor) -> Option<Layout> {
    let layout = match VideoFormat::from_raw(format) {
        VideoFormat::BGRA => Layout::Bgra,
        VideoFormat::BGRx => Layout::Bgrx,
        VideoFormat::RGBA => Layout::Rgba,
        VideoFormat::RGBx => Layout::Rgbx,
        VideoFormat::ARGB => Layout::Argb,
        VideoFormat::xRGB => Layout::Xrgb,
        VideoFormat::ABGR => Layout::Abgr,
        VideoFormat::xBGR => Layout::Xbgr,
        VideoFormat::BGR => Layout::Bgr,
        VideoFormat::RGB => Layout::Rgb,
        VideoFormat::YUY2 => Layout::Yuyv(color),
        VideoFormat::UYVY => Layout::Uyvy(color),
        VideoFormat::NV12 => Layout::Nv12(color),
        VideoFormat::I420 => Layout::I420(color),
        VideoFormat::GRAY8 => Layout::Gray,
        _ => return None,
    };
    Some(match layout {
        Layout::Bgra if opaque => Layout::Bgrx,
        Layout::Rgba if opaque => Layout::Rgbx,
        Layout::Argb if opaque => Layout::Xrgb,
        Layout::Abgr if opaque => Layout::Xbgr,
        layout => layout,
    })
}

const SCREEN_FORMATS: [VideoFormat; 10] = [
    VideoFormat::BGRx,
    VideoFormat::BGRA,
    VideoFormat::RGBx,
    VideoFormat::RGBA,
    VideoFormat::xRGB,
    VideoFormat::ARGB,
    VideoFormat::xBGR,
    VideoFormat::ABGR,
    VideoFormat::BGR,
    VideoFormat::RGB,
];
const CAMERA_FORMATS: [VideoFormat; 9] = [
    VideoFormat::YUY2,
    VideoFormat::UYVY,
    VideoFormat::NV12,
    VideoFormat::I420,
    VideoFormat::BGRx,
    VideoFormat::RGBx,
    VideoFormat::RGB,
    VideoFormat::BGR,
    VideoFormat::GRAY8,
];

/// What PipeWire calls an uncompressed camera format; `None` for the others.
fn raw_format(encoding: &CameraEncoding) -> Option<VideoFormat> {
    Some(match encoding {
        CameraEncoding::Yuyv => VideoFormat::YUY2,
        CameraEncoding::Uyvy => VideoFormat::UYVY,
        CameraEncoding::Nv12 => VideoFormat::NV12,
        CameraEncoding::I420 => VideoFormat::I420,
        CameraEncoding::Bgra => VideoFormat::BGRx,
        CameraEncoding::Rgba => VideoFormat::RGBx,
        CameraEncoding::Bgr => VideoFormat::BGR,
        CameraEncoding::Rgb => VideoFormat::RGB,
        CameraEncoding::Gray => VideoFormat::GRAY8,
        CameraEncoding::Mjpeg | CameraEncoding::Other(_) => return None,
    })
}

pub(super) fn choice<T: pw::spa::pod::CanonicalFixedSizedPod>(values: ChoiceEnum<T>) -> Choice<T> {
    Choice(ChoiceFlags::empty(), values)
}

pub(super) fn serialize(
    kind: u32,
    id: ParamType,
    properties: Vec<Property>,
) -> Result<Vec<u8>, CaptureError> {
    let object = Value::Object(Object {
        type_: kind,
        id: id.as_raw(),
        properties,
    });
    PodSerializer::serialize(IoCursor::new(Vec::new()), &object)
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|error| CaptureError::backend("PipeWire: cannot write a parameter", error))
}

fn property(key: FormatProperties, value: Value) -> Property {
    Property::new(key.as_raw(), value)
}

fn fraction(rate: FrameRate) -> Fraction {
    Fraction {
        num: rate.num,
        denom: rate.den,
    }
}

fn rectangle(size: Size) -> Rectangle {
    Rectangle {
        width: size.width,
        height: size.height,
    }
}

/// What every format begins with.
fn video(subtype: MediaSubtype, size: Value, rate: Value) -> Vec<Property> {
    let id = |value: u32| Value::Id(Id(value));
    vec![
        property(FormatProperties::MediaType, id(MediaType::Video.as_raw())),
        property(FormatProperties::MediaSubtype, id(subtype.as_raw())),
        property(FormatProperties::VideoSize, size),
        property(FormatProperties::VideoFramerate, rate),
    ]
}

/// Exactly the camera mode that was asked for; `None` if PipeWire has no name for it.
fn exact_format(mode: &CameraFormat) -> Option<Vec<Property>> {
    let size = Value::Rectangle(rectangle(mode.size));
    let rate = Value::Fraction(fraction(mode.frame_rate));
    if mode.encoding == CameraEncoding::Mjpeg {
        return Some(video(MediaSubtype::Mjpg, size, rate));
    }
    let format = Id(raw_format(&mode.encoding)?.as_raw());
    let mut raw = video(MediaSubtype::Raw, size, rate);
    raw.push(property(FormatProperties::VideoFormat, Value::Id(format)));
    Some(raw)
}

/// The formats this module can read, as `EnumFormat` parameters in order of preference.
fn offered_formats(screen: bool, options: &CaptureOptions) -> Result<Vec<Vec<u8>>, CaptureError> {
    const MAX_SIDE: u32 = 16384;
    let mode = options.camera_format.as_ref().filter(|_| !screen);
    let wanted = mode.map_or(options.frame_rate, |mode| mode.frame_rate);
    let limit = mode
        .map(|mode| mode.size)
        .or(options.max_size)
        .unwrap_or(Size::new(1920, 1080));
    let common = |subtype| {
        let size = choice(ChoiceEnum::Range {
            default: Rectangle {
                width: limit.width.clamp(1, MAX_SIDE),
                height: limit.height.clamp(1, MAX_SIDE),
            },
            min: rectangle(Size::new(1, 1)),
            max: rectangle(Size::new(MAX_SIDE, MAX_SIDE)),
        });
        // A rate of zero stands for a variable one. Compositors use it, and throttle to the
        // maximum below. Sources with a rate of their own keep it; the sink paces them.
        let rate = choice(ChoiceEnum::Range {
            default: fraction(wanted),
            min: fraction(FrameRate::new(0, 1)),
            max: fraction(FrameRate::new(1000, 1)),
        });
        video(
            subtype,
            Value::Choice(ChoiceValue::Rectangle(size)),
            Value::Choice(ChoiceValue::Fraction(rate)),
        )
    };
    let mut offers = Vec::new();
    if let Some(mode) = mode {
        // First, because the first offer that the camera can meet is taken.
        offers.extend(exact_format(mode));
    }
    let formats: &[VideoFormat] = if screen {
        &SCREEN_FORMATS
    } else {
        &CAMERA_FORMATS
    };
    let formats: Vec<Id> = formats.iter().map(|format| Id(format.as_raw())).collect();
    let mut raw = common(MediaSubtype::Raw);
    raw.push(property(
        FormatProperties::VideoFormat,
        Value::Choice(ChoiceValue::Id(choice(ChoiceEnum::Enum {
            default: formats[0],
            alternatives: formats,
        }))),
    ));
    if screen {
        // Compositors offer a range from 1 fps on. The sink leaves out what is still too much.
        let slowest = FrameRate::new(1, 1);
        let highest = if wanted.fps() < 1.0 { slowest } else { wanted };
        raw.push(property(
            FormatProperties::VideoMaxFramerate,
            Value::Choice(ChoiceValue::Fraction(choice(ChoiceEnum::Range {
                default: fraction(highest),
                min: fraction(slowest),
                max: fraction(highest),
            }))),
        ));
    }
    offers.push(raw);
    if !screen {
        offers.push(common(MediaSubtype::Mjpg));
    }
    offers
        .into_iter()
        .map(|offer| {
            serialize(
                spa_sys::SPA_TYPE_OBJECT_Format,
                ParamType::EnumFormat,
                offer,
            )
        })
        .collect()
}

/// The buffers and metadata to use with the agreed format.
fn buffer_parameters(screen: bool) -> Result<Vec<Vec<u8>>, CaptureError> {
    let int = |value: usize| Value::Int(value as i32);
    let memory = 1 << spa_sys::SPA_DATA_MemFd | 1 << spa_sys::SPA_DATA_MemPtr;
    let buffers = vec![
        Property::new(
            spa_sys::SPA_PARAM_BUFFERS_buffers,
            Value::Choice(ChoiceValue::Int(choice(ChoiceEnum::Range {
                default: 4,
                min: 2,
                max: 16,
            }))),
        ),
        Property::new(spa_sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
        Property::new(
            spa_sys::SPA_PARAM_BUFFERS_dataType,
            Value::Choice(ChoiceValue::Int(choice(ChoiceEnum::Flags {
                default: memory,
                flags: vec![],
            }))),
        ),
    ];
    let mut all = vec![serialize(
        spa_sys::SPA_TYPE_OBJECT_ParamBuffers,
        ParamType::Buffers,
        buffers,
    )?];
    let mut metas = vec![(
        spa_sys::SPA_META_Header,
        int(size_of::<spa_sys::spa_meta_header>()),
    )];
    if screen {
        let cursor = |side: usize| (CURSOR_LEN + BITMAP_LEN + side * side * 4) as i32;
        metas.extend([
            (
                spa_sys::SPA_META_VideoCrop,
                int(size_of::<spa_sys::spa_meta_region>()),
            ),
            (
                spa_sys::SPA_META_VideoTransform,
                int(size_of::<spa_sys::spa_meta_videotransform>()),
            ),
            (
                spa_sys::SPA_META_Cursor,
                Value::Choice(ChoiceValue::Int(choice(ChoiceEnum::Range {
                    default: cursor(64),
                    min: cursor(1),
                    max: cursor(1024),
                }))),
            ),
        ]);
    }
    for (kind, size) in metas {
        all.push(serialize(
            spa_sys::SPA_TYPE_OBJECT_ParamMeta,
            ParamType::Meta,
            vec![
                Property::new(spa_sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
                Property::new(spa_sys::SPA_PARAM_META_size, size),
            ],
        )?);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw::spa::pod::deserialize::PodDeserializer;

    fn offers(screen: bool, options: &CaptureOptions) -> Vec<Vec<Property>> {
        offered_formats(screen, options)
            .unwrap()
            .iter()
            .map(|bytes| match PodDeserializer::deserialize_any_from(bytes) {
                Ok((_, Value::Object(object))) => object.properties,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn value(offer: &[Property], key: FormatProperties) -> Option<&Value> {
        let property = offer.iter().find(|property| property.key == key.as_raw());
        property.map(|property| &property.value)
    }

    #[test]
    fn offered_ranges_are_valid_at_every_rate_and_size() {
        let ordered = |a: Fraction, b: Fraction| {
            u64::from(a.num) * u64::from(b.denom) <= u64::from(b.num) * u64::from(a.denom)
        };
        for rate in [
            (1, 10),
            (1, 2),
            (999, 1000),
            (1, 1),
            (30000, 1001),
            (1000, 1),
        ] {
            for size in [(1, 1), (1920, 1080), (40000, 5)] {
                for screen in [true, false] {
                    let options = CaptureOptions {
                        frame_rate: FrameRate::new(rate.0, rate.1),
                        max_size: Some(Size::new(size.0, size.1)),
                        ..CaptureOptions::default()
                    };
                    options.validate().unwrap();
                    let mut ranges = 0;
                    for property in offers(screen, &options).into_iter().flatten() {
                        let valid = match &property.value {
                            Value::Choice(ChoiceValue::Fraction(Choice(
                                _,
                                ChoiceEnum::Range { default, min, max },
                            ))) => ordered(*min, *default) && ordered(*default, *max),
                            Value::Choice(ChoiceValue::Rectangle(Choice(
                                _,
                                ChoiceEnum::Range { default, min, max },
                            ))) => {
                                (min.width..=max.width).contains(&default.width)
                                    && (min.height..=max.height).contains(&default.height)
                            }
                            _ => continue,
                        };
                        assert!(valid, "{options:?}: {property:?}");
                        ranges += 1;
                    }
                    assert!(ranges >= 3);
                }
            }
        }
    }

    #[test]
    fn a_chosen_camera_mode_is_offered_first() {
        let mode = |encoding| CaptureOptions {
            camera_format: Some(CameraFormat {
                size: Size::new(1280, 720),
                frame_rate: FrameRate::new(24, 1),
                encoding,
            }),
            ..CaptureOptions::default()
        };
        let id = |value| Some(Value::Id(Id(value)));
        let yuyv = offers(false, &mode(CameraEncoding::Yuyv));
        assert_eq!(yuyv.len(), 3);
        let first = &yuyv[0];
        let get = |key| value(first, key).cloned();
        assert_eq!(
            get(FormatProperties::VideoFormat),
            id(VideoFormat::YUY2.as_raw())
        );
        assert_eq!(
            get(FormatProperties::VideoSize),
            Some(Value::Rectangle(rectangle(Size::new(1280, 720))))
        );
        assert_eq!(
            get(FormatProperties::VideoFramerate),
            Some(Value::Fraction(Fraction { num: 24, denom: 1 }))
        );
        let jpeg = offers(false, &mode(CameraEncoding::Mjpeg));
        assert_eq!(
            value(&jpeg[0], FormatProperties::MediaSubtype).cloned(),
            id(MediaSubtype::Mjpg.as_raw())
        );
        // Not a format PipeWire could name, no mode at all, and a screen: the usual offers.
        assert_eq!(
            offers(false, &mode(CameraEncoding::Other("H264".into()))).len(),
            2
        );
        assert_eq!(offers(false, &CaptureOptions::default()).len(), 2);
        assert_eq!(offers(true, &mode(CameraEncoding::Yuyv)).len(), 1);
    }

    #[test]
    fn every_offered_format_can_be_read() {
        for format in SCREEN_FORMATS.iter().chain(&CAMERA_FORMATS) {
            let layout = layout_of(format.as_raw(), true, YuvColor::CAMERA);
            assert!(layout.is_some(), "{format:?}");
        }
    }
}
