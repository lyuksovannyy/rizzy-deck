//! Encoding a [`Film`]: its pictures and its sound are made in this program, and come to one ffmpeg as one Matroska
//! stream through its standard input.

use super::super::decode::{Input, Running, StopSwitch};
use super::super::film::{Film, FilmFormat, FilmPiece, FilmShape};
use super::super::media::Halt;
use super::{FfmpegWriter, Written, add, container, sound_args};
use crate::encoder::Encoder;
use crate::error::RecorderError;
use crate::mkv::{RawVideo, feed_block, feed_header};
use crate::pipeline::even_blocks;
use crate::scene::CanvasSize;
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

impl FfmpegWriter {
    pub(super) fn make_film(
        &self,
        film: &Film<'_>,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError> {
        let mut shape = film.shape().clone();
        let support = self.encoders.audio()?;
        if let FilmFormat::Sound(format) = shape.format {
            if let Some(encoder) = support.format_lacks(format) {
                return Err(RecorderError::NoEncoder {
                    codec: format.name().to_owned(),
                    reason: format!(
                        "ffmpeg {} was built without {encoder}",
                        self.encoders.ffmpeg().version()
                    ),
                });
            }
        } else {
            let codec = &mut shape.settings.sound.codec;
            *codec = support.codec(*codec);
        }
        let Some((size, _)) = shape.pictures else {
            let args = film_args(&shape, None, to);
            return self.encode_film(film, args, to, halt, progress);
        };
        let video = &shape.settings.video;
        let size = (size.width, size.height);
        let mut last = RecorderError::Closed;
        for encoder in self.encoders.pick(video.codec, video.encoder, size)? {
            if halt.is_set() {
                return Err(RecorderError::Closed);
            }
            let args = film_args(&shape, Some(&encoder), to);
            match self.encode_film(film, args, to, halt, progress) {
                Ok(written) => return Ok(written),
                Err(error) => {
                    // It may have no room for another video at the moment.
                    log::warn!("{encoder}: {error}");
                    last = error;
                }
            }
        }
        Err(last)
    }

