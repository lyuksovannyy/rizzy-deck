use super::Keycaps;
use crate::builtin_keys;
use crate::theme::{ActiveTokens as _, u};
use gpui_kit::component::menu::{
    ContextMenu, ContextMenuExt as _, PopupMenu, PopupMenuItem, ShowContextMenu,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Lets the Menu key do what Shift+F10 does, which the Kit binds.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([builtin_keys::OPEN_ITEM_MENU_TOO.bind(ShowContextMenu, None, cx)]);
}

/// The menu of an entry in a list, at the pointer.
pub trait EntryMenu: InteractiveElement + ParentElement + Styled + Sized {
    /// Opens a menu on a right click. `select` runs first, and makes the entry the current one: it
    /// must not scroll or move the entry, because the menu belongs to what is below the pointer.
    /// It can stop the event, and no menu opens then.
    /// `menu` adds the actions, which are those of the entry's button; without any, nothing opens.
    ///
    /// `current` is for a list that has the keyboard itself, and given to its current entry only.
    /// [`EntryMenus::entry_menus`] of the list has to have the same.
    fn entry_menu(
        self,
        current: Option<&FocusHandle>,
        select: impl Fn(&mut Window, &mut App) + 'static,
        menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> ContextMenu<Self>;

    /// [`Self::entry_menu`] for an entry that belongs to a view.
    fn entry_menu_of<V: 'static>(
        self,
        view: WeakEntity<V>,
        current: Option<&FocusHandle>,
        select: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
        menu: impl Fn(&Entity<V>, PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu
        + 'static,
    ) -> ContextMenu<Self> {
        let of = view.clone();
        self.entry_menu(
            current,
            move |window, cx| {
                // Fails when the view is gone, as below.
                let _ = view.update(cx, |view, cx| select(view, window, cx));
            },
            move |popup, window, cx| match of.upgrade() {
                Some(view) => menu(&view, popup, window, cx),
                None => popup,
            },
        )
    }
}

/// Lets an item of a menu do something with a view.
pub fn does<V: 'static>(
    view: &Entity<V>,
    item: PopupMenuItem,
    act: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> PopupMenuItem {
    let view = view.downgrade();
    item.on_click(move |_, window, cx| {
        // Fails when the view is gone.
        let _ = view.update(cx, |view, cx| act(view, window, cx));
    })
}

impl<E: InteractiveElement + ParentElement + Styled> EntryMenu for E {
    fn entry_menu(
        self,
        current: Option<&FocusHandle>,
        select: impl Fn(&mut Window, &mut App) + 'static,
        menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> ContextMenu<Self> {
        // It never has the keyboard. It only says where in the window the entry is, and has no size,
        // so that a click cannot focus it.
        let mark = current.map(|current| div().absolute().size_0().track_focus(current));
        self.on_mouse_down(MouseButton::Right, move |_, window, cx| select(window, cx))
            .children(mark)
            .context_menu(menu)
    }
}

/// An item of a menu with the key that does the same in the list it belongs to, unless there is none
/// now, see [`BuiltinKey::shown`](builtin_keys::BuiltinKey::shown).
pub fn keyed_item(
    title: impl Into<SharedString>,
    key: impl Into<Option<&'static str>>,
) -> PopupMenuItem {
    keyed(title.into(), key.into(), false)
}

/// The same for what deletes or removes something. The Kit colors only items without an element.
pub fn keyed_danger(
    title: impl Into<SharedString>,
    key: impl Into<Option<&'static str>>,
) -> PopupMenuItem {
    keyed(title.into(), key.into(), true)
}

fn keyed(title: SharedString, key: Option<&'static str>, is_danger: bool) -> PopupMenuItem {
    let label = title.clone();
    PopupMenuItem::element(move |_, cx| {
        div()
            .when(is_danger, |this| this.text_color(cx.tokens().danger))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(u(24.0))
            .child(title.clone())
            .children(key.map(Keycaps::parse))
    })
    .accessibility_label(label)
}

/// What is around a text field in an entry with a menu.
pub trait FieldMenu: InteractiveElement + Sized {
    /// Leaves the right button to the field, which has a menu of its own with Cut, Copy and Paste. The
    /// Kit opens that when the button comes up, and the menu of the entry would be there before.
    fn keeps_field_menu(self) -> Self {
        // The field is inside, so it has had the press by now.
        self.on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
    }
}

impl<E: InteractiveElement> FieldMenu for E {}

/// A list that has the keyboard itself, whose entries have menus.
pub trait EntryMenus: InteractiveElement + Sized {
    /// Opens the menu of the current entry with the keyboard.
    fn entry_menus(self, current: &FocusHandle) -> Self;
}

impl<E: InteractiveElement> EntryMenus for E {
    fn entry_menus(self, current: &FocusHandle) -> Self {
        let current = current.clone();
        // Without a current entry in the list this does nothing.
        self.on_action(move |_: &ShowContextMenu, window, cx| {
            current.dispatch_action(&ShowContextMenu, window, cx);
        })
    }
}
