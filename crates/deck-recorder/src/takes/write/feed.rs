//! What of a file is made in this program, on its way from the ffmpeg that decodes to the one that encodes: the
//! pictures that something is drawn on, and the sounds with effects.
//!
//! Whoever encodes reads the file as well, for its names and for what is not changed, so everything about these is as
//! in [`encode_args`](super::encode_args). What is changed comes as one Matroska stream through its standard input, as
//! it does while recording, with the times of the new file.
//!
//! Reading, drawing, the effects on the sounds and writing have a thread each. The queues between them are short, as
//! pictures are large.

use super::super::decode::{FfmpegSounds, Frames, Running, input, seek_args, sound_args};
use super::super::draw::{DrawAsk, VideoDrawer};
use super::super::edit::{EditedVideo, SoundEdit};
use super::super::media::{Halt, SoundAsk, SoundInput, Stopper};
use super::super::sound::{
    CHAIN_BLOCK, SOUND_RATE, SoundChain, fade_sound, frame_at, run_in_from, time_of,
};
use super::{Kept, WARM_UP, WriteAsk, add, damage, picture_format, reserve};
use crate::error::RecorderError;
use crate::ffmpeg::Ffmpeg;
use crate::mkv::{RawVideo, feed_block, feed_header};
use crate::scene::CanvasSize;
use bytes::Bytes;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::media::VideoFrame;
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{Scope, ScopedJoinHandle};
use std::time::Duration;

/// Pictures that wait for the next thread.
const PICTURES: usize = 3;
/// Blocks of sound that do: a second, so that the pictures have to wait for them only at the start.
const BLOCKS: usize = 100;
/// So much more is read than is needed. The end of a damaged file is only noticed there.
const BEYOND: u64 = SOUND_RATE as u64 / 5;

/// How what is changed in a file is made.
pub(super) struct Feed<'a> {
    ask: &'a WriteAsk,
    pictures: Option<Drawing<'a>>,
    sounds: Vec<ChangedSound>,
    /// The standard input is taken.
    chapters: Option<TextFile>,
}

/// How its pictures are drawn on.
struct Drawing<'a> {
    video: EditedVideo<'a>,
    /// In which size they are decoded, and what becomes of that.
    read: CanvasSize,
    size: CanvasSize,
    kept: Kept,
}

/// A sound with effects.
struct ChangedSound {
    /// Its place among the audio streams of the file.
    stream: usize,
    edit: SoundEdit,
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

/// What decodes the file for a [`Feed`].
pub(super) struct Sources {
    pictures: Option<Running>,
    sounds: Option<FfmpegSounds>,
}

impl Sources {
    /// Lets this end them.
    pub fn watched_by(&self, halt: &Halt) {
        for stopper in self.stoppers() {
            halt.watch(stopper);
        }
    }

    pub fn stoppers(&self) -> Vec<Stopper> {
        let trees = [
            self.pictures.as_ref().map(|running| running.tree.clone()),
            self.sounds.as_ref().map(FfmpegSounds::tree),
        ];
        let stoppers = trees.into_iter().flatten();
        stoppers
            .map(|tree| Stopper::new(move || tree.kill()))
            .collect()
    }
}

/// What a thread that reads comes back with: what could not be read.
type Read = Result<Option<String>, RecorderError>;

/// Something changed, with its time on the clock of the new file.
struct Block<T> {
    at: Duration,
    data: T,
}

impl<'a> Feed<'a> {
    /// `size` is that of the new pictures, if they are encoded, and `to` is the new file, beside which there is room
    /// for others. `None` if nothing has to be made here.
    pub fn new(
        ask: &'a WriteAsk,
        size: Option<CanvasSize>,
        to: &Path,
    ) -> Result<Option<Self>, RecorderError> {
        let video = ask.edited().filter(|_| ask.is_drawn_on());
        let pictures = video.zip(size).map(|(video, size)| Drawing {
            // What is cut off depends on every pixel. Everything else can be drawn in the size of the result, to
            // which ffmpeg brings it.
            read: match video.canvas(&ask.edit) == video.whole() {
                true => size,
                false => video.whole(),
            },
            video,
            size,
            kept: Kept::of(ask),
        });
        let sounds = ask.sounds.iter().filter(|sound| ask.is_changed(sound));
        let sounds: Vec<_> = sounds
            .map(|sound| ChangedSound {
                stream: sound.stream,
                edit: ask.edit.track(&sound.id).sound,
            })
            .collect();
        if pictures.is_none() && sounds.is_empty() {
            return Ok(None);
        }
        let chapters = match &ask.chapters {
            Some(text) => {
                let file = TextFile(reserve(to, "chapters")?);
                let failed = RecorderError::io(format!("cannot write {}", file.0.display()));
                std::fs::write(&file.0, text).map_err(failed)?;
                Some(file)
            }
            None => None,
        };
        Ok(Some(Self {
            ask,
            pictures,
            sounds,
            chapters,
        }))
    }

