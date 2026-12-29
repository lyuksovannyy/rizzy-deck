//! Playing an animation: which of its pictures is shown, and for how long.
//!
//! The pictures come from a thread ([`read_animation`]). As long as they are small enough together they are kept, so
//! that the second round needs no reading and going back is possible at once. Otherwise only the one that is shown
//! is kept, and the thread reads the file again on each round.

use super::ViewerView;
use crate::services::viewer::{Shown, Step, read_animation};
use deck_core::flume::Receiver;
use deck_media::animation::{Animation, MOST_KEPT};
use deck_media::{PictureError, Turn};
use gpui_kit::{Context, Task};
use std::sync::Arc;

/// An animation on the stage.
pub(super) struct Playing {
    animation: Animation,
    /// How its pictures are turned.
    pub turn: Turn,
    /// The pictures from the first one on, unless they are too large.
    kept: Vec<Step>,
    bytes: usize,
    /// Whether nothing is missing in them.
    is_complete: bool,
    /// What the thread reads. None once everything is kept.
    steps: Option<Receiver<Result<Step, PictureError>>>,
    /// The one that is shown.
    now: Option<Step>,
    /// The place of the one that is read first, until it is shown.
    from: usize,
    pub is_on: bool,
    pub is_looping: bool,
    /// Goes on to the next picture.
    clock: Option<Task<()>>,
}

/// Where the next picture comes from.
enum Next {
    Here(Step),
    Read(Receiver<Result<Step, PictureError>>),
    /// It is over.
    Over,
}

impl Playing {
    fn new(animation: Animation, turn: Turn, is_on: bool) -> Self {
        Self {
            animation,
            turn,
            kept: Vec::new(),
            bytes: 0,
            is_complete: false,
            steps: None,
            now: None,
            from: 0,
            is_on,
            is_looping: true,
            clock: None,
        }
    }

    /// Stands still, and reads no more.
    pub fn hold(&mut self) {
        self.is_on = false;
        self.clock = None;
        self.steps = None;
    }

    /// Reads from this picture on.
    fn read_from(&mut self, index: usize) -> Result<(), PictureError> {
        self.kept.clear();
        self.bytes = 0;
        self.is_complete = false;
        self.now = None;
        self.from = index;
        let steps = read_animation(self.animation.clone(), self.turn, index);
        self.steps = Some(steps.map_err(PictureError::Io)?);
        Ok(())
    }

    pub fn is_gif(&self) -> bool {
        self.animation.is_gif()
    }

    /// Whether there is more than one picture, as far as that is known.
    pub fn moves(&self) -> bool {
        !(self.is_complete && self.kept.len() < 2)
    }

    /// The place of the picture that is shown or about to be, counted from 0.
    pub fn index(&self) -> usize {
        self.now.as_ref().map_or(self.from, |step| step.index)
    }

    fn next(&self) -> Next {
        let after = match &self.now {
            Some(now) if now.is_last => 0,
            Some(now) => now.index + 1,
            None => 0,
        };
        match (self.kept.get(after), &self.steps) {
            (Some(step), _) => Next::Here(step.clone()),
            (None, Some(steps)) => Next::Read(steps.clone()),
            (None, None) => Next::Over,
        }
    }

    /// Notes a picture that was read.
    fn keep(&mut self, step: &Step) {
        if step.index != self.kept.len() || self.is_complete {
            return;
        }
        self.bytes += step.shown.bytes();
        if self.bytes > MOST_KEPT {
            self.kept = Vec::new();
            return;
        }
        self.kept.push(step.clone());
        if step.is_last {
            self.is_complete = true;
            // The thread has come to the same end.
            self.steps = None;
        }
    }
}

impl ViewerView {
    /// Shows an animation, which plays unless the user wants things to stand still.
    pub(super) fn start(&mut self, animation: Animation, turn: Turn, cx: &mut Context<Self>) {
        let mut playing = Playing::new(animation, turn, !cx.reduce_motion());
        if let Err(error) = playing.read_from(0) {
            return self.fail(Arc::new(error.into()), cx);
        }
        self.playing = Some(playing);
        self.run(cx);
    }

