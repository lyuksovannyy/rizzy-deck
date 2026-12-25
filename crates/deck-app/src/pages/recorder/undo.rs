//! What was removed a moment ago, and the way back.
//!
//! What the user picked for a removed screen or window is only forgotten once there is no way
//! back.

use super::RecorderPage;
use super::text::item_name;
use super::widgets::{Titled as _, icon_button};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::ROW_INSET;
use deck_recorder::{Scene, SceneId, SceneItem};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use std::time::Duration;

/// How long the way back is open.
const PATIENCE: Duration = Duration::from_secs(10);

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
    fn title(&self) -> String {
        let name = match self {
            Self::Item { item, .. } => item_name(item),
            Self::Scene { scene, .. } => scene.name.clone(),
        };
        format!("Removed \u{201c}{name}\u{201d}")
    }
}

pub struct Undo {
    gone: Gone,
    _end: Task<()>,
}

impl RecorderPage {
    /// Offers to bring something back. Only the last removal can be undone.
    pub(super) fn offer_undo(&mut self, gone: Gone, cx: &mut Context<Self>) {
        self.close_undo(cx);
        let end = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            // Fails when the page is gone, which has closed it then.
            let _ = this.update(cx, |this, cx| this.close_undo(cx));
        });
        self.undo = Some(Undo { gone, _end: end });
        cx.notify();
    }

    /// Ends the way back.
    pub(super) fn close_undo(&mut self, cx: &mut Context<Self>) {
        self.let_go();
        cx.notify();
    }

    /// Forgets what is only needed for the way back.
    pub(super) fn let_go(&mut self) {
        let Some(Undo { gone, .. }) = self.undo.take() else {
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
        let Some(Undo { gone, .. }) = self.undo.take() else {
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

    pub(super) fn render_undo(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let title = SharedString::from(self.undo.as_ref()?.gone.title());
        let tokens = cx.tokens();
        let bar = div()
            .id("undo-bar")
            .role(Role::Status)
            .aria_label(title.clone())
            .test_support()
            .occlude()
            .max_w(relative(0.9))
            .h(u(40.0))
            .flex()
            .items_center()
            .gap(u(8.0))
            .pl(u(ROW_INSET))
            .pr(u(8.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(div().min_w_0().truncate().child(title))
            .child(
                Button::new("undo")
                    .outline()
                    .small()
                    .title("Undo")
                    .tooltip_with_action("Bring it back", &super::UndoRemoval, Some("Recorder"))
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .child(
                icon_button("close-undo", "x", "Close", cx)
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_undo(cx))),
            );
        let place = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(u(12.0))
            .flex()
            .justify_center()
            .child(bar);
        Some(place.into_any_element())
    }
}

impl Drop for RecorderPage {
    fn drop(&mut self) {
        self.let_go();
    }
}
