//! Measures what leaving out unchanged frames saves, on a made-up screen with nothing but a clock.
//!
//! The screen has panels with something like text, and a small field that changes once a second. It is
//! recorded through the whole recorder with the real ffmpeg, first with every frame and then without those
//! that change nothing. Printed are the size of the file, its frames and key frames, and the time that all
//! processors spent on it: this program with the made-up screen in it, and ffmpeg. No portal, no window.
//!
//! ```sh
//! cargo run --release -p deck-recorder --example still_screen -- --encoder software --codec h264
//! ```
//!
//! | Option | Default | |
//! |---|---|---|
//! | `--size` | `2560x1440` | |
//! | `--fps` | `60` | of the recording |
//! | `--seconds` | `60` | |
//! | `--codec` | `h264` | or `hevc`, `av1` |
//! | `--encoder` | `auto` | or `nvenc`, `vaapi`, `software`, ... |
//! | `--resend` | off | the screen sends every frame, whether or not it is new, as an X11 screen does |
//! | `--moving` | off | something large moves all the time |

use deck_core::media::{MediaClock, PixelFormat, SourceId, VideoFrame, lossy_channel};
use deck_core::paths::Paths;
use deck_recorder::*;
use std::error::Error;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Options {
    size: (u32, u32),
    fps: u32,
    seconds: u64,
    codec: VideoCodec,
    encoder: EncoderPreference,
    resend: bool,
    moving: bool,
}

fn options() -> Result<Options, Box<dyn Error>> {
    let mut options = Options {
        size: (2560, 1440),
        fps: 60,
        seconds: 60,
        codec: VideoCodec::H264,
        encoder: EncoderPreference::Auto,
        resend: false,
        moving: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let mut value = || args.next().ok_or(format!("{name} needs a value"));
        let named = |text: String| serde_json::Value::String(text);
        match name.as_str() {
            "--size" => {
                let text = value()?;
                let (width, height) = text.split_once('x').ok_or("a size is like 1920x1080")?;
                options.size = (width.parse()?, height.parse()?);
            }
            "--fps" => options.fps = value()?.parse()?,
            "--seconds" => options.seconds = value()?.parse()?,
            "--codec" => options.codec = serde_json::from_value(named(value()?))?,
            "--encoder" => options.encoder = serde_json::from_value(named(value()?))?,
            "--resend" => options.resend = true,
            "--moving" => options.moving = true,
            other => return Err(format!("{other} is not an option").into()),
        }
    }
    Ok(options)
}

/// Numbers that look like chance and are the same every time.
struct Chance(u32);

impl Chance {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as usize % below
    }
}

fn fill(screen: &mut [u8], width: usize, area: [usize; 4], color: [u8; 3]) {
    let [left, top, across, down] = area;
    let [red, green, blue] = color;
    for row in screen.chunks_exact_mut(width * 4).skip(top).take(down) {
        for pixel in row[left * 4..(left + across).min(width) * 4]
            .as_chunks_mut::<4>()
            .0
        {
            *pixel = [blue, green, red, 255];
        }
    }
}

/// A gradient with two panels full of small strokes.
fn desktop(width: usize, height: usize) -> Vec<u8> {
    let mut screen = vec![255; width * height * 4];
    for (y, row) in screen.chunks_exact_mut(width * 4).enumerate() {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [
                (90 + 80 * y / height) as u8,
                (40 + 60 * x / width) as u8,
                60,
                255,
            ];
        }
    }
    let mut chance = Chance(7);
    for left in [width / 40, width / 2] {
        let panel = [left, height / 20, width * 9 / 20, height * 17 / 20];
        fill(&mut screen, width, panel, [28, 30, 36]);
        for line in 0..(panel[3] - 40) / 24 {
            let light = 130 + chance.next(120) as u8;
            let mut x = left + 20;
            let end = left + 20 + chance.next(panel[2] - 60);
            while x < end {
                // A letter: an upright and a level stroke somewhere in a box of 9 by 14.
                let y = panel[1] + 20 + line * 24;
                fill(
                    &mut screen,
                    width,
                    [x + chance.next(7), y, 2, 14],
                    [light; 3],
                );
                fill(
                    &mut screen,
                    width,
                    [x, y + chance.next(12), 8, 2],
                    [light; 3],
                );
                x += if chance.next(6) == 0 { 20 } else { 10 };
            }
        }
    }
    screen
}

struct Screen(Options);

impl SourceProvider for Screen {
    fn open_video(&self, _: &SourceSpec) -> Result<VideoStream, SourceError> {
        let Options {
            size,
            fps,
            resend,
            moving,
            ..
        } = self.0;
        let (width, height) = (size.0 as usize, size.1 as usize);
        let (tx, rx) = lossy_channel(1);
        std::thread::spawn(move || {
            let mut screen = desktop(width, height);
            let start = MediaClock::now();
            let interval = Duration::from_secs(1) / fps;
            for n in 0u32.. {
                let due = start + interval * n;
                std::thread::sleep(due.saturating_sub(MediaClock::now()));
                let is_new = n % fps == 0;
                if is_new {
                    // The clock: eight digits of seven strokes each, of which some are lit.
                    let mut chance = Chance(n + 1);
                    let clock = [width - 160, height - 36, 160, 36];
                    fill(&mut screen, width, clock, [20, 20, 20]);
                    for digit in 0..8 {
                        for stroke in 0..4 {
                            let at = [width - 150 + digit * 18, height - 28 + stroke * 6, 12, 2];
                            let light = 80 + 170 * chance.next(2) as u8;
                            fill(&mut screen, width, at, [light; 3]);
                        }
                    }
                }
                if moving {
                    let x = n as usize * 8 % (width / 2);
                    fill(
                        &mut screen,
                        width,
                        [0, height / 3, width, height / 3],
                        [40, 44, 52],
                    );
                    let at = [x, height / 3, width / 3, height / 3];
                    fill(&mut screen, width, at, [200, 120, 40]);
                }
                if !(is_new || resend || moving) {
                    continue;
                }
                let data = screen.clone();
                let frame = VideoFrame::packed(size.0, size.1, PixelFormat::Bgra8, data, due);
                if frame.is_ok_and(|frame| tx.send(frame).is_err()) {
                    return;
                }
            }
        });
        Ok(VideoStream::new(rx))
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        Err(SourceError::NotFound(id.to_string()))
    }
}

