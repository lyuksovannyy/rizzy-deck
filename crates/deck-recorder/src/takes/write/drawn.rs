//! The pictures of a file with something drawn on them, on their way from the ffmpeg that decodes to the one that
//! encodes.
//!
//! Whoever encodes reads the file as well, for its sounds and names, so everything about these is as in
//! [`encode_args`](super::encode_args). It gets the pictures without times, in the size of the new file, and numbers
//! them as they were in the old one.
//!
//! An effect on a sound could take the same way: a third input with the samples of that sound.

use super::super::decode::{Frames, Running, input, seek_args};
use super::super::draw::{DrawAsk, VideoDrawer};
use super::super::edit::EditedVideo;
use super::{Kept, WARM_UP, WriteAsk, add, damage, new_times, picture_format, reserve};
use crate::error::RecorderError;
use crate::ffmpeg::Ffmpeg;
use crate::scene::CanvasSize;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;

/// How the pictures of a file are drawn on.
pub(super) struct Drawing<'a> {
    ask: &'a WriteAsk,
    video: EditedVideo<'a>,
    size: CanvasSize,
    kept: Kept,
    /// The standard input is taken by the pictures.
    chapters: Option<TextFile>,
}

/// A small file that is there as long as this.
struct TextFile(PathBuf);

impl Drop for TextFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0) {
            log::warn!("{} stays: {error}", self.0.display());
        }
    }
}

impl<'a> Drawing<'a> {
    /// `size` is that of the new pictures, and `to` is the new file, beside which there is room for others.
    pub fn new(
        ask: &'a WriteAsk,
        video: EditedVideo<'a>,
        size: CanvasSize,
        to: &Path,
    ) -> Result<Self, RecorderError> {
        let chapters = match &ask.chapters {
            Some(text) => {
                let file = TextFile(reserve(to, "chapters")?);
                let failed = RecorderError::io(format!("cannot write {}", file.0.display()));
                std::fs::write(&file.0, text).map_err(failed)?;
                Some(file)
            }
            None => None,
        };
        Ok(Self {
            ask,
            video,
            size,
            kept: Kept::of(ask),
            chapters,
        })
    }

    /// The inputs of whoever encodes, after the file itself.
    pub fn add_inputs(&self, args: &mut Vec<OsString>) {
        if let Some(TextFile(file)) = &self.chapters {
            add(args, "-f ffmetadata -i");
            args.push(input(file));
        }
        let CanvasSize { width, height } = self.size;
        let kind = format!("-f rawvideo -pixel_format nv12 -video_size {width}x{height}");
        add(
            args,
            &format!("{kind} -framerate {} -i pipe:0", self.kept.rate),
        );
    }

    /// Which of its inputs has the pictures.
    pub fn input(&self) -> String {
        format!("{}:v:0", 1 + usize::from(self.chapters.is_some()))
    }

    /// The filter for them. Nothing says what their colors are, so that is said here.
    pub fn chain(&self) -> String {
        format!(
            "setpts=PTS+{},{},setparams=range=tv:colorspace=bt709,format=nv12",
            self.kept.first,
            new_times(self.ask)
        )
    }

    /// Lets an ffmpeg decode the pictures that are kept.
    pub fn start(&self, ffmpeg: &Ffmpeg) -> Result<Running, RecorderError> {
        let begin = self.ask.origin().saturating_sub(WARM_UP);
        let mut args = seek_args(begin, self.ask.file_start);
        add(&mut args, "-copyts -i");
        args.push(input(&self.ask.file));
        let (kept, format) = (self.kept.chain(self.ask), picture_format(self.size));
        add(&mut args, "-map 0:V:0 -vf");
        args.push(format!("{kept},{format}").into());
        add(&mut args, "-fps_mode passthrough -f rawvideo pipe:1");
        let mut command = ffmpeg.command();
        command.args(args);
        let what = format!("reading {}", self.ask.file.display());
        Running::start(&mut command, what)
    }

    /// Draws on every picture and hands it on, until there are no more or nobody wants them. Returns what could not
    /// be read.
    pub fn feed(
        &self,
        mut from: Running,
        to: Option<ChildStdin>,
    ) -> Result<Option<String>, RecorderError> {
        let Some(mut to) = to else {
            return Ok(None);
        };
        let mut frames = Frames::new(self.size);
        let mut drawer = VideoDrawer::new();
        let mut drawn = Vec::new();
        for number in 0..self.kept.count {
            let at = self.kept.rate.time_of(self.kept.first + number);
            let Some(picture) = frames.next(&mut from, at)? else {
                break;
            };
            let ask = DrawAsk {
                edit: &self.ask.edit,
                video: self.video,
                size: self.size,
                length: self.ask.length,
                at,
            };
            drawer.draw_nv12(&ask, &picture, &mut drawn);
            if to.write_all(&drawn).is_err() {
                // It has ended, and says itself why.
                return Ok(None);
            }
        }
        if let Some(error) = from.failure() {
            return Err(error);
        }
        // Only now, or a file that ends too early would be completed.
        drop(to);
        Ok(damage(self.ask, &from))
    }
}
