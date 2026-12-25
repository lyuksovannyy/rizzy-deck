//! The data: menus, their pages and the items on them.
//!
//! # Empty slots
//!
//! A page is a ring of 1 to [`MAX_SLOTS`] slots, each with an item or `None` (`null` in the file).
//! The number of slots sets the angles, not the number of items, so removing an item leaves a hole
//! and every other item stays where the hand expects it. The ring only changes its size when the
//! user asks for it, or when an item is added to a page without a hole.

use crate::geometry::Ring;
use crate::settings::OpenAt;
use deck_core::prelude::{Invocation, Rgb, Shortcut};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The most items a page can have.
pub const MAX_SLOTS: usize = 9;
/// How many slots a new page has: the eight compass directions, which are easy to hit.
pub const DEFAULT_SLOTS: usize = 8;

/// 64 random bits as text that is a valid command id segment.
fn random_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    // The standard library's hash keys are random per process.
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    if let Ok(time) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u128(time.as_nanos());
    }
    format!("{:016x}", hasher.finish())
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// A new random id.
            pub fn random() -> Self {
                Self(random_id())
            }

            /// Uses an id from elsewhere, such as the arguments of a command.
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            /// The id as text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.0)
            }
        }
    };
}

id_type! {
    /// Identifies a menu for good, across renames.
    MenuId
}
id_type! {
    /// Identifies a page, across moves and renames.
    PageId
}
id_type! {
    /// Identifies an item, across moves and pages.
    ItemId
}

/// What an item shows: `{"lucide": "play"}` or `{"emoji": "🎵"}` in the file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Icon {
    /// The name of a Lucide icon, such as "play".
    Lucide(String),
    /// An emoji, or any other short text.
    Emoji(String),
}

/// One choice on the ring.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadialItem {
    /// Stays the same when the item moves.
    pub id: ItemId,
    /// The text next to it.
    #[serde(default)]
    pub label: String,
    /// The picture in it. Without one, show the label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Icon>,
    /// Its color, instead of the menu's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
    /// The command it runs.
    pub action: Invocation,
    /// A disabled item keeps its place, but cannot be picked.
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl RadialItem {
    /// An enabled item without an icon.
    pub fn new(label: impl Into<String>, action: Invocation) -> Self {
        Self {
            id: ItemId::random(),
            label: label.into(),
            icon: None,
            color: None,
            action,
            enabled: true,
        }
    }

    /// Sets the icon.
    #[must_use]
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Sets the color.
    #[must_use]
    pub fn with_color(mut self, color: Rgb) -> Self {
        self.color = Some(color);
        self
    }

    /// The same item with an id of its own.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            id: ItemId::random(),
            ..self.clone()
        }
    }
}

/// A page must have 1 to [`MAX_SLOTS`] slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a page has 1 to {MAX_SLOTS} slots, not {0}")]
pub struct BadSlotCount(pub usize);

/// The slots of a page, in clockwise order from the top. There are always 1 to [`MAX_SLOTS`],
/// also after loading a file somebody edited.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Option<RadialItem>>", into = "Vec<Option<RadialItem>>")]
pub struct Slots(Vec<Option<RadialItem>>);

impl TryFrom<Vec<Option<RadialItem>>> for Slots {
    type Error = BadSlotCount;

    fn try_from(slots: Vec<Option<RadialItem>>) -> Result<Self, BadSlotCount> {
        if (1..=MAX_SLOTS).contains(&slots.len()) {
            Ok(Self(slots))
        } else {
            Err(BadSlotCount(slots.len()))
        }
    }
}

impl From<Slots> for Vec<Option<RadialItem>> {
    fn from(slots: Slots) -> Self {
        slots.0
    }
}

impl Default for Slots {
    fn default() -> Self {
        Self(vec![None; DEFAULT_SLOTS])
    }
}

impl Slots {
    /// Empty slots.
    pub fn empty(count: usize) -> Result<Self, BadSlotCount> {
        if (1..=MAX_SLOTS).contains(&count) {
            Ok(Self(vec![None; count]))
        } else {
            Err(BadSlotCount(count))
        }
    }

