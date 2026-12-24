//! The universal fallback: an ffmpeg child process captures and writes raw pictures to its
//! standard output.
//!
//! The pictures come as PAM images rather than bare `rawvideo`: that is the same uncompressed RGBA
//! with a small header, which carries the size. Nobody has to guess the size of a window, a camera
//! mode or a scaled picture, and a change in the middle of the stream is no problem. Alpha is
//! ignored, since the grabbers leave garbage in it.
//!
//! Needs ffmpeg 5.1 or newer, with the grabber of the platform: `gdigrab`, `ddagrab` and `dshow` on
//! Windows, `avfoundation` on macOS, `x11grab` and `v4l2` on Linux. ffmpeg cannot capture Wayland
//! without root, so there is no fallback for the portal. Only the Linux grabbers were run.

use crate::convert::{Layout, RawImage};
use crate::error::CaptureError;
use crate::source::{CameraEncoding, CameraFormat, CaptureOptions, Size};
use crate::stream::{Backend, CaptureStream, StopSignal, spawn};
use deck_core::media::MediaClock;
use parking_lot::Mutex;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What ffmpeg should grab.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // Each OS uses its own, all are tested everywhere.
pub(crate) enum FfmpegInput {
    /// The Windows desktop or a part of it, through GDI.
    GdiDesktop { area: Option<Area> },
    /// A window by its exact title, through GDI.
    GdiWindow { title: String },
    /// A Windows display through desktop duplication, by its index.
    DesktopDuplication { output: u32 },
    /// A Windows camera by its name.
    DirectShow {
        name: String,
        format: Option<CameraFormat>,
    },
    /// A macOS display, by its index.
    MacScreen { index: usize },
    /// A macOS camera, by its name.
    MacCamera {
        name: String,
        format: Option<CameraFormat>,
    },
    /// An area of an X screen, or a window.
    X11 {
        display: String,
        area: Option<Area>,
        window: Option<u32>,
    },
    /// A Linux camera.
    V4l2 {
        device: PathBuf,
        format: Option<CameraFormat>,
    },
}

/// A part of a desktop. The origin may be negative with several displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub x: i32,
    pub y: i32,
    pub size: Size,
}

/// The arguments that make ffmpeg write `input` to its standard output.
pub(crate) fn arguments(input: &FfmpegInput, options: &CaptureOptions) -> Vec<String> {
    let mut args = Args(Vec::new());
    args.add("-hide_banner -nostdin -loglevel error -fflags nobuffer -flags low_delay");
    let rate = format!("{}/{}", options.frame_rate.num, options.frame_rate.den);
    let cursor = if options.cursor { "1" } else { "0" };
    let mut filters = Vec::new();
    match input {
        FfmpegInput::GdiDesktop { area } => {
            args.add("-f gdigrab -draw_mouse").push(cursor);
            args.add("-framerate").push(&rate);
            if let Some(area) = area {
                args.add("-offset_x").push(area.x.to_string());
                args.add("-offset_y").push(area.y.to_string());
                args.add("-video_size").push(area.size.to_string());
            }
            args.add("-i desktop");
        }
        FfmpegInput::GdiWindow { title } => {
            args.add("-f gdigrab -draw_mouse").push(cursor);
            args.add("-framerate").push(&rate);
            args.add("-i").push(format!("title={title}"));
        }
        FfmpegInput::DesktopDuplication { output } => {
            args.add("-f lavfi -i").push(format!(
                "ddagrab=output_idx={output}:draw_mouse={cursor}:framerate={rate}"
            ));
            filters.push("hwdownload".into());
            filters.push("format=bgra".into());
        }
        FfmpegInput::DirectShow { name, format } => {
            // The default buffer of 3 MB overflows with a single uncompressed 1080p frame.
            args.add("-f dshow -rtbufsize 256M");
            if let Some(format) = format {
                match format.encoding {
                    CameraEncoding::Mjpeg => args.add("-vcodec mjpeg"),
                    CameraEncoding::Yuyv => args.add("-pixel_format yuyv422"),
                    CameraEncoding::Nv12 => args.add("-pixel_format nv12"),
                    _ => &mut args,
                };
            }
            args.mode(format.as_ref());
            args.add("-i").push(format!("video={name}"));
        }
        FfmpegInput::MacScreen { index } => {
            args.add("-f avfoundation -capture_cursor").push(cursor);
            args.add("-framerate").push(&rate);
            args.add("-i").push(format!("Capture screen {index}:none"));
        }
        FfmpegInput::MacCamera { name, format } => {
            args.add("-f avfoundation");
            args.mode(format.as_ref());
            args.add("-i").push(format!("{name}:none"));
        }
        FfmpegInput::X11 {
            display,
            area,
            window,
        } => {
            args.add("-f x11grab -draw_mouse").push(cursor);
            args.add("-framerate").push(&rate);
            if let Some(window) = window {
                args.add("-window_id").push(window.to_string());
            }
            if let Some(area) = area {
                args.add("-grab_x").push(area.x.to_string());
                args.add("-grab_y").push(area.y.to_string());
                args.add("-video_size").push(area.size.to_string());
            }
            args.add("-i").push(display);
        }
        FfmpegInput::V4l2 { device, format } => {
            args.add("-f v4l2");
            let input = format.as_ref().and_then(|format| match format.encoding {
                CameraEncoding::Mjpeg => Some("mjpeg"),
                CameraEncoding::Yuyv => Some("yuyv422"),
                CameraEncoding::Uyvy => Some("uyvy422"),
                CameraEncoding::Nv12 => Some("nv12"),
                CameraEncoding::I420 => Some("yuv420p"),
                CameraEncoding::Bgra => Some("bgr0"),
                CameraEncoding::Rgba => Some("rgb0"),
                CameraEncoding::Bgr => Some("bgr24"),
                CameraEncoding::Rgb => Some("rgb24"),
                CameraEncoding::Gray => Some("gray"),
                CameraEncoding::Other(_) => None,
            });
            if let Some(input) = input {
                args.add("-input_format").push(input);
            }
            args.mode(format.as_ref());
            args.add("-i").push(device.display().to_string());
        }
    }
    if let Some(limit) = options.max_size {
        // Even sizes are not needed, but both sides must stay above zero.
        filters.push(format!(
            "scale=w='min(iw,{})':h='min(ih,{})':force_original_aspect_ratio=decrease",
            limit.width, limit.height
        ));
    }
    if !filters.is_empty() {
        args.add("-vf").push(filters.join(","));
    }
    args.add(
        "-an -fps_mode passthrough -c:v pam -pix_fmt rgba -f image2pipe -flush_packets 1 pipe:1",
    );
    args.0
}