    /// The inputs of whoever encodes, after the file itself.
    pub fn add_inputs(&self, args: &mut Vec<OsString>) {
        if let Some(TextFile(file)) = &self.chapters {
            add(args, "-f ffmetadata -i");
            args.push(input(file));
        }
        add(args, "-f matroska -i pipe:0");
    }

    fn input(&self) -> usize {
        1 + usize::from(self.chapters.is_some())
    }

    /// Where the pictures come from, and the filter for them.
    pub fn picture_chain(&self) -> Option<(String, String)> {
        self.pictures.as_ref()?;
        let chain = "settb=AVTB,setparams=range=tv:colorspace=bt709,format=nv12";
        Some((format!("{}:v:0", self.input()), chain.to_owned()))
    }

    /// Where this sound of the file comes from, if it is changed.
    pub fn sound_input(&self, stream: usize) -> Option<String> {
        let mut sounds = self.sounds.iter();
        let place = sounds.position(|sound| sound.stream == stream)?;
        Some(format!("{}:a:{place}", self.input()))
    }

    /// Begins to decode what is needed.
    pub fn start(&self, ffmpeg: &Ffmpeg) -> Result<Sources, RecorderError> {
        let what = format!("reading {}", self.ask.file.display());
        let pictures = self.pictures.as_ref().map(|drawing| {
            let mut command = ffmpeg.command();
            command.args(drawing.args(self.ask));
            Running::start(&mut command, what.clone())
        });
        let pictures = pictures.transpose()?;
        let sounds = (!self.sounds.is_empty()).then(|| {
            let sounds = self.sounds.iter().map(|sound| SoundInput {
                file: self.ask.file.clone(),
                stream: sound.stream,
                file_start: self.ask.file_start,
            });
            // As the player asks for them.
            let ask = SoundAsk {
                at: time_of(self.first_read()),
                sounds: sounds.collect(),
            };
            let mut command = ffmpeg.command();
            command.args(sound_args(&ask));
            Running::start(&mut command, what).map(FfmpegSounds::new)
        });
        Ok(Sources {
            pictures,
            sounds: sounds.transpose()?,
        })
    }

    /// The first frame that is saved of the sounds, and the one after the last.
    fn sound_range(&self) -> (u64, u64) {
        let start = self.ask.sound_origin();
        (frame_at(start), frame_at(self.ask.range().end))
    }

    /// The first frame that has to be read, for all sounds.
    fn first_read(&self) -> u64 {
        let begin = self.sound_range().0;
        let starts = self.sounds.iter().map(|sound| sound.start(begin));
        starts.min().unwrap_or(begin)
    }

