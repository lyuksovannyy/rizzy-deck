//! The picture of the program or of one scene that is chosen for itself, such as for a virtual
//! camera.
//!
//! Whoever watches keeps the same channel while the scene is changed. A scene of its own is drawn by
//! a program of its own, which shares the sources with the recording but nothing else: neither its
//! size nor its pace.

use crate::hub::SourceHub;
use crate::program::{PreviewOptions, Program, Tap};
use crate::scene::{SceneCollection, SceneId};
use deck_core::media::VideoRx;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

/// Where the frames of a feed come from.
#[derive(Default)]
struct Origin {
    /// The scene that was asked for; `None` for whichever is on.
    wanted: Option<SceneId>,
    /// The program that draws it, if it exists, and which one that is.
    own: Option<(SceneId, Program)>,
    /// Whether the frames come from the main program.
    in_main: bool,
}

/// What the recorder knows of a feed.
pub(crate) struct Feed {
    tap: Tap,
    origin: Mutex<Origin>,
}

impl Feed {
    pub fn new(options: PreviewOptions, scene: Option<SceneId>) -> (Arc<Self>, VideoRx) {
        let (tap, frames) = Tap::new(options);
        let origin = Origin {
            wanted: scene,
            ..Origin::default()
        };
        let feed = Self {
            tap,
            origin: Mutex::new(origin),
        };
        (Arc::new(feed), frames)
    }

    pub fn want(&self, scene: Option<SceneId>) {
        self.origin.lock().wanted = scene;
    }

    /// The scene that was asked for, and whether it exists.
    pub fn wanted(&self) -> Option<(SceneId, bool)> {
        let origin = self.origin.lock();
        let wanted = origin.wanted.clone()?;
        let exists = origin.own.as_ref().is_some_and(|(id, _)| *id == wanted);
        Some((wanted, exists))
    }

    /// Takes the frames from where they are to come from now, and draws the scene as it is now. A
    /// scene that is gone is replaced by the one that is on until it is back.
    pub fn follow(
        &self,
        scenes: &SceneCollection,
        main: &Program,
        hub: &SourceHub,
        fade: Duration,
    ) {
        let mut origin = self.origin.lock();
        let wanted = origin.wanted.as_ref();
        let scene = wanted.and_then(|id| scenes.scenes.iter().find(|scene| scene.id == *id));
        if let Some(scene) = scene {
            match &mut origin.own {
                Some((id, own)) if *id == scene.id => own.update(std::slice::from_ref(scene)),
                Some((id, own)) => {
                    own.switch(scene.clone(), fade);
                    *id = scene.id.clone();
                }
                slot => match Program::start(hub.clone(), scene.clone()) {
                    Ok(own) => {
                        own.add_tap(self.tap.clone());
                        *slot = Some((scene.id.clone(), own));
                    }
                    Err(error) => log::error!("cannot draw the scene {}: {error}", scene.name),
                },
            }
        } else {
            origin.own = None;
        }
        let in_main = origin.own.is_none();
        if in_main && !origin.in_main {
            main.add_tap(self.tap.clone());
        } else if !in_main && origin.in_main {
            main.remove_tap(&self.tap);
        }
        origin.in_main = in_main;
    }

    pub fn close(&self, main: &Program) {
        main.remove_tap(&self.tap);
        let own = self.origin.lock().own.take();
        // Its threads take the time of a frame to end, in which nobody has to wait for the lock.
        drop(own);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::BuiltinSources;
    use crate::events::Events;
    use crate::scene::{CanvasSize, Scene, SceneItem, SourceSpec};
    use crate::source::NoSources;
    use deck_core::color::Rgb;

    fn scene(name: &str, color: Rgb) -> Scene {
        let mut scene = Scene::new(name);
        scene.canvas = CanvasSize::new(64, 36);
        scene.with_item(SceneItem::new(
            SourceSpec::Color { color },
            0.0,
            0.0,
            64.0,
            36.0,
        ))
    }

    fn wait_for(frames: &VideoRx, color: [u8; 3]) {
        for _ in 0..200 {
            let frame = frames.recv_timeout(Duration::from_secs(5)).unwrap();
            if frame.data()[..3] == color {
                return;
            }
        }
        panic!("{color:?} did not appear");
    }

    #[test]
    fn a_feed_keeps_its_scene_and_its_channel() {
        const RED: [u8; 3] = [0, 0, 255];
        const GREEN: [u8; 3] = [0, 255, 0];
        const BLUE: [u8; 3] = [255, 0, 0];
        let hub = SourceHub::new(Arc::new(BuiltinSources::new(NoSources)), Events::new());
        let (red, green) = (
            scene("red", Rgb::new(255, 0, 0)),
            scene("green", Rgb::new(0, 255, 0)),
        );
        let mut scenes = SceneCollection::of(red.clone());
        scenes.scenes.push(green.clone());
        let main = Program::start(hub.clone(), red.clone()).unwrap();
        let (feed, frames) = Feed::new(PreviewOptions::default(), None);
        let follow = |scenes: &SceneCollection| feed.follow(scenes, &main, &hub, Duration::ZERO);
        follow(&scenes);
        wait_for(&frames, RED);
        assert_eq!(feed.wanted(), None);

        feed.want(Some(green.id.clone()));
        follow(&scenes);
        wait_for(&frames, GREEN);
        assert_eq!(feed.wanted(), Some((green.id.clone(), true)));
        // What is done to the program does not matter to it, and what is done to its scene does.
        let blue = scene("blue", Rgb::new(0, 0, 255));
        main.switch(blue.clone(), Duration::ZERO);
        scenes.scenes[1].items = blue.items.clone();
        follow(&scenes);
        wait_for(&frames, BLUE);

        // Another one, and one that is deleted.
        feed.want(Some(red.id.clone()));
        follow(&scenes);
        wait_for(&frames, RED);
        scenes.scenes.remove(0);
        follow(&scenes);
        wait_for(&frames, BLUE);
        assert_eq!(feed.wanted(), Some((red.id.clone(), false)));
        scenes.scenes.push(red);
        follow(&scenes);
        wait_for(&frames, RED);

        feed.close(&main);
        while frames.recv_timeout(Duration::from_millis(300)).is_ok() {}
    }
}
