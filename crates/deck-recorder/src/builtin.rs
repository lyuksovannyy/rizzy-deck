//! The sources that need no capture device: images, colors, text, and test signals.
//!
//! [`BuiltinSources`] answers for these and passes everything else on to the application's provider.
//! The audio sources are named `test:tone:<hertz>`, a steady sine, and `test:beep`, a 1 kHz tone in
//! the first 100 ms of every second of the media clock, exactly while [`TestPattern::Flash`] is
//! white.

use crate::error::SourceError;
use crate::pacing::{Clock, FrameRate, Pacer, SystemClock};
use crate::scene::{SourceSpec, TestPattern, TextAlign, TextSource};
use crate::source::{AudioStream, SourceProvider, VideoStream, send_audio, send_video};
use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, Style, SwashCache, Weight,
    Wrap,
};
use deck_core::color::Rgb;
use deck_core::media::{
    AudioChunk, AudioFormat, MediaClock, PixelFormat, SourceId, VideoFrame, premultiply_alpha,
    video_channel,
};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder as _};
use parking_lot::Mutex;
use std::path::Path;
use std::sync::LazyLock;
use std::thread;
use std::time::Duration;

/// How long the flash and the beep last at the start of every second.
const PULSE: Duration = Duration::from_millis(100);
/// Larger images are scaled down when they are loaded.
const MAX_IMAGE_SIDE: u32 = 8192;

/// The fonts of the system and the letters that were drawn. Looking for them takes a while and much memory, so
/// they are kept.
static FONTS: LazyLock<Mutex<(FontSystem, SwashCache)>> =
    LazyLock::new(|| Mutex::new((FontSystem::new(), SwashCache::new())));

/// The names of the font families that a [`TextSource`] can have, in order. The first time it blocks while the
/// fonts of the system are looked for, which can take a second.
pub fn font_families() -> Vec<String> {
    let fonts = FONTS.lock();
    let faces = fonts.0.db().faces();
    let mut names: Vec<String> = faces
        .filter_map(|face| Some(face.families.first()?.0.clone()))
        // macOS hides the fonts of its own windows like this.
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    names.dedup();
    names
}

/// Opens images, colors, text and test signals itself and everything else through `P`.
#[derive(Debug, Clone, Default)]
pub struct BuiltinSources<P> {
    others: P,
}

impl<P> BuiltinSources<P> {
    /// Passes what is not built in on to `others`.
    pub const fn new(others: P) -> Self {
        Self { others }
    }
}

impl<P: SourceProvider> SourceProvider for BuiltinSources<P> {
    fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError> {
        match spec {
            SourceSpec::Image { path } => load_image(path).map(VideoStream::still),
            SourceSpec::Color { color } => solid(*color).map(VideoStream::still),
            SourceSpec::Text(text) => draw_text(text).map(VideoStream::still),
            SourceSpec::TestPattern {
                pattern,
                width,
                height,
                fps,
            } => test_pattern(*pattern, *width, *height, *fps),
            _ => self.others.open_video(spec),
        }
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        let Some(signal) = id.as_str().strip_prefix("test:") else {
            return self.others.open_audio(id);
        };
        let unknown = || SourceError::NotFound(id.to_string());
        if signal == "beep" {
            return test_signal(1000.0, true);
        }
        let hertz = signal.strip_prefix("tone:").ok_or_else(unknown)?;
        let hertz: f64 = hertz.parse().map_err(|_| unknown())?;
        if !(20.0..=20_000.0).contains(&hertz) {
            return Err(unknown());
        }
        test_signal(hertz, false)
    }
}

fn frame(
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    pts: Duration,
) -> Result<VideoFrame, SourceError> {
    VideoFrame::packed(width, height, PixelFormat::Bgra8, pixels, pts)
        .map_err(|error| SourceError::Failed(error.to_string()))
}

pub(crate) fn solid(Rgb { r, g, b }: Rgb) -> Result<VideoFrame, SourceError> {
    frame(2, 2, [b, g, r, 255].repeat(4), Duration::ZERO)
}

