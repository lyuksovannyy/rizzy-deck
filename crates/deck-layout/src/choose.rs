use crate::{Language, Layout, LayoutId, Level, Table};
use deck_core::keys::Key;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// What a choice depends on besides the text and the layouts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    /// The layout that is active now, if the system tells.
    pub active: Option<LayoutId>,
    /// The layout that the last fix switched to.
    pub last_target: Option<LayoutId>,
    /// The user's setting: the languages of a layout, in place of [`Layout::languages`].
    pub languages: BTreeMap<LayoutId, Vec<Language>>,
    /// The user's setting: layouts to leave out. They are neither a source nor a target.
    pub skipped: BTreeSet<LayoutId>,
}

/// What the keys of a text give in another layout.
#[derive(Clone, PartialEq)]
pub struct Candidate {
    /// The text. Never log it.
    pub text: String,
    /// The layout to switch to.
    pub layout: LayoutId,
    /// The language it seems to be in.
    pub language: Option<Language>,
    /// Other layouts that give the same text.
    pub also: Vec<LayoutId>,
    /// How likely the text is, as a logarithm. Higher is better.
    pub score: f32,
    /// The score for each letter that was converted.
    pub quality: f32,
}

/// Without the text.
impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Candidate")
            .field("length", &self.text.chars().count())
            .field("layout", &self.layout)
            .field("also", &self.also)
            .finish_non_exhaustive()
    }
}

/// What to do with a text. All lists have the best candidate first.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// It was typed in the wrong layout, and this is what was meant.
    Convert(Candidate),
    /// Ask the user.
    Unsure(Vec<Candidate>),
    /// It looks right as it is.
    LooksRight(Vec<Candidate>),
    /// It has no letters, or is the same in all layouts.
    Nothing,
}

/// What to do with recorded keys.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TypedChoice {
    /// How many of the last keys to replace.
    pub last: usize,
    /// The layouts to try, best first. Empty if no other layout changes anything.
    pub targets: Vec<LayoutId>,
}

/// Without the number of keys.
impl fmt::Debug for TypedChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypedChoice")
            .field("targets", &self.targets)
            .finish_non_exhaustive()
    }
}

/// Finds out what was meant by a text whose layout is not known.
pub fn choose(text: &str, layouts: &[Layout], context: &Context) -> Verdict {
    // Placeholder: key by key, without dead keys, and no language data to be sure of anything.
    let tables = || {
        let layouts = layouts
            .iter()
            .filter(|it| !context.skipped.contains(&it.id));
        layouts.filter_map(|layout| Some((layout, layout.table()?)))
    };
    let mut candidates: Vec<Candidate> = Vec::new();
    for (source, from) in tables() {
        for (target, to) in tables().filter(|(target, _)| target.id != source.id) {
            let converted = convert(text, from, to);
            if converted == text {
                continue;
            }
            if let Some(same) = candidates.iter_mut().find(|it| it.text == converted) {
                if same.layout != target.id && !same.also.contains(&target.id) {
                    same.also.push(target.id.clone());
                }
                continue;
            }
            let languages = context.languages.get(&target.id);
            candidates.push(Candidate {
                text: converted,
                layout: target.id.clone(),
                language: languages.unwrap_or(&target.languages).first().cloned(),
                also: Vec::new(),
                score: 0.0,
                quality: 0.0,
            });
        }
    }
    if candidates.is_empty() || !text.chars().any(char::is_alphabetic) {
        Verdict::Nothing
    } else {
        Verdict::Unsure(candidates)
    }
}

fn convert(text: &str, from: &Table, to: &Table) -> String {
    text.chars()
        .map(|c| {
            let of_c = from.iter().filter(|(_, _, out)| out.as_char() == Some(c));
            of_c.min_by_key(|(key, level, _)| (*level, *key))
                .and_then(|(key, level, _)| to.get(key, level)?.as_char())
                .unwrap_or(c)
        })
        .collect()
}

