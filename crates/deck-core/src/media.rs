//! Video frames, audio chunks and the identities of what produces them.
//!
//! Frames and chunks validate their sizes when they are made and are immutable afterwards, so code
//! that receives one can index into it without checking. Cloning either is cheap: the data is
//! shared.
//!
//! # Time
//!
//! Every `pts` is a time of [`MediaClock`], taken when the picture or the first sample was
//! captured. All sources share that one clock, so audio and video from different crates line up
//! without knowing of each other. A recorder notes the clock when it starts and subtracts that:
//! `frame.with_pts(pts.saturating_sub(start))`, dropping what is older than `start`.
//!
//! # Moving media between threads
//!
//! Use bounded channels, never unbounded ones: a stalled encoder would otherwise eat all memory at
//! 500 MB/s of 1080p60. [`VIDEO_CAPACITY`] and [`AUDIO_CAPACITY`] are good sizes.
//!
//! - **Live consumers** (preview, virtual camera, meters) want the newest data. Give them a
//!   [`lossy_channel`]: it drops the oldest item, and the capture thread
//!   never waits.
//! - **Recording** wants every item. Use [`video_channel`] or [`audio_channel`] and `try_send`;
//!   when it is full, count the frame as dropped and tell the user, rather than blocking capture.
//! - **Audio callbacks** must not lock or allocate, which any channel may do. Move samples out of
//!   the callback through a lock-free ring buffer first and build [`AudioChunk`]s on another
//!   thread.

pub use crate::bus::{LossySender, lossy_channel};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// Sends video frames.
pub type VideoTx = flume::Sender<VideoFrame>;
/// Receives video frames.
pub type VideoRx = flume::Receiver<VideoFrame>;
/// Sends audio chunks.
pub type AudioTx = flume::Sender<AudioChunk>;
/// Receives audio chunks.
pub type AudioRx = flume::Receiver<AudioChunk>;

/// Frames to buffer between threads: 66 ms at 60 fps, 32 MB of 1080p BGRA.
pub const VIDEO_CAPACITY: usize = 4;
/// Chunks to buffer between threads: over half a second of 10 ms chunks.
pub const AUDIO_CAPACITY: usize = 64;

/// A video channel of [`VIDEO_CAPACITY`].
pub fn video_channel() -> (VideoTx, VideoRx) {
    flume::bounded(VIDEO_CAPACITY)
}

/// An audio channel of [`AUDIO_CAPACITY`].
pub fn audio_channel() -> (AudioTx, AudioRx) {
    flume::bounded(AUDIO_CAPACITY)
}

/// The clock behind every `pts`: monotonic, the same for the whole process, with an arbitrary zero
/// shortly before its first use.
///
/// Stamp with the capture time, not with the time a frame has made it through processing:
///
/// ```
/// use deck_core::media::MediaClock;
/// use std::time::{Duration, Instant};
///
/// // A callback without a timestamp.
/// let pts = MediaClock::now();
/// // One that gives an `Instant`.
/// let pts = MediaClock::at(Instant::now());
/// // One with a time of an OS clock (CLOCK_MONOTONIC, QPC, mach time): read that clock now and
/// // pass the difference.
/// let (os_now, os_captured) = (Duration::from_millis(5016), Duration::from_millis(5000));
/// let pts = MediaClock::ago(os_now.saturating_sub(os_captured));
/// ```
///
/// A source with a steady clock of its own, such as an audio device, should stamp its first item
/// this way and count samples or frames from there, correcting only when it drifts away.
#[derive(Debug, Clone, Copy)]
pub struct MediaClock;

impl MediaClock {
    /// The current time.
    pub fn now() -> Duration {
        Self::at(Instant::now())
    }

    /// The time of an `Instant`; zero if it lies before the start of the clock.
    pub fn at(instant: Instant) -> Duration {
        /// Something captured just before anyone first used the clock still gets its own time.
        const MARGIN: Duration = Duration::from_secs(10);
        static START: LazyLock<Instant> = LazyLock::new(|| {
            let now = Instant::now();
            now.checked_sub(MARGIN).unwrap_or(now)
        });
        instant.saturating_duration_since(*START)
    }

    /// The time `age` ago.
    pub fn ago(age: Duration) -> Duration {
        Self::now().saturating_sub(age)
    }
}

/// Multiplies red, green and blue by alpha, for BGRA or RGBA pixels with straight alpha, such as
/// decoded PNG files. [`VideoFrame`]s need it, see [`PixelFormat`]. An incomplete last pixel is
/// left alone.
pub fn premultiply_alpha(pixels: &mut [u8]) {
    for [a, b, c, alpha] in pixels.as_chunks_mut::<4>().0 {
        for channel in [a, b, c] {
            *channel = ((u16::from(*channel) * u16::from(*alpha) + 127) / 255) as u8;
        }
    }
}

/// Sets alpha to 255, for pixels whose fourth byte means nothing (BGRX, RGBX), as many capture
/// APIs deliver them.
pub fn fill_alpha(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
}

/// Media data that is not what it claims to be.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    /// Width or height is zero, or the frame would not fit in memory.
    #[error("{width}x{height} is not a possible frame size")]
    BadSize {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// Rows would overlap.
    #[error("a stride of {stride} is too small, at least {min} is needed")]
    BadStride {
        /// The stride given.
        stride: usize,
        /// The smallest possible one.
        min: usize,
    },
    /// The buffer is too short.
    #[error("the buffer has {len} bytes, at least {min} are needed")]
    ShortBuffer {
        /// The length given.
        len: usize,
        /// The smallest possible one.
        min: usize,
    },
    /// Zero channels or a zero sample rate.
    #[error("{channels} channels at {sample_rate} Hz is not an audio format")]
    BadAudioFormat {
        /// Samples per second and channel.
        sample_rate: u32,
        /// Number of channels.
        channels: u16,
    },
    /// The number of samples is not a multiple of the number of channels.
    #[error("{samples} samples do not divide into {channels} channels")]
    PartialAudioFrame {
        /// The number of samples given.
        samples: usize,
        /// Number of channels.
        channels: u16,
    },
}