fn load_image(path: &Path) -> Result<VideoFrame, SourceError> {
    if !path.exists() {
        return Err(SourceError::NotFound(path.display().to_string()));
    }
    let failed =
        |error: String| SourceError::Failed(format!("cannot open {}: {error}", path.display()));
    let reader = image::ImageReader::open(path)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|error| failed(error.to_string()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| failed(error.to_string()))?;
    // Only `ImageReader::decode` looks at this itself.
    image::Limits::default()
        .reserve(decoder.total_bytes())
        .map_err(|error| failed(error.to_string()))?;
    // A photo from a phone says how it is to be turned.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image =
        DynamicImage::from_decoder(decoder).map_err(|error| failed(error.to_string()))?;
    image.apply_orientation(orientation);
    if image.width().max(image.height()) > MAX_IMAGE_SIDE {
        let filter = image::imageops::FilterType::Triangle;
        image = image.resize(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE, filter);
    }
    let image = image.into_rgba8();
    let (width, height) = image.dimensions();
    let mut pixels = image.into_raw();
    premultiply_alpha(&mut pixels);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    frame(width, height, pixels, Duration::ZERO)
}

/// The size with which a text is drawn, whatever it asks for.
pub(crate) fn letter_size(size: u32) -> u32 {
    size.clamp(4, 1000)
}

/// The empty pixels on each side of a drawn text: italic letters and accents reach beyond the box of their line.
pub(crate) fn text_margin(size: u32) -> u32 {
    (letter_size(size) as f32 * 0.15).ceil() as u32
}

/// The lines of a text with letters of this size, and how much room they take, or as much as they may have.
fn laid_out(source: &TextSource, size: f32, fonts: &mut FontSystem) -> Option<(Buffer, f32, f32)> {
    if fonts.db().is_empty() {
        // Shaping panics without any.
        return None;
    }
    let mut whole = Buffer::new(fonts, Metrics::relative(size, 1.25));
    let mut buffer = whole.borrow_with(fonts);
    let family = match source.font.trim() {
        "" => Family::SansSerif,
        name => Family::Name(name),
    };
    let attrs = Attrs::new()
        .family(family)
        .weight(if source.bold {
            Weight::BOLD
        } else {
            Weight::NORMAL
        })
        .style(if source.italic {
            Style::Italic
        } else {
            Style::Normal
        });
    let align = match source.align {
        TextAlign::Left => Align::Left,
        TextAlign::Center => Align::Center,
        TextAlign::Right => Align::Right,
    };
    let limit = match source.wrap_width {
        0 => None,
        width => Some(width.min(MAX_IMAGE_SIDE) as f32),
    };
    buffer.set_wrap(if limit.is_some() {
        Wrap::WordOrGlyph
    } else {
        Wrap::None
    });
    buffer.set_size(limit, None);
    buffer.set_text(&source.text, &attrs, Shaping::Advanced, Some(align));
    buffer.shape_until_scroll(false);
    let longest = |buffer: &mut cosmic_text::BorrowedWithFontSystem<'_, Buffer>| {
        let lines = buffer.layout_runs();
        lines.fold(0.0f32, |width, line| width.max(line.line_w))
    };
    let width = longest(&mut buffer).ceil().max(1.0);
    // Lines are aligned within the width of the buffer, which has to be known for that.
    buffer.set_size(Some(limit.unwrap_or(width + 1.0)), None);
    buffer.shape_until_scroll(false);
    let bottom = |line: cosmic_text::LayoutRun<'_>| line.line_top + line.line_height;
    let height = buffer.layout_runs().map(bottom).fold(1.0f32, f32::max);
    Some((whole, limit.unwrap_or(width + 1.0), height))
}

/// How much room a text takes with letters of this size, which is what counts here and not the one of `source`. Blocks
/// for a second the first time, while the fonts of the system are looked for. `None` if there is no font.
pub fn letters_room(source: &TextSource, size: f32) -> Option<(f32, f32)> {
    let mut fonts = FONTS.lock();
    let (_, width, height) = laid_out(source, size, &mut fonts.0)?;
    Some((width, height))
}

