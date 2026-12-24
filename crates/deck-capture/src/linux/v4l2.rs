//! Cameras through Video4Linux2.
//!
//! The kernel interface is a handful of structs and ioctls, declared here by hand: the crates that
//! wrap it (`v4l`, `v4l2r`) run bindgen and so need libclang to build, and bring nothing else this
//! module could use. MJPEG is decoded by `zune-jpeg`.
//!
//! Cameras with the single-planar streaming interface are supported, which is every UVC webcam.
//! The raw sensors of phones and some laptops (multi-planar, behind the media controller) need
//! libcamera, which offers them through PipeWire: use the camera portal for those.
//!
//! Run here with a v4l2loopback device; there is no physical camera on this machine.

use super::mapping::Mapping;
use super::monotonic_now;
use crate::convert::{Layout, RawImage, YuvColor};
use crate::error::CaptureError;
use crate::ffmpeg::FfmpegInput;
use crate::generators::decode_jpeg_into;
use crate::source::{
    CameraEncoding, CameraFormat, CaptureOptions, CaptureSource, FrameRate, Size, SourceSpec,
    choose_camera_format,
};
use crate::stream::{Backend, CaptureStream, Sink, StopSignal, pts_from, spawn};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `linux/videodev2.h`, as far as it is needed.
mod sys {
    pub const CAPTURE: u32 = 1;
    pub const MEMORY_MMAP: u32 = 1;
    pub const FIELD_ANY: u32 = 0;
    pub const CAP_VIDEO_CAPTURE: u32 = 0x1;
    pub const CAP_STREAMING: u32 = 0x0400_0000;
    pub const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
    pub const CAP_TIMEPERFRAME: u32 = 0x1000;
    pub const BUF_FLAG_ERROR: u32 = 0x40;
    pub const BUF_FLAG_TIMESTAMP_MASK: u32 = 0xe000;
    pub const BUF_FLAG_TIMESTAMP_MONOTONIC: u32 = 0x2000;
    pub const DISCRETE: u32 = 1;
    pub const COLORSPACE_REC709: u32 = 3;
    pub const COLORSPACE_JPEG: u32 = 7;
    pub const YCBCR_601: u32 = 1;
    pub const YCBCR_709: u32 = 2;
    pub const QUANTIZATION_FULL: u32 = 1;
    pub const PIX_FMT_PRIV_MAGIC: u32 = 0xfeed_cafe;

    /// Structs that are valid when all bytes are zero, and that the kernel may fill.
    ///
    /// # Safety
    ///
    /// Implement it only for `repr(C)` structs of integers that match the kernel's.
    pub unsafe trait Plain: Copy {
        fn zeroed() -> Self {
            // SAFETY: the implementor consists of integers only, for which zero is valid.
            unsafe { std::mem::zeroed() }
        }
    }

