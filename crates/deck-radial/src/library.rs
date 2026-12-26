//! Every menu, and the edits an editor needs.
//!
//! [`RadialLibrary`] is plain data. [`RadialStore`] is the shared handle to the one in
//! `<data>/radial/menus.json`: it applies an edit to a copy, checks it, writes it atomically and only
//! then makes it current, so memory and disk agree even when the disk is full.

use crate::model::{
    BadSlotCount, ItemId, MAX_SLOTS, MenuId, PageId, RadialItem, RadialMenu, RadialPage,
};
use deck_core::bus::Bus;
use deck_core::flume::Receiver;
use deck_core::fs::{FsError, load_json, save_json};
use deck_core::paths::PathsError;
use deck_core::prelude::{Paths, Shortcut};
use deck_core::renamed;
use deck_core::serde_json;
use deck_core::shortcut::InvalidGlobalShortcut;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Why an edit was refused. Nothing has changed then.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// There is no such menu.
    #[error("there is no radial menu {0}")]
    NoMenu(MenuId),
    /// There is no such page.
    #[error("there is no page {0}")]
    NoPage(PageId),
    /// There is no such item.
    #[error("there is no item {0}")]
    NoItem(ItemId),
    /// The page has fewer slots.
    #[error("the page has {count} slots, so there is no slot {}", slot + 1)]
    NoSlot {
        /// The slot that was asked for, from 0.
        slot: usize,
        /// How many there are.
        count: usize,
    },
    /// Another item is there.
    #[error("slot {} already has an item", .0 + 1)]
    SlotTaken(usize),
    /// Every slot has an item, and there cannot be more.
    #[error("a page has room for {MAX_SLOTS} items")]
    PageFull,
    /// The number of slots is out of range.
    #[error(transparent)]
    BadSlotCount(#[from] BadSlotCount),
    /// Fewer slots would drop items.
    #[error("slot {} still has an item", .0 + 1)]
    WouldDropItem(usize),
    /// A menu has at least one page.
    #[error("a menu needs at least one page")]
    LastPage,
    /// The shortcut cannot be a global one.
    #[error(transparent)]
    BadShortcut(#[from] InvalidGlobalShortcut),
    /// Another menu has the shortcut.
    #[error("{shortcut} already opens the menu \"{menu}\"")]
    ShortcutTaken {
        /// The shortcut.
        shortcut: Shortcut,
        /// The name of the menu that has it.
        menu: String,
    },
    /// Two things have the same id.
    #[error("the id {0} is used twice")]
    DuplicateId(String),
}

/// Why the library could not be opened or changed.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    /// The data directory cannot be used.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// The file cannot be read or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// The file was written by a newer version of the app.
    #[error("{} was written by a newer version (format {found})", path.display())]
    Newer {
        /// The file.
        path: PathBuf,
        /// Its format.
        found: u64,
    },
    /// The edit makes no sense.
    #[error(transparent)]
    Edit(#[from] EditError),
}

/// Where an item is, or can go.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemPlace {
    /// The menu.
    pub menu: MenuId,
    /// The page.
    pub page: PageId,
    /// The slot, from 0.
    pub slot: usize,
}

const VERSION: u64 = 1;

/// Every radial menu, in the order the user sees them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadialLibrary {
    version: u64,
    /// The menus. After changing them by hand, [`validate`](Self::validate) says whether they are
    /// consistent; [`RadialStore::edit`] always does.
    #[serde(default)]
    pub menus: Vec<RadialMenu>,
}

impl Default for RadialLibrary {
    fn default() -> Self {
        Self {
            version: VERSION,
            menus: Vec::new(),
        }
    }
}

/// Moves an element. False if there is none at `from`; `to` is limited to the end.
fn reorder<T>(list: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= list.len() {
        return false;
    }
    let element = list.remove(from);
    list.insert(to.min(list.len()), element);
    true
}

impl RadialLibrary {
    /// A menu.
    pub fn menu(&self, id: &MenuId) -> Option<&RadialMenu> {
        self.menus.iter().find(|menu| menu.id == *id)
    }

    /// The menu a shortcut opens.
    pub fn menu_for(&self, shortcut: Shortcut) -> Option<&RadialMenu> {
        (self.menus.iter()).find(|menu| menu.shortcut == Some(shortcut))
    }