    /// How many slots the ring has, empty ones included. Never 0.
    #[allow(clippy::len_without_is_empty)] // It would always be false.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The item in a slot. `None` for an empty slot and for one that does not exist.
    pub fn get(&self, slot: usize) -> Option<&RadialItem> {
        self.0.get(slot)?.as_ref()
    }

    /// Every slot in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Option<&RadialItem>> {
        self.0.iter().map(Option::as_ref)
    }

    /// The items with their slots.
    pub fn items(&self) -> impl Iterator<Item = (usize, &RadialItem)> {
        self.iter()
            .enumerate()
            .filter_map(|(slot, item)| Some((slot, item?)))
    }

    /// The items, to change them where they are.
    pub fn items_mut(&mut self) -> impl Iterator<Item = &mut RadialItem> {
        self.0.iter_mut().flatten()
    }

    /// The first slot without an item.
    pub fn first_empty(&self) -> Option<usize> {
        self.0.iter().position(Option::is_none)
    }

    /// Gives access to the slots, whose number cannot be changed this way.
    pub(crate) fn as_mut(&mut self) -> &mut [Option<RadialItem>] {
        &mut self.0
    }

    /// Adds an empty slot at the end. False if there are [`MAX_SLOTS`] already.
    pub(crate) fn grow(&mut self) -> bool {
        let can_grow = self.0.len() < MAX_SLOTS;
        if can_grow {
            self.0.push(None);
        }
        can_grow
    }

    /// Sets the number of slots, which the caller has checked: 1 to [`MAX_SLOTS`], and no item
    /// beyond it.
    pub(crate) fn resize(&mut self, count: usize) {
        self.0.resize(count.clamp(1, MAX_SLOTS), None);
    }
}

/// One ring of a menu. The wheel turns to the others.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadialPage {
    /// Stays the same when pages are reordered.
    pub id: PageId,
    /// Its name; may be empty.
    #[serde(default)]
    pub name: String,
    /// The items and holes. See the [module](self) on why there are holes.
    #[serde(default)]
    pub slots: Slots,
}

impl RadialPage {
    /// A page with [`DEFAULT_SLOTS`] empty slots.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: PageId::random(),
            name: name.into(),
            slots: Slots::default(),
        }
    }

    /// The same page with ids of its own.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        let slots = self.slots.0.iter();
        Self {
            id: PageId::random(),
            name: self.name.clone(),
            slots: Slots(
                slots
                    .map(|slot| slot.as_ref().map(RadialItem::duplicate))
                    .collect(),
            ),
        }
    }
}

/// How the shortcut works a menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activation {
    /// The menu is open while the shortcut is held. Letting go picks the highlighted item, or
    /// cancels in the middle.
    #[default]
    Hold,
    /// The menu stays open until a click picks, or until Escape, a right click or the shortcut
    /// cancels.
    Tap,
}

/// The page a menu opens with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartPage {
    /// Always [`RadialMenu::initial_page`].
    #[default]
    Initial,
    /// The one it was closed with. The initial one the first time after the app starts.
    LastUsed,
}

/// What the wheel does after the last page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Paging {
    /// Goes on with the first one.
    #[default]
    Wrap,
    /// Stays there.
    Clamp,
}

/// How a menu looks, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// From the centre to the middle of the items.
    pub radius: f64,
    /// The radius in which nothing is selected. Not in the file: it is the same for all menus, and
    /// [`RadialSettings::prepare`](crate::RadialSettings::prepare) puts it here.
    #[serde(skip)]
    pub dead_zone: f64,
    /// The diameter of an item.
    pub item_size: f64,
    /// Whether the labels of all items are shown, or only that of the highlighted one.
    pub labels: bool,
    /// The color of the highlight, instead of the app's accent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            radius: 132.0,
            dead_zone: 36.0,
            item_size: 60.0,
            labels: true,
            color: None,
        }
    }
}

impl Appearance {
    /// What [`radius`](Self::radius) can be.
    pub const RADIUS: RangeInclusive<f64> = 60.0..=400.0;
    /// What [`dead_zone`](Self::dead_zone) can be. It also stays below the radius.
    pub const DEAD_ZONE: RangeInclusive<f64> = 8.0..=200.0;
    /// What [`item_size`](Self::item_size) can be.
    pub const ITEM_SIZE: RangeInclusive<f64> = 24.0..=160.0;

