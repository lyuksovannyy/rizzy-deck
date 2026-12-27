//! The rows for a text that was typed in the wrong keyboard layout: what the same keys give in the
//! other ones, and the text as it is.

use crate::item::{Accessory, Action, FixedText, Icon, Item, ItemAction, Section};
use deck_layout::{Candidate, Context, Layout, LayoutId, Verdict, choose};

/// The longest text that is looked at, in characters.
pub const MAX_CHARS: usize = 10_000;

/// What the ids of the rows start with.
const ID: &str = "layout:";

/// The keyboard layouts that are set up, and what a choice depends on besides them.
#[derive(Debug, Clone, Default)]
pub struct Layouts {
    /// The layouts, in the order of the system.
    pub all: Vec<Layout>,
    /// Which one is active, which one was switched to last, and what the user set.
    pub context: Context,
}

impl Layouts {
    /// The ones that can be used: no input methods, and none that the user left out.
    fn usable(&self) -> impl Iterator<Item = &Layout> {
        let is_usable = |layout: &&Layout| {
            layout.table().is_some() && !self.context.skipped.contains(&layout.id)
        };
        self.all.iter().filter(is_usable)
    }

    /// Whether a text can have been typed in another one than it was meant for.
    pub fn has_choice(&self) -> bool {
        self.usable().nth(1).is_some()
    }

    fn get(&self, id: &LayoutId) -> Option<&Layout> {
        self.all.iter().find(|layout| layout.id == *id)
    }

    /// The layout that a text was typed in: the active one if it has all letters of it, or else the
    /// first that has them.
    fn typed_in(&self, text: &str) -> Option<&Layout> {
        let has_all = |layout: &&Layout| {
            let table = layout.table();
            table.is_some_and(|table| {
                text.chars().filter(|c| c.is_alphabetic()).all(|c| {
                    let mut buffer = [0; 4];
                    let letter: &str = c.encode_utf8(&mut buffer);
                    table.iter().any(|(_, _, out)| {
                        matches!(out, deck_layout::Out::Text(text) if **text == *letter)
                    })
                })
            })
        };
        let active = (self.context.active.as_ref()).and_then(|id| self.get(id));
        (active.filter(has_all)).or_else(|| self.usable().find(has_all))
    }
}

/// What there is to show for a text.
#[derive(Debug, Clone, PartialEq)]
pub enum Fixes {
    /// These rows, best first. Using one leaves no trace.
    Rows {
        /// What to ask the user, or to tell them. Empty if the first row is what was meant.
        heading: &'static str,
        /// The rows. The text as it was typed is one of them.
        items: Vec<Item>,
    },
    /// There is nothing to choose from.
    None {
        /// Why, in a few words.
        title: &'static str,
        /// More about it.
        detail: &'static str,
    },
}

/// What a text can be fixed to. `presses_keys` is whether this application may press keys: without
/// that nothing can be pasted, and the text is copied.
pub fn fixes(text: &str, layouts: &Layouts, presses_keys: bool) -> Fixes {
    if text.chars().nth(MAX_CHARS).is_some() {
        return Fixes::None {
            title: "The text is too long",
            detail: "Up to 10,000 characters can be fixed at once.",
        };
    }
    if !layouts.has_choice() {
        return Fixes::None {
            title: "Only one keyboard layout is set up",
            detail: "Add another one in the system settings.",
        };
    }
    let (heading, candidates, is_right) = match choose(text, &layouts.all, &layouts.context) {
        Verdict::Convert(candidates) => ("", candidates, false),
        Verdict::Unsure(candidates) => ("Which one did you mean?", candidates, false),
        Verdict::LooksRight(candidates) => ("This already looks right", candidates, true),
        Verdict::Nothing => ("", Vec::new(), false),
    };
    if candidates.is_empty() {
        return Fixes::None {
            title: "Nothing to fix",
            detail: "This text is the same in all your keyboard layouts.",
        };
    }
    let mut items: Vec<Item> = Vec::with_capacity(candidates.len() + 1);
    for candidate in &candidates {
        // One layout may give two texts, with a dead key and without.
        let id = format!("{ID}{}", candidate.layout);
        let twins = (items.iter())
            .filter(|item| item.id.split('#').next() == Some(&*id))
            .count();
        let id = match twins {
            0 => id,
            count => format!("{id}#{}", count + 1),
        };
        items.push(fixed_row(id, candidate, layouts, presses_keys));
    }
    let typed = typed_row(text, layouts, presses_keys);
    items.insert(if is_right { 0 } else { items.len() }, typed);
    Fixes::Rows { heading, items }
}