struct Args(Vec<String>);

impl Args {
    /// Adds words separated by spaces.
    fn add(&mut self, words: &str) -> &mut Self {
        self.0.extend(words.split(' ').map(str::to_owned));
        self
    }

    /// Adds one argument as it is.
    fn push(&mut self, argument: impl Into<String>) -> &mut Self {
        self.0.push(argument.into());
        self
    }

    fn mode(&mut self, format: Option<&CameraFormat>) {
        if let Some(format) = format {
            let rate = format.frame_rate;
            self.add("-video_size").push(format.size.to_string());
            self.add("-framerate")
                .push(format!("{}/{}", rate.num, rate.den));
        }
    }
}

/// Finds ffmpeg in `PATH`, or where macOS package managers put it, which is not in the `PATH` of
/// programs started from the Dock.
pub(crate) fn locate() -> Result<PathBuf, CaptureError> {
    let name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let extra: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
    } else {
        &[]
    };
    std::env::split_paths(&path)
        .chain(extra.iter().map(PathBuf::from))
        .map(|directory| directory.join(&name))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| CaptureError::MissingProgram {
            program: "ffmpeg".into(),
            hint: match std::env::consts::OS {
                "windows" => "install it with `winget install ffmpeg`",
                "macos" => "install it with `brew install ffmpeg`",
                _ => "install the ffmpeg package of your distribution",
            }
            .into(),
        })
}

/// Starts ffmpeg and returns once the first picture has arrived.
pub(crate) fn open(
    program: &Path,
    input: &FfmpegInput,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let mut command = Command::new(program);
    command
        .args(arguments(input, options))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console(&mut command);
    let program = program.to_owned();
    let input = format!("{input:?}");
    spawn(Backend::Ffmpeg, options, move |sink, stop| {
        log::debug!("running {command:?}");
        let mut child = command.spawn().map_err(|error| {
            CaptureError::backend(format!("cannot run {}", program.display()), error)
        })?;
        // Both were requested above.
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let child = Arc::new(Mutex::new(child));
        let killer = child.clone();
        stop.on_stop(move || {
            let _ = killer.lock().kill();
        });
        let messages = std::thread::spawn(move || stderr.map(last_lines).unwrap_or_default());

        let mut pictures = stdout.map(BufReader::new);
        let mut data = Vec::new();
        let mut known_size = None;
        let result = loop {
            let Some(pictures) = &mut pictures else {
                break Ok(());
            };
            let size = match read_pam(pictures, &mut data) {
                Ok(Some(size)) => size,
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            };
            let pts = MediaClock::now();
            if known_size.replace(size) != Some(size) {
                sink.describe(input.clone(), size);
            }
            if !sink.too_early(pts) {
                sink.schedule(pts);
                let image = RawImage::packed(&data, size, Layout::Rgbx);
                if let Err(error) = sink.send(&image, None, pts) {
                    break Err(io::Error::other(error));
                }
                sink.ready();
            }
        };
        finish(&child, stop);
        let messages = messages.join().unwrap_or_default();
        match result {
            Err(error) if !stop.is_set() && messages.is_empty() => {
                Err(CaptureError::Ffmpeg(error.to_string()))
            }
            _ if messages.is_empty() => Err(CaptureError::Ended("ffmpeg has exited".into())),
            _ => Err(CaptureError::Ffmpeg(messages)),
        }
    })
}

