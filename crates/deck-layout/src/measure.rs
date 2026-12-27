//! How often the choice is right, measured on sentences that are not in the tables. The limits come
//! from here. The tests with few phrases make sure that it stays that good; this one prints the numbers:
//! `cargo test -p deck-layout print_ -- --ignored --nocapture --test-threads 1`.

use crate::choose::{Facts, LIMITS, Limits, Look, assess, same_letters};
use crate::convert::{Keys, read};
use crate::testing::*;
use crate::{Context, Language, Layout, TypedKey, add_locales, choose_typed};

const HELD_OUT: [(&str, &str); 5] = [
    ("de", include_str!("../data/held-out/de.txt")),
    ("en", include_str!("../data/held-out/en.txt")),
    ("nl", include_str!("../data/held-out/nl.txt")),
    ("ru", include_str!("../data/held-out/ru.txt")),
    ("uk", include_str!("../data/held-out/uk.txt")),
];

/// The limits for the lead that are compared.
const LEADS: [f32; 9] = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0];

/// The same numbers in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }

    fn word(&mut self, from: &[u8], length: usize) -> String {
        (0..length).map(|_| char::from(*self.pick(from))).collect()
    }
}

fn sentences(code: &str) -> Vec<&'static str> {
    let (_, text) = HELD_OUT.iter().find(|it| it.0 == code).unwrap();
    let lines = text.lines().filter(|line| !line.starts_with('#'));
    lines.map(|line| line.split('\t').nth(2).unwrap()).collect()
}

/// So many words in a row of a random sentence.
fn phrase(random: &mut Random, sentences: &[&str], words: usize) -> String {
    loop {
        let sentence: Vec<_> = random.pick(sentences).split(' ').collect();
        if sentence.len() >= words {
            let start = random.below(sentence.len() - words + 1);
            let phrase = sentence[start..start + words].join(" ");
            if phrase.chars().any(char::is_alphabetic) {
                return phrase;
            }
        }
    }
}

/// The text as it comes out if the keys for it are pressed in another layout.
fn mistype(text: &str, meant: &Layout, wrong: &Layout) -> Option<String> {
    let (meant, wrong) = (meant.table().unwrap(), wrong.table().unwrap());
    let keys = Keys::new(meant);
    let typed = |word: &str| {
        let can = word.chars().all(|c| keys.can_type(c));
        can.then(|| read(&keys.of(word, false), meant, wrong).text.to_string())
    };
    let words: Option<Vec<_>> = text.split(' ').map(typed).collect();
    Some(words?.join(" "))
}

struct System {
    name: &'static str,
    layouts: Vec<Layout>,
    /// The languages that are typed, with the place of the layout for each.
    typed: Vec<(&'static str, usize)>,
}

fn systems() -> Vec<System> {
    let mut dutch_locale = vec![us(), ru()];
    add_locales(&mut dutch_locale, &[Language::parse("nl").unwrap()]);
    vec![
        System {
            name: "us (en, nl) + ru",
            layouts: dutch_locale,
            typed: vec![("en", 0), ("nl", 0), ("ru", 1)],
        },
        System {
            name: "ru + us + nl",
            layouts: vec![ru(), us(), nl()],
            typed: vec![("en", 1), ("nl", 2), ("ru", 0)],
        },
        System {
            name: "us + ru + ua + de",
            layouts: vec![us(), ru(), ua(), de()],
            typed: vec![("en", 0), ("ru", 1), ("uk", 2), ("de", 3)],
        },
    ]
}

/// What was found for a text, and whether it is what was meant.
struct Sample {
    facts: Option<Facts>,
    right: bool,
}

#[derive(Default)]
struct Rates {
    right: f32,
    wrong: f32,
}

/// How many percent are converted with a limit, to the right text and to a wrong one.
fn rates(samples: &[Sample], limits: &Limits) -> Rates {
    let mut rates = Rates::default();
    for sample in samples {
        if sample
            .facts
            .is_some_and(|it| it.look(limits) == Look::Wrong)
        {
            let count = if sample.right {
                &mut rates.right
            } else {
                &mut rates.wrong
            };
            *count += 100.0 / samples.len() as f32;
        }
    }
    rates
}

/// Texts of a language that were typed in every other layout that gives other letters, and the same
/// ones typed right. `active` says whether it is known which layout they were typed in.
fn samples(
    system: &System,
    code: &str,
    words: usize,
    count: usize,
    active: bool,
) -> (Vec<Sample>, Vec<Sample>) {
    let own = system.typed.iter().find(|it| it.0 == code).unwrap().1;
    let sentences = sentences(code);
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut mistyped, mut correct) = (Vec::new(), Vec::new());
    let sample = |text: &str, meant: &str, layout: usize| {
        let context = Context {
            active: active.then(|| system.layouts[layout].id.clone()),
            ..Context::default()
        };
        let (candidates, facts) = assess(text, &system.layouts, &context);
        let right = candidates.first().is_some_and(|it| it.text == meant);
        Sample { facts, right }
    };
    for _ in 0..count {
        let phrase = phrase(&mut random, &sentences, words);
        for (at, wrong) in system.layouts.iter().enumerate() {
            let typed = mistype(&phrase, &system.layouts[own], wrong);
            let Some(typed) = typed.filter(|_| at != own) else {
                continue;
            };
            if !same_letters(&[&typed], &[&phrase]) {
                mistyped.push(sample(&typed, &phrase, at));
            }
        }
        correct.push(sample(&phrase, "", own));
    }
    (mistyped, correct)
}