/// How the pixels of a [`VideoFrame`] are laid out in its one buffer.
///
/// `stride` is the number of bytes from one row of plane 0 to the next. Planes follow each other
/// without a gap, and chroma sizes round up: a 5x3 frame has 3x2 chroma samples.
///
/// | Format | Plane | Rows | Bytes per row |
/// |---|---|---|---|
/// | `Bgra8`, `Rgba8` | 0: pixels | `height` | `stride` >= `4 * width` |
/// | `Nv12` | 0: Y | `height` | `stride` >= `width` rounded up to even |
/// | | 1: U and V interleaved | `ceil(height / 2)` | `stride` |
/// | `I420` | 0: Y | `height` | `stride` >= `width` |
/// | | 1: U, 2: V | `ceil(height / 2)` | `ceil(stride / 2)` |
///
/// The YUV formats are BT.709 limited range (Y 16..=235, U and V 16..=240) with chroma sited at the
/// left, halfway between two rows, which is what H.264 and HEVC assume by default. BGRA and RGBA
/// are full-range sRGB.
///
/// Alpha is always premultiplied: a half transparent white pixel is 128, 128, 128, 128, and
/// blending is `source + destination * (1 - alpha)` on the bytes as they are. A source converts
/// straight alpha with [`premultiply_alpha`], and an opaque one makes sure that alpha is 255, with
/// [`fill_alpha`] if need be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PixelFormat {
    /// 4 bytes per pixel: blue, green, red, alpha.
    Bgra8,
    /// 4 bytes per pixel: red, green, blue, alpha.
    Rgba8,
    /// Y plane, then a plane of interleaved U and V at half resolution.
    Nv12,
    /// Y, U and V planes, the latter two at half resolution.
    I420,
}

/// Where a plane lies in a frame's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plane {
    /// Offset of the first byte.
    pub offset: usize,
    /// Bytes from one row to the next.
    pub stride: usize,
    /// Bytes of a row that hold pixels.
    pub row_bytes: usize,
    /// Number of rows.
    pub rows: usize,
}

impl Plane {
    fn end(self) -> usize {
        self.offset + self.stride * self.rows
    }
}

impl PixelFormat {
    /// The number of planes: 1, 2 or 3.
    pub const fn plane_count(self) -> usize {
        match self {
            Self::Bgra8 | Self::Rgba8 => 1,
            Self::Nv12 => 2,
            Self::I420 => 3,
        }
    }

    /// The stride of a tightly packed frame, which is also the smallest allowed.
    pub const fn min_stride(self, width: u32) -> usize {
        let width = width as usize;
        match self {
            Self::Bgra8 | Self::Rgba8 => width.saturating_mul(4),
            Self::Nv12 => width.next_multiple_of(2),
            Self::I420 => width,
        }
    }

    /// The buffer length a frame of this size and stride needs, or why there can be none.
    pub fn buffer_len(self, width: u32, height: u32, stride: usize) -> Result<usize, MediaError> {
        let bad_size = MediaError::BadSize { width, height };
        if width == 0 || height == 0 {
            return Err(bad_size);
        }
        let min = self.min_stride(width);
        if stride < min {
            return Err(MediaError::BadStride { stride, min });
        }
        // The largest plane layout is below twice this, so nothing after it overflows.
        let luma = stride.checked_mul(height as usize);
        if luma.is_none_or(|len| len > isize::MAX as usize / 4) {
            return Err(bad_size);
        }
        Ok(self
            .planes(width, height, stride)
            .last()
            .map_or(0, |plane| plane.end()))
    }

    fn planes(self, width: u32, height: u32, stride: usize) -> impl Iterator<Item = Plane> {
        let (width, rows) = (width as usize, height as usize);
        let (chroma_width, chroma_rows) = (width.div_ceil(2), rows.div_ceil(2));
        let luma = Plane {
            offset: 0,
            stride,
            row_bytes: match self {
                Self::Bgra8 | Self::Rgba8 => width * 4,
                Self::Nv12 | Self::I420 => width,
            },
            rows,
        };
        let chroma = |index: usize, stride, row_bytes| Plane {
            offset: luma.end() + index * stride * chroma_rows,
            stride,
            row_bytes,
            rows: chroma_rows,
        };
        let half = stride.div_ceil(2);
        [
            Some(luma),
            match self {
                Self::Bgra8 | Self::Rgba8 => None,
                Self::Nv12 => Some(chroma(0, stride, chroma_width * 2)),
                Self::I420 => Some(chroma(0, half, chroma_width)),
            },
            (self == Self::I420).then(|| chroma(1, half, chroma_width)),
        ]
        .into_iter()
        .flatten()
    }
}

/// One picture. See [`PixelFormat`] for the layout of its buffer.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    width: u32,
    height: u32,
    format: PixelFormat,
    stride: usize,
    data: Bytes,
    pts: Duration,
}

impl VideoFrame {
    /// A frame over an existing buffer, which may be longer than needed.
    ///
    /// `pts` is when the frame was captured, as a time of [`MediaClock`].
    pub fn new(
        width: u32,
        height: u32,
        format: PixelFormat,
        stride: usize,
        data: impl Into<Bytes>,
        pts: Duration,
    ) -> Result<Self, MediaError> {
        let data = data.into();
        let min = format.buffer_len(width, height, stride)?;
        if data.len() < min {
            return Err(MediaError::ShortBuffer {
                len: data.len(),
                min,
            });
        }
        Ok(Self {
            width,
            height,
            format,
            stride,
            data,
            pts,
        })
    }