fn row(id: String, text: &str, note: String, mut actions: Vec<ItemAction>) -> Item {
    let primary = actions.remove(0);
    Item::new(id, one_line(text), Section::Custom(String::new()), primary)
        .with_actions(actions)
        .with_icon(Icon::symbol("keyboard"))
        .with_accessory(Accessory::Text(note))
        .untracked()
}

fn fixed_row(id: String, candidate: &Candidate, layouts: &Layouts, presses_keys: bool) -> Item {
    let text = &candidate.text;
    let fixed = |layout: Option<&LayoutId>| FixedText {
        text: text.clone(),
        layout: layout.cloned(),
    };
    let switched = fixed(Some(&candidate.layout));
    let mut actions = match presses_keys {
        true => vec![
            ItemAction::new("Paste and Switch", Action::PasteText(switched)),
            ItemAction::new("Paste", Action::PasteText(fixed(None))),
        ],
        false => vec![ItemAction::new(
            "Copy and Switch",
            Action::CopyAndSwitch(switched),
        )],
    };
    actions.push(ItemAction::new("Copy", Action::CopyText(text.clone())));
    let layout = layouts.get(&candidate.layout);
    let name = layout.map_or(candidate.layout.as_str(), |layout| &layout.name);
    let note = match &candidate.language {
        // The layout is the one for this language.
        Some(language) if layout.is_some_and(|it| it.languages.first() == Some(language)) => {
            language.name().to_owned()
        }
        Some(language) => format!("{} \u{b7} {name}", language.name()),
        None => name.to_owned(),
    };
    row(id, text, note, actions)
}

fn typed_row(text: &str, layouts: &Layouts, presses_keys: bool) -> Item {
    let copy = ItemAction::new("Copy", Action::CopyText(text.to_owned()));
    let paste = presses_keys.then(|| {
        let paste = Action::PasteText(FixedText {
            text: text.to_owned(),
            layout: None,
        });
        ItemAction::new("Paste", paste)
    });
    let note = match layouts.typed_in(text) {
        Some(layout) => format!("As typed \u{b7} {}", layout.name),
        None => "As typed".to_owned(),
    };
    let actions = paste.into_iter().chain([copy]).collect();
    row(format!("{ID}typed"), text, note, actions)
}