/// Waits for the end of a process whose output has ended, with a little patience.
fn finish(child: &Mutex<Child>, stop: &StopSignal) {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match child.lock().try_wait() {
            Ok(None) => {}
            _ => return,
        }
        if stop.wait(Duration::from_millis(10)) || Instant::now() > deadline {
            let mut child = child.lock();
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
    }
}

/// Reads one picture, or `None` at the end of the stream.
fn read_pam(input: &mut impl BufRead, data: &mut Vec<u8>) -> io::Result<Option<Size>> {
    let bad =
        |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("bad picture: {what}"));
    let mut line = String::new();
    // A header line is short; anything else is not a header.
    let mut next = |input: &mut dyn BufRead| -> io::Result<String> {
        line.clear();
        input.take(128).read_line(&mut line)?;
        Ok(line.trim_end().to_owned())
    };
    match next(input)?.as_str() {
        "" => return Ok(None),
        "P7" => {}
        _ => return Err(bad("no PAM header")),
    }
    let (mut size, mut depth) = (Size::new(0, 0), 0);
    loop {
        let line = next(input)?;
        let (name, value) = line.split_once(' ').unwrap_or((&line, ""));
        let number = || value.parse::<u32>().map_err(|_| bad(name));
        match name {
            "WIDTH" => size.width = number()?,
            "HEIGHT" => size.height = number()?,
            "DEPTH" => depth = number()?,
            "ENDHDR" => break,
            "" => return Err(bad("the header ends early")),
            _ => {}
        }
    }
    if depth != 4 || size.pixels() == 0 || size.width > 32768 || size.height > 32768 {
        return Err(bad("impossible size"));
    }
    data.resize(size.pixels() as usize * 4, 0);
    input.read_exact(data)?;
    Ok(Some(size))
}