    /// Where an item is.
    pub fn locate(&self, id: &ItemId) -> Option<ItemPlace> {
        self.menus.iter().find_map(|menu| {
            menu.pages.iter().find_map(|page| {
                let (slot, _) = page.slots.items().find(|(_, item)| item.id == *id)?;
                Some(ItemPlace {
                    menu: menu.id.clone(),
                    page: page.id.clone(),
                    slot,
                })
            })
        })
    }

    /// An item.
    pub fn item(&self, id: &ItemId) -> Option<&RadialItem> {
        let pages = self.menus.iter().flat_map(|menu| &menu.pages);
        pages
            .flat_map(|page| page.slots.items())
            .find_map(|(_, item)| (item.id == *id).then_some(item))
    }

    /// A menu to change: its name, activation, paging, centre and looks. Use the methods for the
    /// rest, which check what they do.
    pub fn menu_mut(&mut self, id: &MenuId) -> Result<&mut RadialMenu, EditError> {
        (self.menus.iter_mut())
            .find(|menu| menu.id == *id)
            .ok_or_else(|| EditError::NoMenu(id.clone()))
    }

    /// A page to change, wherever it is.
    pub fn page_mut(&mut self, id: &PageId) -> Result<&mut RadialPage, EditError> {
        (self.menus.iter_mut())
            .flat_map(|menu| &mut menu.pages)
            .find(|page| page.id == *id)
            .ok_or_else(|| EditError::NoPage(id.clone()))
    }

    /// An item to change. Its id must stay.
    pub fn item_mut(&mut self, id: &ItemId) -> Result<&mut RadialItem, EditError> {
        (self.menus.iter_mut())
            .flat_map(|menu| &mut menu.pages)
            .flat_map(|page| page.slots.as_mut())
            .flatten()
            .find(|item| item.id == *id)
            .ok_or_else(|| EditError::NoItem(id.clone()))
    }

    fn slot_mut(
        &mut self,
        page: &PageId,
        slot: usize,
    ) -> Result<&mut Option<RadialItem>, EditError> {
        let slots = self.page_mut(page)?.slots.as_mut();
        let count = slots.len();
        slots.get_mut(slot).ok_or(EditError::NoSlot { slot, count })
    }

    // Menus

    /// Adds a menu at the end.
    pub fn add_menu(&mut self, menu: RadialMenu) -> Result<MenuId, EditError> {
        if self.menu(&menu.id).is_some() {
            return Err(EditError::DuplicateId(menu.id.to_string()));
        }
        if let Some(shortcut) = menu.shortcut {
            self.check_shortcut(&menu.id, shortcut)?;
        }
        let id = menu.id.clone();
        self.menus.push(menu);
        Ok(id)
    }

    /// Removes a menu with everything on it.
    pub fn remove_menu(&mut self, id: &MenuId) -> Result<RadialMenu, EditError> {
        let index = self.menu_index(id)?;
        Ok(self.menus.remove(index))
    }

    /// Copies a menu, without its shortcut, to the place after it.
    pub fn duplicate_menu(&mut self, id: &MenuId) -> Result<MenuId, EditError> {
        let index = self.menu_index(id)?;
        let copy = self.menus[index].duplicate();
        let id = copy.id.clone();
        self.menus.insert(index + 1, copy);
        Ok(id)
    }

    /// Moves a menu to another place in the list, or to the end if `to` is beyond it.
    pub fn move_menu(&mut self, id: &MenuId, to: usize) -> Result<(), EditError> {
        let from = self.menu_index(id)?;
        reorder(&mut self.menus, from, to);
        Ok(())
    }

    fn menu_index(&self, id: &MenuId) -> Result<usize, EditError> {
        (self.menus.iter())
            .position(|menu| menu.id == *id)
            .ok_or_else(|| EditError::NoMenu(id.clone()))
    }

    /// Sets or removes the shortcut of a menu.
    pub fn set_shortcut(
        &mut self,
        id: &MenuId,
        shortcut: Option<Shortcut>,
    ) -> Result<(), EditError> {
        if let Some(shortcut) = shortcut {
            self.check_shortcut(id, shortcut)?;
        }
        self.menu_mut(id)?.shortcut = shortcut;
        Ok(())
    }

    /// Whether the menu `id` can have this shortcut.
    pub fn check_shortcut(&self, id: &MenuId, shortcut: Shortcut) -> Result<(), EditError> {
        shortcut.is_valid_global()?;
        match self.menu_for(shortcut) {
            Some(other) if other.id != *id => Err(EditError::ShortcutTaken {
                shortcut,
                menu: other.name.clone(),
            }),
            _ => Ok(()),
        }
    }