    /// A frame over a buffer without padding between rows.
    pub fn packed(
        width: u32,
        height: u32,
        format: PixelFormat,
        data: impl Into<Bytes>,
        pts: Duration,
    ) -> Result<Self, MediaError> {
        Self::new(width, height, format, format.min_stride(width), data, pts)
    }

    /// Width in pixels, never zero.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels, never zero.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The layout of [`Self::data`].
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Bytes from one row of plane 0 to the next.
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// The whole buffer.
    pub fn data(&self) -> &Bytes {
        &self.data
    }

    /// When the frame was captured, see [`MediaClock`].
    pub fn pts(&self) -> Duration {
        self.pts
    }

    /// The same picture at another time.
    #[must_use]
    pub fn with_pts(mut self, pts: Duration) -> Self {
        self.pts = pts;
        self
    }

    /// Where a plane lies in [`Self::data`]; `None` past the last plane.
    pub fn plane(&self, index: usize) -> Option<Plane> {
        self.format
            .planes(self.width, self.height, self.stride)
            .nth(index)
    }

    /// The bytes of a plane including padding between rows.
    pub fn plane_data(&self, index: usize) -> Option<&[u8]> {
        let plane = self.plane(index)?;
        Some(&self.data[plane.offset..plane.end()])
    }

    /// The rows of a plane without padding. Empty past the last plane.
    pub fn rows(&self, plane: usize) -> impl Iterator<Item = &[u8]> {
        // The stride is at least `row_bytes`, which is never zero.
        self.plane(plane).into_iter().flat_map(|p| {
            self.data[p.offset..p.end()]
                .chunks_exact(p.stride)
                .map(move |row| &row[..p.row_bytes])
        })
    }

    /// The frame in another format, without padding, keeping the time.
    ///
    /// Every format converts to every other. YUV has no alpha: converting to it gives the picture
    /// over black, and converting from it an opaque one. Asking for the format the frame already
    /// has returns it as it is, padding included. The only error is a result too large for memory.
    pub fn convert_to(&self, format: PixelFormat) -> Result<Self, MediaError> {
        if format == self.format {
            return Ok(self.clone());
        }
        let mut data = Vec::new();
        self.convert_into(format, &mut data)?;
        Self::packed(self.width, self.height, format, data, self.pts)
    }

    /// Writes the pixels in another format, without padding, over the contents of `out`.
    ///
    /// For encoders and virtual cameras that copy the result anyway: reusing `out` avoids
    /// allocating every frame. Converts like [`Self::convert_to`]; the format the frame already has
    /// is copied without padding.
    pub fn convert_into(&self, format: PixelFormat, out: &mut Vec<u8>) -> Result<(), MediaError> {
        use PixelFormat::{Bgra8, I420, Nv12, Rgba8};
        if format == self.format {
            out.clear();
            for plane in 0..format.plane_count() {
                let packed_row = format.min_stride(self.width);
                for row in self.rows(plane) {
                    out.extend_from_slice(row);
                    // The Y rows of NV12 are padded to an even length.
                    if format == Nv12 && row.len() < packed_row {
                        out.push(0);
                    }
                }
            }
            return Ok(());
        }
        let len = format.buffer_len(self.width, self.height, format.min_stride(self.width))?;
        // Every byte is overwritten below, so stale contents need no clearing.
        out.resize(len, 0);
        match (self.format, format) {
            (Bgra8, Rgba8) | (Rgba8, Bgra8) => self.swap_red_and_blue(out),
            (Bgra8, I420) => self.write_yuv::<2, 0, false>(out),
            (Rgba8, I420) => self.write_yuv::<0, 2, false>(out),
            (Bgra8, Nv12) => self.write_yuv::<2, 0, true>(out),
            (Rgba8, Nv12) => self.write_yuv::<0, 2, true>(out),
            (I420 | Nv12, Bgra8) => self.write_rgb::<2, 0>(out),
            (I420 | Nv12, Rgba8) => self.write_rgb::<0, 2>(out),
            (I420, Nv12) | (Nv12, I420) => self.repack_chroma(format, out),
            // Handled above.
            (Bgra8, Bgra8) | (Rgba8, Rgba8) | (Nv12, Nv12) | (I420, I420) => {}
        }
        Ok(())
    }

    /// The U and V planes of a YUV frame as (U, V, stride, bytes between samples).
    fn chroma(&self) -> (&[u8], &[u8], usize, usize) {
        let first = self.plane_data(1).unwrap_or_default();
        let stride = self.plane(1).map_or(0, |plane| plane.stride);
        match self.plane_data(2) {
            Some(v) => (first, v, stride, 1),
            None => (first, first.get(1..).unwrap_or_default(), stride, 2),
        }
    }