/// Reads to the end and keeps the last few lines.
fn last_lines(input: impl Read) -> String {
    let mut lines = std::collections::VecDeque::new();
    for line in BufReader::new(input).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line).trim().to_owned();
        if !line.is_empty() {
            log::debug!("ffmpeg: {line}");
            if lines.len() == 4 {
                lines.pop_front();
            }
            lines.push_back(line);
        }
    }
    Vec::from(lines).join("; ")
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::FrameRate;

    fn options() -> CaptureOptions {
        CaptureOptions {
            frame_rate: FrameRate::new(30, 1),
            ..CaptureOptions::default()
        }
    }

    /// The arguments that differ, as one string.
    fn line(input: &FfmpegInput, options: &CaptureOptions) -> String {
        let args = arguments(input, options);
        let start = "-hide_banner -nostdin -loglevel error -fflags nobuffer -flags low_delay ";
        let end = " -an -fps_mode passthrough -c:v pam -pix_fmt rgba -f image2pipe -flush_packets 1 pipe:1";
        let line = args.join(" ");
        let line = line.strip_prefix(start).unwrap();
        line.strip_suffix(end).unwrap().to_owned()
    }

    #[test]
    fn windows_arguments() {
        let area = Area {
            x: -1920,
            y: 0,
            size: Size::new(1920, 1080),
        };
        assert_eq!(
            line(&FfmpegInput::GdiDesktop { area: Some(area) }, &options()),
            "-f gdigrab -draw_mouse 1 -framerate 30/1 -offset_x -1920 -offset_y 0 \
             -video_size 1920x1080 -i desktop"
        );
        let hidden = CaptureOptions {
            cursor: false,
            max_size: Some(Size::new(1280, 720)),
            ..options()
        };
        assert_eq!(
            line(&FfmpegInput::DesktopDuplication { output: 1 }, &hidden),
            "-f lavfi -i ddagrab=output_idx=1:draw_mouse=0:framerate=30/1 -vf hwdownload,\
             format=bgra,scale=w='min(iw,1280)':h='min(ih,720)':force_original_aspect_ratio=decrease"
        );
        // Spaces stay inside one argument; there is no shell to quote for.
        let window = FfmpegInput::GdiWindow {
            title: "My \"game\" -i x".into(),
        };
        assert!(arguments(&window, &options()).contains(&"title=My \"game\" -i x".to_owned()));
        let camera = FfmpegInput::DirectShow {
            name: "HD Webcam".into(),
            format: Some(CameraFormat {
                size: Size::new(1280, 720),
                frame_rate: FrameRate::new(30000, 1001),
                encoding: CameraEncoding::Mjpeg,
            }),
        };
        assert_eq!(
            line(&camera, &options()),
            "-f dshow -rtbufsize 256M -vcodec mjpeg -video_size 1280x720 \
             -framerate 30000/1001 -i video=HD Webcam"
        );
    }

    #[test]
    fn mac_arguments() {
        assert_eq!(
            line(&FfmpegInput::MacScreen { index: 0 }, &options()),
            "-f avfoundation -capture_cursor 1 -framerate 30/1 -i Capture screen 0:none"
        );
        let camera = FfmpegInput::MacCamera {
            name: "FaceTime HD Camera".into(),
            format: None,
        };
        assert_eq!(
            line(&camera, &options()),
            "-f avfoundation -i FaceTime HD Camera:none"
        );
    }

    #[test]
    fn linux_arguments() {
        let window = FfmpegInput::X11 {
            display: ":0".into(),
            area: None,
            window: Some(0x40_0001),
        };
        assert_eq!(
            line(&window, &options()),
            "-f x11grab -draw_mouse 1 -framerate 30/1 -window_id 4194305 -i :0"
        );
        let screen = FfmpegInput::X11 {
            display: ":0".into(),
            area: Some(Area {
                x: 10,
                y: 20,
                size: Size::new(30, 40),
            }),
            window: None,
        };
        assert_eq!(
            line(&screen, &options()),
            "-f x11grab -draw_mouse 1 -framerate 30/1 -grab_x 10 -grab_y 20 -video_size 30x40 -i :0"
        );
        let camera = FfmpegInput::V4l2 {
            device: "/dev/video0".into(),
            format: Some(CameraFormat {
                size: Size::new(640, 480),
                frame_rate: FrameRate::new(30, 1),
                encoding: CameraEncoding::Yuyv,
            }),
        };
        assert_eq!(
            line(&camera, &options()),
            "-f v4l2 -input_format yuyv422 -video_size 640x480 -framerate 30/1 -i /dev/video0"
        );
    }

    #[test]
    fn pictures_are_read_and_damage_is_noticed() {
        let mut stream = b"P7\nWIDTH 2\nHEIGHT 1\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n\x01\x02\x03\x04\n\nP7".to_vec();
        stream.extend(b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 4\nMAXVAL 255\nENDHDR\nabcd");
        let mut input = &stream[..];
        let mut data = Vec::new();
        let first = read_pam(&mut input, &mut data).unwrap();
        assert_eq!(first, Some(Size::new(2, 1)));
        // Newlines in the pixels are no line ends.
        assert_eq!(data, b"\x01\x02\x03\x04\n\nP7");
        let second = read_pam(&mut input, &mut data).unwrap();
        assert_eq!((second, &data[..]), (Some(Size::new(1, 1)), &b"abcd"[..]));
        assert_eq!(read_pam(&mut input, &mut data).unwrap(), None);
        for bad in [
            &b"P6\n1 1\n255\n"[..],
            b"P7\nWIDTH 1\n",
            b"P7\nWIDTH x\nENDHDR\n",
            b"P7\nWIDTH 99999999\nHEIGHT 99999999\nDEPTH 4\nENDHDR\n",
            b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 4\nENDHDR\nab",
        ] {
            assert!(read_pam(&mut { bad }, &mut data).is_err());
        }
    }

    #[test]
    fn only_the_end_of_the_messages_is_kept() {
        let text = (0..9).map(|i| format!("line {i}\n\n")).collect::<String>();
        assert_eq!(
            last_lines(text.as_bytes()),
            "line 5; line 6; line 7; line 8"
        );
    }

    #[test]
    fn a_missing_program_is_an_error() {
        let result = open(
            Path::new("/nonexistent/ffmpeg"),
            &FfmpegInput::MacScreen { index: 0 },
            &options(),
        );
        assert!(matches!(result, Err(CaptureError::Backend { .. })));
    }
}
