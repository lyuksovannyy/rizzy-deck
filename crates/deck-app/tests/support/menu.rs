//! The menus of entries, opened as a person does: with a right click or with the keyboard.
#![allow(dead_code, reason = "each user needs a part of it")]

use gpui_kit::test::{
    ClickOptions, ElementSnapshot, TestEventExt as _, TestQueryExt as _, TestWindowExt as _,
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ElementId, MouseButton, Pixels, Point, Role,
    TestAppContext, Window, point, px,
};

/// A window whose entries have menus.
#[derive(Clone, Copy)]
pub struct Menus(pub AnyWindowHandle);

fn is_near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() < px(2.0)
}

/// The items of the open menus, from the top.
fn all(window: &mut Window) -> Vec<ElementSnapshot> {
    let mut items = window.find_all_by_role(Role::MenuItem);
    items.extend(window.find_all_by_role(Role::MenuItemCheckBox));
    let top = |item: &ElementSnapshot| f32::from(item.bounds().top());
    items.sort_by(|a, b| top(a).total_cmp(&top(b)));
    items
}

impl Menus {
    fn act<T>(self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        let result = cx
            .update_window(self.0, |_, window, cx| {
                window.render_frame(cx);
                let result = f(window, cx);
                window.render_frame(cx);
                result
            })
            .unwrap();
        cx.run_until_parked();
        result
    }

    /// What the open menus offer, from the top.
    pub fn items(self, cx: &mut TestAppContext) -> Vec<String> {
        self.act(cx, |window, _| {
            let items = all(window);
            let labels = items.iter().map(|item| item.label().unwrap_or_default());
            labels.map(str::to_owned).collect()
        })
    }

    pub fn press(self, cx: &mut TestAppContext, key: &str) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    pub fn right_click(self, cx: &mut TestAppContext, entry: impl Into<ElementId>) {
        self.act(cx, |window, cx| window.right_click(entry, cx));
    }

    /// The right mouse button at a place in the window.
    pub fn right_click_at(self, cx: &mut TestAppContext, at: Point<Pixels>) {
        self.act(cx, |window, cx| {
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Right, cx);
            window.pointer_up(at, MouseButton::Right, cx);
        });
    }

    /// Clicks an item of an open menu.
    #[track_caller]
    pub fn choose(self, cx: &mut TestAppContext, label: &str) {
        self.act(cx, |window, cx| {
            let items = all(window);
            let item = items.iter().rfind(|item| item.label() == Some(label));
            let labels: Vec<_> = items.iter().filter_map(ElementSnapshot::label).collect();
            let item = item.unwrap_or_else(|| panic!("no {label} in {labels:?}"));
            let at = item.bounds().center();
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }

    /// Opens the menu of an entry with the mouse and takes something from it, which closes it.
    #[track_caller]
    pub fn take(self, cx: &mut TestAppContext, entry: impl Into<ElementId>, label: &str) {
        self.right_click(cx, entry);
        self.choose(cx, label);
        assert!(self.items(cx).is_empty(), "{label} closes the menu");
    }

    /// Whether the open menu offers nothing but this. Escape closes it then.
    #[track_caller]
    fn is_open_with(self, cx: &mut TestAppContext, expected: &[&str]) {
        assert_eq!(self.items(cx), expected);
        self.press(cx, "escape");
        assert!(self.items(cx).is_empty(), "Escape closes the menu");
    }

    /// A right click on an entry opens these actions at the pointer, without moving the entry. A click
    /// outside and Escape close them.
    #[track_caller]
    pub fn check(
        self,
        cx: &mut TestAppContext,
        entry: impl Into<ElementId> + Clone,
        expected: &[&str],
    ) {
        let id: ElementId = entry.into();
        let bounds = |cx: &mut TestAppContext| {
            let id = id.clone();
            self.act(cx, |window, _| window.find(id).bounds())
        };
        let before = bounds(cx);
        let offset = point(before.size.width / 2.0, before.size.height / 2.0);
        self.act(cx, |window, cx| {
            let options = ClickOptions::new()
                .with_offset(offset)
                .with_button(MouseButton::Right);
            window.click_with_options(id.clone(), options, cx);
        });
        assert_eq!(self.items(cx), expected, "{id:?}");
        assert_eq!(bounds(cx), before, "{id:?} stays where it was");
        let at = before.origin + offset;
        self.act(cx, |window, _| {
            let (place, view) = (window.find("popup-menu").bounds(), window.viewport_size());
            // At the edge of the window it is moved as far as it has to be.
            let is_right = is_near(place.left(), at.x) || place.right() > view.width - px(12.0);
            let is_below = is_near(place.top(), at.y) || place.bottom() > view.height - px(12.0);
            assert!(is_right && is_below, "{id:?}: {place:?} is not at {at:?}");
        });
        self.act(cx, |window, cx| {
            let at = point(px(1.0), px(1.0));
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
        assert!(self.items(cx).is_empty(), "a click outside closes it");

        // Escape gives the keyboard back.
        self.right_click(cx, id);
        self.is_open_with(cx, expected);
    }

    /// Shift+F10 and the Menu key open these actions, for what has the keyboard now.
    #[track_caller]
    pub fn check_keys(self, cx: &mut TestAppContext, expected: &[&str]) {
        for key in ["shift-f10", "menu"] {
            self.press(cx, key);
            self.is_open_with(cx, expected);
        }
    }

    /// A right click on a text field opens the menu of the field, and not that of the entry around it.
    /// The field keeps the keyboard.
    #[track_caller]
    pub fn check_field(self, cx: &mut TestAppContext, field: &'static str) {
        self.right_click(cx, field);
        // Elsewhere the menu of a field is one of the system, which is not in the window.
        match cfg!(target_os = "linux") {
            true => self.is_open_with(cx, &["Cut", "Copy", "Paste", "Select All"]),
            false => assert_eq!(self.items(cx), [""; 0], "nor that of the entry"),
        }
        let focused = self.act(cx, |window, _| {
            let field = window.try_find(field);
            field.and_then(|field| field.focused())
        });
        assert_eq!(focused, Some(true), "{field} is still being edited");
    }

    /// A right click here opens nothing.
    #[track_caller]
    pub fn check_none(self, cx: &mut TestAppContext, entry: impl Into<ElementId>) {
        self.right_click(cx, entry);
        assert_eq!(self.items(cx), [""; 0]);
    }
}