    /// `R` and `B` are the offsets of red and blue in a pixel.
    fn write_rgb<const R: usize, const B: usize>(&self, out: &mut [u8]) {
        let width = self.width as usize;
        let (chroma_width, chroma_rows) = (width.div_ceil(2), self.height.div_ceil(2) as usize);
        let (u, v, stride, step) = self.chroma();
        for (y, (luma, out)) in self
            .rows(0)
            .zip(out.chunks_exact_mut(width * 4))
            .enumerate()
        {
            // A chroma row lies between its two pixel rows, so each of them is a quarter of the way
            // to the next chroma row on its side. Beyond the edge the last one repeats.
            let near = y / 2;
            let far = if y % 2 == 0 {
                near.saturating_sub(1)
            } else {
                (near + 1).min(chroma_rows - 1)
            };
            let rows = [u, v].map(|plane| (&plane[near * stride..], &plane[far * stride..]));
            let column = |x: usize| {
                rows.map(|(near, far)| 3 * i32::from(near[x * step]) + i32::from(far[x * step]))
            };
            // Chroma lies on the even pixels; the odd ones are halfway between two samples.
            let mut left = column(0);
            for (x, (luma, out)) in luma.chunks(2).zip(out.chunks_mut(8)).enumerate() {
                let right = if x + 1 < chroma_width {
                    column(x + 1)
                } else {
                    left
                };
                let sums = [
                    [2 * left[0], 2 * left[1]],
                    [left[0] + right[0], left[1] + right[1]],
                ];
                for ((y, sum), pixel) in luma.iter().zip(sums).zip(out.as_chunks_mut::<4>().0) {
                    let [r, g, b] = rgb_of(*y, sum);
                    pixel[R] = r;
                    pixel[1] = g;
                    pixel[B] = b;
                    pixel[3] = 255;
                }
                left = right;
            }
        }
    }

    /// Copies a YUV frame to the other YUV format.
    fn repack_chroma(&self, format: PixelFormat, out: &mut [u8]) {
        let width = self.width as usize;
        let luma_stride = format.min_stride(self.width);
        let (luma, chroma) = out.split_at_mut(luma_stride * self.height as usize);
        for (row, out) in self.rows(0).zip(luma.chunks_exact_mut(luma_stride)) {
            out[..width].copy_from_slice(row);
            // The padding of an odd NV12 row.
            out[width..].fill(0);
        }
        let (chroma_width, chroma_rows) = (width.div_ceil(2), self.height.div_ceil(2) as usize);
        let samples = chroma_width * chroma_rows;
        let (u, v, stride, step) = self.chroma();
        for row in 0..chroma_rows {
            for x in 0..chroma_width {
                let (from, to) = (row * stride + x * step, row * chroma_width + x);
                let (u_at, v_at) = match format {
                    PixelFormat::Nv12 => (to * 2, to * 2 + 1),
                    _ => (to, samples + to),
                };
                chroma[u_at] = u[from];
                chroma[v_at] = v[from];
            }
        }
    }

    fn swap_red_and_blue(&self, out: &mut [u8]) {
        let pixels = self.rows(0).flat_map(|row| row.as_chunks::<4>().0);
        for (from, to) in pixels.zip(out.as_chunks_mut::<4>().0) {
            *to = [from[2], from[1], from[0], from[3]];
        }
    }

    /// `R` and `B` are the offsets of red and blue in a pixel; `INTERLEAVED` means NV12.
    fn write_yuv<const R: usize, const B: usize, const INTERLEAVED: bool>(&self, out: &mut [u8]) {
        let (width, height) = (self.width as usize, self.height as usize);
        let format = if INTERLEAVED {
            PixelFormat::Nv12
        } else {
            PixelFormat::I420
        };
        let luma_stride = format.min_stride(self.width);
        let (luma, chroma) = out.split_at_mut(luma_stride * height);
        for (row, out) in self.rows(0).zip(luma.chunks_exact_mut(luma_stride)) {
            for (pixel, y) in row.as_chunks::<4>().0.iter().zip(out.iter_mut()) {
                *y = luma_of(pixel[R], pixel[1], pixel[B]);
            }
            // The padding of an odd NV12 row.
            out[width..].fill(0);
        }

        let (chroma_width, chroma_rows) = (width.div_ceil(2), height.div_ceil(2));
        let (u_plane, v_plane) = if INTERLEAVED {
            (chroma, &mut [][..])
        } else {
            chroma.split_at_mut(chroma_width * chroma_rows)
        };
        let source = self.plane_data(0).unwrap_or_default();
        let row = |y: usize| &source[y * self.stride..][..width * 4];
        for chroma_row in 0..chroma_rows {
            let top = row(chroma_row * 2);
            // The last row stands in for the missing one below it.
            let bottom = row((chroma_row * 2 + 1).min(height - 1));
            let column = |x: usize| {
                let (a, b) = (&top[x * 4..][..4], &bottom[x * 4..][..4]);
                [R, 1, B].map(|c| i32::from(a[c]) + i32::from(b[c]))
            };
            // Chroma sits on the even columns, so weigh the neighbors 1-2-1 around them. At the
            // edges the pixel itself stands in for the missing neighbor.
            let mut left = column(0);
            for x in 0..chroma_width {
                let center = column(x * 2);
                let right = if x * 2 + 1 < width {
                    column(x * 2 + 1)
                } else {
                    center
                };
                let sum = std::array::from_fn(|c| left[c] + 2 * center[c] + right[c]);
                let [u, v] = chroma_of(sum);
                if INTERLEAVED {
                    let at = chroma_row * luma_stride + x * 2;
                    u_plane[at] = u;
                    u_plane[at + 1] = v;
                } else {
                    let at = chroma_row * chroma_width + x;
                    u_plane[at] = u;
                    v_plane[at] = v;
                }
                left = right;
            }
        }
    }
}

// BT.709 limited range in 16.16 fixed point:
//   Y = 16 + 219/255 (0.2126 R + 0.7152 G + 0.0722 B)
//   U = 128 + 224/255 (B - Y') / 1.8556,  V = 128 + 224/255 (R - Y') / 1.5748
// The chroma rows sum to zero, so that every gray is exactly 128.

fn luma_of(r: u8, g: u8, b: u8) -> u8 {
    let sum = 11966 * u32::from(r) + 40254 * u32::from(g) + 4064 * u32::from(b);
    ((sum + (16 << 16) + (1 << 15)) >> 16) as u8
}