    // Pages

    /// Adds a page at `at`, or at the end.
    pub fn add_page(
        &mut self,
        menu: &MenuId,
        page: RadialPage,
        at: Option<usize>,
    ) -> Result<PageId, EditError> {
        let pages = &mut self.menu_mut(menu)?.pages;
        let id = page.id.clone();
        pages.insert(at.unwrap_or(pages.len()).min(pages.len()), page);
        Ok(id)
    }

    /// Removes a page with its items. If it was the initial one, its neighbour becomes that.
    pub fn remove_page(&mut self, menu: &MenuId, page: &PageId) -> Result<RadialPage, EditError> {
        let menu = self.menu_mut(menu)?;
        let index = (menu.page_index(page)).ok_or_else(|| EditError::NoPage(page.clone()))?;
        if menu.pages.len() == 1 {
            return Err(EditError::LastPage);
        }
        let removed = menu.pages.remove(index);
        if menu.initial_page == removed.id {
            let next = index.min(menu.pages.len() - 1);
            menu.initial_page = menu.pages[next].id.clone();
        }
        Ok(removed)
    }

    /// Copies a page to the place after it.
    pub fn duplicate_page(&mut self, menu: &MenuId, page: &PageId) -> Result<PageId, EditError> {
        let menu = self.menu_mut(menu)?;
        let index = (menu.page_index(page)).ok_or_else(|| EditError::NoPage(page.clone()))?;
        let copy = menu.pages[index].duplicate();
        let id = copy.id.clone();
        menu.pages.insert(index + 1, copy);
        Ok(id)
    }

    /// Moves a page to another place in its menu, or to the end if `to` is beyond it.
    pub fn move_page(&mut self, menu: &MenuId, page: &PageId, to: usize) -> Result<(), EditError> {
        let menu = self.menu_mut(menu)?;
        let from = (menu.page_index(page)).ok_or_else(|| EditError::NoPage(page.clone()))?;
        reorder(&mut menu.pages, from, to);
        Ok(())
    }

    /// Sets the page a menu opens with.
    pub fn set_initial_page(&mut self, menu: &MenuId, page: &PageId) -> Result<(), EditError> {
        let menu = self.menu_mut(menu)?;
        if menu.page(page).is_none() {
            return Err(EditError::NoPage(page.clone()));
        }
        menu.initial_page = page.clone();
        Ok(())
    }

    /// Sets how many slots a page has. The angles of all its items change. Refused if an item is
    /// in a slot that would go; move or remove it first.
    pub fn resize_page(&mut self, page: &PageId, count: usize) -> Result<(), EditError> {
        if !(1..=MAX_SLOTS).contains(&count) {
            return Err(BadSlotCount(count).into());
        }
        let slots = &mut self.page_mut(page)?.slots;
        if let Some((slot, _)) = slots.items().find(|(slot, _)| *slot >= count) {
            return Err(EditError::WouldDropItem(slot));
        }
        slots.resize(count);
        Ok(())
    }

    // Items

    /// Puts an item into an empty slot. Without a slot, into the first empty one; if there is
    /// none, the ring grows by one. Returns the slot.
    pub fn add_item(
        &mut self,
        page: &PageId,
        slot: Option<usize>,
        item: RadialItem,
    ) -> Result<usize, EditError> {
        if self.item(&item.id).is_some() {
            return Err(EditError::DuplicateId(item.id.to_string()));
        }
        let slot = match slot {
            Some(slot) => slot,
            None => {
                let slots = &mut self.page_mut(page)?.slots;
                if slots.first_empty().is_none() && !slots.grow() {
                    return Err(EditError::PageFull);
                }
                slots.first_empty().ok_or(EditError::PageFull)?
            }
        };
        let place = self.slot_mut(page, slot)?;
        if place.is_some() {
            return Err(EditError::SlotTaken(slot));
        }
        *place = Some(item);
        Ok(slot)
    }

    /// Takes an item out. Its slot stays empty, so the others keep their places.
    pub fn remove_item(&mut self, id: &ItemId) -> Result<RadialItem, EditError> {
        let place = self.place(id)?;
        self.slot_mut(&place.page, place.slot)?
            .take()
            .ok_or_else(|| EditError::NoItem(id.clone()))
    }

