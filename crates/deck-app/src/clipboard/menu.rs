//! The actions for what is selected, with their keys. The list of actions, the footer and the keys
//! all take them from here.

use super::Mode;
use super::spoiler::Veil;
use crate::builtin_keys::{self, BuiltinKey};
use crate::scan::source::is_picture;
use crate::services::{Delivery, Form, PAUSES};
use crate::shell::Wanted;
use deck_clipboard::{Entry, EntryId, Kind, Notation, Transform};
use deck_core::shortcut::Shortcut;
use gpui_kit::SharedString;
use std::sync::Arc;
use std::time::Duration;

/// Something to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Hands the entries over.
    Deliver(Form, Delivery),
    /// Pins them, or unpins them.
    Pin(bool),
    /// Moves a pinned entry by this many places.
    MovePin(isize),
    /// Shows what is hidden in the text, or hides it again.
    Show(bool),
    /// Opens an address in the browser.
    OpenLink,
    /// Shows a picture in a window of its own.
    View,
    /// The same, to draw on it or to cover a part of it.
    EditPicture,
    /// Lets the user change the text.
    EditText(EntryId),
    /// Lets the user write a note.
    EditNote(EntryId),
    /// Makes one entry of several.
    Merge,
    /// Removes them.
    Remove,
    /// Reads the text or the code in a picture.
    Scan(Wanted),
    /// Moves the text of the preview by a page, up or down.
    ScrollPreview(isize),
    /// Shows entries of one kind, or of all.
    Filter(Option<Kind>),
    /// Records nothing for a while.
    Pause(Option<Duration>),
    /// Records again.
    Resume,
    /// Removes everything that is not pinned, or the pinned entries as well.
    Clear {
        /// Whether these go, too.
        pinned: bool,
    },
    /// Opens the page of the main window.
    OpenPage,
    /// Shows other actions.
    Go(Level),
}

/// Which actions are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The usual ones.
    Main,
    /// The ways to change the text on the way.
    Forms,
    /// The kinds to show.
    Kinds,
    /// How long to pause.
    Pause,
    /// The question before everything goes.
    Clear,
}

/// An action as it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// What it does.
    pub act: Act,
    /// What it is called.
    pub title: SharedString,
    /// Its keys.
    pub shortcut: Option<Shortcut>,
    /// Whether something is lost.
    pub is_destructive: bool,
    /// Whether it is how things are now.
    pub is_chosen: bool,
    /// Whether a line sets it apart from the one before.
    pub starts_group: bool,
}

impl Item {
    fn new(act: Act, title: impl Into<SharedString>) -> Self {
        Self {
            act,
            title: title.into(),
            shortcut: None,
            is_destructive: false,
            is_chosen: false,
            starts_group: false,
        }
    }

    fn keys(self, keys: &BuiltinKey) -> Self {
        Self {
            shortcut: keys.shortcut(),
            ..self
        }
    }

    fn destructive(self) -> Self {
        Self {
            is_destructive: true,
            ..self
        }
    }
}

/// What the actions depend on.
pub struct Situation<'a> {
    /// Where the list is.
    pub mode: Mode,
    /// The selected entries.
    pub targets: &'a [Arc<Entry>],
    /// Whether all of them are pinned.
    pub are_pinned: bool,
    /// What Enter does.
    pub delivery: Delivery,
    /// What may be read of the entries.
    pub(super) veil: &'a Veil,
    /// Whether something in the text of the only entry is hidden unless the user asks for it.
    pub covers: bool,
    /// The kind that is shown, if not all are.
    pub kind: Option<Kind>,
    /// Whether the preview shows a part of the text only.
    pub scrolls: bool,
    /// Whether recording is paused.
    pub is_paused: bool,
    /// Whether there is something to clear.
    pub is_empty: bool,
}

/// What a delivery is called in a list of actions.
fn title_of(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Copy => "Copy",
        Delivery::Paste => "Paste",
        Delivery::CopyAndPaste => "Copy and Paste",
    }
}