    /// Everything larger or smaller.
    #[must_use]
    pub fn scaled(self, by: f64) -> Self {
        Self {
            radius: self.radius * by,
            dead_zone: self.dead_zone * by,
            item_size: self.item_size * by,
            ..self
        }
    }

    /// The nearest usable values.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let default = Self::default();
        let fit = |value: f64, range: RangeInclusive<f64>, default: f64| {
            if value.is_finite() {
                value.clamp(*range.start(), *range.end())
            } else {
                default
            }
        };
        let radius = fit(self.radius, Self::RADIUS, default.radius);
        Self {
            radius,
            dead_zone: fit(self.dead_zone, Self::DEAD_ZONE, default.dead_zone).min(radius * 0.8),
            item_size: fit(self.item_size, Self::ITEM_SIZE, default.item_size),
            ..self
        }
    }

    /// The ring of a page with this many slots.
    pub fn ring(self, slots: usize) -> Ring {
        Ring {
            slots,
            dead_zone: self.dead_zone,
            radius: self.radius,
        }
    }
}

/// A menu with its own shortcut and pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadialMenu {
    /// Stays the same when the menu is renamed.
    pub id: MenuId,
    /// Its name.
    pub name: String,
    /// The global shortcut that opens it.
    #[serde(default, with = "deck_core::shortcut::optional")]
    pub shortcut: Option<Shortcut>,
    /// How the shortcut works it.
    #[serde(default)]
    pub activation: Activation,
    /// At least one.
    pub pages: Vec<RadialPage>,
    /// One of the pages. An unknown one counts as the first.
    pub initial_page: PageId,
    /// Whether it opens with the initial page or with the last one used.
    #[serde(default)]
    pub start_page: StartPage,
    /// What the wheel does after the last page.
    #[serde(default)]
    pub paging: Paging,
    /// What the centre runs. Without an action it cancels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center: Option<Invocation>,
    /// Where it opens, instead of [`RadialSettings::open_at`](crate::RadialSettings::open_at).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_at: Option<OpenAt>,
    /// How it looks.
    #[serde(default)]
    pub appearance: Appearance,
}

impl RadialMenu {
    /// A menu with one empty page and no shortcut.
    pub fn new(name: impl Into<String>) -> Self {
        let page = RadialPage::new("");
        Self {
            id: MenuId::random(),
            name: name.into(),
            shortcut: None,
            activation: Activation::default(),
            initial_page: page.id.clone(),
            pages: vec![page],
            start_page: StartPage::default(),
            paging: Paging::default(),
            center: None,
            open_at: None,
            appearance: Appearance::default(),
        }
    }

    /// Where a page is.
    pub fn page_index(&self, id: &PageId) -> Option<usize> {
        self.pages.iter().position(|page| page.id == *id)
    }

    /// A page.
    pub fn page(&self, id: &PageId) -> Option<&RadialPage> {
        self.pages.iter().find(|page| page.id == *id)
    }

    /// The page to open with. `last` is the one it was closed with.
    pub fn start_index(&self, last: Option<&PageId>) -> usize {
        let last = last.filter(|_| self.start_page == StartPage::LastUsed);
        last.and_then(|id| self.page_index(id))
            .or_else(|| self.page_index(&self.initial_page))
            .unwrap_or(0)
    }

