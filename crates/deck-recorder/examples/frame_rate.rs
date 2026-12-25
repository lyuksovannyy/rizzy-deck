//! Measures whether a recording has the frame rate that was asked for.
//!
//! A made-up screen shows a moving picture with the number of the frame in black and white fields.
//! It is recorded through the whole recorder with the real ffmpeg, as the scene or as a source with
//! a file of its own, and then the numbers are read back out of the file. So this counts what a
//! viewer sees: frames that are missing, shown twice, or were skipped. No portal, no dialog, no
//! window.
//!
//! ```sh
//! cargo run --release -p deck-recorder --example frame_rate
//! cargo run --release -p deck-recorder --example frame_rate -- --fps 120 --encoder software
//! ```
//!
//! | Option | Default | |
//! |---|---|---|
//! | `--size` | `3440x1440` | the made-up screen |
//! | `--canvas` | `1920x1080` | the scene |
//! | `--fps` | `60` | of the scene |
//! | `--source-fps` | that of the scene | of the screen |
//! | `--seconds` | `10` | |
//! | `--codec` | `h264` | or `hevc`, `av1` |
//! | `--encoder` | `auto` | or `nvenc`, `software`, ... |
//! | `--split` | off | record the screen by itself, in its own size, instead of the scene |
//! | `--sources` | `1` | that many screens at once, with `--split` |
//! | `--preview` | off | with a preview like the one of the Recorder page |
//! | `--no-capture` | off | leave out the copy that a screen capture makes of every frame |
//! | `--out` | a folder that is deleted | |

use bytes::Bytes;
use deck_core::media::{MediaClock, PixelFormat, SourceId, VideoFrame, fill_alpha, lossy_channel};
use deck_core::paths::Paths;
use deck_recorder::*;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The number is shown in this many fields in a row at the top of the picture.
const BITS: u32 = 16;

struct Options {
    size: (u32, u32),
    canvas: (u32, u32),
    fps: u32,
    source_fps: Option<u32>,
    seconds: u64,
    codec: VideoCodec,
    encoder: EncoderPreference,
    split: bool,
    sources: u32,
    preview: bool,
    capture: bool,
    out: Option<PathBuf>,
}

fn options() -> Result<Options, Box<dyn Error>> {
    let mut options = Options {
        size: (3440, 1440),
        canvas: (1920, 1080),
        fps: 60,
        source_fps: None,
        seconds: 10,
        codec: VideoCodec::H264,
        encoder: EncoderPreference::Auto,
        split: false,
        sources: 1,
        preview: false,
        capture: true,
        out: None,
    };
    let size = |text: String| -> Result<(u32, u32), Box<dyn Error>> {
        let (width, height) = text.split_once('x').ok_or("a size is like 1920x1080")?;
        Ok((width.parse()?, height.parse()?))
    };
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let mut value = || args.next().ok_or(format!("{name} needs a value"));
        let named = |text: String| serde_json::Value::String(text);
        match name.as_str() {
            "--size" => options.size = size(value()?)?,
            "--canvas" => options.canvas = size(value()?)?,
            "--fps" => options.fps = value()?.parse()?,
            "--source-fps" => options.source_fps = Some(value()?.parse()?),
            "--seconds" => options.seconds = value()?.parse()?,
            "--codec" => options.codec = serde_json::from_value(named(value()?))?,
            "--encoder" => options.encoder = serde_json::from_value(named(value()?))?,
            "--split" => options.split = true,
            "--sources" => options.sources = value()?.parse()?,
            "--preview" => options.preview = true,
            "--no-capture" => options.capture = false,
            "--out" => options.out = Some(value()?.into()),
            other => return Err(format!("{other} is not an option").into()),
        }
    }
    Ok(options)
}

/// Where the field of a bit is, in pixels of a picture of this size. The fields fill the whole width
/// and a tenth of the height.
fn field(bit: u32, (width, height): (u32, u32)) -> (usize, usize, usize) {
    let left = |bit: u32| (u64::from(width) * u64::from(bit) / u64::from(BITS)) as usize;
    (left(bit), left(bit + 1), height as usize / 10)
}

/// A screen on which something always moves.
struct Screen {
    size: (u32, u32),
    fps: u32,
    capture: bool,
    made: Arc<AtomicU64>,
    late: Arc<AtomicU64>,
}

