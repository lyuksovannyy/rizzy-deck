//! Reading ahead: a thread per video and one for all sounds, and what the player has of them.
//!
//! A reader blocks on its file or on a full queue, so a player that stands still costs nothing. What was
//! seen and heard a moment ago is kept, so that going back a few pictures, or playing on after a pause,
//! needs no file to be opened again.

use super::decode::READING;
use super::media::{Halt, Media, PictureAsk, PictureStream, SoundAsk, SoundInput, SoundStream};
use super::sound::{SOUND_RATE, frame_at, run_in_from, time_of};
use super::strip::within;
use super::take::{Part, Sound, Tile};
use crate::error::RecorderError;
use crate::pacing::FrameRate;
use deck_core::flume::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use deck_core::media::VideoFrame;
use std::collections::VecDeque;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Tells the player that there is something new.
pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

/// Pictures that wait to be shown: a fifth of a second. A busy computer lets ffmpeg wait for longer than the
/// four that would be enough otherwise.
const PICTURES_AHEAD: usize = 12;
/// Pictures that were shown and are kept for going back.
pub(super) const PICTURES_BEHIND: usize = 30;
/// The next file of a video is opened this long before it is its turn.
const OPEN_EARLY: Duration = Duration::from_secs(2);
/// How often somebody who waits looks whether it is over.
const LOOK: Duration = Duration::from_millis(50);
/// Frames that are read at once: 10 ms.
const BLOCK: usize = SOUND_RATE as usize / 100;
/// Blocks that wait in the queue, and as many again in the player.
const BLOCKS_AHEAD: usize = 40;
/// Frames that were heard and are kept: half a second, and more if there are effects.
const FRAMES_BEHIND: u64 = SOUND_RATE as u64 / 2;

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>, String> {
    let thread = std::thread::Builder::new().name(name.to_owned());
    thread
        .spawn(work)
        .map_err(|error| format!("no thread could be started: {error}"))
}

/// How a video is read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PictureSetup {
    pub rate: FrameRate,
    /// The box into which the pictures of all its files are scaled.
    pub size: (u32, u32),
    pub use_hardware: bool,
}

/// The pictures of a video from some time on.
pub(super) struct PictureFeed {
    pub setup: PictureSetup,
    /// The time of its first picture.
    pub start: Duration,
    items: Receiver<Result<VideoFrame, RecorderError>>,
    /// Those whose time has come, the newest last.
    behind: VecDeque<VideoFrame>,
    ahead: VecDeque<VideoFrame>,
    has_ended: bool,
    problem: Option<String>,
    halt: Halt,
    reader: Option<JoinHandle<()>>,
}

impl PictureFeed {
    /// Begins with the picture that is on at this time.
    pub fn open(
        media: Arc<dyn Media>,
        tile: &Tile,
        at: Duration,
        setup: PictureSetup,
        wake: Wake,
    ) -> Self {
        let (sender, items) = flume::bounded(PICTURES_AHEAD);
        let halt = Halt::default();
        let first = setup.rate.index_at(at);
        let reader = PictureReader {
            media,
            parts: tile.parts.clone(),
            setup,
            sender,
            halt: halt.clone(),
            wake,
        };
        let reader = spawn("deck-pictures", move || reader.run(first));
        let (reader, problem) = match reader {
            Ok(reader) => (Some(reader), None),
            Err(problem) => (None, Some(problem)),
        };
        Self {
            setup,
            start: setup.rate.time_of(first),
            items,
            behind: VecDeque::new(),
            ahead: VecDeque::new(),
            has_ended: false,
            problem,
            halt,
            reader,
        }
    }

    /// Moves on to this time.
    pub fn advance(&mut self, at: Duration) {
        loop {
            if self.ahead.is_empty() {
                match self.items.try_recv() {
                    Ok(Ok(picture)) => self.ahead.push_back(picture),
                    Ok(Err(error)) => {
                        self.problem = Some(error.to_string());
                        continue;
                    }
                    Err(TryRecvError::Empty) => return,
                    Err(TryRecvError::Disconnected) => {
                        self.has_ended = true;
                        return;
                    }
                }
            }
            let Some(picture) = self.ahead.pop_front_if(|picture| picture.pts() <= at) else {
                return;
            };
            if self.behind.len() > PICTURES_BEHIND {
                self.behind.pop_front();
            }
            self.behind.push_back(picture);
        }
    }

