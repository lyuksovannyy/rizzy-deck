//! Plays a take: pictures and sounds in sync, with exact seeking.
//!
//! [`Player`] only sends commands. The work is done by a thread of its own (`takes/playing.rs`), which waits
//! without using the processor while nothing plays.

use super::draw::TextBox;
use super::edit::Edit;
use super::media::{Media, Stopper};
use super::playing::{Command, Shared, Worker};
use super::sound::SoundMaker;
use super::strip::KeyPictures;
use super::take::Take;
use super::view::TrackView;
use crate::error::RecorderError;
use crate::scene::CanvasSize;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::media::VideoFrame;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::Duration;

/// What is watched, and how. It is no part of the edit.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayView {
    /// The videos to decode, by their places in [`Take::tiles`], and the room each has in pixels of the
    /// screen. Its pictures have the shape of the video after cropping and about this size, but are never
    /// larger than the video itself. One that is not here costs nothing.
    pub tiles: BTreeMap<usize, CanvasSize>,
    /// The choices for single sounds, by id. Those for videos have no effect: `tiles` says it.
    pub tracks: BTreeMap<String, TrackView>,
    /// The volume of all, from 0 to 1.
    pub volume: f32,
    /// Whether all is silent, with the volume kept.
    pub is_muted: bool,
}

impl Default for PlayView {
    fn default() -> Self {
        Self {
            tiles: BTreeMap::new(),
            tracks: BTreeMap::new(),
            volume: 1.0,
            is_muted: false,
        }
    }
}

/// How to go to a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seek {
    /// While dragging: at once, with the closest small picture and without sound. Once the time has not
    /// changed for 120 ms, it becomes [`Self::Exact`] by itself.
    Drag,
    /// The very picture. Playing goes on from there if it was playing. Of several the last one counts.
    Exact,
}

/// New pictures, all of the same moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    /// The time in the take.
    pub at: Duration,
    /// By place in [`Take::tiles`], only for videos whose picture has changed. They are BGRA without
    /// transparency.
    pub pictures: Vec<(usize, VideoFrame)>,
    /// The texts that are on these pictures, for the same videos.
    pub texts: Vec<(usize, Vec<TextBox>)>,
}

/// Takes new pictures. It runs on the thread of the player, so it should be quick.
pub type OnPictures = Box<dyn Fn(Shown) + Send>;

/// What a problem is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProblemWith {
    /// The [`Tile`](super::Tile) with this id.
    Tile(String),
    /// The [`Sound`](super::Sound) with this id.
    Sound(String),
    /// The sound output. The pictures go on without it.
    Output,
}

/// Something that does not play, while the rest does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerProblem {
    /// What.
    pub with: ProblemWith,
    /// Why, for the user.
    pub message: String,
}

/// How a player is doing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerState {
    /// The time in the take that is seen and heard.
    pub position: Duration,
    /// Whether it plays, or will as soon as it has loaded. False again at the end.
    pub is_playing: bool,
    /// Whether it has been waiting for media for longer than 300 ms.
    pub is_loading: bool,
    /// The pictures per second it shows, if they are fewer than there are because this computer is too
    /// slow.
    pub reduced_fps: Option<u32>,
    /// What does not play.
    pub problems: Vec<PlayerProblem>,
    /// How many times it has gone where it was sent.
    pub(super) moves: u64,
}

/// What [`Player::events`] tells.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// Anything but the position alone has changed.
    State(PlayerState),
    /// The position while playing, about every 40 ms.
    Position(Duration),
    /// [`Player::key_pictures`] has them now for the video at this place in [`Take::tiles`].
    KeyPictures(usize),
}

/// Plays one take. All of it may be called from the main thread: a thread of its own does the work.
pub struct Player {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    ended: Receiver<()>,
}