/// The processor time of this program, and of those it has started that have ended, in seconds.
#[cfg(target_os = "linux")]
fn processor_time() -> Option<(f64, f64)> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let fields: Vec<_> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    // In hundredths of a second, on every architecture that is in use.
    let time = |n: usize| Some(fields.get(n)?.parse::<f64>().ok()? / 100.0);
    Some((time(11)? + time(12)?, time(13)? + time(14)?))
}

/// Not measured on other systems.
#[cfg(not(target_os = "linux"))]
fn processor_time() -> Option<(f64, f64)> {
    None
}

fn packets(file: &Path) -> Result<String, Box<dyn Error>> {
    let entries = "packet=size,flags:format=duration";
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", entries, "-of", "csv=p=0"])
        .arg(file)
        .output()?;
    let text = String::from_utf8(output.stdout)?;
    let sizes = text.lines().filter_map(|line| line.split_once(','));
    let sizes: Vec<(u64, bool)> = sizes
        .filter_map(|(size, flags)| Some((size.parse().ok()?, flags.starts_with('K'))))
        .collect();
    let keys = sizes.iter().filter(|packet| packet.1);
    let length = text.lines().last().unwrap_or_default().to_owned();
    Ok(format!(
        "{} frames, {} of them key frames with {} KiB, {length} s",
        sizes.len(),
        keys.clone().count(),
        keys.map(|packet| packet.0).sum::<u64>() >> 10
    ))
}

fn record(options: &Options, skips: bool) -> Result<(), Box<dyn Error>> {
    let name = format!("still-screen-{}-{skips}", std::process::id());
    let root = std::env::temp_dir().join(name);
    let settings = RecorderSettings {
        output_dir: root.join("recordings").display().to_string(),
        codec: options.codec,
        encoder: options.encoder,
        min_free_gb: 0.1,
        ..RecorderSettings::default()
    };
    let provider = Arc::new(Screen(options.clone()));
    let recorder = Recorder::start(&Paths::with_root(&root), settings, provider)?;
    let handle = recorder.handle();
    let source = SourceSpec::Display { id: "clock".into() };
    let mut setup = RecordingSetup {
        mode: RecorderMode::Split,
        call: CallRule::NOBODY,
        ..RecordingSetup::default()
    };
    setup.split.fps = FrameRate::whole(options.fps);
    setup.split.sources = vec![IsoSource::video("Clock", source.clone())];
    setup.set_skips_unchanged(&source, skips);
    handle.set_setup(setup);
    // Trying the encoders is not part of it.
    handle.encoders(options.codec).wait()?;
    handle.start(StartOptions::default()).wait()?;
    let (before, begun) = (processor_time(), Instant::now());
    std::thread::sleep(Duration::from_secs(options.seconds));
    let state = handle.state();
    let saved = handle.stop().wait()?;
    let took = begun.elapsed().as_secs_f64();
    let manifest = Manifest::load(&saved.folder)?;
    let track = manifest.tracks.first().ok_or("nothing was recorded")?;
    let file = saved.folder.join(&track.file);
    println!(
        "{}, {}: {} KiB, {}, {} frames lost",
        state.encoder.unwrap_or_default(),
        if skips { "only changes" } else { "every frame" },
        file.metadata()?.len() >> 10,
        packets(&file)?,
        state.dropped_frames
    );
    if let Some((before, after)) = before.zip(processor_time()) {
        println!(
            "  processor time: {:.1} s here and {:.1} s in ffmpeg, during {took:.0} s",
            after.0 - before.0,
            after.1 - before.1
        );
    }
    drop((handle, recorder));
    std::fs::remove_dir_all(&root)?;
    Ok(())
}

/// How long it takes to find out that two pictures of this size are the same.
fn compare(size: (u32, u32)) {
    let bytes = size.0 as usize * size.1 as usize * 4;
    let (a, b) = (vec![90u8; bytes], vec![90u8; bytes]);
    let begun = Instant::now();
    let same = (0..100).filter(|_| std::hint::black_box(&a) == std::hint::black_box(&b));
    let count = same.count() as f64;
    let each = begun.elapsed().as_secs_f64() * 1e3 / count;
    println!("comparing two equal pictures: {each:.2} ms");
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = options()?;
    println!(
        "{}x{} at {} fps for {} s, {} build",
        options.size.0,
        options.size.1,
        options.fps,
        options.seconds,
        if cfg!(debug_assertions) {
            "development"
        } else {
            "release"
        }
    );
    compare(options.size);
    record(&options, false)?;
    record(&options, true)
}
