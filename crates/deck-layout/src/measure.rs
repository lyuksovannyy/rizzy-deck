//! How often the choice is right, measured on sentences that are not in the tables. This is where the
//! limits come from: `cargo test -p deck-layout measure -- --nocapture` prints the numbers.

use crate::choose::{Facts, LIMITS, Limits, Look, assess, same_letters};
use crate::convert::{Keys, read};
use crate::testing::*;
use crate::{Context, Language, Layout, Level, add_locales, choose_typed};
use deck_core::keys::Key;

const HELD_OUT: [(&str, &str); 5] = [
    ("de", include_str!("../data/held-out/de.txt")),
    ("en", include_str!("../data/held-out/en.txt")),
    ("nl", include_str!("../data/held-out/nl.txt")),
    ("ru", include_str!("../data/held-out/ru.txt")),
    ("uk", include_str!("../data/held-out/uk.txt")),
];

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
fn phrase(random: &mut Random, code: &str, words: usize) -> String {
    let all = sentences(code);
    loop {
        let sentence: Vec<_> = random.pick(&all).split(' ').collect();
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

/// Texts of a language that were typed in every other layout that gives other letters, and the same ones typed right.
fn samples(system: &System, code: &str, words: usize) -> (Vec<Sample>, Vec<Sample>) {
    const PHRASES: usize = 1500;
    let context = Context::default();
    let own = system.typed.iter().find(|it| it.0 == code).unwrap().1;
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut mistyped, mut correct) = (Vec::new(), Vec::new());
    let sample = |text: &str, meant: &str| {
        let (candidates, facts) = assess(text, &system.layouts, &context);
        let right = candidates.first().is_some_and(|it| it.text == meant);
        Sample { facts, right }
    };
    for _ in 0..PHRASES {
        let phrase = phrase(&mut random, code, words);
        for (at, wrong) in system.layouts.iter().enumerate() {
            let typed = mistype(&phrase, &system.layouts[own], wrong);
            let Some(typed) = typed.filter(|_| at != own) else {
                continue;
            };
            if !same_letters(&[&typed], &[&phrase]) {
                mistyped.push(sample(&typed, &phrase));
            }
        }
        correct.push(sample(&phrase, ""));
    }
    (mistyped, correct)
}

#[test]
fn measure_phrases() {
    let leads = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0];
    println!("fixed / changed to something else / correct text that was changed, in %");
    println!(
        "lead   {}",
        leads.map(|lead| format!("{lead:^15}")).concat()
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
                        "{:5.1}/{:3.1}/{:3.1}  ",
                        fixed.right, fixed.wrong, harmed.wrong
                    )
                };
                println!("  {words} {name:3} {}", leads.map(cell).concat());
            };
            for (code, _) in &system.typed {
                let (mistyped, correct) = samples(&system, code, words);
                row(code, &mistyped, &correct);
                all.extend(mistyped);
                all_correct.extend(correct);
            }
            row("all", &all, &all_correct);
        }
    }
}

#[test]
fn measure_strings_that_are_no_text() {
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
    for (name, from, length) in kinds {
        for system in systems() {
            let strings: Vec<Sample> = (0..500)
                .map(|_| {
                    let text = random.word(from, length);
                    let (_, facts) = assess(&text, &system.layouts, &Context::default());
                    Sample {
                        facts,
                        right: false,
                    }
                })
                .collect();
            println!(
                "{name:22} {:18} {:.1}%",
                system.name,
                rates(&strings, &LIMITS).wrong
            );
        }
    }
}

fn keys(text: &str, layout: &Layout) -> Option<Vec<(Key, Level)>> {
    let table = layout.table()?;
    let key = |c| {
        let mut all = table.iter().filter(|(.., out)| out.as_char() == Some(c));
        all.next().map(|(key, level, _)| (key, level))
    };
    text.chars().map(key).collect()
}

/// Whether [`choose_typed`] finds the layout, and where the mistake began.
#[test]
fn measure_typed_keys() {
    println!("the layout is right / so are the words, in %");
    for system in systems() {
        for (before, after) in [(0, 1), (0, 2), (0, 3), (2, 1), (2, 2)] {
            let mut random = Random(0x9e37_79b9_7f4a_7c15);
            let (mut count, mut layout, mut start) = (0, 0, 0);
            for (code, own) in &system.typed {
                for (wrong, source) in system.layouts.iter().enumerate() {
                    if wrong == *own {
                        continue;
                    }
                    // What was typed before in this layout was right.
                    let Some((usual, _)) = system.typed.iter().find(|it| it.1 == wrong) else {
                        continue;
                    };
                    for _ in 0..200 {
                        let meant = phrase(&mut random, code, after);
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
                            let first = phrase(&mut random, usual, before) + " ";
                            let Some(first) = self::keys(&first, source) else {
                                continue;
                            };
                            all = first;
                        }
                        all.extend(&keys);
                        let context = Context::default();
                        let choice = choose_typed(&all, &source.id, &system.layouts, &context);
                        if choice.targets.is_empty() {
                            continue;
                        }
                        count += 1;
                        layout += u32::from(choice.targets[0] == system.layouts[*own].id);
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
            println!(
                "{:18} {before} right, then {after} mistyped: {:5.1} / {:5.1}",
                system.name,
                percent(layout),
                percent(start)
            );
        }
    }
}
