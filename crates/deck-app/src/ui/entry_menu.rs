use super::{DISABLED, Keycaps, icon};
use crate::builtin_keys;
use crate::theme::{ActiveTokens as _, text, u};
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

/// An entry of a menu that shows the keys that do the same in the list. `keys` is empty if there
/// are none, and `can` says whether it can be chosen.
pub fn menu_item(
    label: &'static str,
    icon_name: &'static str,
    keys: &'static str,
    is_danger: bool,
    can: bool,
) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        let tokens = cx.tokens();
        let (color, text_color): (Hsla, Hsla) = if is_danger {
            (tokens.danger, tokens.danger)
        } else {
            (tokens.text_secondary, tokens.text)
        };
        let caps = (!keys.is_empty()).then(|| Keycaps::parse(keys));
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .text_color(text_color)
            .when(!can, |this| this.opacity(DISABLED))
            .child(icon(icon_name, 14.0, color).flex_none())
            .child(div().flex_1().whitespace_nowrap().pr(u(16.0)).child(label))
            .children(caps)
    })
    .accessibility_label(label)
    .disabled(!can)
}
