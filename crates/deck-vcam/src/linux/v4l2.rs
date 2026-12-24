//! The few V4L2 ioctls an output device needs, from `linux/videodev2.h`.

use std::ffi::{c_int, c_ulong, c_void};
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::fd::AsRawFd;

pub const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const MEMORY_MMAP: u32 = 1;
const FIELD_NONE: u32 = 1;

pub const CAP_VIDEO_CAPTURE: u32 = 0x1;
pub const CAP_VIDEO_OUTPUT: u32 = 0x2;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;

const COLORSPACE_REC709: u32 = 3;
const XFER_FUNC_709: u32 = 1;
const YCBCR_ENC_709: u32 = 2;
const QUANTIZATION_LIM_RANGE: u32 = 2;
/// Says that the fields after `flags` in [`PixFormat`] are valid.
const PIX_FMT_PRIV_MAGIC: u32 = 0xfeed_cafe;

/// v4l2loopback's event for programs that start or stop reading, in newer and in older versions of the
/// module.
const EVENT_CLIENT_USAGE: [u32; 2] = [0x0800_0000 + 0x08e0_0000 + 1, 0x0800_0000];
const EVENT_SUB_FL_SEND_INITIAL: u32 = 1;

pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

impl Capability {
    /// What this device can do, as opposed to all devices of its hardware.
    pub fn caps(&self) -> u32 {
        if self.capabilities & CAP_DEVICE_CAPS != 0 {
            self.device_caps
        } else {
            self.capabilities
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PixFormat {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    colorspace: u32,
    private: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

impl PixFormat {
    /// BT.709 limited range without padding.
    pub fn new(width: u32, height: u32, pixelformat: u32, stride: usize, len: usize) -> Self {
        Self {
            width,
            height,
            pixelformat,
            field: FIELD_NONE,
            bytesperline: stride as u32,
            sizeimage: len as u32,
            colorspace: COLORSPACE_REC709,
            private: PIX_FMT_PRIV_MAGIC,
            flags: 0,
            ycbcr_enc: YCBCR_ENC_709,
            quantization: QUANTIZATION_LIM_RANGE,
            xfer_func: XFER_FUNC_709,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
union FormatUnion {
    pix: PixFormat,
    raw: [u8; 200],
    /// Other members of the union hold pointers, which decides its alignment.
    _align: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Format {
    kind: u32,
    fmt: FormatUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RequestBuffers {
    count: u32,
    kind: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fraction {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StreamParm {
    kind: u32,
    capability: u32,
    mode: u32,
    time_per_frame: Fraction,
    rest: [u32; 46],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventSubscription {
    kind: u32,
    id: u32,
    flags: u32,
    reserved: [u32; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Event {
    kind: u32,
    /// A union with 64-bit members; the client usage event has its count in the first 32 bits.
    data: [EventWord; 8],
    pending: u32,
    sequence: u32,
    timestamp: libc::timespec,
    id: u32,
    reserved: [u32; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
union EventWord {
    words: [u32; 2],
    _align: i64,
}

const WRITE: c_ulong = 1;
const READ: c_ulong = 2;

/// `_IOC` of the generic ABI, which x86, ARM and RISC-V share.
const fn request<T>(direction: c_ulong, number: c_ulong) -> c_ulong {
    direction << 30 | (size_of::<T>() as c_ulong) << 16 | (b'V' as c_ulong) << 8 | number
}

/// Calls an ioctl whose argument is a pointer to a `T`, again if a signal interrupts it.
///
/// # Safety
///
/// `number` must be a V4L2 ioctl that takes a `T`, and `T` must match the kernel's structure.
unsafe fn ioctl<T>(
    file: &File,
    direction: c_ulong,
    number: c_ulong,
    argument: &mut T,
) -> io::Result<()> {
    loop {
        // SAFETY: the kernel reads and writes at most the size encoded in the request, which is
        // that of `argument`. The caller vouches for the rest.
        let result = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                request::<T>(direction, number) as _,
                std::ptr::from_mut(argument).cast::<c_void>(),
            )
        };
        if result != -1 as c_int {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub fn query_capability(file: &File) -> io::Result<Capability> {
    let mut capability = Capability {
        driver: [0; 16],
        card: [0; 32],
        bus_info: [0; 32],
        version: 0,
        capabilities: 0,
        device_caps: 0,
        reserved: [0; 3],
    };
    // SAFETY: VIDIOC_QUERYCAP with `struct v4l2_capability`.
    unsafe { ioctl(file, READ, 0, &mut capability) }?;
    Ok(capability)
}

fn format(pix: Option<PixFormat>) -> Format {
    let mut fmt = FormatUnion { raw: [0; 200] };
    if let Some(pix) = pix {
        fmt.pix = pix;
    }
    Format {
        kind: BUF_TYPE_VIDEO_OUTPUT,
        fmt,
    }
}

pub fn output_format(file: &File) -> io::Result<PixFormat> {
    let mut format = format(None);
    // SAFETY: VIDIOC_G_FMT with `struct v4l2_format`.
    unsafe { ioctl(file, READ | WRITE, 4, &mut format) }?;
    // SAFETY: plain integers are valid with any bytes, and all of the union was set to zero.
    Ok(unsafe { format.fmt.pix })
}

/// Sets the format and returns the one the driver made of it.
pub fn set_output_format(file: &File, pix: PixFormat) -> io::Result<PixFormat> {
    let mut format = format(Some(pix));
    // SAFETY: VIDIOC_S_FMT with `struct v4l2_format`.
    unsafe { ioctl(file, READ | WRITE, 5, &mut format) }?;
    // SAFETY: as in `output_format`.
    Ok(unsafe { format.fmt.pix })
}

/// Frees the buffers that `write` made, which stops the stream and gives the format free.
pub fn release_buffers(file: &File) -> io::Result<()> {
    let mut buffers = RequestBuffers {
        count: 0,
        kind: BUF_TYPE_VIDEO_OUTPUT,
        memory: MEMORY_MMAP,
        capabilities: 0,
        flags: 0,
        reserved: [0; 3],
    };
    // SAFETY: VIDIOC_REQBUFS with `struct v4l2_requestbuffers`.
    unsafe { ioctl(file, READ | WRITE, 8, &mut buffers) }
}

fn stream_parm(time_per_frame: Fraction) -> StreamParm {
    StreamParm {
        kind: BUF_TYPE_VIDEO_OUTPUT,
        capability: 0,
        mode: 0,
        time_per_frame,
        rest: [0; 46],
    }
}

/// The time between two frames.
pub fn frame_interval(file: &File) -> io::Result<Fraction> {
    let mut parm = stream_parm(Fraction {
        numerator: 0,
        denominator: 0,
    });
    // SAFETY: VIDIOC_G_PARM with `struct v4l2_streamparm`.
    unsafe { ioctl(file, READ | WRITE, 21, &mut parm) }?;
    Ok(parm.time_per_frame)
}

pub fn set_frame_interval(file: &File, interval: Fraction) -> io::Result<Fraction> {
    let mut parm = stream_parm(interval);
    // SAFETY: VIDIOC_S_PARM with `struct v4l2_streamparm`.
    unsafe { ioctl(file, READ | WRITE, 22, &mut parm) }?;
    Ok(parm.time_per_frame)
}

/// Asks to be told about programs that start or stop reading, beginning with the current state.
pub fn subscribe_client_usage(file: &File) -> io::Result<()> {
    let mut result = Ok(());
    for kind in EVENT_CLIENT_USAGE {
        let mut subscription = EventSubscription {
            kind,
            id: 0,
            flags: EVENT_SUB_FL_SEND_INITIAL,
            reserved: [0; 5],
        };
        // SAFETY: VIDIOC_SUBSCRIBE_EVENT with `struct v4l2_event_subscription`.
        result = unsafe { ioctl(file, WRITE, 90, &mut subscription) };
        if result.is_ok() {
            break;
        }
    }
    result
}

/// The newest count of readers since the last call. The file must be non-blocking.
pub fn client_usage(file: &File) -> Option<u32> {
    let mut count = None;
    loop {
        let mut event = Event {
            kind: 0,
            data: [EventWord { words: [0; 2] }; 8],
            pending: 0,
            sequence: 0,
            timestamp: libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            id: 0,
            reserved: [0; 8],
        };
        // SAFETY: VIDIOC_DQEVENT with `struct v4l2_event`.
        if unsafe { ioctl(file, READ, 89, &mut event) }.is_err() {
            return count;
        }
        if EVENT_CLIENT_USAGE.contains(&event.kind) {
            // SAFETY: plain integers, set to zero before the call.
            count = Some(unsafe { event.data[0].words[0] });
        }
        if event.pending == 0 {
            return count;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The request numbers of a 64-bit `linux/videodev2.h`. They contain the sizes of the
    /// structures.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn requests_match_the_kernel_header() {
        assert_eq!(request::<Capability>(READ, 0), 0x8068_5600);
        assert_eq!(request::<Format>(READ | WRITE, 4), 0xc0d0_5604);
        assert_eq!(request::<Format>(READ | WRITE, 5), 0xc0d0_5605);
        assert_eq!(request::<RequestBuffers>(READ | WRITE, 8), 0xc014_5608);
        assert_eq!(request::<StreamParm>(READ | WRITE, 21), 0xc0cc_5615);
        assert_eq!(request::<StreamParm>(READ | WRITE, 22), 0xc0cc_5616);
        assert_eq!(request::<Event>(READ, 89), 0x8088_5659);
        assert_eq!(request::<EventSubscription>(WRITE, 90), 0x4020_565a);
    }
}