    /// Copies an item into the first empty slot of its page, or a new one.
    pub fn duplicate_item(&mut self, id: &ItemId) -> Result<ItemId, EditError> {
        let place = self.place(id)?;
        let copy = (self.item(id))
            .ok_or_else(|| EditError::NoItem(id.clone()))?
            .duplicate();
        let id = copy.id.clone();
        self.add_item(&place.page, None, copy)?;
        Ok(id)
    }

    /// Moves an item to a slot of any page of any menu. An item that is there takes its place.
    pub fn move_item(&mut self, id: &ItemId, page: &PageId, slot: usize) -> Result<(), EditError> {
        let from = self.place(id)?;
        self.swap_slots((&from.page, from.slot), (page, slot))
    }

    /// Exchanges what is in two slots, of the same page or not. Either can be empty.
    pub fn swap_slots(
        &mut self,
        (page_a, slot_a): (&PageId, usize),
        (page_b, slot_b): (&PageId, usize),
    ) -> Result<(), EditError> {
        // Looked up first, so that nothing is lost when the second one does not exist.
        self.slot_mut(page_b, slot_b)?;
        let a = self.slot_mut(page_a, slot_a)?.take();
        let b = std::mem::replace(self.slot_mut(page_b, slot_b)?, a);
        // When both are the same slot, `b` is empty and the item is back already.
        if (page_a, slot_a) != (page_b, slot_b) {
            *self.slot_mut(page_a, slot_a)? = b;
        }
        Ok(())
    }

    fn place(&self, id: &ItemId) -> Result<ItemPlace, EditError> {
        self.locate(id).ok_or_else(|| EditError::NoItem(id.clone()))
    }

    // Consistency

    /// Whether everything fits together: ids are unique, every menu has a page and an initial one,
    /// and no two menus share a shortcut.
    pub fn validate(&self) -> Result<(), EditError> {
        let mut ids = HashSet::new();
        let mut unique = |kind: char, id: &str| {
            if ids.insert((kind, id.to_owned())) {
                Ok(())
            } else {
                Err(EditError::DuplicateId(id.to_owned()))
            }
        };
        for menu in &self.menus {
            unique('m', menu.id.as_str())?;
            if menu.pages.is_empty() {
                return Err(EditError::LastPage);
            }
            if menu.page(&menu.initial_page).is_none() {
                return Err(EditError::NoPage(menu.initial_page.clone()));
            }
            if let Some(shortcut) = menu.shortcut {
                self.check_shortcut(&menu.id, shortcut)?;
            }
            for page in &menu.pages {
                unique('p', page.id.as_str())?;
                for (_, item) in page.slots.items() {
                    unique('i', item.id.as_str())?;
                }
            }
        }
        Ok(())
    }

    /// Makes a file that somebody edited consistent, losing no item.
    fn repair(&mut self) {
        self.version = VERSION;
        let (mut menus, mut pages, mut items) = (HashSet::new(), HashSet::new(), HashSet::new());
        let mut shortcuts = HashSet::new();
        for menu in &mut self.menus {
            if !menus.insert(menu.id.clone()) {
                menu.id = MenuId::random();
            }
            let usable = |shortcut: Shortcut| shortcut.is_valid_global().is_ok();
            if (menu.shortcut).is_some_and(|it| !usable(it) || !shortcuts.insert(it)) {
                log::warn!("dropping the shortcut of the radial menu {:?}", menu.name);
                menu.shortcut = None;
            }
            menu.appearance = menu.appearance.sanitized();
            if menu.pages.is_empty() {
                menu.pages.push(RadialPage::new(""));
            }
            for page in &mut menu.pages {
                if !pages.insert(page.id.clone()) {
                    page.id = PageId::random();
                }
                for item in page.slots.as_mut().iter_mut().flatten() {
                    if !items.insert(item.id.clone()) {
                        item.id = ItemId::random();
                    }
                }
            }
            if menu.page(&menu.initial_page).is_none() {
                menu.initial_page = menu.pages[0].id.clone();
            }
        }
    }
}

/// What changed in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryChange {
    /// There is a new menu.
    Added(MenuId),
    /// Something about a menu is different: its shortcut, a page, an item.
    Changed(MenuId),
    /// A menu is gone.
    Removed(MenuId),
    /// The menus are in another order.
    Reordered,
}