    /// The same menu with ids of its own and without the shortcut, which only one can have.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        let pages: Vec<_> = self.pages.iter().map(RadialPage::duplicate).collect();
        let initial = self.start_index(None);
        Self {
            id: MenuId::random(),
            shortcut: None,
            initial_page: pages
                .get(initial)
                .map_or_else(PageId::random, |page| page.id.clone()),
            pages,
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::serde_json::{from_value, json, to_value};

    #[test]
    fn a_page_with_ten_items_does_not_load() {
        let item = json!({ "id": "a", "action": { "command": "x.y" } });
        let page = |count: usize| {
            let slots = vec![item.clone(); count];
            from_value::<RadialPage>(json!({ "id": "p", "slots": slots }))
        };
        assert!(page(9).is_ok());
        let error = page(10).unwrap_err().to_string();
        assert!(error.contains("1 to 9 slots, not 10"), "{error}");
        assert!(page(0).is_err());
    }

    #[test]
    fn a_short_file_gets_the_defaults() {
        let menu: RadialMenu = from_value(json!({
            "id": "m",
            "name": "Voices",
            "pages": [{ "id": "p", "slots": [null, { "id": "i", "action": { "command": "a.b" } }] }],
            "initial_page": "p"
        }))
        .unwrap();
        assert_eq!(menu.activation, Activation::Hold);
        assert_eq!(menu.appearance, Appearance::default());
        assert_eq!(menu.shortcut, None);
        let slots = &menu.pages[0].slots;
        assert_eq!((slots.len(), slots.first_empty()), (2, Some(0)));
        assert!(slots.get(1).unwrap().enabled);
        assert_eq!(slots.get(7), None);
    }

    #[test]
    fn holes_and_icons_survive_a_round_trip() {
        let mut page = RadialPage::new("One");
        page.slots.as_mut()[3] = Some(
            RadialItem::new("Horn", Invocation::new("soundboard.play"))
                .with_icon(Icon::Emoji("📯".into()))
                .with_color(Rgb::new(1, 2, 3)),
        );
        let value = to_value(&page).unwrap();
        assert_eq!(value["slots"][0], json!(null));
        assert_eq!(value["slots"][3]["icon"], json!({ "emoji": "📯" }));
        assert_eq!(from_value::<RadialPage>(value).unwrap(), page);
    }

    #[test]
    fn commands_with_their_former_id_are_stored_with_the_new_one() {
        let mut page = RadialPage::new("One");
        let horn = RadialItem::new("Horn", Invocation::new("soundboard.play"));
        page.slots.as_mut()[3] = Some(horn);
        let new = deck_core::serde_json::to_string(&page).unwrap();
        let old = new.replace("soundboard.play", "soundpad.play");
        assert_ne!(old, new);
        let read: RadialPage = deck_core::serde_json::from_str(&old).unwrap();
        assert_eq!(read, page);
        assert_eq!(deck_core::serde_json::to_string(&read).unwrap(), new);
    }

    #[test]
    fn the_start_page_follows_the_setting() {
        let mut menu = RadialMenu::new("m");
        menu.pages.push(RadialPage::new("b"));
        menu.pages.push(RadialPage::new("c"));
        menu.initial_page = menu.pages[1].id.clone();
        let last = menu.pages[2].id.clone();
        assert_eq!(menu.start_index(Some(&last)), 1);
        menu.start_page = StartPage::LastUsed;
        assert_eq!(menu.start_index(Some(&last)), 2);
        assert_eq!(menu.start_index(None), 1);
        assert_eq!(menu.start_index(Some(&PageId::new("gone"))), 1);
        menu.initial_page = PageId::new("gone");
        assert_eq!(menu.start_index(None), 0);
    }

    #[test]
    fn a_copy_shares_no_ids() {
        let mut menu = RadialMenu::new("m");
        menu.pages.push(RadialPage::new("b"));
        menu.pages[1].slots.as_mut()[0] = Some(RadialItem::new("x", Invocation::new("a.b")));
        menu.initial_page = menu.pages[1].id.clone();
        menu.shortcut = "Ctrl+F1".parse().ok();
        let copy = menu.duplicate();
        assert_ne!(copy.id, menu.id);
        assert_eq!(copy.shortcut, None);
        assert_eq!(copy.initial_page, copy.pages[1].id);
        assert_ne!(copy.pages[1].id, menu.pages[1].id);
        let id = |menu: &RadialMenu| menu.pages[1].slots.get(0).unwrap().id.clone();
        assert_ne!(id(&copy), id(&menu));
    }

    #[test]
    fn bad_sizes_are_corrected() {
        let bad = Appearance {
            radius: f64::NAN,
            dead_zone: 1e9,
            item_size: -4.0,
            ..Appearance::default()
        };
        let good = bad.sanitized();
        assert_eq!(good.radius, 132.0);
        assert!(good.dead_zone < good.radius);
        assert_eq!(good.item_size, 24.0);
        assert_eq!(Appearance::default().sanitized(), Appearance::default());
    }
}