/// A text for one line of the screen, with its beginning only if it is long.
fn one_line(text: &str) -> String {
    const SHOWN: usize = 300;
    let line = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    let mut line: String = line.take(SHOWN + 1).collect();
    if let Some((end, _)) = line.char_indices().nth(SHOWN) {
        line.truncate(end);
        line.push('\u{2026}');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_layout::Language;
    use deck_layout::testing::{de, input_method, nl, ru, us};

    fn layouts(all: Vec<Layout>) -> Layouts {
        let context = Context {
            active: all.first().map(|layout| layout.id.clone()),
            ..Context::default()
        };
        Layouts { all, context }
    }

    fn rows(text: &str, layouts: &Layouts, presses_keys: bool) -> (&'static str, Vec<Item>) {
        match fixes(text, layouts, presses_keys) {
            Fixes::Rows { heading, items } => (heading, items),
            Fixes::None { title, .. } => panic!("{title}"),
        }
    }

    fn note(item: &Item) -> &str {
        match &item.accessories[..] {
            [Accessory::Text(note)] => note,
            _ => panic!("one note"),
        }
    }

    fn titles(item: &Item) -> Vec<&str> {
        let actions = std::iter::once(&item.primary).chain(&item.secondary);
        actions.map(|action| action.title.as_str()).collect()
    }

    #[test]
    fn a_text_in_the_wrong_layout_comes_first_and_as_typed_last() {
        let layouts = layouts(vec![us(), ru()]);
        let (heading, items) = rows("ghbdtn vbh", &layouts, true);
        assert_eq!(heading, "");
        let shown: Vec<_> = items
            .iter()
            .map(|it| (it.title.as_str(), note(it)))
            .collect();
        let as_typed = format!("As typed \u{b7} {}", us().name);
        assert_eq!(
            shown,
            [("привет мир", "Russian"), ("ghbdtn vbh", &*as_typed)]
        );
        assert_eq!(titles(&items[0]), ["Paste and Switch", "Paste", "Copy"]);
        assert_eq!(titles(&items[1]), ["Paste", "Copy"]);
        let Action::PasteText(fixed) = &items[0].primary.action else {
            panic!("it is pasted");
        };
        assert_eq!(
            (&*fixed.text, &fixed.layout),
            (&*items[0].title, &Some(ru().id))
        );
        let Action::PasteText(fixed) = &items[0].secondary[0].action else {
            panic!("it is pasted");
        };
        assert_eq!(fixed.layout, None);
    }

    #[test]
    fn without_keys_it_is_copied() {
        let layouts = layouts(vec![us(), ru()]);
        let (_, items) = rows("ghbdtn vbh", &layouts, false);
        assert_eq!(titles(&items[0]), ["Copy and Switch", "Copy"]);
        assert_eq!(titles(&items[1]), ["Copy"]);
    }

    #[test]
    fn a_language_that_shares_a_layout_names_it() {
        let mut both = us();
        both.languages.extend(Language::parse("nl"));
        let layouts = layouts(vec![ru(), both]);
        let typed = "рфддщ цукудв!";
        let (_, items) = rows(typed, &layouts, true);
        assert_eq!(items[0].title, "hallo wereld!");
        assert_eq!(note(&items[0]), format!("Dutch \u{b7} {}", us().name));
        assert_eq!(
            note(items.last().unwrap()),
            format!("As typed \u{b7} {}", ru().name)
        );
    }

    #[test]
    fn other_texts_follow_the_one_that_was_meant() {
        // The last key gives a full stop on a US keyboard and a question mark on a German one.
        let layouts = layouts(vec![us(), de(), ru()]);
        let (heading, items) = rows("ghbdtn/", &layouts, true);
        assert_eq!(heading, "");
        assert_eq!(items[0].title, "привет.");
        assert_eq!(items[1].title, "привет?");
        assert_eq!(items.last().unwrap().title, "ghbdtn/");
    }

    #[test]
    fn a_text_that_looks_right_stays_on_top() {
        let layouts = layouts(vec![us(), ru()]);
        let (heading, items) = rows("hello world", &layouts, true);
        assert_eq!(heading, "This already looks right");
        assert_eq!(items[0].title, "hello world");
        assert!(items.len() > 1);
        // The layout of the text is not always the active one.
        let (_, items) = rows("привет", &layouts, true);
        assert_eq!(note(&items[0]), format!("As typed \u{b7} {}", ru().name));
    }

    #[test]
    fn what_is_not_clear_is_asked() {
        let layouts = layouts(vec![us(), ru()]);
        let (heading, items) = rows("ghbdtn2", &layouts, true);
        assert_eq!(heading, "Which one did you mean?");
        assert!(items.len() > 1);
        let mut ids: Vec<_> = items.iter().map(|item| &item.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), items.len());
    }

    #[test]
    fn it_is_said_why_there_is_nothing() {
        let why = |text: &str, all| match fixes(text, &layouts(all), true) {
            Fixes::None { title, .. } => title,
            Fixes::Rows { .. } => panic!("there are rows"),
        };
        assert_eq!(why("123", vec![us(), ru()]), "Nothing to fix");
        for all in [vec![], vec![us()], vec![us(), input_method()]] {
            assert_eq!(why("ghbdtn", all), "Only one keyboard layout is set up");
        }
        let long = "g".repeat(MAX_CHARS + 1);
        assert_eq!(why(&long, vec![us(), ru()]), "The text is too long");
        let mut skipped = layouts(vec![us(), nl()]);
        skipped.context.skipped.insert(nl().id);
        assert!(matches!(
            fixes("ghbdtn", &skipped, true),
            Fixes::None { .. }
        ));
    }

    #[test]
    fn nothing_that_was_typed_is_in_the_debug_output() {
        let layouts = layouts(vec![us(), ru()]);
        for keys in [true, false] {
            let output = format!("{:?}", fixes("ghbdtn vbh", &layouts, keys));
            assert!(output.contains("layout:ru"), "{output}");
            assert!(!output.contains("ghbdtn") && !output.contains("при"));
        }
        let action = Action::PasteText(FixedText {
            text: "ghbdtn".into(),
            layout: None,
        });
        assert!(!format!("{action:?}").contains("ghbdtn"));
    }

    #[test]
    fn a_row_shows_one_line_and_not_all_of_a_long_text() {
        assert_eq!(one_line("a\n\tb"), "a  b");
        let long = one_line(&"a".repeat(1000));
        assert_eq!(long.chars().count(), 301);
        assert!(long.ends_with('\u{2026}'));
    }
}
