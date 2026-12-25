//! What was removed a moment ago, and the way back.
//!
//! What the user picked for a removed screen or window is only forgotten once there is no way
//! back.

use super::RecorderPage;
use super::text::item_name;
use crate::ui::{Removed, UndoBar};
use deck_recorder::{Scene, SceneId, SceneItem};
use gpui_kit::*;

/// What is gone, and where it was.
pub enum Gone {
    Item {
        scene: SceneId,
        at: usize,
        item: Box<SceneItem>,
    },
    Scene {
        at: usize,
        scene: Box<Scene>,
        was_active: bool,
    },
}

impl Gone {
    /// What it is called, and what it is if it has no name.
    fn name(&self) -> (String, &'static str) {
        match self {
            Self::Item { item, .. } => (item_name(item), "the source"),
            Self::Scene { scene, .. } => (scene.name.clone(), "the scene"),
        }
    }
}

impl RecorderPage {
    /// Offers to bring something back. Only the last removal can be undone.
    pub(super) fn offer_undo(&mut self, gone: Gone, cx: &mut Context<Self>) {
        self.close_undo(cx);
        self.undo = Some(Removed::new(gone, cx, Self::close_undo));
        cx.notify();
    }

    /// Ends the way back.
    pub(super) fn close_undo(&mut self, cx: &mut Context<Self>) {
        self.let_go();
        cx.notify();
    }

    /// Forgets what is only needed for the way back.
    pub(super) fn let_go(&mut self) {
        let Some(Removed { what: gone, .. }) = self.undo.take() else {
            return;
        };
        match gone {
            Gone::Item { item, .. } => self.forget_choice(&item.source),
            Gone::Scene { scene, .. } => {
                for item in &scene.items {
                    self.forget_choice(&item.source);
                }
            }
        }
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(Removed { what: gone, .. }) = self.undo.take() else {
            return;
        };
        match gone {
            Gone::Item { scene, at, item } => {
                let id = item.id.clone();
                self.edit_scenes(
                    |scenes| {
                        let mut all = scenes.scenes.iter_mut();
                        if let Some(scene) = all.find(|other| other.id == scene) {
                            scene.items.insert(at.min(scene.items.len()), *item);
                        }
                    },
                    cx,
                );
                if self.scenes.active == scene {
                    self.select(Some(id), cx);
                    self.reveal_item = true;
                    self.focus_items(cx);
                }
            }
            Gone::Scene {
                at,
                scene,
                was_active,
            } => {
                let id = scene.id.clone();
                self.edit_scenes(
                    |scenes| {
                        scenes.scenes.insert(at.min(scenes.scenes.len()), *scene);
                    },
                    cx,
                );
                if was_active {
                    self.switch_scene(&id, cx);
                }
                let focus = self.scenes_focus.clone();
                self.focus_on(&focus, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_undo(&self, cx: &mut Context<Self>) -> Option<UndoBar> {
        let (name, kind) = self.undo.as_ref()?.what.name();
        let bar = UndoBar::new(&name, kind, cx.listener(|this, _, _, cx| this.undo(cx)));
        Some(
            bar.action(super::UndoRemoval, "Recorder")
                .on_close(cx.listener(|this, _, _, cx| this.close_undo(cx))),
        )
    }
}

impl Drop for RecorderPage {
    fn drop(&mut self) {
        self.let_go();
    }
}