fn changes(before: &RadialLibrary, after: &RadialLibrary) -> Vec<LibraryChange> {
    let mut list = Vec::new();
    for menu in &before.menus {
        if after.menu(&menu.id).is_none() {
            list.push(LibraryChange::Removed(menu.id.clone()));
        }
    }
    for menu in &after.menus {
        match before.menu(&menu.id) {
            None => list.push(LibraryChange::Added(menu.id.clone())),
            Some(old) if old != menu => list.push(LibraryChange::Changed(menu.id.clone())),
            Some(_) => {}
        }
    }
    let common = |a: &RadialLibrary, b: &RadialLibrary| -> Vec<MenuId> {
        let ids = a.menus.iter().map(|menu| &menu.id);
        ids.filter(|id| b.menu(id).is_some()).cloned().collect()
    };
    if common(before, after) != common(after, before) {
        list.push(LibraryChange::Reordered);
    }
    list
}

/// The shared handle to the library file. Clones are cheap and share it; every method can be
/// called from any thread.
#[derive(Clone)]
pub struct RadialStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: PathBuf,
    /// Replaced as a whole, so that readers never wait for the disk.
    current: Mutex<Arc<RadialLibrary>>,
    /// Held during an edit.
    editing: Mutex<()>,
    changes: Bus<LibraryChange>,
}

impl RadialStore {
    /// Opens `<data>/radial/menus.json`, or starts without menus.
    ///
    /// A damaged file, or one with a page of more than [`MAX_SLOTS`] items, is an error and is
    /// left alone, so that it can be repaired.
    pub fn open(paths: &Paths) -> Result<Self, LibraryError> {
        let path = paths.data_subdir("radial")?.join("menus.json");
        let library = match load_json::<serde_json::Value>(&path) {
            Ok(mut value) => {
                // Looked at first, because a newer format may not parse as this one.
                let found = value.get("version").and_then(|version| version.as_u64());
                if let Some(found) = found.filter(|found| *found > VERSION) {
                    return Err(LibraryError::Newer { path, found });
                }
                let mut library: RadialLibrary = load_json(&path)?;
                library.repair();
                if let Err(error) = renamed::update_commands(&path, &mut value) {
                    log::warn!("radial menus keep the former ids of their commands: {error}");
                }
                library
            }
            Err(error) if error.is_not_found() => RadialLibrary::default(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            inner: Arc::new(Inner {
                path,
                current: Mutex::new(Arc::new(library)),
                editing: Mutex::new(()),
                changes: Bus::new(),
            }),
        })
    }

    /// The file.
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// The library as it is now. Later edits do not change it.
    pub fn snapshot(&self) -> Arc<RadialLibrary> {
        Arc::clone(&self.inner.current.lock())
    }