/// Draws the letters of a text in this size, the whole of which takes [this much room](letters_room). `put` gets every
/// pixel, counted from the upper left corner of the room, with its color and how much of it there is. Some are a little
/// outside. False if there is no font.
pub fn draw_letters(
    source: &TextSource,
    size: f32,
    mut put: impl FnMut(i32, i32, [u8; 4]),
) -> bool {
    let mut fonts = FONTS.lock();
    let Some((mut buffer, ..)) = laid_out(source, size, &mut fonts.0) else {
        return false;
    };
    let Rgb { r, g, b } = source.color;
    // The usual one keeps every letter in every size there ever was, and sizes change while they are dragged.
    let mut glyphs = SwashCache::new();
    let color = Color::rgb(r, g, b);
    buffer.draw(&mut fonts.0, &mut glyphs, color, |x, y, w, h, color| {
        for y in y..y + h as i32 {
            for x in x..x + w as i32 {
                put(x, y, [color.r(), color.g(), color.b(), color.a()]);
            }
        }
    });
    true
}

/// Draws text on a transparent picture just large enough for it, or as wide as its lines may be.
pub(crate) fn draw_text(source: &TextSource) -> Result<VideoFrame, SourceError> {
    let mut fonts = FONTS.lock();
    let (fonts, glyphs) = &mut *fonts;
    let size = letter_size(source.size) as f32;
    let Some((mut buffer, width, height)) = laid_out(source, size, fonts) else {
        return Err(SourceError::Failed("no font is installed".to_owned()));
    };
    let margin = text_margin(source.size) as i32;
    let most = MAX_IMAGE_SIDE as f32;
    let width = width.ceil().min(most + 1.0) as i32 + 2 * margin;
    let height = height.ceil().min(most) as i32 + 2 * margin;

    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let Rgb { r, g, b } = source.color;
    buffer.draw(fonts, glyphs, Color::rgb(r, g, b), |x, y, w, h, color| {
        let alpha = u16::from(color.a());
        let ink = [color.b(), color.g(), color.r(), 255]
            .map(|value| ((u16::from(value) * alpha + 127) / 255) as u8);
        for y in (y + margin).max(0)..(y + margin + h as i32).min(height) {
            for x in (x + margin).max(0)..(x + margin + w as i32).min(width) {
                let at = (y * width + x) as usize * 4;
                for (pixel, ink) in pixels[at..at + 4].iter_mut().zip(ink) {
                    let below = u16::from(*pixel) * (255 - alpha) / 255;
                    *pixel = (below + u16::from(ink)).min(255) as u8;
                }
            }
        }
    });
    frame(width as u32, height as u32, pixels, Duration::ZERO)
}

/// Whether the flash is on at a time of the media clock.
fn is_pulse(time: Duration) -> bool {
    Duration::from_nanos(time.subsec_nanos().into()) < PULSE
}

fn test_pattern(
    pattern: TestPattern,
    width: u32,
    height: u32,
    fps: FrameRate,
) -> Result<VideoStream, SourceError> {
    let limit = 1..=MAX_IMAGE_SIDE;
    if !limit.contains(&width) || !limit.contains(&height) {
        return Err(SourceError::Failed(format!(
            "{width}x{height} is not a possible size"
        )));
    }
    let (tx, rx) = video_channel();
    let bars = draw_bars(width, height);
    let plain = |value: u8| {
        let mut pixels = vec![value; width as usize * height as usize * 4];
        deck_core::media::fill_alpha(&mut pixels);
        bytes::Bytes::from(pixels)
    };
    let (black, white) = match pattern {
        TestPattern::Flash => (plain(0), plain(255)),
        TestPattern::Bars => Default::default(),
    };
    let run = move || {
        // Frames start at whole multiples of the interval of the clock, so that a flash always
        // begins with a frame.
        let now = MediaClock::now();
        let origin = Duration::from_secs(now.as_secs());
        let mut pacer = Pacer::new(fps, origin);
        pacer.poll(now);
        loop {
            let tick = pacer.wait(&SystemClock, Duration::ZERO);
            let made = match pattern {
                TestPattern::Bars => {
                    let mut pixels = bars.clone();
                    draw_line(&mut pixels, width, tick.index);
                    frame(width, height, pixels, tick.due)
                }
                TestPattern::Flash => {
                    let data = if is_pulse(tick.due) { &white } else { &black };
                    VideoFrame::packed(width, height, PixelFormat::Bgra8, data.clone(), tick.due)
                        .map_err(|error| SourceError::Failed(error.to_string()))
                }
            };
            if !made.is_ok_and(|made| send_video(&tx, made)) {
                return;
            }
        }
    };
    spawn("deck-test-video", run)?;
    Ok(VideoStream {
        size: Some((width, height)),
        ..VideoStream::new(rx)
    })
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> Result<(), SourceError> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map(drop)
        .map_err(|error| SourceError::Failed(format!("cannot start a thread: {error}")))
}