/// The same with a form behind it, such as "Paste as Plain Text".
fn verb_of(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Copy => "Copy",
        Delivery::Paste | Delivery::CopyAndPaste => "Paste",
    }
}

impl Situation<'_> {
    /// The actions of a level.
    pub fn items(&self, level: Level) -> Vec<Item> {
        match level {
            Level::Main => self.main(),
            Level::Forms => self.forms(),
            Level::Kinds => {
                let kinds = Kind::ALL.map(Some);
                let kinds = std::iter::once(None).chain(kinds);
                let item = |kind: Option<Kind>| Item {
                    is_chosen: kind == self.kind,
                    ..Item::new(Act::Filter(kind), super::look::kinds(kind))
                };
                kinds.map(item).collect()
            }
            Level::Pause => {
                let item = |(title, time)| Item::new(Act::Pause(time), title);
                PAUSES.map(item).into()
            }
            Level::Clear => vec![
                Item::new(Act::Clear { pinned: false }, "Clear, but Keep Pinned").destructive(),
                Item::new(Act::Clear { pinned: true }, "Clear Everything").destructive(),
            ],
        }
    }

    /// What the actions of a level are about.
    pub fn title(&self, level: Level) -> SharedString {
        match level {
            Level::Main => match self.targets {
                [] => "Clipboard".into(),
                [entry] => super::look::title_of(entry, self.veil),
                several => format!("{} entries", several.len()).into(),
            },
            Level::Forms => format!("{} as", verb_of(self.delivery)).into(),
            Level::Kinds => "Show".into(),
            Level::Pause => "Pause recording".into(),
            Level::Clear => "Clear the history? This cannot be undone.".into(),
        }
    }

    fn has_text(&self) -> bool {
        self.targets.iter().all(|entry| entry.has_text())
    }

    fn main(&self) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        // The places where the groups start: handing over, changing, organizing, removing, and the
        // history as a whole.
        let mut starts = Vec::new();
        // Several images have no form in which they are one thing.
        if let [_] | [_, _, ..] = self.targets
            && (self.targets.len() == 1 || self.has_text())
        {
            let everything = |delivery| Act::Deliver(Form::Everything, delivery);
            items.push(
                Item::new(everything(self.delivery), title_of(self.delivery))
                    .keys(&builtin_keys::DELIVER_ENTRY),
            );
            if self.mode == Mode::Popup {
                let other = self.delivery.other();
                items.push(
                    Item::new(everything(other), title_of(other))
                        .keys(&builtin_keys::DELIVER_OTHERWISE),
                );
            }
            if self.has_text() {
                let plain = Act::Deliver(Form::PlainText, self.delivery);
                let name = verb_of(self.delivery);
                let title = format!("{name} as Plain Text");
                items.push(Item::new(plain, title).keys(&builtin_keys::PLAIN_TEXT));
                let title = format!("{name} as\u{2026}");
                items.push(Item::new(Act::Go(Level::Forms), title).keys(&builtin_keys::PASTE_AS));
            }
        }
        starts.push(items.len());
        if let [entry] = self.targets {
            if self.veil.is_revealed(entry.id) {
                items.push(Item::new(Act::Show(false), "Hide").keys(&builtin_keys::SHOW_HIDDEN));
            } else if self.covers {
                items.push(Item::new(Act::Show(true), "Show").keys(&builtin_keys::SHOW_HIDDEN));
            }
            if entry.kind == Kind::Link {
                items.push(
                    Item::new(Act::OpenLink, "Open in Browser").keys(&builtin_keys::OPEN_LINK),
                );
            }
            if entry.is_editable() {
                items.push(
                    Item::new(Act::EditText(entry.id), "Edit Text").keys(&builtin_keys::EDIT_TEXT),
                );
            }
            if is_picture(entry) {
                items
                    .push(Item::new(Act::View, "Open in Viewer").keys(&builtin_keys::VIEW_PICTURE));
                let edit = Item::new(Act::EditPicture, "Edit Picture");
                items.push(edit.keys(&builtin_keys::EDIT_COPIED_PICTURE));
                let scan = |wanted, title| Item::new(Act::Scan(wanted), title);
                items.push(
                    scan(Wanted::Text, "Copy Text from Picture").keys(&builtin_keys::READ_PICTURE),
                );
                items.push(scan(Wanted::Code, "Scan QR Code").keys(&builtin_keys::SCAN_PICTURE));
            }
            let title = match entry.note.is_empty() {
                true => "Add Note",
                false => "Edit Note",
            };
            items.push(Item::new(Act::EditNote(entry.id), title).keys(&builtin_keys::EDIT_NOTE));
            if self.scrolls {
                let scroll = |by, title| Item::new(Act::ScrollPreview(by), title);
                items.push(
                    scroll(1, "Scroll Preview Down").keys(&builtin_keys::SCROLL_PREVIEW_DOWN),
                );
                items.push(scroll(-1, "Scroll Preview Up").keys(&builtin_keys::SCROLL_PREVIEW_UP));
            }
        }
        starts.push(items.len());
        if !self.targets.is_empty() {
            let title = if self.are_pinned { "Unpin" } else { "Pin" };
            items.push(Item::new(Act::Pin(!self.are_pinned), title).keys(&builtin_keys::PIN_ENTRY));
            if self.are_pinned && self.targets.len() == 1 {
                items.push(Item::new(Act::MovePin(-1), "Move Up").keys(&builtin_keys::MOVE_PIN_UP));
                items.push(
                    Item::new(Act::MovePin(1), "Move Down").keys(&builtin_keys::MOVE_PIN_DOWN),
                );
            }
            if self.targets.len() > 1 && self.has_text() {
                items.push(
                    Item::new(Act::Merge, "Merge into One Entry")
                        .keys(&builtin_keys::MERGE_ENTRIES),
                );
            }
            starts.push(items.len());
            items.push(
                Item::new(Act::Remove, "Remove")
                    .keys(&builtin_keys::REMOVE_ENTRY)
                    .destructive(),
            );
        }
        starts.push(items.len());
        let kinds = Act::Go(Level::Kinds);
        items.push(Item::new(kinds, "Filter by Kind\u{2026}").keys(&builtin_keys::FILTER_KIND));
        items.push(match self.is_paused {
            true => Item::new(Act::Resume, "Resume Recording").keys(&builtin_keys::PAUSE_CLIPBOARD),
            false => Item::new(Act::Go(Level::Pause), "Pause Recording\u{2026}")
                .keys(&builtin_keys::PAUSE_CLIPBOARD),
        });
        if self.mode == Mode::Popup {
            let title = "Open the Clipboard Page";
            items.push(Item::new(Act::OpenPage, title).keys(&builtin_keys::OPEN_CLIPBOARD_PAGE));
        }
        if !self.is_empty {
            let clear = Item::new(Act::Go(Level::Clear), "Clear\u{2026}")
                .keys(&builtin_keys::CLEAR_CLIPBOARD);
            items.push(clear.destructive());
        }
        for start in starts.into_iter().filter(|start| *start > 0) {
            items[start].starts_group = true;
        }
        items
    }

    fn forms(&self) -> Vec<Item> {
        let item = |form, title| Item::new(Act::Deliver(form, self.delivery), title);
        let is_color = |entry: &Arc<Entry>| entry.color.is_some();
        if self.targets.iter().all(is_color) {
            let color = match self.targets {
                [entry] => entry.color,
                _ => None,
            };
            let item = |notation: Notation| {
                let title = match color {
                    Some(color) => format!("{}: {}", notation.name(), color.write(notation)),
                    None => notation.name().to_owned(),
                };
                item(Form::Color(notation), title)
            };
            return Notation::ALL.map(item).into();
        }
        let plain = item(Form::PlainText, "Plain Text".to_owned());
        let changed = Transform::ALL.map(|it| item(Form::Changed(it), it.name().to_owned()));
        std::iter::once(plain).chain(changed).collect()
    }

    /// The action of the main level with these keys.
    pub fn with_keys(&self, shortcut: Shortcut) -> Option<Act> {
        let items = self.main();
        let item = items
            .into_iter()
            .find(|item| item.shortcut == Some(shortcut))?;
        Some(item.act)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use deck_clipboard::content::{Content, KDE_SECRET, PNG};
    use deck_clipboard::{Config, Engine, Options};
    use std::collections::HashSet;

    fn entries(contents: Vec<Content>) -> Vec<Arc<Entry>> {
        let folder = tempfile::tempdir().unwrap();
        let options = Options::new(folder.path(), Config::default());
        let (engine, _) = Engine::open(options).unwrap();
        let ids: Vec<_> = (contents.into_iter())
            .map(|content| engine.add(content, None).unwrap())
            .collect();
        let snapshot = engine.snapshot();
        ids.iter()
            .map(|id| snapshot.entry(*id).unwrap().clone())
            .collect()
    }

    fn picture() -> Content {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        Content::new().with(PNG, png.into_inner())
    }

    /// Hides what is sensitive, as the default is.
    const VEIL: &Veil = &Veil::new(true);

    fn situation(targets: &[Arc<Entry>]) -> Situation<'_> {
        Situation {
            mode: Mode::Popup,
            targets,
            are_pinned: false,
            delivery: Delivery::CopyAndPaste,
            veil: VEIL,
            covers: matches!(targets, [entry] if VEIL.covers(entry)),
            kind: None,
            scrolls: false,
            is_paused: false,
            is_empty: false,
        }
    }

    fn titles(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| &*item.title).collect()
    }

    /// Every action of the main level that there is, in every situation that has some of its own.
    pub(crate) fn every_item() -> Vec<Item> {
        let link = "https://example.com/?mail=maria@example.com";
        let all = entries(vec![Content::text(link), Content::text("a")]);
        let pictures = entries(vec![picture()]);
        let one = || Situation {
            are_pinned: true,
            scrolls: true,
            ..situation(&all[..1])
        };
        let folder = tempfile::tempdir().unwrap();
        let options = Options::new(folder.path(), Config::default());
        let (engine, _) = Engine::open(options).unwrap();
        let mut shown = Veil::new(true);
        shown.reveal(&all[0], &engine);
        let situations = [
            one(),
            Situation {
                mode: Mode::Page,
                is_paused: true,
                ..one()
            },
            Situation {
                veil: &shown,
                ..one()
            },
            situation(&all),
            situation(&pictures),
            situation(&[]),
        ];
        let items = situations.iter().map(|it| it.items(Level::Main));
        items.flatten().collect()
    }

    #[test]
    fn showing_and_hiding_have_the_same_keys() {
        let items = every_item();
        for act in [Act::Show(true), Act::Show(false)] {
            let item = items.iter().find(|item| item.act == act).unwrap();
            assert_eq!(item.shortcut, builtin_keys::SHOW_HIDDEN.shortcut());
        }
    }

    #[test]
    fn no_two_actions_have_the_same_keys() {
        let link = "https://example.com/?mail=maria@example.com";
        let link = entries(vec![Content::text(link)]);
        let mut situation = situation(&link);
        situation.are_pinned = true;
        situation.scrolls = true;
        let items = situation.items(Level::Main);
        let keys: Vec<_> = items.iter().filter_map(|item| item.shortcut).collect();
        assert_eq!(keys.len(), items.len(), "each has keys");
        let different: HashSet<_> = keys.iter().collect();
        assert_eq!(different.len(), keys.len());
        for item in items {
            assert_eq!(situation.with_keys(item.shortcut.unwrap()), Some(item.act));
        }
    }

    #[test]
    fn what_is_offered_fits_what_is_selected() {
        let entries = entries(vec![picture(), Content::text("a"), Content::text("b")]);
        let image = situation(&entries[..1]).items(Level::Main);
        assert_eq!(titles(&image)[..2], ["Copy and Paste", "Copy"]);
        let titles_of_image = titles(&image);
        for own in ["Open in Viewer", "Copy Text from Picture", "Scan QR Code"] {
            assert!(titles_of_image.contains(&own), "{own}");
        }
        for missing in ["Edit Text", "Paste as…", "Open in Browser"] {
            assert!(!titles_of_image.contains(&missing), "{missing}");
        }
        let texts = situation(&entries[1..]).items(Level::Main);
        assert!(titles(&texts).contains(&"Merge into One Entry"));
        assert!(!titles(&situation(&entries[1..2]).items(Level::Main)).contains(&"Scan QR Code"));
        let mixed = situation(&entries).items(Level::Main);
        assert_eq!(titles(&mixed)[0], "Pin");
        let nothing = situation(&[]).items(Level::Main);
        assert_eq!(
            titles(&nothing)[..2],
            ["Filter by Kind…", "Pause Recording…"]
        );
        assert!(!nothing[0].starts_group);
    }

    #[test]
    fn a_color_is_pasted_in_the_ways_that_it_is_written() {
        let colors = entries(vec![Content::text("rgba(17, 17, 19, 0.5)")]);
        let forms = situation(&colors).items(Level::Forms);
        assert_eq!(
            titles(&forms),
            [
                "HEX: #11111380",
                "RGB: rgba(17, 17, 19, 0.5)",
                "HSL: hsla(240, 6%, 7%, 0.5)"
            ]
        );
    }

    #[test]
    fn the_kind_that_is_shown_is_marked() {
        let shown = Situation {
            kind: Some(Kind::Link),
            ..situation(&[])
        };
        let kinds = shown.items(Level::Kinds);
        assert_eq!(titles(&kinds)[..3], ["All kinds", "Text", "Links"]);
        let chosen = kinds.iter().position(|item| item.is_chosen);
        assert_eq!(chosen, Some(2));
    }

    /// The whole list for one entry: the actions menu and the right click both show this.
    #[test]
    fn a_secret_can_be_shown_and_not_edited() {
        let secret = Content::text("hunter2").with(KDE_SECRET, *b"secret");
        let entries = entries(vec![secret, Content::text("maria@example.com"), "a".into()]);
        let secret = situation(&entries[..1]);
        assert_eq!(
            titles(&secret.items(Level::Main)),
            [
                "Copy and Paste",
                "Copy",
                "Paste as Plain Text",
                "Paste as…",
                "Show",
                "Add Note",
                "Pin",
                "Remove",
                "Filter by Kind…",
                "Pause Recording…",
                "Open the Clipboard Page",
                "Clear…"
            ]
        );
        assert_eq!(secret.title(Level::Main), "••••••••");
        let mail = situation(&entries[1..2]);
        assert_eq!(mail.title(Level::Main), "m•••••@•••••.com");
        let mail = mail.items(Level::Main);
        assert_eq!(titles(&mail)[4..6], ["Show", "Edit Text"]);
        assert_eq!(mail[4].act, Act::Show(true));
        for others in [&entries[2..], &entries[..2]] {
            let items = situation(others).items(Level::Main);
            assert!(!titles(&items).contains(&"Show"));
        }
        // There is one history.
        for item in secret.items(Level::Main) {
            assert!(!item.title.contains("Tab"), "{}", item.title);
        }
    }

    #[test]
    fn the_page_only_copies() {
        let entries = entries(vec![Content::text("a")]);
        let situation = Situation {
            mode: Mode::Page,
            delivery: Delivery::Copy,
            ..situation(&entries)
        };
        let items = situation.items(Level::Main);
        assert_eq!(titles(&items)[..2], ["Copy", "Copy as Plain Text"]);
        assert!(!titles(&items).contains(&"Open the Clipboard Page"));
    }
}
