//! The forms of one emoji to choose from: skin tones, genders, directions.

use super::layout::Step;
use deck_emoji::{Catalog, Tone};
use gpui_kit::{Bounds, Pixels, SharedString};

/// How many forms are beside each other: one without a skin tone, and the tones.
const COLUMNS: usize = Tone::ALL.len();

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Form {
    /// The emoji it is a form of, by its index: a gender is an entry of its own.
    pub entry: usize,
    pub text: SharedString,
    pub name: SharedString,
}

/// The open chooser.
#[derive(Debug, Clone)]
pub(super) struct Forms {
    /// The entry it was opened for.
    pub of: usize,
    /// The first place of a line is for no skin tone, and the others for the five tones, so that
    /// they are in columns. A place without a form is empty.
    pub lines: Vec<Vec<Option<Form>>>,
    /// The line, and the place in it.
    pub selected: (usize, usize),
    /// Where the cell it belongs to is.
    pub at: Bounds<Pixels>,
}

impl Forms {
    /// The forms of the entry at `of` that can be drawn, with `current` selected. `None` if there
    /// is nothing to choose.
    ///
    /// Each person or gender begins a line: without a tone, then the five tones. Two people have a
    /// line more for each tone of the first, with the second one's tones in the columns.
    pub fn new(
        catalog: &Catalog,
        of: usize,
        current: &str,
        at: Bounds<Pixels>,
        can_draw: impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let mut lines: Vec<Vec<Option<Form>>> = Vec::new();
        let mut plain: Vec<Option<Form>> = Vec::new();
        for index in catalog.family(of) {
            let entry = &catalog.entries()[index];
            let form = |text: &str| {
                can_draw(text).then(|| Form {
                    entry: index,
                    text: text.to_owned().into(),
                    name: entry.name_of(text).into(),
                })
            };
            let Some(without) = form(entry.text()) else {
                continue;
            };
            if !entry.has_tones() {
                plain.push(Some(without));
                continue;
            }
            // Everybody in the same tone, and then each tone of the first person.
            let same = Tone::ALL.map(|tone| match tone {
                Tone::None => Some(without.clone()),
                tone => {
                    let text = entry.toned(tone);
                    (text != entry.text()).then(|| form(text)).flatten()
                }
            });
            let mut mixed: [[Option<Form>; COLUMNS]; COLUMNS] = Default::default();
            for variant in entry.tones() {
                let Some(second) = variant.second else {
                    continue;
                };
                mixed[column(variant.tone)][column(second)] = form(variant.text);
            }
            lines.push(same.to_vec());
            for (tone, mut line) in mixed.into_iter().enumerate() {
                if line.iter().any(Option::is_some) {
                    // Two of the same tone are written as one, and belong here as well.
                    if line[tone].is_none() {
                        line[tone] = same[tone].clone();
                    }
                    lines.push(line.to_vec());
                }
            }
        }
        lines.extend(plain.chunks(COLUMNS).map(<[_]>::to_vec));
        if lines.iter().flatten().flatten().count() < 2 {
            return None;
        }
        let mut this = Self {
            of,
            lines,
            selected: (0, 0),
            at,
        };
        let is_current = |line: &Vec<Option<Form>>| {
            let mut forms = line.iter();
            forms.position(|form| form.as_ref().is_some_and(|form| form.text == current))
        };
        let found = this.lines.iter().enumerate();
        let mut found = found.filter_map(|(line, forms)| Some((line, is_current(forms)?)));
        this.selected = found.next().unwrap_or_default();
        Some(this)
    }

    pub fn current(&self) -> Option<&Form> {
        let (line, place) = self.selected;
        self.lines.get(line)?.get(place)?.as_ref()
    }

    pub fn step(&mut self, step: Step) {
        let (line, place) = self.selected;
        let is_filled = |place: &usize| self.lines[line][*place].is_some();
        self.selected = match step {
            Step::Left => (line, (0..place).rev().find(is_filled).unwrap_or(place)),
            Step::Right => {
                let mut behind = place + 1..self.lines[line].len();
                (line, behind.find(is_filled).unwrap_or(place))
            }
            Step::Up | Step::Down => {
                let next = match step {
                    Step::Up => line.saturating_sub(1),
                    _ => (line + 1).min(self.lines.len() - 1),
                };
                // Straight, or to what is closest to it.
                let forms = self.lines[next].iter().enumerate();
                let filled = forms.filter(|(_, form)| form.is_some());
                let closest = filled.min_by_key(|(other, _)| other.abs_diff(place));
                closest.map_or((line, place), |(place, _)| (next, place))
            }
        };
    }
}

