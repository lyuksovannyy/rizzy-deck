use crate::builtin_keys;
use gpui_kit::component::menu::{ContextMenu, ContextMenuExt as _, PopupMenu, ShowContextMenu};
use gpui_kit::*;

/// Lets the Menu key do what Shift+F10 does, which the Kit binds.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([builtin_keys::OPEN_ITEM_MENU_TOO.bind(ShowContextMenu, None, cx)]);
}

/// The menu of an entry in a list, at the pointer.
pub trait EntryMenu: InteractiveElement + ParentElement + Styled + Sized {
    /// Opens a menu on a right click. `select` runs first, and makes the entry the current one: it
    /// must not scroll or move the entry, because the menu belongs to what is below the pointer.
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
