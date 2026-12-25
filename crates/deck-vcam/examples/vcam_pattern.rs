//! Sends the moving test pattern to a virtual camera.
//!
//! ```sh
//! cargo run --release -p deck-vcam --example vcam_pattern -- --list
//! cargo run --release -p deck-vcam --example vcam_pattern -- --seconds 60
//! cargo run --release -p deck-vcam --example vcam_pattern -- --verify
//! ```
//!
//! `--verify` (Linux) reads the camera back like any other program would, with ffmpeg from a
//! v4l2loopback device or with GStreamer from PipeWire, and checks the colors, the numbers and the
//! timing of the frames it gets. It ends with an error if anything is wrong.
//!
//! `--bench` needs no camera: it scales and converts pictures as fast as it can, 3840x2160 to
//! 1920x1080 unless told otherwise, and ends with an error if that is too slow for the frame rate.
//! Only a release build is meant to pass.

use deck_core::media::MediaClock;
use deck_core::media::PixelFormat;
use deck_vcam::{
    Availability, BackendKind, BackendPreference, Converter, OutputFormat, TestPattern, VcamConfig,
    VcamStatus, VirtualCamera, list_backends,
};
use std::error::Error;
use std::io::Read;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const USAGE: &str = "options:
  --list               show the backends and stop
  --seconds N          how long to send (default 10)
  --backend NAME       v4l2, pipewire, mf or obs (default: the first that works)
  --device PATH        a particular device, such as /dev/video10
  --size WxH           size of the camera (default 1280x720)
  --source WxH         size of the pattern, if it is to be scaled (default: that of the camera)
  --fps N              frames per second (default 30)
  --format NAME        yuyv, nv12 or i420 (default yuyv)
  --verify             read the camera back and check it
  --bench              time the conversion instead of opening a camera; without other options, from
                       3840x2160 to 1920x1080 at 60 frames per second";

/// Frames to ignore when reading back.
const WARM_UP: u64 = 5;

struct Options {
    seconds: u64,
    verify: bool,
    bench: bool,
    source: Option<(u32, u32)>,
    config: VcamConfig,
}

fn parse() -> Result<Option<Options>, Box<dyn Error>> {
    let mut options = Options {
        seconds: 10,
        verify: false,
        bench: false,
        source: None,
        config: VcamConfig::default(),
    };
    let size = |text: String| -> Result<(u32, u32), Box<dyn Error>> {
        let (width, height) = text.split_once('x').ok_or("a size is written 1280x720")?;
        Ok((width.parse()?, height.parse()?))
    };
    if std::env::args().any(|arg| arg == "--bench") {
        options.bench = true;
        options.source = Some((3840, 2160));
        (options.config.width, options.config.height) = (1920, 1080);
        options.config.fps = 60;
    }
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value\n{USAGE}"));
        match arg.as_str() {
            "--list" => {
                list();
                return Ok(None);
            }
            "--verify" => options.verify = true,
            // Seen above.
            "--bench" => {}
            "--seconds" => options.seconds = value()?.parse()?,
            "--fps" => options.config.fps = value()?.parse()?,
            "--device" => options.config.device = Some(value()?.into()),
            "--source" => options.source = Some(size(value()?)?),
            "--size" => (options.config.width, options.config.height) = size(value()?)?,
            "--backend" => {
                options.config.backend = BackendPreference::Only(match value()?.as_str() {
                    "v4l2" => BackendKind::V4l2Loopback,
                    "pipewire" => BackendKind::PipeWire,
                    "mf" => BackendKind::MediaFoundation,
                    "mac" => BackendKind::MacCamera,
                    "obs" => BackendKind::ObsCamera,
                    other => return Err(format!("no backend is called {other}\n{USAGE}").into()),
                });
            }
            "--format" => {
                options.config.format = match value()?.as_str() {
                    "yuyv" => OutputFormat::Yuyv,
                    "nv12" => OutputFormat::Nv12,
                    "i420" => OutputFormat::I420,
                    other => return Err(format!("no format is called {other}\n{USAGE}").into()),
                };
            }
            _ => return Err(format!("unknown option {arg}\n{USAGE}").into()),
        }
    }
    Ok(Some(options))
}