    /// Makes everything and hands it on, until there is no more or nobody wants it. Returns what could not be read.
    /// `give_up` ends whoever encodes, which would complete a file that ends too early. What goes wrong when that
    /// `is_over` is no problem.
    pub fn run(
        &self,
        from: Sources,
        to: Option<ChildStdin>,
        is_over: &AtomicBool,
        give_up: impl Fn(),
    ) -> Read {
        let Some(mut to) = to else {
            return Ok(None);
        };
        std::thread::scope(|scope| {
            let mut threads = Vec::new();
            let pictures = self.pictures.as_ref().zip(from.pictures);
            let pictures = pictures.map(|(drawing, from)| {
                let (thread, made) = drawing.spawn(self.ask, from, scope);
                threads.push(thread);
                made
            });
            let sounds = from.sounds.map(|from| {
                let (sender, made) = flume::bounded(BLOCKS);
                threads.push(scope.spawn(move || self.change_sounds(from, &sender)));
                made
            });
            // If this fails, it has ended, and says itself why.
            let is_through = self.write(&mut to, pictures, sounds).is_ok();
            let mut damage = None;
            for thread in threads {
                let read = thread.join().unwrap_or_else(|_| {
                    Err(RecorderError::Ffmpeg {
                        what: format!("saving {}", self.ask.file.display()),
                        message: "the changes could not be made".to_owned(),
                    })
                });
                match read {
                    Ok(found) => damage = damage.or(found),
                    Err(error) if is_through && !is_over.load(Ordering::Acquire) => {
                        give_up();
                        return Err(error);
                    }
                    Err(_) => {}
                }
            }
            // Only now, for the same reason.
            drop(to);
            Ok(damage)
        })
    }

    /// Writes everything in the order of its time.
    fn write(
        &self,
        to: &mut ChildStdin,
        pictures: Option<Receiver<Block<Bytes>>>,
        sounds: Option<Receiver<Block<Vec<u8>>>>,
    ) -> io::Result<()> {
        let video = self.pictures.as_ref().map(|drawing| RawVideo {
            width: drawing.size.width,
            height: drawing.size.height,
            rate: drawing.kept.rate,
        });
        to.write_all(&feed_header(video, self.sounds.len()))?;
        let first_sound = 1 + u8::from(video.is_some());
        let mut next = sounds.as_ref().and_then(|sounds| sounds.recv().ok());
        let mut until = |to: &mut ChildStdin, at: Duration| -> io::Result<()> {
            while let Some(block) = next.take_if(|block| block.at <= at) {
                let long = block.data.len() / self.sounds.len().max(1);
                for (track, data) in (first_sound..).zip(block.data.chunks_exact(long.max(1))) {
                    feed_block(to, track, block.at, data)?;
                }
                next = sounds.as_ref().and_then(|sounds| sounds.recv().ok());
            }
            Ok(())
        };
        for picture in pictures.iter().flatten() {
            until(to, picture.at)?;
            feed_block(to, 1, picture.at, &picture.data)?;
        }
        until(to, Duration::MAX)?;
        to.flush()
    }