impl SourceProvider for Screen {
    fn open_video(&self, _: &SourceSpec) -> Result<VideoStream, SourceError> {
        // Like that of a capture stream.
        let (tx, rx) = lossy_channel(1);
        let (size, capture) = (self.size, self.capture);
        let (width, height) = (size.0 as usize, size.1 as usize);
        let interval = Duration::from_secs(1) / self.fps;
        let (made, late) = (self.made.clone(), self.late.clone());
        // Two screens high, so that every frame is a copy from another place.
        let mut seed = 1u32;
        let blocks: Vec<[u8; 4]> = (0..256)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                seed.to_le_bytes()
            })
            .collect();
        let pattern: Vec<u8> = (0..height * 2)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| blocks[(x / 40 * 7 + y / 40 * 13) % blocks.len()])
            .collect();
        std::thread::spawn(move || {
            // The pictures of the compositor, which its clients only see for a moment.
            let mut screen = vec![0u8; width * height * 4];
            let mut spare: Vec<Bytes> = Vec::new();
            let start = MediaClock::now();
            let mut n = 0u32;
            loop {
                let due = start + interval * n;
                let now = MediaClock::now();
                std::thread::sleep(due.saturating_sub(now));
                if now > due + interval {
                    // A screen does not wait.
                    let behind = (now - due).as_nanos() / interval.as_nanos();
                    late.fetch_add(behind as u64, Ordering::Relaxed);
                    n += behind as u32;
                    continue;
                }
                let from = (n as usize * 6 % height) * width * 4;
                screen.copy_from_slice(&pattern[from..][..width * height * 4]);
                for bit in 0..BITS {
                    let (left, right, bottom) = field(bit, size);
                    let value = if n >> bit & 1 == 1 { 235 } else { 16 };
                    for row in screen.chunks_exact_mut(width * 4).take(bottom) {
                        row[left * 4..right * 4].fill(value);
                    }
                }
                // Reuses a buffer that nobody holds any more, as captures do.
                let free = spare.iter().position(Bytes::is_unique);
                let mut buffer = match free.map(|at| spare.swap_remove(at).try_into_mut()) {
                    Some(Ok(buffer)) => buffer,
                    _ => bytes::BytesMut::zeroed(screen.len()),
                };
                buffer.copy_from_slice(&screen);
                if capture {
                    fill_alpha(&mut buffer);
                }
                let data = buffer.freeze();
                spare.push(data.clone());
                let frame = VideoFrame::packed(size.0, size.1, PixelFormat::Bgra8, data, due);
                if frame.is_ok_and(|frame| tx.send(frame).is_err()) {
                    return;
                }
                made.fetch_add(1, Ordering::Relaxed);
                n += 1;
            }
        });
        Ok(VideoStream::new(rx))
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        Err(SourceError::NotFound(id.to_string()))
    }
}

fn run(program: &str, args: &[&str], file: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut command = Command::new(program);
    command.args(["-v", "error"]);
    if program == "ffprobe" {
        command.args(args).arg(file);
    } else {
        command.arg("-i").arg(file).args(args);
    }
    let output = command.output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }
    Ok(output.stdout)
}