fn list() {
    for backend in list_backends() {
        println!("{}: for {}", backend.kind, backend.kind.consumers());
        match &backend.availability {
            Availability::Available => println!("  available"),
            Availability::Unavailable { reason, setup } => {
                println!("  not available: {reason}");
                if let Some(setup) = setup {
                    println!("  {setup}");
                }
            }
        }
        for device in &backend.devices {
            println!("  {device:?}");
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // As text, because some errors come with instructions.
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let Some(options) = parse()? else {
        return Ok(());
    };
    let (width, height) = (options.config.width, options.config.height);
    let fps = options.config.fps;
    let source = options.source.unwrap_or((width, height));

    if options.bench {
        return bench(&options.config, source);
    }
    let camera = VirtualCamera::open(options.config)?;
    println!("{:#?}", camera.status());
    let events = camera.events();
    let stop = Arc::new(AtomicBool::new(false));
    let producer = {
        let (sink, stop) = (camera.sink(), stop.clone());
        std::thread::spawn(move || {
            let pattern = TestPattern::new(source.0, source.1);
            let mut pacer = deck_vcam::Pacer::new(fps, Instant::now());
            let mut number = 0;
            while !stop.load(Ordering::Relaxed) {
                if sink.send(pattern.frame(number, MediaClock::now())).is_err() {
                    break;
                }
                number += 1;
                pacer.advance(Instant::now());
                std::thread::sleep(pacer.deadline().saturating_duration_since(Instant::now()));
            }
        })
    };

    let result = if options.verify {
        // Let the pattern replace the placeholder first.
        std::thread::sleep(Duration::from_millis(700));
        verify(&camera.status(), options.seconds)
    } else {
        let end = Instant::now() + Duration::from_secs(options.seconds);
        while let Ok(event) = events.recv_deadline(end) {
            println!("{event:?}");
        }
        Ok(())
    };
    std::thread::sleep(Duration::from_millis(200));
    for event in events.drain() {
        println!("event: {event:?}");
    }
    let status = camera.status();
    println!(
        "{} frames received, {} written, {} skipped, {:?} watching, showing {:?}",
        status.frames_received,
        status.frames_written,
        status.frames_skipped,
        status.consumers,
        status.picture
    );
    stop.store(true, Ordering::Relaxed);
    camera.close();
    producer.join().map_err(|_| "the producer panicked")?;
    if let Some(failure) = status.failure {
        return Err(failure.into());
    }
    result
}

/// Times the conversion that a camera does for every frame.
fn bench(config: &VcamConfig, source: (u32, u32)) -> Result<(), Box<dyn Error>> {
    const ROUNDS: usize = 100;
    let budget = Duration::from_secs(1) / config.fps.max(1);
    let picture = TestPattern::new(source.0, source.1).frame(0x5a5a, Duration::ZERO);
    let mut out = Vec::new();
    let mut slow = false;
    for format in [PixelFormat::Bgra8, PixelFormat::Nv12] {
        let frame = picture.convert_to(format)?;
        let mut converter = Converter::new(config.width, config.height, config.fit);
        let mut times = Vec::new();
        for _ in 0..ROUNDS {
            let start = Instant::now();
            converter.convert(&frame, config.format, &mut out)?;
            times.push(start.elapsed());
        }
        times.sort_unstable();
        let (median, tail) = (times[ROUNDS / 2], times[ROUNDS * 95 / 100]);
        println!(
            "{format:?} {}x{} to {} {}x{}: median {median:.1?}, 95 % below {tail:.1?}, fastest \
             {:.1?}, {budget:.1?} per frame at {} fps",
            source.0, source.1, config.format, config.width, config.height, times[0], config.fps
        );
        slow |= median > budget;
    }
    if slow {
        return Err("too slow for this frame rate".into());
    }
    Ok(())
}

/// Reads frames as YUYV from another process and checks them.
fn verify(status: &VcamStatus, seconds: u64) -> Result<(), Box<dyn Error>> {
    let (width, height) = (status.width, status.height);
    let count = seconds * u64::from(status.fps);
    let total = count + WARM_UP;
    let mut reader = match status.backend {
        BackendKind::V4l2Loopback => {
            let mut command = Command::new("ffmpeg");
            command
                .args(["-hide_banner", "-loglevel", "warning", "-f", "v4l2", "-i"])
                .arg(&status.device.path)
                .args(["-frames:v", &total.to_string(), "-fps_mode", "passthrough"])
                .args(["-pix_fmt", "yuyv422", "-f", "rawvideo", "-"]);
            command
        }
        BackendKind::PipeWire => {
            let mut command = Command::new("gst-launch-1.0");
            command.args([
                "-q",
                "pipewiresrc",
                "target-object=rizzy-deck-camera",
                &format!("num-buffers={total}"),
                "!",
                "videoconvert",
                "!",
                &format!("video/x-raw,format=YUY2,width={width},height={height}"),
                "!",
                "fdsink",
                "fd=1",
            ]);
            command
        }
        other => return Err(format!("reading {other} back is not implemented").into()),
    };
    println!("reading back with {reader:?}");
    let mut child = reader.stdout(Stdio::piped()).spawn()?;
    let mut output = child.stdout.take().ok_or("no output to read")?;

    let pattern = TestPattern::new(width, height);
    let mut frame = vec![0; OutputFormat::Yuyv.frame_len(width, height)];
    let (mut numbers, mut times, mut worst) = (Vec::new(), Vec::new(), 0);
    // The device still holds frames from before the reader came, while the camera was resting.
    for _ in 0..WARM_UP {
        output.read_exact(&mut frame)?;
    }
    while output.read_exact(&mut frame).is_ok() {
        times.push(Instant::now());
        let at = |x: u32, y: u32| (y * width + x) as usize * 2;
        numbers.push(pattern.read_number(|x, y| frame[at(x, y)]));
        for (index, bar) in (0..).zip(TestPattern::BARS) {
            let x = pattern.cell_column(index, 8) & !1;
            let pixel = &frame[at(x, pattern.bar_row())..][..4];
            let expected = bt709(bar);
            for (got, expected) in [pixel[0], pixel[1], pixel[3]].iter().zip(expected) {
                worst = worst.max(got.abs_diff(expected));
            }
        }
    }
    let exit = child.wait()?;

    let steps = |wanted: fn(i64) -> bool| {
        let steps = numbers
            .windows(2)
            .map(|pair| i64::from(pair[1]) - i64::from(pair[0]));
        steps.filter(|step| wanted(*step)).count()
    };
    let (repeated, skipped, backwards) = (steps(|s| s == 0), steps(|s| s > 1), steps(|s| s < 0));
    let rate = match (times.first(), times.last()) {
        (Some(first), Some(last)) if times.len() > 1 => {
            (times.len() - 1) as f64 / (*last - *first).as_secs_f64()
        }
        _ => 0.0,
    };
    println!(
        "{} frames read, numbers {:?} to {:?}, {repeated} repeated, {skipped} gaps, {backwards} \
         backwards, {rate:.2} fps, colors off by at most {worst}",
        numbers.len(),
        numbers.first(),
        numbers.last(),
    );
    if !exit.success() {
        return Err(format!("the reader failed: {exit}").into());
    }
    if numbers.len() as u64 != count {
        return Err(format!("{} frames came instead of {count}", numbers.len()).into());
    }
    if worst > 3 {
        return Err("the colors are wrong".into());
    }
    if backwards > 0 || (repeated + skipped) * 10 > numbers.len() {
        return Err("the frames are out of order or uneven".into());
    }
    if (rate / f64::from(status.fps) - 1.0).abs() > 0.05 {
        return Err("the frame rate is wrong".into());
    }
    println!("the camera shows what was sent");
    Ok(())
}

/// Y, U and V of a color, computed from the definition.
fn bt709(color: deck_core::color::Rgb) -> [u8; 3] {
    let [r, g, b] = [color.r, color.g, color.b].map(|value| f64::from(value) / 255.0);
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    [
        16.0 + 219.0 * y,
        128.0 + 224.0 * (b - y) / 1.8556,
        128.0 + 224.0 * (r - y) / 1.5748,
    ]
    .map(|value| value.round() as u8)
}
