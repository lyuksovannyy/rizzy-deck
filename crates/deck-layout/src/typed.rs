use crate::choose::{
    CHANGE, Facts, Fit, LIMITS, Side, as_it_is, converted_score, has_letters, is_frequent,
    is_guarded, preferred, same_letters, sides,
};
use crate::convert::{Converted, Pressed, Unit, read};
use crate::model::{Model, letters};
use crate::{Context, Language, Layout, LayoutId, Level, Look, Table};
use deck_core::keys::Key;
use std::fmt;
use zeroize::Zeroizing;

/// A key that was recorded. It prints nothing, as it is a part of what the user typed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TypedKey {
    /// The key.
    pub key: Key,
    /// What Shift and AltGr give, without Caps Lock.
    pub level: Level,
    /// Whether Caps Lock was on. It is on its own because it acts on other keys in another layout.
    pub caps_lock: bool,
}

/// What to do with recorded keys.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TypedChoice {
    /// How many of the last keys to replace.
    pub last: usize,
    /// The layouts to try, best first, each with another text. Empty if no other layout changes
    /// anything.
    pub targets: Vec<LayoutId>,
    /// How those keys look next to the first target. Whoever asked for a fix gets one in any case;
    /// this tells which of two runs in different layouts was the mistake.
    pub look: Look,
}

/// Without the number of keys.
impl fmt::Debug for TypedChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypedChoice")
            .field("targets", &self.targets)
            .field("look", &self.look)
            .finish_non_exhaustive()
    }
}

/// So many layouts are worth trying, one with each press.
const MAX_TARGETS: usize = 4;

/// One way to read the keys: a layout, and one of its languages if there is a table for any.
struct Reading<'a> {
    layout: usize,
    language: Option<&'a Language>,
    first: bool,
    model: Option<&'static Model>,
    /// How likely each word is.
    scores: Vec<f32>,
    /// The first word to replace.
    start: usize,
    /// How likely everything is, with the words before `start` as they are.
    whole: f32,
}