    /// Lets the sounds go through their chains, and sends them next to each other.
    fn change_sounds(&self, mut from: FfmpegSounds, to: &Sender<Block<Vec<u8>>>) -> Read {
        let (begin, end) = self.sound_range();
        let fades = self.ask.edit.fades(self.ask.length);
        let count = self.sounds.len();
        // What came out of each and was not sent, and the chain with the first frame that it hears.
        let mut chains: Vec<_> = self
            .sounds
            .iter()
            .map(|sound| (SoundChain::new(sound.edit), sound.start(begin), Vec::new()))
            .collect();
        let new_time = |frame: u64| time_of(frame).saturating_sub(self.ask.range().start);
        let mut at = self.first_read();
        let mut sent = begin;
        let mut read = vec![0.0; 2 * CHAIN_BLOCK * count];
        let mut one = vec![0.0; 2 * CHAIN_BLOCK];
        while sent < end {
            from.fill(&mut read)?;
            for (place, (chain, start, made)) in chains.iter_mut().enumerate() {
                if at < *start {
                    continue;
                }
                let frames = one.as_chunks_mut::<2>().0.iter_mut();
                for (one, all) in frames.zip(read.chunks_exact(2 * count)) {
                    *one = [all[2 * place], all[2 * place + 1]];
                }
                chain.process(&mut one);
                // The time at which this was heard before the chain.
                let latency = chain.latency() as u64;
                let early = (begin + latency).saturating_sub(at);
                let early = usize::try_from(early).map_or(CHAIN_BLOCK, |n| n.min(CHAIN_BLOCK));
                made.extend_from_slice(&one[2 * early..]);
            }
            at += CHAIN_BLOCK as u64;
            while sent < end
                && chains
                    .iter()
                    .all(|(.., made)| made.len() >= 2 * CHAIN_BLOCK)
            {
                let left = usize::try_from(end - sent).unwrap_or(usize::MAX);
                let frames = left.min(CHAIN_BLOCK);
                let mut data = Vec::with_capacity(2 * frames * size_of::<f32>() * count);
                for (.., made) in &mut chains {
                    let mut block: Vec<f32> = made.drain(..2 * CHAIN_BLOCK).collect();
                    block.truncate(2 * frames);
                    fade_sound(fades, sent, &mut block);
                    data.extend(block.into_iter().flat_map(f32::to_le_bytes));
                }
                let at = new_time(sent);
                if to.send(Block { at, data }).is_err() {
                    return Ok(None);
                }
                sent += frames as u64;
            }
        }
        for _ in 0..BEYOND / CHAIN_BLOCK as u64 {
            from.fill(&mut read)?;
        }
        Ok(from.finish())
    }
}

impl ChangedSound {
    /// The first frame that its chain has to hear, for what is saved from `begin` on. It is the start of a block, as
    /// in the player.
    fn start(&self, begin: u64) -> u64 {
        let latency = SoundChain::latency_of(self.edit) as u64;
        run_in_from(begin + latency, SoundChain::run_in(self.edit))
    }
}

impl Drawing<'_> {
    /// Lets an ffmpeg decode the pictures that are kept.
    fn args(&self, ask: &WriteAsk) -> Vec<OsString> {
        let begin = ask.origin().saturating_sub(WARM_UP);
        let mut args = seek_args(begin, ask.file_start);
        add(&mut args, "-copyts -i");
        args.push(input(&ask.file));
        let (kept, format) = (self.kept.chain(ask), picture_format(self.read));
        add(&mut args, "-map 0:V:0 -vf");
        args.push(format!("{kept},{format}").into());
        add(&mut args, "-fps_mode passthrough -f rawvideo pipe:1");
        args
    }

    /// Reads the pictures in one thread and draws on them in another. The first of them says what could not be read.
    fn spawn<'scope>(
        &'scope self,
        ask: &'scope WriteAsk,
        mut from: Running,
        scope: &'scope Scope<'scope, '_>,
    ) -> (ScopedJoinHandle<'scope, Read>, Receiver<Block<Bytes>>) {
        let (sender, read) = flume::bounded::<VideoFrame>(PICTURES);
        let reader = scope.spawn(move || {
            let mut frames = Frames::new(self.read);
            for number in 0..self.kept.count {
                let at = self.kept.rate.time_of(self.kept.first + number);
                let Some(picture) = frames.next(&mut from, at)? else {
                    break;
                };
                if sender.send(picture).is_err() {
                    return Ok(None);
                }
            }
            match from.failure() {
                Some(error) => Err(error),
                None => Ok(damage(ask, &from)),
            }
        });
        let (sender, drawn) = flume::bounded(PICTURES);
        scope.spawn(move || {
            let mut drawer = VideoDrawer::new();
            let start = ask.range().start;
            for picture in read {
                let how = DrawAsk {
                    edit: &ask.edit,
                    video: self.video,
                    size: self.size,
                    length: ask.length,
                    at: picture.pts(),
                };
                let data = drawer.draw_nv12(&how, &picture);
                // The first one may have begun before.
                let at = picture.pts().saturating_sub(start);
                if sender.send(Block { at, data }).is_err() {
                    return;
                }
            }
        });
        (reader, drawn)
    }
}
