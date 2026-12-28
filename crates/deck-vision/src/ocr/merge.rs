//! One text out of several readings of the same picture, each in other languages.
//!
//! A reader that knows only one language finds the lines of all others, too, and makes nonsense of them: a
//! Cyrillic word becomes Latin letters of the same shape. So for each place in the picture the reading counts
//! that looks most like words. That is a guess, as the services of the systems do not say how sure they are
//! in a way that can be compared.

use super::layout::{Line, Word};
use crate::Area;

/// Puts readings together. Where two are as good as each other, the earlier one counts, so the most
/// important language comes first.
pub(super) fn merge(readings: Vec<Vec<Line>>) -> Vec<Line> {
    let mut readings = readings.into_iter();
    let first = readings.next().unwrap_or_default();
    readings.fold(first, merge_two)
}

/// Lines of either reading that are in the same place.
#[derive(Default)]
struct Place {
    ours: Vec<Line>,
    theirs: Vec<Line>,
}

fn merge_two(ours: Vec<Line>, theirs: Vec<Line>) -> Vec<Line> {
    // In the order of our reading.
    let mut places: Vec<Place> = Vec::new();
    for line in ours {
        places.push(Place {
            ours: vec![line],
            theirs: Vec::new(),
        });
    }
    // What only they have comes behind what they have before it, and behind what is above it or left of it.
    let mut next = 0;
    for line in theirs {
        let is_there = |place: &Place| place.ours.iter().any(|our| is_same_place(our, &line));
        let mut found = (0..places.len()).filter(|&at| is_there(&places[at]));
        let Some(at) = found.next() else {
            let is_before = |place: &Place| is_before(place, &line);
            next += places[next..].iter().take_while(|it| is_before(it)).count();
            let place = Place {
                theirs: vec![line],
                ..Place::default()
            };
            places.insert(next, place);
            next += 1;
            continue;
        };
        // A line of theirs can be several of ours, which are then taken or left together.
        let more: Vec<usize> = found.collect();
        for other in more.into_iter().rev() {
            let other = places.remove(other);
            places[at].ours.extend(other.ours);
            places[at].theirs.extend(other.theirs);
        }
        places[at].theirs.push(line);
        next = at + 1;
    }
    let mut lines: Vec<Line> = Vec::new();
    for Place { ours, theirs } in places {
        let is_theirs = score(&theirs) > score(&ours);
        let starts_paragraph = match ours.first() {
            Some(line) => line.starts_paragraph,
            None => theirs.first().is_some_and(|line| line.starts_paragraph),
        };
        let mut chosen = if is_theirs { theirs } else { ours };
        if let Some(line) = chosen.first_mut() {
            line.starts_paragraph = starts_paragraph;
        }
        lines.extend(chosen);
    }
    if let Some(line) = lines.first_mut() {
        line.starts_paragraph = true;
    }
    lines
}

/// Whether all of a place is above a line, or left of it.
fn is_before(place: &Place, line: &Line) -> bool {
    let Some(line) = line.area() else {
        return true;
    };
    let mut areas = place
        .ours
        .iter()
        .chain(&place.theirs)
        .filter_map(Line::area);
    areas.all(|area| area.y + area.height <= line.y || area.x + area.width <= line.x)
}

/// Whether two lines cover each other by more than half of the smaller one, in both directions.
fn is_same_place(one: &Line, other: &Line) -> bool {
    let (Some(one), Some(other)) = (one.area(), other.area()) else {
        return false;
    };
    let is_shared = |a: (u32, u32), b: (u32, u32)| {
        let shared = (a.0 + a.1).min(b.0 + b.1).saturating_sub(a.0.max(b.0));
        shared * 2 > a.1.min(b.1)
    };
    let across = |area: Area| (area.x, area.width);
    let down = |area: Area| (area.y, area.height);
    is_shared(across(one), across(other)) && is_shared(down(one), down(other))
}

/// How much of it looks like words, in letters, and then how many letters have marks: a reader that does not
/// know them leaves them out, and none makes them up.
fn score(lines: &[Line]) -> (i64, usize) {
    let words = || lines.iter().flat_map(|line| &line.words);
    let sum = words().map(|word| {
        let length = word.text.chars().filter(|c| c.is_alphanumeric()).count() as i64;
        match looks_right(word) {
            true => length,
            false => -length,
        }
    });
    let marks = words()
        .flat_map(|word| word.text.chars())
        .filter(|c| !c.is_ascii() && script(*c) == Some(Script::Latin));
    (sum.sum(), marks.count())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Greek,
    Cyrillic,
    Other,
}

/// `None` if it is no letter.
fn script(c: char) -> Option<Script> {
    c.is_alphabetic().then_some(match c {
        '\0'..='\u{24f}' | '\u{1e00}'..='\u{1eff}' => Script::Latin,
        '\u{370}'..='\u{3ff}' | '\u{1f00}'..='\u{1fff}' => Script::Greek,
        '\u{400}'..='\u{52f}' => Script::Cyrillic,
        _ => Script::Other,
    })
}