/// What is in a file.
fn examine(file: &Path, options: &Options, shown: (f64, f64)) -> Result<(), Box<dyn Error>> {
    let entries = "stream=width,height,avg_frame_rate,r_frame_rate,nb_read_packets,codec_name";
    let probe = run(
        "ffprobe",
        &[
            "-select_streams",
            "v:0",
            "-count_packets",
            "-show_entries",
            entries,
            "-of",
            "csv=p=0",
        ],
        file,
    )?;
    println!("  ffprobe: {}", String::from_utf8_lossy(&probe).trim());
    let times = run(
        "ffprobe",
        &[
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time",
            "-of",
            "csv=p=0",
        ],
        file,
    )?;
    let mut times: Vec<f64> = String::from_utf8_lossy(&times)
        .lines()
        .filter_map(|line| line.trim_end_matches(',').parse().ok())
        .collect();
    times.sort_by(f64::total_cmp);
    // The row of fields, wherever the scene puts the screen, one pixel for each.
    let crop = format!(
        "crop=iw:ih*{:.5}:0:ih*{:.5},scale={BITS}:1:flags=area,format=gray",
        shown.1 * 0.06,
        shown.0 + shown.1 * 0.02
    );
    let pixels = run(
        "ffmpeg",
        &[
            "-map",
            "0:v:0",
            "-vf",
            &crop,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-",
        ],
        file,
    )?;
    let numbers: Vec<i64> = pixels
        .as_chunks::<{ BITS as usize }>()
        .0
        .iter()
        .map(|row| {
            let bits = row.iter().enumerate();
            bits.map(|(bit, value)| i64::from(*value > 125) << bit)
                .sum()
        })
        .collect();
    let rate = f64::from(options.fps);
    let step = i64::from(options.source_fps.unwrap_or(options.fps) / options.fps).max(1);
    let missing: f64 = times
        .windows(2)
        .map(|pair| ((pair[1] - pair[0]) * rate).round() - 1.0)
        .sum();
    let pairs = || numbers.windows(2).map(|pair| pair[1] - pair[0]);
    let repeated = pairs().filter(|by| *by == 0).count();
    let backwards = pairs().filter(|by| *by < 0).count();
    if backwards > 0 {
        println!("  numbers in the pictures: {numbers:?}");
    }
    let skipped: i64 = pairs().filter(|by| *by > step).map(|by| by - step).sum();
    let length = times.last().unwrap_or(&0.0) - times.first().unwrap_or(&0.0) + 1.0 / rate;
    let fresh = numbers.len() - repeated;
    println!(
        "  {} frames in {length:.2} s: {:.2} fps, of which {:.2} fps are new pictures",
        numbers.len(),
        numbers.len() as f64 / length,
        fresh as f64 / length
    );
    println!(
        "  missing {missing}, shown twice {repeated}, pictures of the screen left out {skipped}, \
         backwards {backwards}"
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = options()?;
    let temporary = std::env::temp_dir().join(format!("frame-rate-{}", std::process::id()));
    let root = options.out.clone().unwrap_or(temporary);
    let made = Arc::<AtomicU64>::default();
    let late = Arc::<AtomicU64>::default();
    let screen = Screen {
        size: options.size,
        fps: options.source_fps.unwrap_or(options.fps),
        capture: options.capture,
        made: made.clone(),
        late: late.clone(),
    };
    let settings = RecorderSettings {
        output_dir: root.join("recordings").display().to_string(),
        codec: options.codec,
        encoder: options.encoder,
        record_program: !options.split,
        record_sources: options.split,
        min_free_gb: 0.1,
        ..RecorderSettings::default()
    };
    let recorder = Recorder::start(&Paths::with_root(&root), settings, Arc::new(screen))?;
    let handle = recorder.handle();
    let display = |n: u32| SourceSpec::Display {
        id: format!("screen {n}").into(),
    };
    let (width, height) = (options.canvas.0 as f32, options.canvas.1 as f32);
    let mut scene = Scene::new("Screen");
    scene.canvas = CanvasSize::new(options.canvas.0, options.canvas.1);
    scene.fps = FrameRate::whole(options.fps);
    scene.items = vec![SceneItem::new(display(0), 0.0, 0.0, width, height)];
    handle.set_scenes(SceneCollection::of(scene))?;
    let mut setup = RecordingSetup {
        call: CallRule::NOBODY,
        ..RecordingSetup::default()
    };
    if options.split {
        let sources = (0..options.sources).map(|n| IsoSource::video(format!("{n}"), display(n)));
        setup.sources = sources.collect();
    }
    handle.set_setup(setup);
    let preview = options.preview.then(|| {
        let frames = handle.frames(PreviewOptions {
            max_size: Some(CanvasSize::new(1280, 1280)),
            max_fps: Some(FrameRate::FPS_30),
        });
        std::thread::spawn(move || frames.iter().count())
    });

    println!(
        "{}x{} at {} fps into {} at {} fps, {} build",
        options.size.0,
        options.size.1,
        options.source_fps.unwrap_or(options.fps),
        match options.split {
            true => format!("{} files of their own", options.sources),
            false => format!("{}x{}", options.canvas.0, options.canvas.1),
        },
        options.fps,
        if cfg!(debug_assertions) {
            "development"
        } else {
            "release"
        }
    );
    let events = handle.subscribe();
    let asked = Instant::now();
    handle.start(StartOptions::default()).wait()?;
    println!("  it began after {:.2} s", asked.elapsed().as_secs_f64());
    let before = (made.load(Ordering::Relaxed), late.load(Ordering::Relaxed));
    let begun = Instant::now();
    let mut render = Vec::new();
    while begun.elapsed() < Duration::from_secs(options.seconds) {
        std::thread::sleep(Duration::from_millis(100));
        render.push(handle.state().render_time);
    }
    for event in events.drain() {
        // What went wrong, such as an encoder that had to be replaced.
        if let RecorderEvent::EncoderReplaced { .. }
        | RecorderEvent::RateMissed { .. }
        | RecorderEvent::HardwareFull { .. }
        | RecorderEvent::Failed { .. } = event
        {
            println!("  {event:?}");
        }
    }
    let state = handle.state();
    println!("  report {:?}", state.frames);
    let seconds = begun.elapsed().as_secs_f64();
    let made = (made.load(Ordering::Relaxed) - before.0) as f64 / seconds;
    let late = late.load(Ordering::Relaxed) - before.1;
    let saved = handle.stop().wait().inspect_err(|_| {
        println!("  {:?}", events.drain().collect::<Vec<_>>());
    })?;
    render.sort();
    println!(
        "  encoder {}, speed {:?}, drawing {:.1} ms (median), dropped {}",
        state.encoder.unwrap_or_default(),
        state.encoder_speed,
        render[render.len() / 2].as_secs_f64() * 1e3,
        state.dropped_frames
    );
    println!(
        "  the screen made {made:.1} fps and left out {late} frames that this computer was too slow for"
    );
    // The screen is centered in the scene.
    let shape = f64::from(options.size.1) / f64::from(options.size.0);
    let shown = (shape * f64::from(options.canvas.0) / f64::from(options.canvas.1)).min(1.0);
    let program = saved.program.iter().map(|file| (file.clone(), shown));
    let manifest = Manifest::load(&saved.folder)?;
    let tracks = manifest.tracks.iter().filter(|_| options.split);
    let tracks = tracks.map(|track| (saved.folder.join(&track.file), 1.0));
    for (file, shown) in program.chain(tracks) {
        println!("{}", file.display());
        examine(&file, &options, ((1.0 - shown) / 2.0, shown))?;
    }
    drop((handle, recorder));
    if let Some(preview) = preview {
        println!("the preview got {} frames", preview.join().unwrap_or(0));
    }
    if options.out.is_none() {
        std::fs::remove_dir_all(&root)?;
    }
    Ok(())
}