    /// Changes the library, saves it and tells the subscribers. Nothing changes if the closure or
    /// the check afterwards fails, or if the file cannot be written. Do not call `edit` in the
    /// closure.
    ///
    /// ```no_run
    /// # use deck_core::prelude::{Invocation, Paths};
    /// # use deck_radial::{RadialItem, RadialMenu, RadialStore};
    /// let store = RadialStore::open(&Paths::resolve()?)?;
    /// store.edit(|library| {
    ///     let menu = RadialMenu::new("Sounds");
    ///     let page = menu.initial_page.clone();
    ///     let id = library.add_menu(menu)?;
    ///     library.set_shortcut(&id, "Mouse4".parse().ok())?;
    ///     library.add_item(&page, None, RadialItem::new("Stop", Invocation::new("soundboard.stop")))
    /// })?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn edit<T>(
        &self,
        change: impl FnOnce(&mut RadialLibrary) -> Result<T, EditError>,
    ) -> Result<T, LibraryError> {
        let _editing = self.inner.editing.lock();
        let before = self.snapshot();
        let mut library = RadialLibrary::clone(&before);
        let result = change(&mut library)?;
        for menu in &mut library.menus {
            menu.appearance = menu.appearance.sanitized();
        }
        library.validate()?;
        let changes = changes(&before, &library);
        if changes.is_empty() {
            return Ok(result);
        }
        save_json(&self.inner.path, &library)?;
        *self.inner.current.lock() = Arc::new(library);
        // Still under the editing lock, so that subscribers see edits in their order.
        for change in changes {
            self.inner.changes.publish(change);
        }
        Ok(result)
    }

    /// Changes from now on. A receiver that is dropped is forgotten.
    pub fn subscribe(&self) -> Receiver<LibraryChange> {
        self.inner.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RadialItem;
    use deck_core::prelude::Invocation;

    fn item(name: &str) -> RadialItem {
        RadialItem::new(name, Invocation::new("test.run"))
    }

    /// One menu with two pages, and "a", "b", "c" on the first.
    fn library() -> (RadialLibrary, MenuId, [PageId; 2], [ItemId; 3]) {
        let mut library = RadialLibrary::default();
        let menu = RadialMenu::new("Main");
        let first = menu.initial_page.clone();
        let id = library.add_menu(menu).unwrap();
        let second = (library.add_page(&id, RadialPage::new("2"), None)).unwrap();
        let items = ["a", "b", "c"].map(|name| {
            let item = item(name);
            let id = item.id.clone();
            library.add_item(&first, None, item).unwrap();
            id
        });
        (library, id, [first, second], items)
    }

    fn labels(library: &RadialLibrary, page: &PageId) -> String {
        let pages = library.menus.iter().flat_map(|menu| &menu.pages);
        let page = pages.into_iter().find(|it| it.id == *page).unwrap();
        (page.slots.iter())
            .map(|slot| slot.map_or("-", |item| item.label.as_str()))
            .collect()
    }

    #[test]
    fn removing_an_item_moves_no_other() {
        let (mut library, _, [first, _], [a, b, _]) = library();
        assert_eq!(labels(&library, &first), "abc-----");
        library.remove_item(&b).unwrap();
        assert_eq!(labels(&library, &first), "a-c-----");
        library.remove_item(&a).unwrap();
        assert_eq!(labels(&library, &first), "--c-----");
        assert_eq!(library.remove_item(&a), Err(EditError::NoItem(a)));
        // The hole is what gets filled next.
        assert_eq!(library.add_item(&first, None, item("d")), Ok(0));
        assert_eq!(library.validate(), Ok(()));
    }

    #[test]
    fn a_page_takes_nine_items() {
        let (mut library, _, [first, _], _) = library();
        for slot in 3..9 {
            assert_eq!(library.add_item(&first, None, item("x")), Ok(slot));
        }
        assert_eq!(
            library.add_item(&first, None, item("x")),
            Err(EditError::PageFull)
        );
        assert_eq!(
            library.add_item(&first, Some(9), item("x")),
            Err(EditError::NoSlot { slot: 9, count: 9 })
        );
        assert_eq!(
            library.add_item(&first, Some(2), item("x")),
            Err(EditError::SlotTaken(2))
        );
        assert_eq!(
            library.resize_page(&first, 10),
            Err(EditError::BadSlotCount(BadSlotCount(10)))
        );
    }

    #[test]
    fn items_move_and_swap_across_pages() {
        let (mut library, _, [first, second], [a, b, c]) = library();
        library.move_item(&a, &second, 4).unwrap();
        assert_eq!(labels(&library, &first), "-bc-----");
        assert_eq!(labels(&library, &second), "----a---");
        // Onto another one: they change places.
        library.move_item(&b, &second, 4).unwrap();
        assert_eq!(labels(&library, &first), "-ac-----");
        assert_eq!(labels(&library, &second), "----b---");
        library.swap_slots((&first, 1), (&first, 2)).unwrap();
        assert_eq!(labels(&library, &first), "-ca-----");
        // To where it is: nothing happens and nothing is lost.
        library.move_item(&c, &first, 1).unwrap();
        assert_eq!(labels(&library, &first), "-ca-----");
        let before = library.clone();
        assert!(library.move_item(&c, &second, 8).is_err());
        assert!(library.move_item(&c, &PageId::new("no"), 0).is_err());
        assert_eq!(library, before);
        assert_eq!(library.locate(&c).unwrap().slot, 1);
    }

    #[test]
    fn rings_do_not_shrink_over_items() {
        let (mut library, _, [first, _], [_, _, c]) = library();
        assert_eq!(
            library.resize_page(&first, 2),
            Err(EditError::WouldDropItem(2))
        );
        library.remove_item(&c).unwrap();
        library.resize_page(&first, 2).unwrap();
        assert_eq!(labels(&library, &first), "ab");
        // A full ring grows for a new item.
        assert_eq!(library.add_item(&first, None, item("d")), Ok(2));
        assert_eq!(labels(&library, &first), "abd");
    }

    #[test]
    fn copies_of_items_go_to_the_next_hole() {
        let (mut library, _, [first, _], [a, ..]) = library();
        let copy = library.duplicate_item(&a).unwrap();
        assert_ne!(copy, a);
        assert_eq!(labels(&library, &first), "abca----");
        library.item_mut(&copy).unwrap().label = "z".into();
        assert_eq!(labels(&library, &first), "abcz----");
    }

    #[test]
    fn pages_are_reordered_and_the_initial_one_follows() {
        let (mut library, menu, [first, second], _) = library();
        library.move_page(&menu, &first, 5).unwrap();
        let ids = |library: &RadialLibrary| -> Vec<PageId> {
            let pages = &library.menu(&menu).unwrap().pages;
            pages.iter().map(|page| page.id.clone()).collect()
        };
        assert_eq!(ids(&library), [second.clone(), first.clone()]);
        assert_eq!(library.menu(&menu).unwrap().start_index(), 1);
        library.set_initial_page(&menu, &second).unwrap();
        let copy = library.duplicate_page(&menu, &second).unwrap();
        assert_eq!(ids(&library), [second.clone(), copy.clone(), first.clone()]);
        library.remove_page(&menu, &second).unwrap();
        assert_eq!(library.menu(&menu).unwrap().initial_page, copy);
        library.remove_page(&menu, &copy).unwrap();
        assert_eq!(library.menu(&menu).unwrap().initial_page, first);
        assert_eq!(library.remove_page(&menu, &first), Err(EditError::LastPage));
        assert!(library.set_initial_page(&menu, &second).is_err());
    }

    #[test]
    fn shortcuts_are_unique_and_usable() {
        let (mut library, menu, ..) = library();
        let other = library.duplicate_menu(&menu).unwrap();
        let shortcut = "Mouse4".parse().unwrap();
        library.set_shortcut(&menu, Some(shortcut)).unwrap();
        library.set_shortcut(&menu, Some(shortcut)).unwrap();
        assert!(matches!(
            library.set_shortcut(&other, Some(shortcut)),
            Err(EditError::ShortcutTaken { .. })
        ));
        assert!(matches!(
            library.set_shortcut(&other, "A".parse().ok()),
            Err(EditError::BadShortcut(_))
        ));
        assert_eq!(library.menu_for(shortcut).unwrap().id, menu);
        library.move_menu(&other, 0).unwrap();
        assert_eq!(library.menus[0].id, other);
        library.remove_menu(&menu).unwrap();
        library.set_shortcut(&other, Some(shortcut)).unwrap();
    }

    fn store() -> (tempfile::TempDir, Paths, RadialStore) {
        let directory = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(directory.path());
        let store = RadialStore::open(&paths).unwrap();
        (directory, paths, store)
    }

    #[test]
    fn the_file_has_every_edit() {
        let (_directory, paths, store) = store();
        let events = store.subscribe();
        assert!(!store.path().exists());
        let id = store
            .edit(|library| library.add_menu(RadialMenu::new("One")))
            .unwrap();
        let old = store.snapshot();
        store
            .edit(|library| {
                library.menu_mut(&id)?.name = "Two".into();
                library.duplicate_menu(&id)
            })
            .unwrap();
        assert_eq!(old.menus[0].name, "One");
        let again = RadialStore::open(&paths).unwrap();
        assert_eq!(again.snapshot(), store.snapshot());
        assert_eq!(again.snapshot().menus.len(), 2);
        let copy = again.snapshot().menus[1].id.clone();
        store.edit(|library| library.move_menu(&copy, 0)).unwrap();
        store.edit(|library| library.remove_menu(&id)).unwrap();
        // An edit without effect says nothing.
        store.edit(|_| Ok(())).unwrap();
        assert_eq!(
            events.drain().collect::<Vec<_>>(),
            [
                LibraryChange::Added(id.clone()),
                LibraryChange::Changed(id.clone()),
                LibraryChange::Added(copy),
                LibraryChange::Reordered,
                LibraryChange::Removed(id),
            ]
        );
    }

    #[test]
    fn a_refused_edit_changes_nothing() {
        let (_directory, _, store) = store();
        let id = store
            .edit(|library| library.add_menu(RadialMenu::new("One")))
            .unwrap();
        let before = store.snapshot();
        // By hand, around the checks of the methods.
        let result = store.edit(|library| {
            library.menu_mut(&id)?.pages.clear();
            Ok(())
        });
        assert!(matches!(
            result,
            Err(LibraryError::Edit(EditError::LastPage))
        ));
        let result = store.edit(|library| {
            let twin = library.menus[0].clone();
            library.menus.push(twin);
            Ok(())
        });
        assert!(matches!(
            result,
            Err(LibraryError::Edit(EditError::DuplicateId(_)))
        ));
        assert_eq!(store.snapshot(), before);
    }

    #[test]
    fn damaged_and_newer_files_are_left_alone() {
        let (_directory, paths, store) = store();
        let path = store.path().to_owned();
        let too_many = format!(
            r#"{{"version":1,"menus":[{{"id":"m","name":"","initial_page":"p",
                "pages":[{{"id":"p","slots":[{}]}}]}}]}}"#,
            ["null"; 10].join(",")
        );
        for text in ["{", r#"{"version":9,"menus":"?"}"#, &too_many] {
            std::fs::write(&path, text).unwrap();
            assert!(RadialStore::open(&paths).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    /// Menus could once open with the page they were closed with.
    #[test]
    fn a_file_with_a_start_page_still_loads() {
        let (_directory, paths, store) = store();
        let page = |id: &str| format!(r#"{{"id":"{id}","name":"{id}","slots":[null]}}"#);
        let text = format!(
            r#"{{"version":1,"menus":[{{"id":"m","name":"n","shortcut":"Ctrl+F5",
                "activation":"tap","pages":[{},{}],"initial_page":"b",
                "start_page":"last_used","paging":"clamp"}}]}}"#,
            page("a"),
            page("b")
        );
        std::fs::write(store.path(), text).unwrap();
        let store = RadialStore::open(&paths).unwrap();
        let library = store.snapshot();
        let menu = &library.menus[0];
        assert_eq!((menu.start_index(), menu.pages.len()), (1, 2));
        assert_eq!(menu.shortcut, "Ctrl+F5".parse().ok());
        assert_eq!(menu.paging, crate::Paging::Clamp);
        let edit = store.edit(|library| {
            library.menus[0].name = "new".into();
            Ok(())
        });
        edit.unwrap();
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(
            text.contains("\"new\"") && !text.contains("start_page"),
            "{text}"
        );
        assert_eq!(
            RadialStore::open(&paths).unwrap().snapshot(),
            store.snapshot()
        );
    }

    #[test]
    fn former_ids_of_commands_leave_the_file() {
        let (_directory, paths, store) = store();
        let play = Invocation::with_args("soundboard.play", "Air horn");
        store
            .edit(|library| {
                let menu = RadialMenu::new("Sounds");
                let page = menu.initial_page.clone();
                library.add_menu(menu)?;
                library.add_item(&page, None, RadialItem::new("Horn", play))
            })
            .unwrap();
        let new = std::fs::read_to_string(store.path()).unwrap();
        let old = new.replace("soundboard.", "soundpad.");
        assert_ne!(old, new);
        std::fs::write(store.path(), old).unwrap();
        let again = RadialStore::open(&paths).unwrap();
        assert_eq!(again.snapshot(), store.snapshot());
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(!text.contains("soundpad"), "{text}");
        let again = RadialStore::open(&paths).unwrap();
        assert_eq!(again.snapshot(), store.snapshot());
    }

    #[test]
    fn a_file_with_small_mistakes_is_repaired() {
        let (_directory, paths, store) = store();
        let page = r#"{"id":"p","slots":[{"id":"i","action":{"command":"a.b"}}]}"#;
        let menu = |pages: &str| {
            format!(
                r#"{{"id":"m","name":"n","shortcut":"Ctrl+F5","initial_page":"x","pages":[{pages}]}}"#
            )
        };
        let text = format!(
            r#"{{"version":1,"menus":[{},{}]}}"#,
            menu(&[page, page].join(",")),
            menu("")
        );
        std::fs::write(store.path(), text).unwrap();
        let library = RadialStore::open(&paths).unwrap().snapshot();
        assert_eq!(library.validate(), Ok(()));
        assert_eq!(library.menus[0].shortcut, "Ctrl+F5".parse().ok());
        assert_eq!(library.menus[1].shortcut, None);
        assert_eq!(library.menus[1].pages.len(), 1);
        assert_eq!(library.menus[0].pages[1].slots.items().count(), 1);
    }

    #[test]
    fn threads_can_edit_at_once() {
        let (_directory, _, store) = store();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let store = store.clone();
                scope.spawn(move || {
                    for index in 0..5 {
                        let menu = RadialMenu::new(format!("{thread}-{index}"));
                        store.edit(|library| library.add_menu(menu)).unwrap();
                    }
                });
            }
        });
        assert_eq!(store.snapshot().menus.len(), 20);
    }
}