    macro_rules! plain {
        ($($(#[$attr:meta])* struct $name:ident {
            $($(#[$field_attr:meta])* $field:ident: $type:ty,)*
        })*) => {$(
            #[repr(C)]
            #[derive(Clone, Copy)]
            $(#[$attr])*
            pub struct $name { $($(#[$field_attr])* pub $field: $type,)* }
            // SAFETY: integers in the order and size of the kernel's struct; tests check the sizes.
            unsafe impl Plain for $name {}
        )*};
    }

    plain! {
        struct Capability {
            driver: [u8; 16],
            card: [u8; 32],
            bus_info: [u8; 32],
            version: u32,
            capabilities: u32,
            device_caps: u32,
            reserved: [u32; 3],
        }
        struct FmtDesc {
            index: u32,
            kind: u32,
            flags: u32,
            description: [u8; 32],
            pixelformat: u32,
            mbus_code: u32,
            reserved: [u32; 3],
        }
        /// The union holds a discrete size in its first two words, or the steps min, max, step
        /// for the width and then the height.
        struct FrmSizeEnum {
            index: u32,
            pixel_format: u32,
            kind: u32,
            size: [u32; 6],
            reserved: [u32; 2],
        }
        /// The union holds one fraction, or min, max and step.
        struct FrmIvalEnum {
            index: u32,
            pixel_format: u32,
            width: u32,
            height: u32,
            kind: u32,
            interval: [u32; 6],
            reserved: [u32; 2],
        }
        /// `v4l2_format` with its union spelled out as `v4l2_pix_format`. The union is aligned to
        /// pointers, hence the padding.
        struct Format {
            kind: u32,
            #[cfg(target_pointer_width = "64")]
            padding: u32,
            width: u32,
            height: u32,
            pixelformat: u32,
            field: u32,
            bytesperline: u32,
            sizeimage: u32,
            colorspace: u32,
            private: u32,
            flags: u32,
            ycbcr_enc: u32,
            quantization: u32,
            xfer_func: u32,
            rest: [u32; 38],
        }
        /// `v4l2_streamparm` with its union spelled out as `v4l2_captureparm`.
        struct StreamParm {
            kind: u32,
            capability: u32,
            capturemode: u32,
            numerator: u32,
            denominator: u32,
            extendedmode: u32,
            readbuffers: u32,
            rest: [u32; 44],
        }
        struct RequestBuffers {
            count: u32,
            kind: u32,
            memory: u32,
            capabilities: u32,
            flags: u32,
        }
        struct Buffer {
            index: u32,
            kind: u32,
            bytesused: u32,
            flags: u32,
            field: u32,
            seconds: libc::time_t,
            microseconds: libc::suseconds_t,
            timecode: [u32; 4],
            sequence: u32,
            memory: u32,
            /// Pointer-sized union; the offset for `mmap` is a `u32` at its start.
            offset: PointerUnion,
            length: u32,
            reserved: u32,
            request_fd: u32,
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union PointerUnion {
        pub offset: u32,
        pub pointer: libc::c_ulong,
    }

    const fn request(direction: u32, number: u32, size: usize) -> libc::Ioctl {
        (direction << 30 | (size as u32) << 16 | (b'V' as u32) << 8 | number) as libc::Ioctl
    }
    const WRITE: u32 = 1;
    const READ: u32 = 2;

    macro_rules! ioctls {
        ($($name:ident = $number:literal, $direction:expr, $type:ty;)*) => {
            $(pub const $name: libc::Ioctl =
                request($direction, $number, std::mem::size_of::<$type>());)*
        };
    }
    ioctls! {
        QUERYCAP = 0, READ, Capability;
        ENUM_FMT = 2, READ | WRITE, FmtDesc;
        G_FMT = 4, READ | WRITE, Format;
        S_FMT = 5, READ | WRITE, Format;
        REQBUFS = 8, READ | WRITE, RequestBuffers;
        QUERYBUF = 9, READ | WRITE, Buffer;
        QBUF = 15, READ | WRITE, Buffer;
        DQBUF = 17, READ | WRITE, Buffer;
        STREAMON = 18, WRITE, u32;
        STREAMOFF = 19, WRITE, u32;
        G_PARM = 21, READ | WRITE, StreamParm;
        S_PARM = 22, READ | WRITE, StreamParm;
        ENUM_FRAMESIZES = 74, READ | WRITE, FrmSizeEnum;
        ENUM_FRAMEINTERVALS = 75, READ | WRITE, FrmIvalEnum;
    }
}

const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

/// The pixel formats this module reads, best first where two mean the same.
const ENCODINGS: [(u32, CameraEncoding); 13] = [
    (fourcc(b"MJPG"), CameraEncoding::Mjpeg),
    (fourcc(b"JPEG"), CameraEncoding::Mjpeg),
    (fourcc(b"YUYV"), CameraEncoding::Yuyv),
    (fourcc(b"UYVY"), CameraEncoding::Uyvy),
    (fourcc(b"NV12"), CameraEncoding::Nv12),
    (fourcc(b"YU12"), CameraEncoding::I420),
    (fourcc(b"BGR4"), CameraEncoding::Bgra),
    (fourcc(b"XR24"), CameraEncoding::Bgra),
    (fourcc(b"AR24"), CameraEncoding::Bgra),
    (fourcc(b"XB24"), CameraEncoding::Rgba),
    (fourcc(b"BGR3"), CameraEncoding::Bgr),
    (fourcc(b"RGB3"), CameraEncoding::Rgb),
    (fourcc(b"GREY"), CameraEncoding::Gray),
];

fn encoding_of(pixelformat: u32) -> Option<CameraEncoding> {
    ENCODINGS
        .iter()
        .find(|(code, _)| *code == pixelformat)
        .map(|(_, encoding)| encoding.clone())
}

struct Device {
    fd: OwnedFd,
    path: PathBuf,
    name: String,
    bus: String,
}

impl Device {
    /// Opens a video device; `None` if it is one that does not capture, as every webcam has a
    /// second one for metadata.
    fn open(path: &Path) -> Result<Option<Self>, CaptureError> {
        let flags = OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = rustix::fs::open(path, flags, Mode::empty())
            .map_err(|error| Self::explain(&path.display().to_string(), "open", error.into()))?;
        let mut device = Self {
            fd,
            path: path.to_owned(),
            name: path.display().to_string(),
            bus: String::new(),
        };
        let mut caps = <sys::Capability as sys::Plain>::zeroed();
        if device.call(sys::QUERYCAP, &mut caps).is_err() {
            return Ok(None);
        }
        let own = if caps.capabilities & sys::CAP_DEVICE_CAPS != 0 {
            caps.device_caps
        } else {
            caps.capabilities
        };
        let needed = sys::CAP_VIDEO_CAPTURE | sys::CAP_STREAMING;
        device.name = text(&caps.card);
        device.bus = text(&caps.bus_info);
        Ok((own & needed == needed).then_some(device))
    }

    /// One ioctl, repeated when a signal interrupts it.
    fn call<T: Copy>(&self, request: libc::Ioctl, argument: &mut T) -> io::Result<()> {
        loop {
            // SAFETY: every request number in `sys` encodes the size of its struct, which is the
            // type passed with it throughout this module, and the kernel accesses only that.
            let result =
                unsafe { libc::ioctl(self.fd.as_raw_fd(), request, std::ptr::from_mut(argument)) };
            if result >= 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn explain(name: &str, action: &str, error: io::Error) -> CaptureError {
        match error.raw_os_error() {
            Some(libc::EACCES | libc::EPERM) => CaptureError::PermissionDenied {
                what: name.into(),
                hint: "add your user to the `video` group and log in again".into(),
            },
            Some(libc::EBUSY) => CaptureError::Busy(name.into()),
            Some(libc::ENOENT | libc::ENXIO) => CaptureError::NotFound(name.into()),
            Some(libc::ENODEV) => CaptureError::Ended(format!("{name} was unplugged")),
            _ => CaptureError::backend(format!("{name}: cannot {action}"), error),
        }
    }

    fn error(&self, action: &str, error: io::Error) -> CaptureError {
        Self::explain(&self.name, action, error)
    }

    /// All modes in a format this module reads. Empty for drivers that do not enumerate.
    fn formats(&self) -> Vec<CameraFormat> {
        let mut formats = Vec::new();
        for index in 0..64 {
            let mut description = <sys::FmtDesc as sys::Plain>::zeroed();
            (description.index, description.kind) = (index, sys::CAPTURE);
            if self.call(sys::ENUM_FMT, &mut description).is_err() {
                break;
            }
            let Some(encoding) = encoding_of(description.pixelformat) else {
                continue;
            };
            for size in self.sizes(description.pixelformat) {
                for frame_rate in self.rates(description.pixelformat, size) {
                    let format = CameraFormat {
                        size,
                        frame_rate,
                        encoding: encoding.clone(),
                    };
                    if !formats.contains(&format) {
                        formats.push(format);
                    }
                }
            }
        }
        formats.sort_by(|a, b| {
            (b.size.pixels().cmp(&a.size.pixels()))
                .then(b.frame_rate.fps().total_cmp(&a.frame_rate.fps()))
        });
        formats
    }

    fn sizes(&self, pixel_format: u32) -> Vec<Size> {
        let mut sizes = Vec::new();
        for index in 0..256 {
            let mut entry = <sys::FrmSizeEnum as sys::Plain>::zeroed();
            (entry.index, entry.pixel_format) = (index, pixel_format);
            if self.call(sys::ENUM_FRAMESIZES, &mut entry).is_err() {
                break;
            }
            if entry.kind != sys::DISCRETE {
                sizes.extend(common_sizes(entry.size));
                break;
            }
            sizes.push(Size::new(entry.size[0], entry.size[1]));
        }
        sizes
    }

    fn rates(&self, pixel_format: u32, size: Size) -> Vec<FrameRate> {
        let mut rates = Vec::new();
        for index in 0..64 {
            let mut entry = <sys::FrmIvalEnum as sys::Plain>::zeroed();
            (entry.index, entry.pixel_format) = (index, pixel_format);
            (entry.width, entry.height) = (size.width, size.height);
            if self.call(sys::ENUM_FRAMEINTERVALS, &mut entry).is_err() {
                break;
            }
            // Intervals are seconds per frame; the first one is the only or the shortest.
            let [numerator, denominator, ..] = entry.interval;
            if numerator != 0 && denominator != 0 {
                rates.push(FrameRate::new(denominator, numerator));
            }
            if entry.kind != sys::DISCRETE {
                break;
            }
        }
        if rates.is_empty() {
            rates.push(FrameRate::FPS_30);
        }
        rates
    }

    /// Sets the mode and returns what the driver made of it. Without a mode the device keeps its
    /// own, as a loopback device must.
    fn configure(&self, wanted: Option<&CameraFormat>) -> Result<StreamMode, CaptureError> {
        let mut format = <sys::Format as sys::Plain>::zeroed();
        format.kind = sys::CAPTURE;
        self.call(sys::G_FMT, &mut format)
            .map_err(|error| self.error("read the format", error))?;
        if let Some(wanted) = wanted {
            let codes = ENCODINGS
                .iter()
                .filter(|(_, encoding)| *encoding == wanted.encoding);
            let mut result = Ok(());
            for (code, _) in codes {
                let mut attempt = <sys::Format as sys::Plain>::zeroed();
                attempt.kind = sys::CAPTURE;
                (attempt.width, attempt.height) = (wanted.size.width, wanted.size.height);
                attempt.pixelformat = *code;
                attempt.field = sys::FIELD_ANY;
                attempt.private = sys::PIX_FMT_PRIV_MAGIC;
                result = self.call(sys::S_FMT, &mut attempt);
                if result.is_ok() {
                    format = attempt;
                    if attempt.pixelformat == *code {
                        break;
                    }
                }
            }
            result.map_err(|error| self.error("set the format", error))?;
        }
        let mut parameters = <sys::StreamParm as sys::Plain>::zeroed();
        parameters.kind = sys::CAPTURE;
        // Drivers without a settable rate just keep theirs.
        if self.call(sys::G_PARM, &mut parameters).is_ok()
            && parameters.capability & sys::CAP_TIMEPERFRAME != 0
            && let Some(wanted) = wanted
        {
            parameters.numerator = wanted.frame_rate.den;
            parameters.denominator = wanted.frame_rate.num;
            if let Err(error) = self.call(sys::S_PARM, &mut parameters) {
                log::debug!("{}: keeps its frame rate: {error}", self.name);
            }
        }
        let rate = (parameters.numerator != 0 && parameters.denominator != 0)
            .then(|| FrameRate::new(parameters.denominator, parameters.numerator));
        StreamMode::new(&format, rate).ok_or_else(|| CaptureError::NoUsableFormat {
            source_name: self.name.clone(),
            detail: format!("it sends {}", fourcc_name(format.pixelformat)),
        })
    }

    fn start(&self) -> Result<Vec<Mapping>, CaptureError> {
        let mut request = <sys::RequestBuffers as sys::Plain>::zeroed();
        (request.count, request.kind, request.memory) = (4, sys::CAPTURE, sys::MEMORY_MMAP);
        self.call(sys::REQBUFS, &mut request)
            .map_err(|error| self.error("get buffers", error))?;
        let mut buffers = Vec::new();
        for index in 0..request.count {
            let mut buffer = buffer(index);
            self.call(sys::QUERYBUF, &mut buffer)
                .map_err(|error| self.error("describe a buffer", error))?;
            // SAFETY: with MEMORY_MMAP the kernel fills in the offset, and every bit pattern is
            // a valid u32 anyway.
            let offset = unsafe { buffer.offset.offset };
            let mapping = Mapping::new(&self.fd, offset.into(), buffer.length as usize)
                .map_err(|error| self.error("map a buffer", error))?;
            buffers.push(mapping);
            self.enqueue(index)?;
        }
        if buffers.is_empty() {
            return Err(CaptureError::backend(&self.name, "it has no buffers"));
        }
        let mut kind = sys::CAPTURE;
        self.call(sys::STREAMON, &mut kind)
            .map_err(|error| self.error("start", error))?;
        Ok(buffers)
    }

    fn enqueue(&self, index: u32) -> Result<(), CaptureError> {
        self.call(sys::QBUF, &mut buffer(index))
            .map_err(|error| self.error("return a buffer", error))
    }

    /// The newest filled buffer, if any; older ones go back unread.
    fn dequeue(&self) -> Result<Option<sys::Buffer>, CaptureError> {
        let mut newest: Option<sys::Buffer> = None;
        loop {
            let mut next = buffer(0);
            match self.call(sys::DQBUF, &mut next) {
                Ok(()) => {
                    if let Some(old) = newest.replace(next) {
                        self.enqueue(old.index)?;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(newest),
                Err(error) => return Err(self.error("get a picture", error)),
            }
        }
    }
}

fn buffer(index: u32) -> sys::Buffer {
    let mut buffer = <sys::Buffer as sys::Plain>::zeroed();
    (buffer.index, buffer.kind, buffer.memory) = (index, sys::CAPTURE, sys::MEMORY_MMAP);
    buffer
}

fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|byte| *byte == 0);
    String::from_utf8_lossy(&bytes[..end.unwrap_or(bytes.len())]).into_owned()
}

fn fourcc_name(code: u32) -> String {
    String::from_utf8_lossy(&code.to_le_bytes()).into_owned()
}

/// Usual sizes inside a range of `[min, max, step]` for the width and the height.
fn common_sizes([min_w, max_w, step_w, min_h, max_h, step_h]: [u32; 6]) -> Vec<Size> {
    const COMMON: [(u32, u32); 8] = [
        (3840, 2160),
        (2560, 1440),
        (1920, 1080),
        (1280, 960),
        (1280, 720),
        (800, 600),
        (640, 480),
        (320, 240),
    ];
    let inside = |value: u32, min: u32, max: u32, step: u32| {
        (min..=max).contains(&value) && (value - min).is_multiple_of(step.max(1))
    };
    let mut sizes: Vec<Size> = COMMON
        .into_iter()
        .filter(|(w, h)| inside(*w, min_w, max_w, step_w) && inside(*h, min_h, max_h, step_h))
        .map(|(w, h)| Size::new(w, h))
        .collect();
    if sizes.is_empty() {
        sizes.push(Size::new(max_w, max_h));
    }
    sizes
}

/// What the driver sends.
#[derive(Debug, Clone, PartialEq)]
struct StreamMode {
    size: Size,
    stride: usize,
    encoding: CameraEncoding,
    /// `None` for MJPEG.
    layout: Option<Layout>,
    rate: Option<FrameRate>,
}

impl StreamMode {
    fn new(format: &sys::Format, rate: Option<FrameRate>) -> Option<Self> {
        let encoding = encoding_of(format.pixelformat)?;
        let color = YuvColor {
            bt709: match format.ycbcr_enc {
                sys::YCBCR_601 => false,
                sys::YCBCR_709 => true,
                // The default follows from the colorspace.
                _ => format.colorspace == sys::COLORSPACE_REC709,
            },
            full_range: format.quantization == sys::QUANTIZATION_FULL
                || format.quantization == 0 && format.colorspace == sys::COLORSPACE_JPEG,
        };
        let layout = match encoding {
            CameraEncoding::Yuyv => Some(Layout::Yuyv(color)),
            CameraEncoding::Uyvy => Some(Layout::Uyvy(color)),
            CameraEncoding::Nv12 => Some(Layout::Nv12(color)),
            CameraEncoding::I420 => Some(Layout::I420(color)),
            // Cameras are opaque, whatever they put into the fourth byte.
            CameraEncoding::Bgra => Some(Layout::Bgrx),
            CameraEncoding::Rgba => Some(Layout::Rgbx),
            CameraEncoding::Bgr => Some(Layout::Bgr),
            CameraEncoding::Rgb => Some(Layout::Rgb),
            CameraEncoding::Gray => Some(Layout::Gray),
            CameraEncoding::Mjpeg | CameraEncoding::Other(_) => None,
        };
        let size = Size::new(format.width, format.height);
        let min = layout.map_or(0, |layout| layout.min_stride(size.width));
        Some(Self {
            size,
            stride: (format.bytesperline as usize).max(min),
            encoding,
            layout,
            rate,
        })
    }

    fn describe(&self) -> String {
        let name = format!("{:?}", self.encoding).to_uppercase();
        match self.rate {
            Some(rate) => format!("{name} {} {rate}", self.size),
            None => format!("{name} {}", self.size),
        }
    }
}

pub(super) fn cameras() -> Result<Vec<CaptureSource>, CaptureError> {
    let Ok(entries) = std::fs::read_dir("/dev") else {
        return Ok(Vec::new());
    };
    let mut paths: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let number = name.to_str()?.strip_prefix("video")?.parse().ok()?;
            Some((number, entry.path()))
        })
        .collect();
    paths.sort();
    let mut sources = Vec::new();
    let mut refused = None;
    for (_, path) in paths {
        match Device::open(&path) {
            Ok(Some(device)) => {
                let id = stable_path(&path).unwrap_or(path).display().to_string();
                let name = device.name.clone();
                let spec = SourceSpec::Camera { id: id.clone() };
                sources.push(
                    CaptureSource::new(spec, &id, name)
                        .detail(device.bus.clone())
                        .formats(device.formats()),
                );
            }
            Ok(None) => {}
            Err(error @ CaptureError::PermissionDenied { .. }) => refused = Some(error),
            Err(error) => log::debug!("skipping {}: {error}", path.display()),
        }
    }
    match refused {
        Some(error) if sources.is_empty() => Err(error),
        _ => Ok(sources),
    }
}

/// The link udev makes for a camera, which stays the same when the numbers of the devices change.
fn stable_path(path: &Path) -> Option<PathBuf> {
    let device = std::fs::canonicalize(path).ok()?;
    let mut links: Vec<PathBuf> = std::fs::read_dir("/dev/v4l/by-id")
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|link| std::fs::canonicalize(link).is_ok_and(|target| target == device))
        .collect();
    links.sort();
    links.into_iter().next()
}

/// The largest size worth reading from a camera that nobody gave a limit for.
const DEFAULT_LIMIT: Size = Size::new(1920, 1080);

fn prepare(
    id: &str,
    options: &CaptureOptions,
) -> Result<(Device, Option<CameraFormat>), CaptureError> {
    let device = Device::open(Path::new(id))?.ok_or_else(|| CaptureError::NoUsableFormat {
        source_name: id.into(),
        detail: "it is no camera, or nothing feeds this virtual one right now".into(),
    })?;
    let format = choose_camera_format(
        &device.formats(),
        options.camera_format.as_ref(),
        options.max_size.unwrap_or(DEFAULT_LIMIT),
        options.frame_rate,
    );
    Ok((device, format))
}

pub(super) fn ffmpeg_input(
    id: &str,
    options: &CaptureOptions,
) -> Result<FfmpegInput, CaptureError> {
    let (device, format) = prepare(id, options)?;
    Ok(FfmpegInput::V4l2 {
        device: device.path,
        format,
    })
}

pub(super) fn open(id: &str, options: &CaptureOptions) -> Result<CaptureStream, CaptureError> {
    let (id, chosen) = (id.to_owned(), options.clone());
    spawn(Backend::V4l2, options, move |sink, stop| {
        let (device, format) = prepare(&id, &chosen)?;
        let mode = device.configure(format.as_ref())?;
        let buffers = device.start()?;
        sink.describe(mode.describe(), mode.size);
        sink.ready();
        let result = stream(&device, &mode, &buffers, sink, stop);
        let mut kind = sys::CAPTURE;
        if let Err(error) = device.call(sys::STREAMOFF, &mut kind) {
            log::debug!("{}: cannot stop: {error}", device.name);
        }
        result
    })
}

fn stream(
    device: &Device,
    mode: &StreamMode,
    buffers: &[Mapping],
    sink: &mut Sink,
    stop: &StopSignal,
) -> Result<(), CaptureError> {
    // Polling in short steps lets the stop signal through.
    let step = Timespec {
        tv_sec: 0,
        tv_nsec: 50_000_000,
    };
    let mut pixels = Vec::new();
    while !stop.is_set() {
        let mut waiting = [PollFd::from_borrowed_fd(device.fd.as_fd(), PollFlags::IN)];
        match poll(&mut waiting, Some(&step)) {
            Ok(0) | Err(Errno::INTR) => continue,
            Ok(_) => {}
            Err(error) => return Err(device.error("wait for pictures", error.into())),
        }
        let Some(buffer) = device.dequeue()? else {
            // An error state without a picture: the next ioctl after a pause tells.
            stop.wait(Duration::from_millis(5));
            continue;
        };
        let monotonic =
            buffer.flags & sys::BUF_FLAG_TIMESTAMP_MASK == sys::BUF_FLAG_TIMESTAMP_MONOTONIC;
        let captured = Duration::from_secs(u64::try_from(buffer.seconds).unwrap_or(0))
            + Duration::from_micros(u64::try_from(buffer.microseconds).unwrap_or(0));
        let captured = if monotonic { captured } else { Duration::ZERO };
        let pts = pts_from(monotonic_now(), captured);
        if buffer.flags & sys::BUF_FLAG_ERROR != 0 {
            sink.damaged();
        } else if !sink.too_early(pts)
            && let Some(mapping) = buffers.get(buffer.index as usize)
        {
            // SAFETY: the buffer is dequeued, so the driver leaves it alone until `enqueue`.
            let data = unsafe { mapping.bytes() };
            let used = (buffer.bytesused as usize).min(data.len());
            // Some drivers do not fill in the length of uncompressed pictures.
            let data = if used == 0 { data } else { &data[..used] };
            match deliver(mode, data, &mut pixels, sink, pts) {
                Ok(()) => sink.schedule(pts),
                // The first pictures of many webcams are cut short.
                Err(error) => {
                    log::debug!("{}: damaged picture: {error}", device.name);
                    sink.damaged();
                }
            }
        }
        device.enqueue(buffer.index)?;
    }
    Ok(())
}

fn deliver(
    mode: &StreamMode,
    data: &[u8],
    pixels: &mut Vec<u8>,
    sink: &mut Sink,
    pts: Duration,
) -> Result<(), CaptureError> {
    match mode.layout {
        Some(layout) => {
            let image = RawImage::with_stride(data, mode.size, mode.stride, layout);
            sink.send(&image, None, pts)
        }
        None => {
            let (size, _) = decode_jpeg_into(data, pixels)
                .map_err(|error| CaptureError::backend("MJPEG", error))?;
            sink.send(&RawImage::packed(pixels, size, Layout::Bgra), None, pts)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn requests_have_the_numbers_of_the_kernel() {
        // From `strace`, the same on x86-64 and AArch64.
        for (request, number) in [
            (sys::QUERYCAP, 0x8068_5600u32),
            (sys::ENUM_FMT, 0xc040_5602),
            (sys::G_FMT, 0xc0d0_5604),
            (sys::S_FMT, 0xc0d0_5605),
            (sys::REQBUFS, 0xc014_5608),
            (sys::QUERYBUF, 0xc058_5609),
            (sys::QBUF, 0xc058_560f),
            (sys::DQBUF, 0xc058_5611),
            (sys::STREAMON, 0x4004_5612),
            (sys::STREAMOFF, 0x4004_5613),
            (sys::G_PARM, 0xc0cc_5615),
            (sys::S_PARM, 0xc0cc_5616),
            (sys::ENUM_FRAMESIZES, 0xc02c_564a),
            (sys::ENUM_FRAMEINTERVALS, 0xc034_564b),
        ] {
            assert_eq!(request as u32, number, "{number:x}");
        }
    }

    #[test]
    fn modes_follow_the_driver() {
        let mut format = <sys::Format as sys::Plain>::zeroed();
        format.pixelformat = fourcc(b"YUYV");
        (format.width, format.height, format.bytesperline) = (640, 480, 1344);
        let mode = StreamMode::new(&format, Some(FrameRate::FPS_30)).unwrap();
        assert_eq!(mode.stride, 1344);
        assert_eq!(mode.layout, Some(Layout::Yuyv(YuvColor::CAMERA)));
        assert_eq!(mode.describe(), "YUYV 640x480 30 fps");
        // Drivers that leave the stride out, and other color definitions.
        format.bytesperline = 0;
        format.colorspace = sys::COLORSPACE_REC709;
        format.quantization = sys::QUANTIZATION_FULL;
        let mode = StreamMode::new(&format, None).unwrap();
        assert_eq!(mode.stride, 1280);
        let color = YuvColor {
            bt709: true,
            full_range: true,
        };
        assert_eq!(mode.layout, Some(Layout::Yuyv(color)));
        format.pixelformat = fourcc(b"MJPG");
        assert_eq!(StreamMode::new(&format, None).unwrap().layout, None);
        format.pixelformat = fourcc(b"H264");
        assert_eq!(StreamMode::new(&format, None), None);
    }

    #[test]
    fn size_ranges_become_usual_sizes() {
        let sizes = common_sizes([48, 1920, 16, 48, 1080, 1]);
        assert_eq!(sizes.first(), Some(&Size::new(1920, 1080)));
        assert!(sizes.contains(&Size::new(1280, 720)));
        assert!(!sizes.contains(&Size::new(800, 601)));
        assert_eq!(common_sizes([5, 9, 1, 5, 7, 1]), [Size::new(9, 7)]);
    }

    #[test]
    fn missing_devices_are_not_found() {
        let result = open("/dev/video-none", &CaptureOptions::default());
        assert!(matches!(result, Err(CaptureError::NotFound(_))));
    }
}