/// The place of a skin tone in a line.
fn column(tone: Tone) -> usize {
    Tone::ALL.iter().position(|it| *it == tone).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forms(of: &str, current: &str) -> Option<Forms> {
        let catalog = Catalog::get();
        let index = catalog.find(of).unwrap();
        Forms::new(catalog, index, current, Bounds::default(), |_| true)
    }

    fn current(forms: &Forms) -> &Form {
        forms.current().unwrap()
    }

    #[test]
    fn one_person_has_a_line_and_two_have_a_line_for_each_tone() {
        let wave = forms("👋", "👋🏽").unwrap();
        assert_eq!(wave.lines.len(), 1);
        assert_eq!(wave.lines[0].len(), 6);
        assert_eq!(current(&wave).text, "👋🏽");
        assert_eq!(current(&wave).name, "waving hand: medium skin tone");

        let hands = forms("🤝", "").unwrap();
        assert_eq!(current(&hands).text, "🤝");
        assert!(forms("😀", "").is_none());
        // Every member of the family is there, whoever it was opened for.
        assert!(forms("👪", "").unwrap().lines.iter().flatten().count() > 20);
        let runner = forms("🏃‍♀️", "🏃‍♀️").unwrap();
        assert_eq!(current(&runner).text, "🏃‍♀️");
        let first = |line: &Vec<Option<Form>>| line[0].clone().unwrap().text;
        assert!(runner.lines.iter().any(|line| first(line) == "🏃"));
    }

    #[test]
    fn the_tone_of_the_second_person_is_the_column() {
        for of in ["🤝", "🧑‍🤝‍🧑", "👩‍❤️‍👨"] {
            let forms = forms(of, "").unwrap();
            let tones = ["🏻", "🏼", "🏽", "🏾", "🏿"];
            let lines = &forms.lines[..6];
            for (first, line) in tones.iter().zip(&lines[1..]) {
                assert_eq!(line.len(), COLUMNS, "{of}");
                assert_eq!(line[0], None, "{of}");
                for (second, form) in tones.iter().zip(&line[1..]) {
                    let text = &form.as_ref().unwrap().text;
                    let is_tone = |c: &char| ('🏻'..='🏿').contains(c);
                    let found: Vec<String> =
                        text.chars().filter(is_tone).map(String::from).collect();
                    match found.as_slice() {
                        [both] => assert!(both == first && both == second, "{text}"),
                        [one, other] => assert!(one == first && other == second, "{text}"),
                        _ => panic!("{text}"),
                    }
                }
            }
        }
    }

    #[test]
    fn arrow_keys_stay_inside_and_skip_what_is_empty() {
        let mut hands = forms("🤝", "").unwrap();
        hands.step(Step::Left);
        hands.step(Step::Up);
        assert_eq!(hands.selected, (0, 0));
        // Below no tone there is nothing, but beside that there is.
        hands.step(Step::Down);
        assert_eq!(hands.selected, (1, 1));
        hands.step(Step::Left);
        assert_eq!(hands.selected, (1, 1));
        for _ in 0..9 {
            hands.step(Step::Right);
        }
        assert_eq!(hands.selected, (1, 5));
        hands.step(Step::Up);
        assert_eq!(hands.selected, (0, 5));
        for _ in 0..9 {
            hands.step(Step::Down);
        }
        assert_eq!(hands.selected, (5, 5));
    }

    #[test]
    fn what_no_font_has_is_left_out() {
        let catalog = Catalog::get();
        let wave = catalog.find("👋").unwrap();
        let dark = |text: &str| !text.contains('\u{1f3ff}');
        let forms = Forms::new(catalog, wave, "", Bounds::default(), dark).unwrap();
        assert_eq!(forms.lines[0].iter().flatten().count(), 5);
        assert!(Forms::new(catalog, wave, "", Bounds::default(), |text| text == "👋").is_none());
    }
}