/// U and V from the sums of 8 (weighted) samples of red, green and blue.
fn chroma_of([r, g, b]: [i32; 3]) -> [u8; 2] {
    const OFFSET: i32 = (128 << 19) + (1 << 18);
    [
        ((-6596 * r - 22189 * g + 28785 * b + OFFSET) >> 19) as u8,
        ((28785 * r - 26145 * g - 2640 * b + OFFSET) >> 19) as u8,
    ]
}

/// The inverse of the above, from Y and the sums of 8 (weighted) samples of U and V:
///   R = 255/219 (Y - 16) + 1.5748 * 255/224 (V - 128), and so on.
fn rgb_of(y: u8, [u, v]: [i32; 2]) -> [u8; 3] {
    let y = 76309 * (i32::from(y) - 16) + (1 << 15);
    let (u, v) = (u - 128 * 8, v - 128 * 8);
    [y + 14686 * v, y - 1747 * u - 4366 * v, y + 17305 * u]
        .map(|value| (value >> 16).clamp(0, 255) as u8)
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("stride", &self.stride)
            .field("bytes", &self.data.len())
            .field("pts", &self.pts)
            .finish()
    }
}

/// Sample rate and channel count. Samples are always 32-bit floats, nominally -1..=1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AudioFormat {
    /// Samples per second and channel.
    pub sample_rate: u32,
    /// Number of channels. Two are left and right.
    pub channels: u16,
}

impl AudioFormat {
    /// 48 kHz stereo, the format the mixer and recorder work in.
    pub const STEREO_48K: Self = Self::new(48_000, 2);
    /// 48 kHz mono.
    pub const MONO_48K: Self = Self::new(48_000, 1);

    /// A format.
    pub const fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
        }
    }

    /// How long `frames` samples per channel last. Zero for an invalid format.
    pub fn duration_of(self, frames: usize) -> Duration {
        if self.sample_rate == 0 {
            return Duration::ZERO;
        }
        let rate = u64::from(self.sample_rate);
        let frames = frames as u64;
        let nanos = (frames % rate) * 1_000_000_000 / rate;
        Duration::new(frames / rate, nanos as u32)
    }

    /// How many samples per channel fit in `duration`, rounded to the nearest.
    pub fn frames_in(self, duration: Duration) -> usize {
        let nanos = duration.as_nanos() * u128::from(self.sample_rate);
        usize::try_from((nanos + 500_000_000) / 1_000_000_000).unwrap_or(usize::MAX)
    }
}

/// A run of audio samples.
#[derive(Clone, PartialEq)]
pub struct AudioChunk {
    format: AudioFormat,
    samples: Arc<[f32]>,
    pts: Duration,
}

impl AudioChunk {
    /// A chunk of interleaved samples (left, right, left, right, ...), possibly empty.
    ///
    /// `pts` is when the first sample was captured, as a time of [`MediaClock`].
    pub fn new(
        format: AudioFormat,
        samples: impl Into<Arc<[f32]>>,
        pts: Duration,
    ) -> Result<Self, MediaError> {
        let AudioFormat {
            sample_rate,
            channels,
        } = format;
        if sample_rate == 0 || channels == 0 {
            return Err(MediaError::BadAudioFormat {
                sample_rate,
                channels,
            });
        }
        let samples = samples.into();
        if !samples.len().is_multiple_of(usize::from(channels)) {
            return Err(MediaError::PartialAudioFrame {
                samples: samples.len(),
                channels,
            });
        }
        Ok(Self {
            format,
            samples,
            pts,
        })
    }

    /// Sample rate and channels, neither of them zero.
    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// The interleaved samples.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// When the first sample was captured, see [`MediaClock`].
    pub fn pts(&self) -> Duration {
        self.pts
    }

    /// The same samples at another time.
    #[must_use]
    pub fn with_pts(mut self, pts: Duration) -> Self {
        self.pts = pts;
        self
    }

    /// Samples per channel.
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.format.channels)
    }

    /// How long the chunk lasts.
    pub fn duration(&self) -> Duration {
        self.format.duration_of(self.frames())
    }
}

impl fmt::Debug for AudioChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioChunk")
            .field("format", &self.format)
            .field("frames", &self.frames())
            .field("pts", &self.pts)
            .finish()
    }
}

/// Identifies a source while it exists and, where the OS allows, between runs. The crate that made
/// it decides what is in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceId(String);

impl SourceId {
    /// An id from its text.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl From<&str> for SourceId {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}

impl From<String> for SourceId {
    fn from(id: String) -> Self {
        Self(id)
    }
}

/// What a source is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// A whole monitor.
    Display,
    /// One window.
    Window,
    /// A camera.
    Camera,
    /// An audio input device.
    Microphone,
    /// Everything the computer plays.
    SystemAudio,
    /// What one application plays.
    AppAudio,
    /// The soundboard.
    #[serde(alias = "soundpad")]
    Soundboard,
    /// The voice of one Discord user.
    DiscordUserAudio,
    /// A Discord screen share.
    DiscordStream,
    /// The camera of a Discord user.
    DiscordCamera,
    /// A picture file.
    Image,
    /// Rendered text.
    Text,
    /// A solid color.
    Color,
    /// The mixer's output.
    Mix,
}

impl SourceKind {
    /// Whether it produces [`AudioChunk`]s.
    pub const fn is_audio(self) -> bool {
        matches!(
            self,
            Self::Microphone
                | Self::SystemAudio
                | Self::AppAudio
                | Self::Soundboard
                | Self::DiscordUserAudio
                | Self::Mix
        )
    }

    /// Whether it is something to see: a stream of [`VideoFrame`]s or a still.
    pub const fn is_visual(self) -> bool {
        !self.is_audio()
    }
}

