//! The forms of one emoji to choose from: skin tones, genders, directions.

use super::layout::Step;
use deck_emoji::Catalog;
use gpui_kit::{Bounds, Pixels, SharedString};

/// How many forms without a skin tone are beside each other.
const PER_LINE: usize = 6;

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
    pub lines: Vec<Vec<Form>>,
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
    /// line more for each tone of the first, with the other tones that the second can have.
    pub fn new(
        catalog: &Catalog,
        of: usize,
        current: &str,
        at: Bounds<Pixels>,
        can_draw: impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let mut lines: Vec<Vec<Form>> = Vec::new();
        let mut plain: Vec<Form> = Vec::new();
        for index in catalog.family(of) {
            let entry = &catalog.entries()[index];
            let form = |text: &str| Form {
                entry: index,
                text: text.to_owned().into(),
                name: entry.name_of(text).into(),
            };
            if !can_draw(entry.text()) {
                continue;
            }
            if !entry.has_tones() {
                plain.push(form(entry.text()));
                continue;
            }
            let mut line = vec![form(entry.text())];
            let mut first = None;
            for tone in entry.tones().filter(|tone| can_draw(tone.text)) {
                if tone.second.is_some() && first != Some(tone.tone) {
                    lines.push(std::mem::take(&mut line));
                    first = Some(tone.tone);
                }
                line.push(form(tone.text));
            }
            lines.push(line);
        }
        lines.extend(plain.chunks(PER_LINE).map(<[Form]>::to_vec));
        lines.retain(|line| !line.is_empty());
        if lines.iter().map(Vec::len).sum::<usize>() < 2 {
            return None;
        }
        let mut this = Self {
            of,
            lines,
            selected: (0, 0),
            at,
        };
        let is_current = |line: &Vec<Form>| line.iter().position(|form| form.text == current);
        let found = this.lines.iter().enumerate();
        let mut found = found.filter_map(|(line, forms)| Some((line, is_current(forms)?)));
        this.selected = found.next().unwrap_or_default();
        Some(this)
    }

    pub fn current(&self) -> &Form {
        let (line, place) = self.selected;
        // `step` and `new` stay inside, and no line is empty.
        &self.lines[line][place]
    }

    pub fn step(&mut self, step: Step) {
        let (line, place) = self.selected;
        self.selected = match step {
            Step::Left => (line, place.saturating_sub(1)),
            Step::Right => (line, place + 1),
            Step::Up => (line.saturating_sub(1), place),
            Step::Down => ((line + 1).min(self.lines.len() - 1), place),
        };
        let last = self.lines[self.selected.0].len() - 1;
        self.selected.1 = self.selected.1.min(last);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forms(of: &str, current: &str) -> Option<Forms> {
        let catalog = Catalog::get();
        let index = catalog.find(of).unwrap();
        Forms::new(catalog, index, current, Bounds::default(), |_| true)
    }

    #[test]
    fn one_person_has_a_line_and_two_have_a_line_for_each_tone() {
        let wave = forms("👋", "👋🏽").unwrap();
        assert_eq!(wave.lines.len(), 1);
        assert_eq!(wave.lines[0].len(), 6);
        assert_eq!(wave.current().text, "👋🏽");
        assert_eq!(wave.current().name, "waving hand: medium skin tone");

        let hands = forms("🤝", "").unwrap();
        let lengths: Vec<_> = hands.lines.iter().map(Vec::len).collect();
        assert_eq!(lengths, [6, 4, 4, 4, 4, 4]);
        assert_eq!(hands.current().text, "🤝");
        assert!(forms("😀", "").is_none());
        // Every member of the family is there, whoever it was opened for.
        assert!(forms("👪", "").unwrap().lines.iter().flatten().count() > 20);
        let runner = forms("🏃‍♀️", "🏃‍♀️").unwrap();
        assert_eq!(runner.current().text, "🏃‍♀️");
        assert!(runner.lines.iter().any(|line| line[0].text == "🏃"));
    }

    #[test]
    fn arrow_keys_stay_inside() {
        let mut hands = forms("🤝", "").unwrap();
        hands.step(Step::Left);
        hands.step(Step::Up);
        assert_eq!(hands.selected, (0, 0));
        hands.step(Step::Down);
        for _ in 0..9 {
            hands.step(Step::Right);
        }
        assert_eq!(hands.selected, (1, 3));
        hands.step(Step::Up);
        assert_eq!(hands.selected, (0, 3));
        for _ in 0..9 {
            hands.step(Step::Down);
        }
        assert_eq!(hands.selected, (5, 3));
    }

    #[test]
    fn what_no_font_has_is_left_out() {
        let catalog = Catalog::get();
        let wave = catalog.find("👋").unwrap();
        let dark = |text: &str| !text.contains('\u{1f3ff}');
        let forms = Forms::new(catalog, wave, "", Bounds::default(), dark).unwrap();
        assert_eq!(forms.lines[0].len(), 5);
        assert!(Forms::new(catalog, wave, "", Bounds::default(), |text| text == "👋").is_none());
    }
}
