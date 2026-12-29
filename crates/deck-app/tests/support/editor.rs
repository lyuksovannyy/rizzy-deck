//! What tests of the editor in the viewer do with it. It needs `viewer.rs` beside it as `support`.
#![allow(dead_code, reason = "each user needs a part of it")]

use super::support::*;
use deck_media::EditDoc;
use deck_media::edit::PictureEdit;
use deck_media::store::real_path;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AppContext as _, MouseButton, Pixels, Point, point, px, size};
use rizzy_deck::mod_key;
use std::path::Path;

impl Stage<'_> {
    /// One picture in a window with room for everything.
    pub fn editor(&mut self, file: &Path) -> Viewer {
        let viewer = self.open(&[file.to_owned()]);
        (self.cx).simulate_window_resize(viewer.1, size(px(1000.0), px(900.0)));
        self.until_known(&viewer);
        self.edit(&viewer);
        viewer
    }

    pub fn until_known(&mut self, viewer: &Viewer) {
        // Until somebody has looked whether there is something to know about the file.
        self.wait(SECOND / 10);
        std::thread::sleep(SECOND / 50);
        self.read(viewer);
    }

    pub fn edit(&mut self, viewer: &Viewer) {
        self.act(viewer.1, |window, cx| window.press("e", cx));
        self.until_editing(viewer);
    }

    pub fn until_editing(&mut self, viewer: &Viewer) {
        let view = viewer.0.clone();
        self.until("the editor", |cx| {
            view.read_with(cx, |view, _| view.is_editing())
        });
        self.act(viewer.1, |_, _| {});
        self.read(viewer);
        self.act(viewer.1, |_, _| {});
    }

    /// Waits for a question with this button.
    pub fn until_asked(&mut self, viewer: &Viewer, button: &'static str) {
        let window = viewer.1;
        self.until("the question", |cx| {
            let found = cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(button).is_some()
            });
            found.unwrap()
        });
    }

    pub fn edited(&mut self, viewer: &Viewer) -> PictureEdit {
        let edit = viewer.0.read_with(self.cx, |view, _| view.edit());
        edit.expect("something is edited")
    }

    pub fn until_titled(&mut self, viewer: &Viewer, words: &str) {
        let view = viewer.0.clone();
        self.until(words, |cx| {
            let title = view.read_with(cx, |view, _| view.title());
            title.is_some_and(|title| title.contains(words))
        });
    }

    pub fn doc(&self, name: &str) -> Option<EditDoc> {
        let file = real_path(&self.path(name)).unwrap();
        self.app.services.edits.store().get(&file).unwrap()
    }

    pub fn size_of(&self, name: &str) -> (u32, u32) {
        image::image_dimensions(self.path(name)).unwrap()
    }

    /// Whether it can be pressed.
    pub fn is_on(&mut self, viewer: &Viewer, id: &'static str) -> bool {
        self.act(viewer.1, |window, _| {
            window.find(id).disabled() != Some(true)
        })
    }

    pub fn drag(&mut self, viewer: &Viewer, from: Point<Pixels>, by: (f32, f32)) {
        for share in [0.0, 0.5, 1.0] {
            let at = from + point(px(by.0 * share), px(by.1 * share));
            self.act(viewer.1, |window, cx| {
                if share == 0.0 {
                    window.pointer_move(at, None, cx);
                    window.pointer_down(at, MouseButton::Left, cx);
                } else {
                    window.pointer_move(at, Some(MouseButton::Left), cx);
                }
            });
        }
        let at = from + point(px(by.0), px(by.1));
        self.act(viewer.1, |window, cx| {
            window.pointer_up(at, MouseButton::Left, cx);
        });
        self.read(viewer);
    }

    pub fn type_into(&mut self, viewer: &Viewer, label: &str, text: &str) {
        self.act(viewer.1, |window, cx| {
            let fields = window.find_all_by_label(label);
            let at = fields[0].bounds().center();
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
            window.press(mod_key!("a"), cx);
            window.input(text, cx);
        });
        self.read(viewer);
    }
}