/// How many percent have to be converted to the right text, a little under what was measured.
struct Least {
    /// Of all languages together, for 1, 2 and 3 words.
    all: [f32; 3],
    /// Of each language on its own.
    each: [f32; 3],
}

/// For the [`systems`]. The first two have English, Dutch and Russian, the third four languages, two of
/// which share most of their letters.
const LEAST: [Least; 3] = [
    Least {
        all: [92.0, 98.0, 98.5],
        each: [87.0, 98.0, 98.0],
    },
    Least {
        all: [90.5, 97.5, 97.5],
        each: [86.0, 96.0, 97.0],
    },
    Least {
        all: [86.0, 94.0, 94.5],
        each: [79.0, 92.0, 93.0],
    },
];

/// Checks this for a system, with so many words.
fn check_phrases(system: &System, least: &Least, words: usize, active: bool) {
    let (mut mistyped, mut correct) = (Vec::new(), Vec::new());
    let check = |code: &str, mistyped: &[Sample], correct: &[Sample], least: f32, wrong: f32| {
        let (rates, harmed) = (rates(mistyped, &LIMITS), rates(correct, &LIMITS));
        let about = format!(
            "{}, {code}, {words} words, active {active}: {:.1}% fixed, {:.2}% wrong, {:.1}% harmed",
            system.name, rates.right, rates.wrong, harmed.wrong
        );
        assert!(rates.right >= least, "{about}");
        assert!(rates.wrong <= wrong && harmed.wrong <= 0.1, "{about}");
    };
    for (code, _) in &system.typed {
        let found = samples(system, code, words, 200, active);
        // One text in 200 more or less is no news.
        check(code, &found.0, &found.1, least.each[words - 1], 1.5);
        mistyped.extend(found.0);
        correct.extend(found.1);
    }
    check("all", &mistyped, &correct, least.all[words - 1], 0.5);
}

#[test]
fn phrases_are_recognized() {
    for (system, least) in systems().iter().zip(&LEAST) {
        for words in 1..=3 {
            check_phrases(system, least, words, true);
        }
    }
}

/// Some desktops do not tell which layout is active.
#[test]
fn phrases_are_recognized_without_the_active_layout() {
    // Only the third system has layouts that differ in little but this.
    let (system, least) = (&systems()[2], &LEAST[2]);
    for words in 1..=2 {
        check_phrases(system, least, words, false);
    }
}

#[test]
#[ignore = "slow: it only prints numbers"]
fn print_phrases() {
    println!("fixed / changed to something else / correct text that was changed, in %");
    for (active, about) in [(false, "not known"), (true, "known")] {
        println!("the layout that is active is {about}");
        println!(
            "lead    {}",
            LEADS.map(|lead| format!("{lead:^17}")).concat()
        );
        for system in systems() {
            println!("{}", system.name);
            for words in 1..=3 {
                let (mut all, mut all_correct) = (Vec::new(), Vec::new());
                let row = |name: &str, mistyped: &[Sample], correct: &[Sample]| {
                    let cell = |lead| {
                        let limits = Limits { lead, ..LIMITS };
                        let (fixed, harmed) = (rates(mistyped, &limits), rates(correct, &limits));
                        format!(
                            "{:5.1}/{:4.2}/{:4.2}  ",
                            fixed.right, fixed.wrong, harmed.wrong
                        )
                    };
                    println!("  {words} {name:3} {}", LEADS.map(cell).concat());
                };
                for (code, _) in &system.typed {
                    let (mistyped, correct) = samples(&system, code, words, 1500, active);
                    row(code, &mistyped, &correct);
                    all.extend(mistyped);
                    all_correct.extend(correct);
                }
                row("all", &all, &all_correct);
            }
        }
    }
}

/// Strings that nobody would want to have converted, by kind.
fn strings(system: &System, count: usize) -> Vec<(&'static str, Vec<Sample>)> {
    let small: Vec<u8> = (b'a'..=b'z').collect();
    let any: Vec<u8> = (b'!'..=b'~').collect();
    let named: Vec<u8> = (small.iter().copied())
        .chain(b'A'..=b'Z')
        .chain(b'0'..=b'9')
        .collect();
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let kinds = [
        ("3 small letters", &small, 3),
        ("5 small letters", &small, 5),
        ("8 small letters", &small, 8),
        ("12 letters and digits", &named, 12),
        ("12 of all characters", &any, 12),
    ];
    let samples = kinds.map(|(name, from, length)| {
        let sample = |_| {
            let text = random.word(from, length);
            let (_, facts) = assess(&text, &system.layouts, &Context::default());
            Sample {
                facts,
                right: false,
            }
        };
        (name, (0..count).map(sample).collect())
    });
    samples.into()
}