/// Eight vertical bars over a gray ramp.
fn draw_bars(width: u32, height: u32) -> Vec<u8> {
    const BARS: [[u8; 3]; 8] = [
        [235, 235, 235],
        [16, 235, 235],
        [235, 235, 16],
        [16, 235, 16],
        [235, 16, 235],
        [16, 16, 235],
        [235, 16, 16],
        [16, 16, 16],
    ];
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let [b, g, r] = if y < height - height / 5 {
                BARS[(x as usize * 8 / width as usize).min(7)]
            } else {
                [(u64::from(x) * 255 / u64::from(width)) as u8; 3]
            };
            pixels.extend_from_slice(&[b, g, r, 255]);
        }
    }
    pixels
}

/// A white line that moves by one hundredth of the width per frame.
fn draw_line(pixels: &mut [u8], width: u32, index: u64) {
    let width = width as usize;
    let at = (index % 100) as usize * width / 100;
    let thick = (width / 200).max(1);
    for row in pixels.chunks_exact_mut(width * 4) {
        let end = (at + thick).min(width);
        row[at * 4..end * 4].fill(255);
    }
}

/// A sine in chunks of 10 ms, a function of the media clock alone.
fn test_signal(hertz: f64, pulsed: bool) -> Result<AudioStream, SourceError> {
    const FORMAT: AudioFormat = AudioFormat::STEREO_48K;
    const CHUNK: u64 = 480;
    /// In chunks: as many as fit in the channel.
    const LONGEST_STALL: u64 = 50;
    let (tx, stream) = AudioStream::channel();
    let run = move || {
        let rate = u64::from(FORMAT.sample_rate);
        let chunks = FrameRate::whole(100);
        let mut index = chunks.index_at(MediaClock::now());
        loop {
            // A chunk is complete when the next one begins. After a stall, all that is missing
            // follows at once, like from a sound card.
            SystemClock.sleep_until(chunks.time_of(index + 1));
            index = index.max(
                chunks
                    .index_at(MediaClock::now())
                    .saturating_sub(LONGEST_STALL),
            );
            let samples: Vec<f32> = (index * CHUNK..(index + 1) * CHUNK)
                .flat_map(|n| {
                    let second = n as f64 / rate as f64;
                    let loud = !pulsed
                        || is_pulse(Duration::from_secs_f64((n % rate) as f64 / rate as f64));
                    let value = (second * hertz).fract() * std::f64::consts::TAU;
                    [if loud { value.sin() as f32 * 0.25 } else { 0.0 }; 2]
                })
                .collect();
            let Ok(chunk) = AudioChunk::new(FORMAT, samples, chunks.time_of(index)) else {
                return;
            };
            if !send_audio(&tx, chunk) {
                return;
            }
            index += 1;
        }
    };
    spawn("deck-test-audio", run)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::NoSources;

    fn open(spec: &SourceSpec) -> Result<VideoFrame, SourceError> {
        let stream = BuiltinSources::new(NoSources).open_video(spec)?;
        Ok(stream.frames.recv_timeout(Duration::from_secs(5)).unwrap())
    }

    #[test]
    fn images_are_premultiplied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        image::RgbaImage::from_pixel(3, 2, image::Rgba([200, 100, 0, 128]))
            .save(&path)
            .unwrap();
        let frame = open(&SourceSpec::Image { path }).unwrap();
        assert_eq!((frame.width(), frame.height()), (3, 2));
        assert_eq!(frame.data()[..4], [0, 50, 100, 128]);

        let missing = SourceSpec::Image {
            path: dir.path().join("b.png"),
        };
        assert!(matches!(open(&missing), Err(SourceError::NotFound(_))));
        let broken = dir.path().join("c.png");
        std::fs::write(&broken, "no picture").unwrap();
        let broken = SourceSpec::Image { path: broken };
        assert!(matches!(open(&broken), Err(SourceError::Failed(_))));
    }

    #[test]
    fn photos_are_upright() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        image::RgbImage::new(6, 2).save(&path).unwrap();
        let mut photo = std::fs::read(&path).unwrap();
        // A note that it is to be turned to the right.
        let note = b"\xff\xe1\0\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        photo.splice(2..2, *note);
        std::fs::write(&path, photo).unwrap();
        let frame = open(&SourceSpec::Image { path }).unwrap();
        assert_eq!((frame.width(), frame.height()), (2, 6));
    }

    #[test]
    #[ignore = "needs a font on the system"]
    fn letters_take_the_room_that_was_said() {
        let source = TextSource {
            text: "Hello\nyou".to_owned(),
            color: Rgb::new(1, 2, 3),
            ..TextSource::default()
        };
        let (width, height) = letters_room(&source, 50.0).unwrap();
        let (mut right, mut bottom) = (0, 0);
        assert!(draw_letters(&source, 50.0, |x, y, [r, g, b, alpha]| {
            if alpha > 100 {
                assert_eq!([r, g, b], [1, 2, 3]);
                (right, bottom) = (right.max(x), bottom.max(y));
            }
        }));
        assert!(
            (width * 0.8..width).contains(&(right as f32)),
            "{right} of {width}"
        );
        assert!(
            (height * 0.6..height).contains(&(bottom as f32)),
            "{bottom} of {height}"
        );
        // Twice as large takes twice as much.
        let (wide, high) = letters_room(&source, 100.0).unwrap();
        assert!((wide - 2.0 * width).abs() < 4.0 && (high - 2.0 * height).abs() < 1.0);
    }

    #[test]
    #[ignore = "needs a font on the system"]
    fn text_is_drawn_in_its_color() {
        let text = |text: &str, wrap_width| {
            open(&SourceSpec::Text(TextSource {
                text: text.into(),
                color: Rgb::new(255, 0, 0),
                size: 40,
                wrap_width,
                ..TextSource::default()
            }))
            .unwrap()
        };
        let one = text("Hello", 0);
        let ink = one.data().as_chunks::<4>().0.iter().filter(|p| p[3] > 200);
        let ink: Vec<_> = ink.collect();
        assert!(ink.len() > 100, "{}", ink.len());
        assert!(ink.iter().all(|p| p[2] > 190 && p[1] == 0));
        assert!(text("Hello\nworld", 0).height() > one.height() + 40);
        assert!(text("Hello Hello Hello Hello", 150).height() > one.height() + 40);
        assert!(text("", 0).width() >= 1);
    }

    #[test]
    fn test_sources_follow_the_clock() {
        let sources = BuiltinSources::new(NoSources);
        let spec = SourceSpec::TestPattern {
            pattern: TestPattern::Flash,
            width: 16,
            height: 16,
            fps: FrameRate::FPS_30,
        };
        let video = sources.open_video(&spec).unwrap();
        let audio = sources.open_audio(&"test:beep".into()).unwrap();
        for _ in 0..5 {
            let frame = video.frames.recv().unwrap();
            assert_eq!(frame.data()[0] == 255, is_pulse(frame.pts()));
            let chunk = audio.chunks.recv().unwrap();
            assert_eq!(chunk.frames(), 480);
            let loud = chunk.samples().iter().any(|s| s.abs() > 0.1);
            assert_eq!(loud, is_pulse(chunk.pts()));
        }
        for wrong in ["test:tone:x", "test:tone:1", "test:what", "mic"] {
            assert!(sources.open_audio(&wrong.into()).is_err(), "{wrong}");
        }
    }
}