/// A source the user can pick.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceInfo {
    /// Its id.
    pub id: SourceId,
    /// What it is.
    pub kind: SourceKind,
    /// Its name, such as a window title.
    pub name: String,
    /// More to tell it apart, such as a resolution or an application; may be empty.
    #[serde(default)]
    pub detail: String,
}

impl SourceInfo {
    /// A source without detail.
    pub fn new(id: impl Into<SourceId>, kind: SourceKind, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            name: name.into(),
            detail: String::new(),
        }
    }

    /// Sets the detail.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PixelFormat::*;

    const T: Duration = Duration::from_millis(40);

    /// A BGRA frame with `pad` junk bytes after each row.
    fn bgra(
        width: u32,
        height: u32,
        pad: usize,
        color: impl Fn(u32, u32) -> [u8; 3],
    ) -> VideoFrame {
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = color(x, y);
                data.extend([b, g, r, 7]);
            }
            data.resize(data.len() + pad, 0xee);
        }
        VideoFrame::new(width, height, Bgra8, width as usize * 4 + pad, data, T).unwrap()
    }

    /// The conversion straight from the definition.
    fn reference(r: f64, g: f64, b: f64) -> [f64; 3] {
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        [
            16.0 + 219.0 * y / 255.0,
            128.0 + 224.0 * (b - y) / 1.8556 / 255.0,
            128.0 + 224.0 * (r - y) / 1.5748 / 255.0,
        ]
    }

    #[test]
    fn layouts_round_chroma_up() {
        assert_eq!(I420.buffer_len(4, 4, 4), Ok(24));
        assert_eq!(Nv12.buffer_len(4, 4, 4), Ok(24));
        // 5x3: 15 luma, 3x2 chroma twice.
        assert_eq!(I420.buffer_len(5, 3, 5), Ok(15 + 12));
        assert_eq!(Nv12.buffer_len(5, 3, 6), Ok(18 + 12));
        assert_eq!(I420.buffer_len(1, 1, 1), Ok(3));
        assert_eq!(I420.buffer_len(5, 3, 8), Ok(24 + 16));
        let frame = VideoFrame::new(5, 3, I420, 8, vec![0; 40], T).unwrap();
        assert_eq!(
            frame.plane(2),
            Some(Plane {
                offset: 32,
                stride: 4,
                row_bytes: 3,
                rows: 2
            })
        );
        assert_eq!(frame.plane(3), None);
        assert_eq!(frame.rows(3).count(), 0);
    }

    #[test]
    fn impossible_frames_are_rejected() {
        let new = |w, h, f, stride, len: usize| VideoFrame::new(w, h, f, stride, vec![0; len], T);
        assert!(matches!(
            new(0, 5, Bgra8, 0, 0),
            Err(MediaError::BadSize { .. })
        ));
        assert!(matches!(
            new(5, 0, I420, 5, 0),
            Err(MediaError::BadSize { .. })
        ));
        assert_eq!(
            new(5, 2, Nv12, 5, 99),
            Err(MediaError::BadStride { stride: 5, min: 6 })
        );
        assert_eq!(
            new(2, 2, Bgra8, 8, 15),
            Err(MediaError::ShortBuffer { len: 15, min: 16 })
        );
        assert!(new(2, 2, Bgra8, 8, 99).is_ok(), "longer is fine");
        for format in [Bgra8, Rgba8, Nv12, I420] {
            let huge = format.buffer_len(u32::MAX, u32::MAX, usize::MAX / 2);
            assert!(matches!(huge, Err(MediaError::BadSize { .. })));
        }
    }

    #[test]
    fn swapping_channels_twice_gives_the_packed_original() {
        let frame = bgra(3, 2, 5, |x, y| [x as u8, 100 + y as u8, 200]);
        let rgba = frame.convert_to(Rgba8).unwrap();
        assert_eq!(&rgba.data()[4..8], &[1, 100, 200, 7]);
        assert_eq!((rgba.stride(), rgba.pts()), (12, T));
        let back = rgba.convert_to(Bgra8).unwrap();
        assert!(back.rows(0).eq(frame.rows(0)));
    }

    #[test]
    fn solid_colors_match_the_definition() {
        for color in [
            [0, 0, 0],
            [255, 255, 255],
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 255, 0],
            [47, 191, 113],
        ] {
            let frame = bgra(5, 3, 3, |_, _| color);
            let [r, g, b] = color.map(f64::from);
            let expected = reference(r, g, b).map(|v| v.round() as i32);
            let i420 = frame.convert_to(I420).unwrap();
            for (plane, expected) in expected.iter().enumerate() {
                for value in i420.rows(plane).flatten() {
                    let off = i32::from(*value) - expected;
                    assert!(off.abs() <= 1, "{color:?} plane {plane}: {value}");
                }
            }
        }
    }

    #[test]
    fn grays_have_no_color_and_the_full_limited_range() {
        for v in 0..=255 {
            let frame = bgra(2, 2, 0, |_, _| [v; 3]);
            let yuv = frame.convert_to(I420).unwrap();
            assert_eq!(&yuv.data()[4..], &[128, 128], "gray {v}");
        }
        assert_eq!((luma_of(0, 0, 0), luma_of(255, 255, 255)), (16, 235));
    }

    #[test]
    fn chroma_is_filtered_around_the_left_column_and_clamped_at_the_edges() {
        for (width, height) in [(1, 1), (2, 2), (5, 3), (3, 4), (7, 5)] {
            let color = |x: u32, y: u32| {
                let v = (x * 53 + y * 91) % 256;
                [v as u8, (255 - v) as u8, (v * 7 % 256) as u8]
            };
            let frame = bgra(width, height, 4, color);
            let yuv = frame.convert_to(I420).unwrap();
            let at = |x: i64, y: i64| {
                let x = x.clamp(0, i64::from(width) - 1) as u32;
                let y = y.clamp(0, i64::from(height) - 1) as u32;
                color(x, y).map(f64::from)
            };
            for plane in 1..3 {
                for (cy, row) in yuv.rows(plane).enumerate() {
                    for (cx, value) in row.iter().enumerate() {
                        let (x, y) = (cx as i64 * 2, cy as i64 * 2);
                        let mut sum = [0.0; 3];
                        for (dx, weight) in [(-1, 1.0), (0, 2.0), (1, 1.0)] {
                            for dy in 0..2 {
                                let sample = at(x + dx, y + dy);
                                for c in 0..3 {
                                    sum[c] += sample[c] * weight / 8.0;
                                }
                            }
                        }
                        // At the right edge the center repeats; `at` clamps to the same pixel.
                        let expected = reference(sum[0], sum[1], sum[2])[plane];
                        let off = (f64::from(*value) - expected).abs();
                        assert!(off <= 1.0, "{width}x{height} plane {plane} {cx},{cy}");
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_is_i420_with_interleaved_chroma() {
        for (width, height) in [(1, 1), (4, 2), (5, 3), (6, 5)] {
            let frame = bgra(width, height, 0, |x, y| [x as u8 * 40, y as u8 * 50, 99]);
            let rgba = frame.convert_to(Rgba8).unwrap();
            let i420 = frame.convert_to(I420).unwrap();
            let nv12 = rgba.convert_to(Nv12).unwrap();
            assert!(i420.rows(0).eq(nv12.rows(0)));
            let u: Vec<_> = i420.rows(1).flatten().collect();
            let v: Vec<_> = i420.rows(2).flatten().collect();
            let uv: Vec<_> = nv12.rows(1).flatten().collect();
            assert!(uv.iter().step_by(2).eq(&u) && uv.iter().skip(1).step_by(2).eq(&v));
        }
    }

    #[test]
    fn converting_into_a_reused_buffer_leaves_nothing_behind() {
        let frame = bgra(3, 3, 2, |x, _| [x as u8; 3]);
        for from in [Bgra8, Rgba8, Nv12, I420] {
            let frame = frame.convert_to(from).unwrap();
            for format in [Bgra8, Rgba8, Nv12, I420] {
                let mut dirty = vec![0xaa; 1000];
                let mut clean = Vec::new();
                frame.convert_into(format, &mut dirty).unwrap();
                frame.convert_into(format, &mut clean).unwrap();
                assert_eq!(dirty, clean, "{from:?} to {format:?}");
                assert!(VideoFrame::packed(3, 3, format, clean, T).is_ok());
            }
        }
    }

    #[test]
    fn packing_removes_padding_from_planar_formats() {
        let source: Vec<u8> = (0..30).collect();
        // 3x2 with a stride of 6: Y rows at 0 and 6, chroma row at 12.
        let frame = VideoFrame::new(3, 2, Nv12, 6, source, T).unwrap();
        let mut out = Vec::new();
        frame.convert_into(Nv12, &mut out).unwrap();
        assert_eq!(out, [0, 1, 2, 0, 6, 7, 8, 0, 12, 13, 14, 15]);
    }

    #[test]
    fn solid_colors_survive_yuv_and_back() {
        for color in [
            [0, 0, 0],
            [255, 255, 255],
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [47, 191, 113],
            [128, 128, 128],
        ] {
            let frame = bgra(5, 3, 3, |_, _| color);
            for yuv in [I420, Nv12] {
                let yuv = frame.convert_to(yuv).unwrap();
                let rgba = yuv.convert_to(Rgba8).unwrap();
                assert_eq!((rgba.stride(), rgba.pts()), (20, T));
                for pixel in rgba.data().chunks(4) {
                    for (value, expected) in pixel.iter().zip([color[0], color[1], color[2], 255]) {
                        assert!(value.abs_diff(expected) <= 2, "{color:?}: {pixel:?}");
                    }
                }
                let bgra = yuv.convert_to(Bgra8).unwrap();
                let swapped = rgba.convert_to(Bgra8).unwrap();
                assert_eq!(bgra.data(), swapped.data());
            }
        }
    }

    /// Converting to RGB against the definition, with padded planes and odd sizes.
    #[test]
    fn chroma_is_interpolated_from_where_it_is_sited() {
        for (width, height) in [(1, 1), (2, 2), (5, 3), (4, 5), (7, 6)] {
            let (stride, pad) = (width as usize + 3, 3);
            let half = stride.div_ceil(2);
            let len = I420.buffer_len(width, height, stride).unwrap();
            // Close enough to gray that nothing is clipped.
            let data: Vec<u8> = (0..len).map(|i| 110 + (i * 37 % 40) as u8).collect();
            let frame = VideoFrame::new(width, height, I420, stride, data.clone(), T).unwrap();
            let rgb = frame.convert_to(Rgba8).unwrap();
            let luma_len = stride * height as usize;
            let (cw, ch) = (width.div_ceil(2) as i64, height.div_ceil(2) as i64);
            let chroma = |plane: usize, x: i64, y: i64| {
                let (x, y) = (x.clamp(0, cw - 1) as usize, y.clamp(0, ch - 1) as usize);
                f64::from(data[luma_len + plane * half * ch as usize + y * half + x])
            };
            assert_eq!(pad, stride - width as usize);
            for y in 0..height as usize {
                for x in 0..width as usize {
                    // The position in chroma samples.
                    let (cx, cy) = (x as f64 / 2.0, (y as f64 - 0.5) / 2.0);
                    let (x0, y0) = (cx.floor(), cy.floor());
                    let (fx, fy) = (cx - x0, cy - y0);
                    let at = |plane, dx, dy| chroma(plane, x0 as i64 + dx, y0 as i64 + dy);
                    let sample = |p| {
                        (1.0 - fy) * ((1.0 - fx) * at(p, 0, 0) + fx * at(p, 1, 0))
                            + fy * ((1.0 - fx) * at(p, 0, 1) + fx * at(p, 1, 1))
                    };
                    let luma = (f64::from(data[y * stride + x]) - 16.0) * 255.0 / 219.0;
                    let [u, v] = [0, 1].map(|p| (sample(p) - 128.0) * 255.0 / 224.0);
                    let (r, b) = (luma + 1.5748 * v, luma + 1.8556 * u);
                    let g = (luma - 0.2126 * r - 0.0722 * b) / 0.7152;
                    let pixel = &rgb.data()[(y * width as usize + x) * 4..][..4];
                    for (value, expected) in pixel.iter().zip([r, g, b]) {
                        let off = (f64::from(*value) - expected).abs();
                        assert!(off <= 1.0, "{width}x{height} at {x},{y}: {pixel:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_and_i420_convert_without_loss() {
        for (width, height) in [(1, 1), (4, 2), (5, 3), (6, 5)] {
            for stride in [width as usize + 1, width as usize + 4] {
                let stride = stride.next_multiple_of(2);
                for (from, to) in [(I420, Nv12), (Nv12, I420)] {
                    let len = from.buffer_len(width, height, stride).unwrap();
                    let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
                    let frame = VideoFrame::new(width, height, from, stride, data, T).unwrap();
                    let other = frame.convert_to(to).unwrap();
                    assert!(other.rows(0).eq(frame.rows(0)));
                    let back = other.convert_to(from).unwrap();
                    for plane in 0..from.plane_count() {
                        assert!(back.rows(plane).eq(frame.rows(plane)), "{from:?} {plane}");
                    }
                    assert_eq!(
                        other.convert_to(Bgra8).unwrap(),
                        frame.convert_to(Bgra8).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn alpha_helpers_follow_the_contract() {
        let mut pixels = [255, 128, 0, 128, 9, 9, 9, 0, 1, 2, 3, 255, 200, 200];
        premultiply_alpha(&mut pixels);
        assert_eq!(
            pixels,
            [128, 64, 0, 128, 0, 0, 0, 0, 1, 2, 3, 255, 200, 200]
        );
        fill_alpha(&mut pixels);
        assert_eq!(
            pixels,
            [128, 64, 0, 255, 0, 0, 0, 255, 1, 2, 3, 255, 200, 200]
        );
    }

    #[test]
    fn the_media_clock_is_shared_and_monotonic() {
        let before = Instant::now();
        let first = MediaClock::now();
        let second = std::thread::spawn(MediaClock::now).join().unwrap();
        assert!(second >= first);
        // An instant from before the first use has its own time.
        let earlier = MediaClock::at(before);
        assert!(earlier <= first);
        let later = before + Duration::from_millis(250);
        assert_eq!(MediaClock::at(later) - earlier, Duration::from_millis(250));
        assert!(MediaClock::ago(Duration::from_millis(1)) < MediaClock::now());
        assert_eq!(MediaClock::ago(Duration::MAX), Duration::ZERO);
    }

    #[test]
    fn audio_chunks_are_whole_frames() {
        let stereo = AudioFormat::STEREO_48K;
        let chunk = AudioChunk::new(stereo, vec![0.0; 960], T).unwrap();
        assert_eq!(chunk.frames(), 480);
        assert_eq!(chunk.duration(), Duration::from_millis(10));
        assert_eq!(
            AudioChunk::new(stereo, vec![0.0; 3], T),
            Err(MediaError::PartialAudioFrame {
                samples: 3,
                channels: 2
            })
        );
        for bad in [AudioFormat::new(0, 2), AudioFormat::new(48_000, 0)] {
            assert!(AudioChunk::new(bad, vec![], T).is_err());
        }
        assert_eq!(AudioChunk::new(stereo, vec![], T).unwrap().frames(), 0);
    }

    #[test]
    fn audio_time_does_not_drift() {
        let cd = AudioFormat::new(44_100, 2);
        let day = 44_100 * 86_400;
        assert_eq!(cd.duration_of(day), Duration::from_secs(86_400));
        for frames in [0, 1, 441, 44_099, day + 1] {
            assert_eq!(cd.frames_in(cd.duration_of(frames)), frames);
        }
        assert_eq!(AudioFormat::new(0, 1).duration_of(5), Duration::ZERO);
    }

    #[test]
    fn sources_are_stored_in_snake_case() {
        let source = SourceInfo::new("discord:42", SourceKind::DiscordUserAudio, "Ann");
        let json = serde_json::to_value(&source).unwrap();
        assert_eq!(json["kind"], "discord_user_audio");
        assert_eq!(json["id"], "discord:42");
        assert_eq!(serde_json::from_value::<SourceInfo>(json).unwrap(), source);
        assert!(SourceKind::Mix.is_audio() && SourceKind::Text.is_visual());
        // The name in the files of older versions.
        let old: SourceKind = serde_json::from_str("\"soundpad\"").unwrap();
        assert_eq!(old, SourceKind::Soundboard);
        assert_eq!(serde_json::to_string(&old).unwrap(), "\"soundboard\"");
    }

    #[test]
    fn channels_are_bounded() {
        let (tx, _rx) = video_channel();
        assert_eq!(tx.capacity(), Some(VIDEO_CAPACITY));
        let (tx, _rx) = audio_channel();
        assert_eq!(tx.capacity(), Some(AUDIO_CAPACITY));
    }
}