#[test]
fn strings_that_are_no_text_are_mostly_left() {
    for system in systems() {
        for ((name, strings), most) in strings(&system, 300).iter().zip([5.0, 10.0, 6.0, 0.0, 0.0])
        {
            let changed = rates(strings, &LIMITS).wrong;
            assert!(changed <= most, "{name}, {}: {changed:.1}%", system.name);
        }
    }
}

#[test]
#[ignore = "slow: it only prints numbers"]
fn print_strings_that_are_no_text() {
    println!("strings that are converted, in %");
    println!(
        "lead {:38}{}",
        "",
        LEADS.map(|lead| format!("{lead:>6}")).concat()
    );
    for system in systems() {
        for (name, strings) in strings(&system, 3000) {
            let cell = |lead| format!("{:6.1}", rates(&strings, &Limits { lead, ..LIMITS }).wrong);
            println!("{name:22} {:20}{}", system.name, LEADS.map(cell).concat());
        }
    }
}

/// The keys of a text that needs no dead key.
pub(crate) fn keys(text: &str, layout: &Layout) -> Option<Vec<TypedKey>> {
    let table = layout.table()?;
    let key = |c| {
        let mut all = table.iter().filter(|(.., out)| out.as_char() == Some(c));
        all.next().map(|(key, level, _)| TypedKey {
            key,
            level,
            caps_lock: false,
        })
    };
    text.chars().map(key).collect()
}

/// How often [`choose_typed`] finds the layout, and where the mistake began, in percent: `after`
/// words in the wrong layout after `before` words that were typed right.
fn typed_rates(system: &System, before: usize, after: usize, phrases: usize) -> (f32, f32) {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut count, mut layout, mut start) = (0, 0, 0);
    for (code, own) in &system.typed {
        let sentences = self::sentences(code);
        for (wrong, source) in system.layouts.iter().enumerate() {
            // What was typed before in this layout was right.
            let usual = system.typed.iter().find(|it| it.1 == wrong);
            let Some((usual, _)) = usual.filter(|_| wrong != *own) else {
                continue;
            };
            let usual = self::sentences(usual);
            for _ in 0..phrases {
                let meant = phrase(&mut random, &sentences, after);
                let Some(keys) = keys(&meant, &system.layouts[*own]) else {
                    continue;
                };
                // Most of it is the same on a US and a Dutch keyboard: no mistake at all.
                let typed = mistype(&meant, &system.layouts[*own], source);
                if typed.is_none_or(|it| same_letters(&[&it], &[&meant])) {
                    continue;
                }
                let mut all = Vec::new();
                if before > 0 {
                    let first = phrase(&mut random, &usual, before) + " ";
                    let Some(first) = self::keys(&first, source) else {
                        continue;
                    };
                    all = first;
                }
                all.extend(&keys);
                let choice = choose_typed(&all, &source.id, &system.layouts, &Context::default());
                count += 1;
                layout += u32::from(choice.targets.first() == Some(&system.layouts[*own].id));
                let gone = all.len() - choice.last;
                // Words that are the same in both layouts need not be typed again.
                let same = |keys: usize| {
                    let words: String = meant.chars().take(keys).collect();
                    mistype(&words, &system.layouts[*own], source) == Some(words)
                };
                let first = all.len() - keys.len();
                start += u32::from(gone >= first && same(gone - first));
            }
        }
    }
    let percent = |it: u32| 100.0 * it as f32 / count as f32;
    (percent(layout), percent(start))
}

#[test]
fn typed_keys_are_recognized() {
    // For one word and for two.
    let least = [[99.0, 99.0], [94.0, 98.0], [86.0, 95.0]];
    for (system, least) in systems().iter().zip(least) {
        for before in [0, 2] {
            for (after, least) in [1, 2].into_iter().zip(least) {
                let (layout, start) = typed_rates(system, before, after, 60);
                let about = format!(
                    "{}, {after} after {before}: {layout:.1}, {start:.1}%",
                    system.name
                );
                assert!(layout >= least && start >= 97.0, "{about}");
            }
        }
    }
}

#[test]
#[ignore = "slow: it only prints numbers"]
fn print_typed_keys() {
    println!("the layout is right / so are the words, in %");
    for system in systems() {
        for (before, after) in [(0, 1), (0, 2), (0, 3), (2, 1), (2, 2)] {
            let (layout, start) = typed_rates(&system, before, after, 500);
            println!(
                "{:18} {before} right, then {after} mistyped: {layout:5.1} / {start:5.1}",
                system.name
            );
        }
    }
}