/// Finds out how much of what was typed in `source` to type again, and in which layouts. The user
/// asked for it, so there is an answer whenever another layout gives another text.
///
/// The level is the one that gave the character, with Caps Lock applied: see [`Table::level`].
pub fn choose_typed(
    keys: &[(Key, Level)],
    source: &LayoutId,
    layouts: &[Layout],
    context: &Context,
) -> TypedChoice {
    // Placeholder: the last word with the spaces after it, and the other layouts in their order.
    let is_space = |(key, _): &&(Key, Level)| *key == Key::Space;
    let spaces = keys.iter().rev().take_while(is_space).count();
    let word = keys[..keys.len() - spaces].iter().rev();
    let word = word.take_while(|key| !is_space(key)).count();
    let last = &keys[keys.len() - spaces - word..];

    let usable = |layout: &&Layout| !context.skipped.contains(&layout.id);
    let from = layouts.iter().filter(usable).find(|it| it.id == *source);
    let Some(from) = from.and_then(Layout::table) else {
        return TypedChoice::default();
    };
    let differs = |to: &Table| {
        let mut keys = last.iter();
        keys.any(|(key, level)| from.get(*key, *level) != to.get(*key, *level))
    };
    let targets: Vec<_> = (layouts.iter().filter(usable))
        .filter(|layout| layout.id != *source && layout.table().is_some_and(differs))
        .map(|layout| layout.id.clone())
        .collect();
    TypedChoice {
        last: if targets.is_empty() { 0 } else { last.len() },
        targets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{input_method, ru, us};

    fn keys(text: &str, layout: &Layout) -> Vec<(Key, Level)> {
        let table = layout.table().unwrap();
        let key = |c| table.iter().find(|(.., out)| out.as_char() == Some(c));
        let keys = text.chars().map(|c| key(c).unwrap());
        keys.map(|(key, level, _)| (key, level)).collect()
    }

    #[test]
    fn the_same_keys_in_the_other_layout() {
        let layouts = [us(), ru(), input_method()];
        for (text, expected, target) in
            [("Ghbdtn vbh", "Привет мир", "ru"), ("руддщ", "hello", "us")]
        {
            let Verdict::Unsure(found) = choose(text, &layouts, &Context::default()) else {
                panic!("nothing found");
            };
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].text, expected);
            assert_eq!(found[0].layout.as_str(), target);
        }
        for text in ["", "123", "漢字"] {
            assert_eq!(
                choose(text, &layouts, &Context::default()),
                Verdict::Nothing
            );
        }
    }

    #[test]
    fn layouts_can_be_left_out() {
        let layouts = [us(), ru()];
        let context = Context {
            skipped: [ru().id].into(),
            ..Context::default()
        };
        assert_eq!(choose("ghbdtn", &layouts, &context), Verdict::Nothing);
        let typed = keys("ghbdtn", &us());
        for source in [us().id, ru().id] {
            let choice = choose_typed(&typed, &source, &layouts, &context);
            assert_eq!(choice, TypedChoice::default());
        }
    }

    #[test]
    fn typed_keys_have_a_known_layout() {
        let layouts = [us(), ru(), input_method()];
        let context = Context::default();
        let choice = choose_typed(&keys("vbh ghbdtn ", &us()), &us().id, &layouts, &context);
        assert_eq!((choice.last, choice.targets), (7, vec![ru().id]));
        for (typed, source) in [("", us()), ("12", us()), ("a", input_method())] {
            let choice = choose_typed(&keys(typed, &us()), &source.id, &layouts, &context);
            assert_eq!(choice, TypedChoice::default());
        }
    }

    #[test]
    fn nothing_prints_the_text() {
        let verdict = choose("ghbdtn", &[us(), ru()], &Context::default());
        let printed = format!("{verdict:?}");
        assert!(printed.contains("length: 6") && printed.contains("ru"));
        assert!(!printed.contains("привет") && !printed.contains("ghbdtn"));
    }
}