/// Finds out how much of what was typed in `source` to type again, and in which layouts. The user
/// asked for it, so there is an answer whenever another layout gives another text.
///
/// It takes the last word with the spaces after it, and the words before it as long as they were
/// clearly typed in the wrong layout, too. If [`Context::active`] is not `source`, the user has
/// switched already, and that layout is the first target.
pub fn choose_typed(
    keys: &[TypedKey],
    source: &LayoutId,
    layouts: &[Layout],
    context: &Context,
) -> TypedChoice {
    let sides = sides(layouts, context);
    let Some(from) = sides.iter().position(|side| side.layout.id == *source) else {
        return TypedChoice::default();
    };
    let words = split(keys, sides[from].table);
    if words.is_empty() {
        return TypedChoice::default();
    }
    let texts = |side: &Side| -> Vec<Converted> {
        let words = words.iter();
        words
            .map(|(_, units)| read(units, sides[from].table, side.table))
            .collect()
    };
    let texts: Vec<Vec<Converted>> = sides.iter().map(texts).collect();
    let text = |layout: usize, start: usize| -> Vec<&str> {
        texts[layout][start..]
            .iter()
            .map(|it| it.text.as_str())
            .collect()
    };
    let kept: Vec<f32> = texts[from]
        .iter()
        .map(|word| {
            as_it_is(&word.text, &sides)
                .into_iter()
                .fold(f32::NEG_INFINITY, f32::max)
        })
        .collect();

    let mut readings = Vec::new();
    for (layout, side) in sides
        .iter()
        .enumerate()
        .filter(|(layout, _)| *layout != from)
    {
        let mut reading = |written: Option<usize>| {
            let written = written.map(|at| &side.languages[at]);
            let model = written.map(|it| it.model);
            let score = |word| model.map_or(f32::NEG_INFINITY, |it| converted_score(it, word));
            let scores: Vec<f32> = texts[layout].iter().map(score).collect();
            let both = |at: usize| [&*texts[from][at].text, &*texts[layout][at].text];
            let guarded = |at| both(at).into_iter().any(|word| is_guarded(word));
            // An amount or a symbol goes with the words before it.
            let gain = |at: usize| match both(at).into_iter().any(|word| has_letters(word)) {
                true => scores[at] - kept[at],
                false => 0.0,
            };
            let start = match model {
                Some(_) => first_word(words.len(), gain, guarded),
                None => words.len() - 1,
            };
            let whole = kept[..start].iter().chain(&scores[start..]).sum();
            readings.push(Reading {
                layout,
                language: written.map(|it| &it.language),
                first: written.is_some_and(|it| it.first),
                model,
                scores,
                start,
                whole,
            });
        };
        for written in 0..side.languages.len() {
            reading(Some(written));
        }
        if side.languages.is_empty() {
            reading(None);
        }
    }
    let place = |id: &Option<LayoutId>| {
        sides
            .iter()
            .position(|side| Some(&side.layout.id) == id.as_ref())
    };
    let active = place(&context.active).filter(|active| *active != from);
    let last_target = place(&context.last_target);
    // Stable: of equal ones the first in the order of the system stays first. Whatever the active
    // layout gives is what the user has chosen.
    readings.sort_by(|one, other| {
        let is_active = |it: &Reading| Some(it.layout) == active;
        let by_score = other.whole.total_cmp(&one.whole);
        is_active(other).cmp(&is_active(one)).then(by_score)
    });

    let changes = |it: &&Reading| text(it.layout, it.start) != text(from, it.start);
    let Some(best) = readings.iter().find(changes) else {
        return TypedChoice::default();
    };
    let start = best.start;
    let score = |it: &Reading| it.scores[start..].iter().sum::<f32>();
    // The same words for all from here on.
    let mut others: Vec<&Reading> = readings
        .iter()
        .filter(|it| it.layout != best.layout)
        .collect();
    others.sort_by(|one, other| score(other).total_cmp(&score(one)));

    let mut targets: Vec<usize> = Vec::new();
    let mut seen = vec![text(from, start)];
    for reading in [best].into_iter().chain(others.iter().copied()) {
        let new = text(reading.layout, start);
        if targets.len() == MAX_TARGETS || seen.contains(&new) {
            continue;
        }
        let same: Vec<Fit> = (0..sides.len())
            .filter(|layout| *layout != from && text(*layout, start) == new)
            .map(|layout| {
                let mut fit = Fit {
                    layout,
                    language: None,
                    score: f32::NEG_INFINITY,
                    first: None,
                    first_score: f32::NEG_INFINITY,
                };
                for reading in readings.iter().filter(|it| it.layout == layout) {
                    let score = score(reading);
                    if score > fit.score {
                        (fit.language, fit.score) = (reading.language, score);
                    }
                    if reading.first {
                        (fit.first, fit.first_score) = (reading.language, score);
                    }
                }
                fit
            })
            .collect();
        let chosen = active.filter(|active| same.iter().any(|it| it.layout == *active));
        targets.extend(chosen.or_else(|| preferred(&same, last_target)));
        seen.push(new);
    }

    let (old, new) = (text(from, start), text(best.layout, start));
    let look = best.model.map_or(Look::Unclear, |model| {
        let count: usize = new.iter().map(|word| letters(word)).sum();
        let quality = score(best) / count.max(1) as f32;
        let frequent = matches!((old.as_slice(), new.as_slice()),
            ([old], [new]) if is_frequent(old, &sides, new, model));
        let mut facts = Facts::new(&old, &new, quality, frequent);
        facts.margin = score(best) - kept[start..].iter().sum::<f32>();
        let other = others
            .iter()
            .find(|it| !same_letters(&text(it.layout, start), &new));
        facts.lead = other.map_or(f32::INFINITY, |other| score(best) - score(other));
        facts.look(&LIMITS)
    });
    TypedChoice {
        last: keys.len() - words[start].0,
        targets: targets
            .into_iter()
            .map(|layout| sides[layout].layout.id.clone())
            .collect(),
        look,
    }
}

/// The keys of each word, and at which key it starts.
fn split(keys: &[TypedKey], source: &Table) -> Vec<(usize, Zeroizing<Vec<Unit>>)> {
    let mut words: Vec<(usize, Zeroizing<Vec<Unit>>)> = Vec::new();
    let mut inside = false;
    for (at, typed) in keys.iter().enumerate() {
        if typed.key == Key::Space {
            inside = false;
            continue;
        }
        if !inside {
            words.push((at, Zeroizing::new(Vec::with_capacity(keys.len() - at))));
            inside = true;
        }
        if let Some((_, units)) = words.last_mut() {
            let (shift, alt_gr) = (typed.level.shift(), typed.level.alt_gr());
            units.push(Unit::Key(Pressed {
                key: typed.key,
                level: source.level(typed.key, shift, alt_gr, typed.caps_lock),
                caps_lock: typed.caps_lock,
            }));
        }
    }
    words
}

