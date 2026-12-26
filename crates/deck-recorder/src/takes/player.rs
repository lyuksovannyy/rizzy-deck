//! Plays a take: pictures and sounds in sync, with exact seeking.
//!
//! To be written (package 2): [`Player`]. The signatures are final.

use super::edit::Edit;
use super::media::Media;
use super::sound::SoundMaker;
use super::strip::KeyPictures;
use super::take::Take;
use super::view::TrackView;
use crate::error::RecorderError;
use crate::scene::CanvasSize;
use deck_core::flume::Receiver;
use deck_core::media::VideoFrame;
use std::collections::BTreeMap;
use std::sync::Arc;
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
#[derive(Debug)]
pub struct Player {
    // Until package 2 fills it, none can be made.
    never: std::convert::Infallible,
}

impl Player {
    /// Starts one, paused at the beginning. The first pictures come once [`Self::set_view`] has said
    /// which are wanted. The sound output is opened on the first [`Self::play`].
    ///
    /// Fails only if no thread can be started. What is wrong with single files is in
    /// [`PlayerState::problems`].
    ///
    /// To be written by package 2.
    pub fn open(
        media: Arc<dyn Media>,
        take: Arc<Take>,
        sound: SoundMaker,
        on_pictures: OnPictures,
    ) -> Result<Self, RecorderError> {
        let _ = (media, take, sound, on_pictures);
        Err(RecorderError::NotYet("playing a recording"))
    }

    /// Plays with these changes: only what lies between start and end, and with the crops, looks, texts,
    /// fades and sounds. A video or sound that is left out still plays, as the view has it.
    pub fn set_edit(&self, edit: Arc<Edit>) {
        let _ = edit;
        match self.never {}
    }

    /// Changes what is watched and how loud. Volumes and muting hold at once and never restart anything.
    pub fn set_view(&self, view: PlayView) {
        let _ = view;
        match self.never {}
    }

    /// Plays on, from the start if it is at the end.
    pub fn play(&self) {
        match self.never {}
    }

    /// Stands still.
    pub fn pause(&self) {
        match self.never {}
    }

    /// Goes to a time of the take, or as close as the edit lets it.
    pub fn seek(&self, at: Duration, how: Seek) {
        let _ = (at, how);
        match self.never {}
    }

    /// Pauses and goes so many pictures forward, or back if it is negative.
    pub fn step(&self, pictures: i32) {
        let _ = pictures;
        match self.never {}
    }

    /// How it is doing now.
    pub fn state(&self) -> PlayerState {
        match self.never {}
    }

    /// Everything that changes from now on. Each receiver gets all of it.
    pub fn events(&self) -> Receiver<PlayerEvent> {
        match self.never {}
    }

    /// Small pictures over the whole length of the video at this place in [`Take::tiles`], once they are
    /// made: for the timeline.
    pub fn key_pictures(&self, tile: usize) -> Option<Arc<KeyPictures>> {
        let _ = tile;
        match self.never {}
    }

    /// Ends it, and returns when every file is closed, so that they can be replaced or deleted on Windows,
    /// too. That can take a moment. Dropping a player ends it as well, without waiting.
    pub fn close(self) {
        match self.never {}
    }
}