impl fmt::Debug for Player {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Player")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl Player {
    /// Starts one, paused at the beginning. The first pictures come once [`Self::set_view`] has said
    /// which are wanted. The sound output is opened on the first [`Self::play`], and closed some seconds after
    /// a pause.
    ///
    /// Fails only if no thread can be started. What is wrong with single files is in
    /// [`PlayerState::problems`].
    ///
    /// The take should have been [measured](Take::measure).
    pub fn open(
        media: Arc<dyn Media>,
        take: Arc<Take>,
        sound: SoundMaker,
        on_pictures: OnPictures,
    ) -> Result<Self, RecorderError> {
        let (commands, received) = flume::unbounded();
        let shared = Arc::<Shared>::default();
        let sender = commands.clone();
        let state = shared.clone();
        let (runs, ended) = flume::bounded::<()>(1);
        let worker = std::thread::Builder::new()
            .name("deck-player".into())
            .spawn(move || {
                // Dropped after everything else, even when the player panics.
                let _runs = runs;
                Worker::new(media, take, sound, on_pictures, sender, state).run(&received);
            })
            .map_err(RecorderError::io("starting a player"))?;
        Ok(Self {
            commands,
            shared,
            worker: Some(worker),
            ended,
        })
    }

    fn send(&self, command: Command) {
        // The thread is there until this sends the end. If it panicked, nothing plays any more.
        if self.commands.send(command).is_err() {
            log::error!("the player has died");
        }
    }

    /// Plays with these changes: only what lies between start and end, and with the crops, looks, texts,
    /// fades and sounds. A video or sound that is left out still plays, as the view has it.
    pub fn set_edit(&self, edit: Arc<Edit>) {
        self.send(Command::Edit(edit));
    }

    /// Changes what is watched and how loud. Volumes and muting hold at once and never restart anything.
    pub fn set_view(&self, view: PlayView) {
        self.send(Command::View(view));
    }

    /// Plays on, from the start if it is at the end.
    pub fn play(&self) {
        self.send(Command::Play);
    }

    /// Stands still.
    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    /// Goes to a time of the take, or as close as the edit lets it.
    pub fn seek(&self, at: Duration, how: Seek) {
        self.shared.moves.fetch_add(1, Ordering::AcqRel);
        self.send(Command::Seek(at, how));
    }

    /// Pauses and goes so many pictures forward, or back if it is negative.
    pub fn step(&self, pictures: i32) {
        self.shared.moves.fetch_add(1, Ordering::AcqRel);
        self.send(Command::Step(pictures));
    }

    /// Where it is, once it has gone wherever [`Self::seek`] and [`Self::step`] have sent it. Until then `None`; an
    /// event follows.
    pub fn settled_position(&self) -> Option<Duration> {
        let state = self.shared.state.lock();
        let is_settled = self.shared.moves.load(Ordering::Acquire) == state.moves;
        is_settled.then_some(state.position)
    }

    /// How it is doing now.
    pub fn state(&self) -> PlayerState {
        self.shared.state.lock().clone()
    }

    /// Everything that changes from now on. Each receiver gets all of it.
    pub fn events(&self) -> Receiver<PlayerEvent> {
        self.shared.events.subscribe()
    }

    /// Small pictures over the whole length of the video at this place in [`Take::tiles`], once they are
    /// made: for the timeline. Of a long recording there are ten at first, and more a little later. They are
    /// made for videos that are in the view.
    pub fn key_pictures(&self, tile: usize) -> Option<Arc<KeyPictures>> {
        self.shared.keys.lock().get(&tile).cloned()
    }

    /// Ends it from another thread, as dropping it does.
    pub fn stopper(&self) -> Stopper {
        let commands = self.commands.clone();
        // It may have ended already.
        Stopper::new(move || drop(commands.send(Command::Close)))
    }

    /// Nothing is ever sent here. It is disconnected once the player has ended, and every file and the sound
    /// output are closed.
    pub fn ended(&self) -> Receiver<()> {
        self.ended.clone()
    }

    /// Ends it, and returns when every file is closed, so that they can be replaced or deleted on Windows,
    /// too. That can take a moment. Dropping a player ends it as well, without waiting.
    pub fn close(mut self) {
        self.send(Command::Close);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            log::error!("the player panicked");
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // After `close` nobody listens any more.
        let _ = self.commands.send(Command::Close);
    }
}