    /// Encodes it, and once more with the simpler encoder for AAC if the usual one hangs.
    fn encode_film(
        &self,
        film: &Film<'_>,
        mut args: Vec<OsString>,
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Written, RecorderError> {
        let hung = || RecorderError::Ffmpeg {
            what: format!("exporting {}", to.display()),
            message: "ffmpeg did not get any further".to_owned(),
        };
        if let Some(written) = self.encode_film_once(film, &args, to, halt, progress)? {
            return Ok(written);
        }
        let Some(at) = args.iter().position(|arg| arg == "aac") else {
            return Err(hung());
        };
        log::warn!("{}", hung());
        args.splice(at + 1..at + 1, ["-aac_coder", "fast"].map(OsString::from));
        self.encode_film_once(film, &args, to, halt, progress)?
            .ok_or_else(hung)
    }

    /// `None` if it hangs.
    fn encode_film_once(
        &self,
        film: &Film<'_>,
        args: &[OsString],
        to: &Path,
        halt: &Halt,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Option<Written>, RecorderError> {
        let shape = film.shape();
        let mut command = self.encoders.ffmpeg().command();
        command.args(["-nostats", "-stats_period", "0.25"]);
        command.args(["-progress", "pipe:1"]).args(args);
        let what = format!("exporting {}", to.display());
        let mut running = Running::start_with(&mut command, what.clone(), Input::Pipe)?;
        let stop = StopSwitch::default();
        stop.watch(&running.tree);
        halt.watch(stop.stopper());
        let (pipe, encoder) = (running.pipe.take(), running.tree.clone());
        let is_over = AtomicBool::new(false);
        let made = std::thread::scope(|scope| {
            let made = scope.spawn(|| {
                let is_over = || is_over.load(Ordering::Acquire) || halt.is_set();
                let made = pipe.map_or(Ok(None), |pipe| feed_film(film, pipe, &is_over));
                if made.is_err() {
                    // It would complete a file that ends too early.
                    encoder.kill();
                }
                made
            });
            let is_through = self.follow(shape.length, &mut running, progress);
            if !is_through {
                running.tree.kill();
            }
            // Nobody needs any more of it.
            is_over.store(true, Ordering::Release);
            let made = made.join().unwrap_or_else(|_| {
                Err(RecorderError::Ffmpeg {
                    what,
                    message: "the pictures could not be made".to_owned(),
                })
            });
            is_through.then_some(made)
        });
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        let Some(made) = made else {
            return Ok(None);
        };
        // If ffmpeg ended by itself, it knows why, and the pictures only had nowhere to go.
        let damage = match made {
            Err(RecorderError::Closed) => None,
            made => made?,
        };
        running.failure().map_or(
            Ok(Some(Written {
                damage,
                ..Written::default()
            })),
            Err,
        )
    }
}

/// Writes all of a film into the pipe, which is closed then.
fn feed_film(
    film: &Film<'_>,
    mut to: ChildStdin,
    is_over: &dyn Fn() -> bool,
) -> Result<Option<String>, RecorderError> {
    let shape = film.shape();
    let video = shape
        .pictures
        .map(|(CanvasSize { width, height }, _)| RawVideo {
            width,
            height,
            rate: shape.rate,
        });
    if to
        .write_all(&feed_header(video, usize::from(shape.has_sound)))
        .is_err()
    {
        return Ok(None);
    }
    let sound = 1 + u8::from(video.is_some());
    let mut bytes: Vec<u8> = Vec::new();
    let mut write = |at: Duration, piece: FilmPiece<'_>| -> io::Result<()> {
        match piece {
            FilmPiece::Picture(picture) => feed_block(&mut to, 1, at, picture),
            FilmPiece::Sound(stereo) => {
                bytes.clear();
                bytes.extend(stereo.iter().flat_map(|sample| sample.to_le_bytes()));
                feed_block(&mut to, sound, at, &bytes)
            }
        }
    };
    film.run(&mut write, is_over)
}

/// Numbers the pictures and encodes everything.
fn film_args(shape: &FilmShape, encoder: Option<&Encoder>, to: &Path) -> Vec<OsString> {
    let settings = &shape.settings;
    let mut args: Vec<OsString> = Vec::new();
    let device = encoder.iter().flat_map(|encoder| encoder.device_args());
    args.extend(device.map(OsString::from));
    add(&mut args, "-f matroska -i pipe:0");
    let mut chains = Vec::new();
    let mut output = Vec::new();
    if let Some((encoder, (size, _))) = encoder.zip(shape.pictures) {
        let rate = shape.rate;
        let mut video =
            encoder.output_args(settings.video.quality, (size.width, size.height), rate);
        // The times in the stream are rounded, but there is one picture for each step.
        let mut chain = format!(
            "settb={}/{},setpts=N,setparams=range=tv:colorspace=bt709,format=nv12",
            rate.den(),
            rate.num()
        );
        // There is one filter per stream, and this encoder has one of its own.
        if let Some(at) = video.iter().position(|arg| arg == "-vf") {
            let filter: Vec<String> = video.drain(at..(at + 2).min(video.len())).collect();
            chain = format!("{chain},{}", filter[1..].join(","));
        }
        if let Some(at) = video.iter().position(|arg| arg == "-fps_mode")
            && let Some(mode) = video.get_mut(at + 1)
        {
            "cfr".clone_into(mode);
        }
        chains.push(format!("[0:v:0]{chain}[v]"));
        add(&mut output, "-map [v]");
        output.extend(video.into_iter().map(OsString::from));
        add(&mut output, &format!("-r {rate}"));
    }
    let format = match shape.format {
        FilmFormat::Sound(format) => Some(format),
        _ => None,
    };
    if shape.has_sound {
        let block = if format.is_some() { 4096 } else { 1024 };
        chains.push(format!(
            "[0:a:0]aresample=async=1:min_hard_comp=0.01:first_pts=0,{}[a]",
            even_blocks(block)
        ));
        add(&mut output, "-map [a]");
        output.extend(sound_args(&settings.sound, format, None));
    }
    args.push("-filter_complex".into());
    args.push(chains.join(";").into());
    args.extend(output);
    add(&mut args, "-map_metadata -1 -map_chapters -1");
    add(&mut args, "-max_muxing_queue_size 4096");
    match format {
        Some(format) => args.extend(format.container_args().iter().map(OsString::from)),
        None => add(
            &mut args,
            container(to, encoder.map(|encoder| encoder.codec)),
        ),
    }
    args.push(super::input(to));
    args
}