    /// The next picture, for whoever takes them one after the other and not in time. Blocks until it is there; `None` if
    /// there is no more. Not together with [`Self::advance`].
    pub fn wait_for_next(
        &mut self,
        is_over: &dyn Fn() -> bool,
    ) -> Result<Option<VideoFrame>, RecorderError> {
        loop {
            match self.items.recv_timeout(LOOK) {
                Ok(Ok(picture)) => return Ok(Some(picture)),
                Ok(Err(error)) => self.problem = Some(error.to_string()),
                Err(RecvTimeoutError::Timeout) if is_over() => return Err(RecorderError::Closed),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    /// The picture of the time it was moved to.
    pub fn now(&self) -> Option<&VideoFrame> {
        self.behind.back()
    }

    /// Whether [`Self::now`] is the right one for this time, and not only the last one that is there. Before
    /// its start there is nothing to wait for.
    pub fn is_ready(&self, at: Duration) -> bool {
        let rate = self.setup.rate;
        let wanted = rate.time_of(rate.index_at(at));
        self.has_ended
            || at < self.start
            || !self.ahead.is_empty()
            || self.now().is_some_and(|now| now.pts() >= wanted)
    }

    /// Whether it gets to this time without opening the file again: a little ahead, or as far back as pictures
    /// are kept. One that was opened just now is on its way there. Otherwise, holding down the key for a step
    /// back would open the file again and again, without a picture before the key is let go.
    pub fn reaches(&self, at: Duration) -> bool {
        let (first, last) = match self.behind.front().zip(self.now()) {
            Some((first, last)) => (first.pts(), last.pts()),
            None if self.has_ended => return false,
            None => (self.start, self.start),
        };
        let rate = self.setup.rate;
        let index = rate.index_at(at);
        first <= rate.time_of(index) && index <= rate.index_at(last) + PICTURES_BEHIND as u64
    }

    /// Goes back to this time, which it [`reaches`](Self::reaches).
    pub fn rewind(&mut self, at: Duration) {
        while self.behind.len() > 1
            && let Some(picture) = self.behind.pop_back_if(|picture| picture.pts() > at)
        {
            self.ahead.push_front(picture);
        }
    }

    /// Whether no more pictures come.
    pub fn has_ended(&self) -> bool {
        self.has_ended
    }

    /// Why it cannot be read.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Ends it without waiting for the reader.
    pub fn close(mut self) -> Option<JoinHandle<()>> {
        self.halt.set();
        self.reader.take()
    }
}

struct PictureReader {
    media: Arc<dyn Media>,
    parts: Vec<Part>,
    setup: PictureSetup,
    sender: Sender<Result<VideoFrame, RecorderError>>,
    halt: Halt,
    wake: Wake,
}

impl PictureReader {
    /// The number of the first picture that belongs to the next part.
    fn end_of(&self, part: usize) -> Option<u64> {
        let from = self.parts.get(part + 1)?.from;
        let index = self.setup.rate.index_at(from);
        Some(index + u64::from(self.setup.rate.time_of(index) < from))
    }

    fn open(&self, part: usize, index: u64) -> Result<Box<dyn PictureStream>, RecorderError> {
        let part = &self.parts[part];
        let info = match part.picture {
            Some(info) => info,
            // It says why it could not be measured.
            None => (self.media.probe(&part.file, &self.halt)?.picture)
                .ok_or(RecorderError::NothingToPlay)?,
        };
        let stream = self.media.pictures(&PictureAsk {
            file: part.file.clone(),
            file_start: part.file_start,
            origin: part.origin,
            at: self.setup.rate.time_of(index),
            rate: self.setup.rate,
            size: within((info.width, info.height), self.setup.size),
            use_hardware: self.setup.use_hardware,
        })?;
        self.halt.watch(stream.stopper());
        Ok(stream)
    }

    /// False once nobody wants any more.
    fn send(&self, item: Result<VideoFrame, RecorderError>) -> bool {
        let is_wanted = !self.halt.is_set() && self.sender.send(item).is_ok();
        (self.wake)();
        is_wanted
    }

    fn run(self, mut index: u64) {
        let rate = self.setup.rate;
        let now = rate.time_of(index);
        let mut part = self.parts.iter().rposition(|part| part.from <= now);
        let mut next: Option<Result<Box<dyn PictureStream>, RecorderError>> = None;
        while !self.halt.is_set() {
            // Before the first part it is black, which the file of that part says.
            let now = part.unwrap_or(0);
            if now >= self.parts.len() {
                break;
            }
            let end = self.end_of(now);
            let early = rate.index_at(OPEN_EARLY);
            let stream = next.take().unwrap_or_else(|| self.open(now, index));
            let result = stream.and_then(|mut stream| {
                while end.is_none_or(|end| index < end) {
                    if let Some(end) = end
                        && next.is_none()
                        && index + early >= end
                    {
                        next = Some(self.open(now + 1, end));
                    }
                    let Some(picture) = stream.next()? else {
                        break;
                    };
                    if !self.send(Ok(picture.with_pts(rate.time_of(index)))) {
                        break;
                    }
                    index += 1;
                }
                Ok(())
            });
            if self.halt.is_set() || self.sender.is_disconnected() {
                break;
            }
            if let Err(error) = result
                && !self.send(Err(error))
            {
                break;
            }
            let Some(end) = end else {
                break;
            };
            index = index.max(end);
            part = Some(now + 1);
        }
        // The queue closes before the player is told to look at it.
        drop(self.sender);
        (self.wake)();
    }
}

enum SoundItem {
    /// A block of all sounds next to each other.
    Block(Vec<f32>),
    /// The sound with this place among those that are read is silent, and why.
    Broken(usize, String),
}

/// Several sounds from some time on.
pub(super) struct SoundFeed {
    /// The places in [`Take::sounds`](super::Take::sounds).
    pub sounds: Vec<usize>,
    /// The first frame that is to be heard, counted from the start of the take.
    pub start: u64,
    /// The first one that is there. What lies between is for the effects, which have to hear it first.
    from: u64,
    /// How many frames before the cursor are kept.
    behind: u64,
    /// How much further than the cursor the effects read, as what they do comes out later.
    pub ahead: u64,
    /// The next frame that is wanted.
    pub cursor: u64,
    items: Receiver<SoundItem>,
    /// The number of its first frame, and a block.
    blocks: VecDeque<(u64, Vec<f32>)>,
    end: u64,
    problems: Vec<(usize, String)>,
    /// All that cannot be read, by place in [`Take::sounds`](super::Take::sounds).
    broken: Vec<usize>,
    halt: Halt,
    reader: Option<JoinHandle<()>>,
}

impl SoundFeed {
    pub fn open(
        media: Arc<dyn Media>,
        all: &[Sound],
        sounds: Vec<usize>,
        (start, run_in): (u64, u64),
        wake: Wake,
    ) -> Self {
        let from = run_in_from(start, run_in);
        let from = if run_in == 0 { start } else { from };
        let (sender, items) = flume::bounded(BLOCKS_AHEAD);
        let halt = Halt::default();
        let reader = SoundReader {
            media,
            parts: (sounds.iter().map(|index| all[*index].parts.clone())).collect(),
            broken: Vec::new(),
            sender,
            halt: halt.clone(),
            wake,
        };
        let reader = spawn("deck-sounds", move || reader.run(from));
        let mut problems = Vec::new();
        let reader = reader
            .map_err(|problem| {
                problems.extend(sounds.iter().map(|index| (*index, problem.clone())));
            })
            .ok();
        Self {
            broken: problems.iter().map(|(index, _)| *index).collect(),
            sounds,
            start,
            from,
            behind: FRAMES_BEHIND + run_in,
            ahead: 0,
            cursor: start,
            items,
            blocks: VecDeque::new(),
            end: from,
            problems,
            halt,
            reader,
        }
    }

    /// Takes what is there out of the queue, up to half a second before it is needed.
    pub fn pull(&mut self) {
        let enough = (BLOCKS_AHEAD * BLOCK) as u64;
        while self.available() < enough {
            let Ok(item) = self.items.try_recv() else {
                break;
            };
            self.take(item);
        }
    }

    fn take(&mut self, item: SoundItem) {
        match item {
            SoundItem::Block(block) => {
                let frames = block.len() / (2 * self.sounds.len()).max(1);
                self.blocks.push_back((self.end, block));
                self.end += frames as u64;
            }
            SoundItem::Broken(place, problem) => {
                self.broken.push(self.sounds[place]);
                self.problems.push((self.sounds[place], problem));
            }
        }
    }

    /// Blocks until so many frames are there from the cursor on.
    pub fn wait_for(
        &mut self,
        frames: u64,
        is_over: &dyn Fn() -> bool,
    ) -> Result<(), RecorderError> {
        while self.available() < frames {
            match self.items.recv_timeout(LOOK) {
                Ok(item) => self.take(item),
                Err(RecvTimeoutError::Timeout) if is_over() => return Err(RecorderError::Closed),
                Err(RecvTimeoutError::Timeout) => {}
                // Sounds have no end, so whoever reads them has gone.
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(RecorderError::Ffmpeg {
                        what: READING.to_owned(),
                        message: "the sounds could not be read to the end".to_owned(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Goes on to this frame, or as far as there is something, past what comes too late to be heard. Otherwise
    /// a stream that took long to open would stay full of old sound, and never take over from another one.
    pub fn catch_up(&mut self, to: u64) {
        loop {
            self.pull();
            let late = to.min(self.end).saturating_sub(self.cursor);
            if late == 0 {
                return;
            }
            self.skip(usize::try_from(late).unwrap_or(usize::MAX));
        }
    }

    /// Whether this sound is known to be played by it.
    pub fn plays(&self, index: usize) -> bool {
        self.end > self.from && self.sounds.contains(&index) && !self.broken.contains(&index)
    }

    /// How many frames are there from the cursor on. All of them if there are no sounds, as silence needs no
    /// file.
    pub fn available(&self) -> u64 {
        match self.sounds.is_empty() || self.reader.is_none() {
            true => u64::MAX,
            false => self.end.saturating_sub(self.cursor + self.ahead),
        }
    }

    /// The first frame that is still there.
    pub fn first(&self) -> u64 {
        self.blocks.front().map_or(self.from, |(start, _)| *start)
    }

    /// Whether there is enough before this frame for effects that have to hear so much.
    pub fn reaches_back(&self, frame: u64, run_in: u64) -> bool {
        run_in == 0
            || self.sounds.is_empty()
            || self.reader.is_none()
            || self.first() <= run_in_from(frame, run_in)
    }

    /// Goes to a frame that is still or already there. False if it is not.
    pub fn go_to(&mut self, frame: u64) -> bool {
        let is_silent = self.sounds.is_empty() || self.reader.is_none();
        // It is on its way to where it starts.
        let end = self.end.max(self.start);
        let is_there = is_silent || (self.first()..=end).contains(&frame);
        if is_there {
            self.cursor = frame;
        }
        is_there
    }

    /// Writes left and right of one of the sounds, from this frame on.
    pub fn copy(&self, place: usize, first: u64, stereo: &mut [f32]) {
        stereo.fill(0.0);
        let channels = 2 * self.sounds.len();
        let last = first + (stereo.len() / 2) as u64;
        for (start, block) in &self.blocks {
            let end = start + (block.len() / channels) as u64;
            let (from, to) = (first.max(*start), last.min(end));
            if from >= to {
                continue;
            }
            let block =
                &block[(from - start) as usize * channels..(to - start) as usize * channels];
            let out = &mut stereo[2 * (from - first) as usize..];
            for (frame, out) in block.chunks_exact(channels).zip(out.as_chunks_mut::<2>().0) {
                *out = [frame[2 * place], frame[2 * place + 1]];
            }
        }
    }

    /// Moves the cursor on, and forgets what was heard long ago.
    pub fn skip(&mut self, frames: usize) {
        self.cursor += frames as u64;
        while let Some((_, (second, _))) = self.blocks.front().zip(self.blocks.get(1))
            && second + self.behind <= self.cursor
        {
            self.blocks.pop_front();
        }
    }

    /// Sounds that cannot be read, since the last time this was asked.
    pub fn take_problems(&mut self) -> Vec<(usize, String)> {
        std::mem::take(&mut self.problems)
    }

    /// Ends it without waiting for the reader.
    pub fn close(mut self) -> Option<JoinHandle<()>> {
        self.halt.set();
        self.reader.take()
    }
}

struct SoundReader {
    media: Arc<dyn Media>,
    /// The parts of each sound.
    parts: Vec<Vec<Part>>,
    /// What cannot be read: the places of the sound and of its part.
    broken: Vec<(usize, usize)>,
    sender: Sender<SoundItem>,
    halt: Halt,
    wake: Wake,
}

impl SoundReader {
    /// False once nobody wants any more.
    fn send(&self, item: SoundItem) -> bool {
        let is_wanted = !self.halt.is_set() && self.sender.send(item).is_ok();
        (self.wake)();
        is_wanted
    }

    /// The part of each sound that is on, without broken ones, and when that changes.
    fn on_at(&self, frame: u64) -> (Vec<(usize, usize)>, u64) {
        let now = time_of(frame);
        let on = self.parts.iter().enumerate().map(|(sound, parts)| {
            let part = parts.iter().rposition(|part| part.from <= now);
            // The file of the first part is silent before it begins.
            (sound, part.unwrap_or(0))
        });
        let on = on.filter(|at| !self.broken.contains(at)).collect();
        let starts = self.parts.iter().flatten().map(|part| frame_at(part.from));
        let next = starts.filter(|start| *start > frame).min();
        (on, next.unwrap_or(u64::MAX))
    }

    fn open(
        &self,
        on: &[(usize, usize)],
        frame: u64,
    ) -> Result<Box<dyn SoundStream>, RecorderError> {
        let sounds = on.iter().map(|(sound, part)| {
            let part = &self.parts[*sound][*part];
            SoundInput {
                file: part.file.clone(),
                stream: part.stream,
                file_start: part.file_start,
                origin: part.origin,
            }
        });
        let stream = self.media.sounds(&SoundAsk {
            at: time_of(frame),
            sounds: sounds.collect(),
        })?;
        self.halt.watch(stream.stopper());
        Ok(stream)
    }

    /// Finds out which of the sounds are to blame, and leaves them out from now on. False once nobody wants to
    /// know.
    fn blame(&mut self, on: &[(usize, usize)], frame: u64, error: &RecorderError) -> bool {
        let mut found = Vec::new();
        for one in on {
            let read = self
                .open(&[*one], frame)
                .and_then(|mut stream| stream.read(&mut [0.0; 2 * BLOCK]));
            if self.halt.is_set() {
                return false;
            }
            if let Err(error) = read {
                found.push((*one, error.to_string()));
            }
        }
        if found.is_empty() {
            // Each works alone, so nobody can tell. Trying again and again would not help.
            found.extend(on.iter().map(|one| (*one, error.to_string())));
        }
        for (one, problem) in found {
            self.broken.push(one);
            if !self.send(SoundItem::Broken(one.0, problem)) {
                return false;
            }
        }
        true
    }

    fn run(mut self, mut frame: u64) {
        let count = self.parts.len();
        while count > 0 && !self.halt.is_set() {
            let (on, until) = self.on_at(frame);
            let mut stream = match (!on.is_empty()).then(|| self.open(&on, frame)).transpose() {
                Ok(stream) => stream,
                Err(error) => match self.blame(&on, frame, &error) {
                    true => continue,
                    false => return,
                },
            };
            let mut read = vec![0.0; 2 * BLOCK * on.len()];
            while frame < until {
                let frames = usize::try_from(until - frame).map_or(BLOCK, |left| left.min(BLOCK));
                let read = &mut read[..2 * frames * on.len()];
                if let Some(stream) = &mut stream
                    && let Err(error) = stream.read(read)
                {
                    if self.halt.is_set() || !self.blame(&on, frame, &error) {
                        return;
                    }
                    break;
                }
                // Those that are left out are silent at their places.
                let mut block = vec![0.0; 2 * frames * count];
                for (from, to) in (read.chunks_exact((2 * on.len()).max(1)))
                    .zip(block.chunks_exact_mut(2 * count))
                {
                    for (stereo, (sound, _)) in from.as_chunks::<2>().0.iter().zip(&on) {
                        to[2 * sound..2 * sound + 2].copy_from_slice(stereo);
                    }
                }
                if !self.send(SoundItem::Block(block)) {
                    return;
                }
                frame += frames as u64;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::fake::{Asked, FakeMedia, picture_number, sample_at, take};
    use std::time::Instant;

    const SECOND: Duration = Duration::from_secs(1);

    fn quiet() -> Wake {
        Arc::new(|| {})
    }

    fn until(what: &str, mut is_so: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !is_so() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn join(reader: Option<JoinHandle<()>>) {
        reader.unwrap().join().unwrap();
    }

    const SETUP: PictureSetup = PictureSetup {
        rate: FrameRate::FPS_60,
        size: (64, 64),
        use_hardware: false,
    };

    #[test]
    fn pictures_are_read_ahead_and_kept_behind() {
        let take = take(&[(640, 360)], 0);
        let media = FakeMedia::of(&take);
        let at = |n: u64| FrameRate::FPS_60.time_of(n);
        let open = |from| {
            let media = Arc::new(media.clone());
            PictureFeed::open(media, &take.tiles[0], from, SETUP, quiet())
        };
        let mut feed = open(at(100));
        let go = |feed: &mut PictureFeed, n: u64| {
            until("the picture", || {
                feed.advance(at(n));
                feed.is_ready(at(n))
            });
            feed.now().and_then(picture_number)
        };
        assert_eq!(go(&mut feed, 100), Some(100));
        assert!(!feed.reaches(at(99)) && feed.reaches(at(101)));
        for n in 101..200 {
            assert_eq!(go(&mut feed, n), Some(n as u16));
        }
        // Back and forth, all from memory.
        assert!(feed.reaches(at(169)) && !feed.reaches(at(150)));
        feed.rewind(at(180));
        for n in 180..190 {
            assert_eq!(go(&mut feed, n), Some(n as u16));
        }
        let asked = media.asked().len();
        assert_eq!(asked, 1);
        // A time between two pictures belongs to the one before.
        assert_eq!(go(&mut feed, 189), Some(189));
        feed.advance(at(190) - Duration::from_millis(1));
        assert_eq!(feed.now().and_then(picture_number), Some(189));
        join(feed.close());

        // At the end the last picture stays.
        let mut feed = open(at(598));
        assert_eq!(go(&mut feed, 700), Some(599));
        join(feed.close());
        assert_eq!(media.open_streams(), 0);
    }

    #[test]
    fn a_full_queue_does_not_keep_a_feed_from_closing() {
        let take = take(&[(640, 360)], 1);
        let media = Arc::new(FakeMedia::of(&take));
        let feed = PictureFeed::open(media.clone(), &take.tiles[0], SECOND, SETUP, quiet());
        let sound = SoundFeed::open(media.clone(), &take.sounds, vec![0], (0, 0), quiet());
        until("the streams", || media.open_streams() == 2);
        std::thread::sleep(Duration::from_millis(30));
        join(feed.close());
        join(sound.close());
        assert_eq!(media.open_streams(), 0);
    }

    #[test]
    fn the_next_file_of_a_video_takes_over() {
        let mut take = take(&[(640, 360)], 0);
        let mut second = take.tiles[0].parts[0].clone();
        second.file = "/take/second.mkv".into();
        second.from = 5 * SECOND;
        take.tiles[0].parts.push(second.clone());
        let media = FakeMedia::of(&take);
        media.change(&second.file, |file| file.start = 4 * SECOND);
        let open = |from| {
            let media = Arc::new(media.clone());
            PictureFeed::open(media, &take.tiles[0], from, SETUP, quiet())
        };
        let mut feed = open(5 * SECOND - SECOND / 30);
        let mut found = Vec::new();
        until("the second file", || {
            feed.advance(5 * SECOND + SECOND / 60);
            found = feed.behind.iter().map(picture_number).collect();
            found.len() == 4
        });
        assert_eq!(found, [298, 299, 60, 61].map(Some));
        join(feed.close());

        // The first one is broken: the second one still comes.
        let first = take.tiles[0].parts[0].file.clone();
        media.change(&first, |file| file.broken = Some("Oh no".into()));
        let mut feed = open(SECOND);
        until("the second file", || {
            feed.advance(5 * SECOND);
            feed.now().is_some()
        });
        assert_eq!(feed.now().and_then(picture_number), Some(60));
        assert!(feed.problem().unwrap().contains("Oh no"));
        join(feed.close());
    }

    #[test]
    fn sounds_are_next_to_each_other_and_change_files_on_the_frame() {
        let mut take = take(&[], 3);
        let mut second = take.sounds[1].parts[0].clone();
        second.file = "/take/second.flac".into();
        second.from = SECOND + SECOND / 48_000;
        take.sounds[1].parts.push(second.clone());
        let media = FakeMedia::of(&take);
        let start = 47_000;
        let media_ = Arc::new(media.clone());
        let mut feed = SoundFeed::open(media_, &take.sounds, vec![1, 2], (start, 0), quiet());
        until("a tenth of a second", || {
            feed.pull();
            feed.available() >= 4800
        });
        let read = |feed: &SoundFeed, place| {
            let mut stereo = vec![9.0; 2 * 2000];
            feed.copy(place, feed.cursor, &mut stereo);
            stereo
        };
        for place in [0, 1] {
            let stereo = read(&feed, place);
            for (n, frame) in stereo.as_chunks::<2>().0.iter().enumerate() {
                let wanted = sample_at(start + n as u64);
                assert_eq!(*frame, [wanted, -wanted], "{place} {n}");
            }
        }
        let asked = media.asked();
        assert!(matches!(&asked[1], Asked::Sounds(ask)
            if frame_at(ask.at) == 48_001 && ask.sounds[0].file == second.file));
        feed.skip(3000);
        assert!(feed.go_to(start) && !feed.go_to(start - 1));
        join(feed.close());
    }

    #[test]
    fn a_broken_sound_is_silent_and_the_others_go_on() {
        let take = take(&[], 3);
        let media = FakeMedia::of(&take);
        let file = &take.sounds[1].parts[0].file;
        media.change(file, |file| file.broken = Some("Oh no".into()));
        let media_ = Arc::new(media.clone());
        let mut feed = SoundFeed::open(media_, &take.sounds, vec![0, 1, 2], (4800, 0), quiet());
        until("the others", || {
            feed.pull();
            feed.available() >= 480
        });
        let problems = feed.take_problems();
        assert!(matches!(&problems[..], [(1, problem)] if problem.contains("Oh no")));
        let wanted = [sample_at(4800), 0.0, sample_at(4800)];
        for (place, wanted) in wanted.into_iter().enumerate() {
            let mut stereo = [9.0; 2];
            feed.copy(place, feed.cursor, &mut stereo);
            assert_eq!(stereo, [wanted, -wanted]);
        }
        join(feed.close());
        assert_eq!(media.open_streams(), 0);
    }

    #[test]
    fn effects_get_what_was_before_and_what_comes_after() {
        let take = take(&[], 1);
        let media = FakeMedia::of(&take);
        let all: Arc<dyn Media> = Arc::new(media.clone());
        let mut feed = SoundFeed::open(all, &take.sounds, vec![0], (100_000, 48_000), quiet());
        feed.ahead = 959;
        // It is not opened again while it is on its way.
        assert!(feed.go_to(100_000) && feed.reaches_back(100_000, 48_000));
        assert!(!feed.reaches_back(100_000, 96_000));
        until("the sound", || {
            feed.pull();
            feed.available() >= 480
        });
        assert!(feed.end >= 100_000 + 959 + 480);
        // From the start of a block of 10 ms.
        assert_eq!(feed.first(), 51_840);
        let mut stereo = [0.0; 2];
        feed.copy(0, 52_000, &mut stereo);
        assert_eq!(stereo[0], sample_at(52_000));
        // So much stays behind.
        feed.skip(480);
        assert!(feed.reaches_back(feed.cursor, 48_000));
        join(feed.close());
    }

    #[test]
    fn without_sounds_there_is_as_much_silence_as_one_wants() {
        let media = Arc::new(FakeMedia::default());
        let mut feed = SoundFeed::open(media, &[], Vec::new(), (100, 0), quiet());
        assert!(feed.available() > 1 << 40 && feed.go_to(3));
        join(feed.close());
    }
}