/// How far back to go: the last word always, and the ones before it while that is clearly better. A
/// short word that is not clear alone goes with a clear one before it.
///
/// `gain_of` is by how much a word is likelier in the other layout.
fn first_word(
    words: usize,
    gain_of: impl Fn(usize) -> f32,
    guarded: impl Fn(usize) -> bool,
) -> usize {
    let mut start = words - 1;
    if gain_of(start) <= -LIMITS.margin {
        // It looks right, so the words before it are no reason to type it again.
        return start;
    }
    let mut gain = 0.0;
    for at in (0..start).rev() {
        if guarded(at) {
            break;
        }
        gain += gain_of(at);
        if gain <= -CHANGE {
            break;
        }
        if gain >= LIMITS.margin {
            start = at;
            gain = 0.0;
        }
    }
    start
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use crate::{Verdict, choose};

    /// The keys of a text that needs no dead key.
    fn keys(text: &str, layout: &Layout) -> Vec<TypedKey> {
        crate::measure::keys(text, layout).unwrap()
    }

    fn typed(text: &str, layout: &Layout, layouts: &[Layout], context: &Context) -> TypedChoice {
        choose_typed(&keys(text, layout), &layout.id, layouts, context)
    }

    fn names(choice: &TypedChoice) -> Vec<&str> {
        choice.targets.iter().map(LayoutId::as_str).collect()
    }

    #[test]
    fn the_examples() {
        for (layouts, dutch) in [(vec![ru(), us(), nl()], "nl"), (vec![us(), ru()], "us")] {
            let context = Context::default();
            let choice = typed("ghbdtn vbh", &us(), &layouts, &context);
            assert_eq!(
                (choice.last, names(&choice)[0], choice.look),
                (10, "ru", Look::Wrong)
            );
            let choice = typed("рфддщ цукудв!", &ru(), &layouts, &context);
            assert_eq!((choice.last, names(&choice)), (13, vec![dutch]));
            assert_eq!(choice.look, Look::Wrong);
        }
    }

    #[test]
    fn it_goes_back_as_far_as_the_mistake() {
        let layouts = [us(), ru()];
        for (text, last) in [
            ("ghbdtn ", 7),
            ("ghbdtn  ", 8),
            ("hello world ghbdtn", 6),
            ("hello vbh ghbdtn", 10),
            // `z` could be anything, but it is between two Russian words.
            ("ghbdtn z k.,k. nt,z", 19),
            ("cd ls ghbdtn", 6),
            ("me@example.com ghbdtn", 6),
            ("--ghbdtn ghbdtn", 6),
            ("git commit rfr ltkf&", 9),
            ("ghbdtn world", 5),
            ("ghbdtn 12", 9),
        ] {
            let choice = typed(text, &us(), &layouts, &Context::default());
            assert_eq!((choice.last, names(&choice)), (last, vec!["ru"]), "{text}");
        }
    }

    #[test]
    fn amounts_belong_to_the_words_before_them() {
        let layouts = [us(), ru()];
        for (text, last) in [
            ("hello 50$ ghbdtn", 6),
            ("hello 50$$ ghbdtn", 6),
            ("hello vbh 50$ ghbdtn", 14),
        ] {
            let choice = typed(text, &us(), &layouts, &Context::default());
            assert_eq!(choice.last, last, "{text}");
        }
    }

    /// Russian has letters on keys that Caps Lock leaves alone in a US layout.
    #[test]
    fn caps_lock_acts_on_the_letters_of_each_layout() {
        let layouts = [us(), ru(), ua()];
        // `[jhjij` with Caps Lock is `ХОРОШО` in Russian and nothing in Ukrainian.
        for (text, target) in [("[jhjij", "ru"), ("cj,frf", "ru"), ("'nj ljv", "ru")] {
            let mut keys = keys(text, &us());
            keys.iter_mut().for_each(|key| key.caps_lock = true);
            let choice = choose_typed(&keys, &us().id, &layouts, &Context::default());
            assert_eq!(names(&choice)[0], target, "{text}");
            assert_eq!((choice.last, choice.look), (keys.len(), Look::Wrong));
            let from = us();
            let words = split(&keys, from.table().unwrap());
            let to = ru();
            for (_, units) in words {
                let word = read(&units, from.table().unwrap(), to.table().unwrap());
                assert!(!word.text.chars().any(char::is_lowercase), "{text}");
            }
        }
    }

    #[test]
    fn the_language_decides_between_equal_layouts() {
        let mut both = us();
        both.languages.extend(crate::Language::parse("nl"));
        let layouts = [ru(), both, de()];
        for last in [None, Some(us().id), Some(de().id)] {
            let context = Context {
                last_target: last,
                ..Context::default()
            };
            for text in ["рфддщ цукудв!", "пщув"] {
                let choice = typed(text, &ru(), &layouts, &context);
                assert_eq!(names(&choice)[0], "us", "{text}");
            }
        }
    }

    #[test]
    fn there_is_always_an_answer_and_it_says_how_it_looks() {
        let layouts = [us(), ru(), input_method()];
        for (text, layout, look) in [
            ("world", us(), Look::Right),
            ("привет", ru(), Look::Right),
            ("ghbdtn", us(), Look::Wrong),
            ("lf", us(), Look::Wrong),
            ("d", us(), Look::Unclear),
            ("xK9#mQ2v", us(), Look::Unclear),
            ("$", us(), Look::Unclear),
        ] {
            let choice = typed(text, &layout, &layouts, &Context::default());
            assert_eq!((choice.targets.len(), choice.look), (1, look), "{text}");
        }
        for (text, layout) in [
            ("", us()),
            ("  ", us()),
            ("12", us()),
            ("a", input_method()),
        ] {
            let choice = choose_typed(
                &keys(text, &us()),
                &layout.id,
                &layouts,
                &Context::default(),
            );
            assert_eq!(choice, TypedChoice::default());
        }
    }

    #[test]
    fn the_next_press_gives_the_next_text() {
        let layouts = [us(), ru(), ua(), nl(), de()];
        // Dutch and Russian give the same letters as US and Ukrainian here, so they are left out.
        let choice = typed("ghbdtn", &us(), &layouts, &Context::default());
        assert_eq!(names(&choice), ["ru"]);
        let choice = typed("ghbdsn", &us(), &layouts, &Context::default());
        assert_eq!(names(&choice), ["ua", "ru"]);
        let choice = typed("yeit", &us(), &layouts, &Context::default());
        assert_eq!(names(&choice)[0], "de");
    }

    #[test]
    fn the_last_target_decides_between_equal_layouts() {
        let layouts = [ru(), us(), nl()];
        let mut context = Context::default();
        assert_eq!(names(&typed("цфеук", &ru(), &layouts, &context)), ["us"]);
        context.last_target = Some(nl().id);
        assert_eq!(names(&typed("цфеук", &ru(), &layouts, &context)), ["nl"]);
        assert_eq!(
            names(&typed("руддщ ерук", &ru(), &layouts, &context)),
            ["us"]
        );
    }

    #[test]
    fn a_switch_by_hand_is_the_target() {
        let layouts = [ru(), us(), nl()];
        let context = Context {
            active: Some(us().id),
            ..Context::default()
        };
        let choice = typed("рфддщ цукудв!", &ru(), &layouts, &context);
        assert_eq!((names(&choice)[0], choice.last), ("us", 13));
        // The layout it was typed in is not a switch.
        let choice = typed("ghbdtn", &us(), &layouts, &context);
        assert_eq!(names(&choice)[0], "ru");
    }

    #[test]
    fn a_layout_without_data_comes_last() {
        let mut unknown = ua();
        unknown.languages = Vec::new();
        let layouts = [us(), unknown.clone(), ru()];
        let choice = typed("ghbdsn", &us(), &layouts, &Context::default());
        assert_eq!(names(&choice), ["ru", "ua"]);
        let choice = typed("vbh ghbdsn", &us(), &layouts[..2], &Context::default());
        assert_eq!((names(&choice), choice.last), (vec!["ua"], 6));
        assert_eq!(choice.look, Look::Unclear);
    }

    #[test]
    fn layouts_can_be_left_out() {
        let context = Context {
            skipped: [ru().id].into(),
            ..Context::default()
        };
        for source in [us(), ru()] {
            let choice = choose_typed(&keys("ghbdtn", &us()), &source.id, &[us(), ru()], &context);
            assert_eq!(choice, TypedChoice::default());
        }
    }

    #[test]
    fn it_agrees_with_the_choice_for_a_selection() {
        let layouts = [us(), ru(), nl()];
        let context = Context::default();
        for (text, layout) in [
            ("ghbdtn vbh", us()),
            ("рфддщ цукудв!", ru()),
            ("руддщ цщкдв", ru()),
            ("цфеук", ru()),
            ("cj,frf", us()),
            ("lf", us()),
        ] {
            let Verdict::Convert(selected) = choose(text, &layouts, &context) else {
                panic!("{text}");
            };
            let choice = typed(text, &layout, &layouts, &context);
            assert_eq!(choice.targets[0], selected[0].layout, "{text}");
            assert_eq!(choice.last, text.chars().count(), "{text}");
        }
    }

    #[test]
    fn it_does_not_print_the_number_of_keys() {
        let choice = typed("ghbdtn", &us(), &[us(), ru()], &Context::default());
        assert!(!format!("{choice:?}").contains('6'));
    }
}