/// Whether it may be a word: no letters of several scripts, no large letter behind a small one, and no digit
/// among letters. Names such as "iPhone" are no loss, as every reader has them alike.
fn looks_right(word: &Word) -> bool {
    if word.is_doubtful() {
        return false;
    }
    let characters: Vec<char> = word.text.chars().collect();
    let mut scripts = characters.iter().filter_map(|c| script(*c));
    let first = scripts.next();
    let is_one = scripts.all(|script| Some(script) == first);
    let is_odd = characters
        .windows(2)
        .any(|pair| pair[0].is_lowercase() && pair[1].is_uppercase())
        || (characters.windows(3)).any(|three| {
            three[1].is_numeric() && [three[0], three[2]].iter().all(|c| c.is_alphabetic())
        });
    is_one && !is_odd
}

/// Says where paragraphs begin, for readers that only tell the lines: where there is more room above a line
/// than usual, and at the top of a column.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) fn find_paragraphs(lines: &mut [Line]) {
    let areas: Vec<Option<Area>> = lines.iter().map(Line::area).collect();
    let mut last: Option<Area> = None;
    for (line, area) in lines.iter_mut().zip(areas) {
        line.starts_paragraph = match (last, area) {
            (Some(last), Some(area)) => {
                let bottom = last.y + last.height;
                // Lines of one paragraph are as far apart as about half of their height.
                area.y + area.height <= last.y || area.y > bottom + last.height.min(area.height)
            }
            _ => true,
        };
        last = area.or(last);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line at this place, whose letters are 10 wide and 20 high.
    fn line(x: u32, y: u32, text: &str) -> Line {
        let mut at = x;
        let words = text.split(' ').map(|text| {
            let width = text.chars().count() as u32 * 10;
            let area = Area {
                x: at,
                y,
                width,
                height: 20,
            };
            at += width + 10;
            Word {
                text: text.into(),
                area,
                confidence: None,
            }
        });
        Line {
            words: words.collect(),
            starts_paragraph: false,
        }
    }

    fn texts(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::text).collect()
    }

    #[test]
    fn each_line_is_taken_from_who_could_read_it() {
        let english = vec![line(0, 0, "Good morning"), line(0, 30, "4o6poro paHKy")];
        let ukrainian = vec![line(2, 1, "Сооd mоrпiпg"), line(1, 31, "Доброго ранку")];
        let expected = ["Good morning", "Доброго ранку"];
        let merged = merge(vec![english.clone(), ukrainian.clone()]);
        assert_eq!(texts(&merged), expected);
        assert!(merged[0].starts_paragraph && !merged[1].starts_paragraph);
        assert_eq!(texts(&merge(vec![ukrainian, english])), expected);
        assert!(merge(Vec::new()).is_empty());
    }

    #[test]
    fn the_first_language_counts_unless_letters_lost_their_marks() {
        let (english, german) = (line(0, 0, "Grobe fur alle"), line(0, 0, "Größe für alle"));
        let of = |lines: [&Line; 2]| texts(&merge(lines.map(|line| vec![line.clone()]).into()));
        assert_eq!(of([&english, &german]), ["Größe für alle"]);
        assert_eq!(of([&german, &english]), ["Größe für alle"]);
        let (one, other) = (line(0, 0, "to be"), line(0, 0, "to he"));
        assert_eq!(of([&one, &other]), ["to be"]);
    }

    #[test]
    fn what_only_one_has_stays_in_its_place() {
        let ours = vec![line(0, 0, "one"), line(0, 60, "three")];
        let theirs = vec![
            line(0, 0, "one"),
            line(0, 30, "two"),
            line(0, 60, "three"),
            line(0, 90, "four"),
        ];
        let all = ["one", "two", "three", "four"];
        assert_eq!(texts(&merge(vec![ours.clone(), theirs.clone()])), all);
        assert_eq!(texts(&merge(vec![theirs, ours])), all);
        // Another column is another place.
        let column = |x, words: [&str; 2]| vec![line(x, 0, words[0]), line(x, 30, words[1])];
        let (left, right) = (column(0, ["one", "two"]), column(200, ["three", "four"]));
        assert_eq!(texts(&merge(vec![left, right])), all);
    }

    #[test]
    fn a_line_in_two_parts_is_not_there_twice() {
        let whole = vec![line(0, 0, "name and value")];
        let parts = vec![line(0, 0, "name"), line(50, 0, "and value")];
        assert_eq!(
            texts(&merge(vec![whole.clone(), parts.clone()])),
            ["name and value"]
        );
        assert_eq!(texts(&merge(vec![parts, whole])), ["name", "and value"]);
    }

    #[test]
    fn words_are_told_from_nonsense() {
        for (text, is_right) in [
            ("Hello,", true),
            ("NASA", true),
            ("2026", true),
            ("Привіт", true),
            ("日本", true),
            ("npuBiT", false),
            ("He\u{43b}lo", false),
            ("n0te", false),
        ] {
            assert_eq!(looks_right(&line(0, 0, text).words[0]), is_right, "{text}");
        }
        let mut doubtful = line(0, 0, "Hello").words.remove(0);
        doubtful.confidence = Some(20.0);
        assert!(!looks_right(&doubtful));
    }

    #[test]
    fn paragraphs_begin_after_a_gap_and_in_a_new_column() {
        let mut lines = [
            line(0, 0, "a"),
            line(0, 30, "b"),
            line(0, 90, "c"),
            line(200, 0, "d"),
            line(200, 28, "e"),
        ];
        find_paragraphs(&mut lines);
        let starts = lines.map(|line| line.starts_paragraph);
        assert_eq!(starts, [true, false, true, true, false]);
    }
}