    /// Reads it anew, turned like this, and goes on where it is.
    pub(super) fn turn_animation(&mut self, turn: Turn, cx: &mut Context<Self>) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        let index = playing.index();
        playing.turn = turn;
        self.jump(index, cx);
    }

    /// Shows the picture at this place, which has to be read.
    fn jump(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        if let Err(error) = playing.read_from(index) {
            return self.fail(Arc::new(error.into()), cx);
        }
        self.run(cx);
    }

    /// Plays or pauses.
    pub(super) fn toggle_playing(&mut self, cx: &mut Context<Self>) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        playing.is_on = !playing.is_on;
        if playing.is_on {
            self.run(cx);
        } else {
            playing.clock = None;
        }
        cx.notify();
    }

    /// Shows the next picture or the one before, and pauses there.
    pub(super) fn step_animation(&mut self, by: i32, cx: &mut Context<Self>) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        playing.is_on = false;
        if by > 0 {
            match &playing.now {
                Some(_) => self.run(cx),
                // Past the end it begins anew.
                None => {
                    let next = playing.index() + 1;
                    self.jump(next, cx);
                }
            }
        } else if let Some(before) = playing.index().checked_sub(1) {
            playing.clock = None;
            match playing.kept.get(before).cloned() {
                Some(step) => self.show_step(step, cx),
                None => self.jump(before, cx),
            }
        }
        cx.notify();
    }

    /// Goes to the next picture, and further if it is on. The first one is shown in any case.
    fn run(&mut self, cx: &mut Context<Self>) {
        let clock = cx.spawn(async move |this, cx| {
            loop {
                // Each time it fails, the viewer is gone.
                let next = this.update(cx, |this, _| match &this.playing {
                    Some(playing) => playing.next(),
                    None => Next::Over,
                });
                let step = match next {
                    Ok(Next::Here(step)) => step,
                    Ok(Next::Read(steps)) => match steps.recv_async().await {
                        Ok(Ok(step)) => step,
                        Ok(Err(error)) => {
                            let _ = this.update(cx, |this, cx| {
                                this.fail(Arc::new(error.into()), cx);
                            });
                            return;
                        }
                        // Everything was read, and the next one is here.
                        Err(_) => {
                            let ended = this.update(cx, |this, _| {
                                let playing = this.playing.as_mut()?;
                                playing.steps = None;
                                Some(())
                            });
                            if matches!(ended, Ok(Some(()))) {
                                continue;
                            }
                            return;
                        }
                    },
                    Ok(Next::Over) | Err(_) => return,
                };
                let time = step.time;
                let goes_on = this.update(cx, |this, cx| {
                    if let Some(playing) = &mut this.playing {
                        playing.keep(&step);
                    }
                    this.show_step(step, cx);
                    this.playing
                        .as_ref()
                        .is_some_and(|it| it.is_on && it.moves())
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(time).await;
                let is_over = this.update(cx, |this, cx| {
                    let Some(playing) = &mut this.playing else {
                        return true;
                    };
                    let is_last = playing.now.as_ref().is_some_and(|now| now.is_last);
                    if is_last && !playing.is_looping {
                        playing.is_on = false;
                        cx.notify();
                    }
                    !playing.is_on
                });
                if is_over.unwrap_or(true) {
                    return;
                }
            }
        });
        if let Some(playing) = &mut self.playing {
            playing.clock = Some(clock);
        }
    }

    fn show_step(&mut self, step: Step, cx: &mut Context<Self>) {
        let shown: Arc<Shown> = step.shown.clone();
        if let Some(playing) = &mut self.playing {
            playing.now = Some(step);
        }
        self.show(shown, cx);
    }

    /// Which picture of the animation is shown, counted from 0, and whether it plays. For tests, too.
    pub fn playing(&self) -> Option<(usize, bool)> {
        let playing = self.playing.as_ref()?;
        Some((playing.index(), playing.is_on))
    }
}
