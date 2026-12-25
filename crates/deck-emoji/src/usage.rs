//! What the user picked before.

use crate::data::{Catalog, Entry, Tone};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// More texts than this are not remembered; the ones not used for longest go first.
const MOST: usize = 500;

/// How often and when texts were picked, and the skin tone the user chose for an emoji.
///
/// It keeps no time, only the order of the picks. The file is JSON; see [`Self::is_empty`] for what
/// clearing means.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Counts the picks, as the clock.
    picks: u64,
    used: BTreeMap<String, Used>,
    /// The form chosen for an emoji, by the emoji without skin tones.
    forms: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Used {
    count: u32,
    /// The number of the last pick.
    last: u64,
}

impl Usage {
    /// Counts a pick.
    pub fn record(&mut self, text: &str) {
        self.picks += 1;
        let used = self.used.entry(text.to_owned()).or_default();
        used.count = used.count.saturating_add(1);
        used.last = self.picks;
        if self.used.len() > MOST {
            let oldest = self.used.iter().min_by_key(|(_, used)| used.last);
            if let Some(oldest) = oldest.map(|(text, _)| text.clone()) {
                self.used.remove(&oldest);
            }
        }
    }

    /// The texts picked last, the newest first.
    pub fn recent(&self, most: usize) -> Vec<&str> {
        let mut used: Vec<_> = self.used.iter().collect();
        used.sort_by_key(|(_, used)| Reverse(used.last));
        used.into_iter()
            .take(most)
            .map(|(text, _)| text.as_str())
            .collect()
    }

    /// The texts picked most often, at least twice, that are not in `except`.
    pub fn frequent(&self, most: usize, except: &[&str]) -> Vec<&str> {
        let mut used: Vec<_> = self
            .used
            .iter()
            .filter(|(text, used)| used.count > 1 && !except.contains(&text.as_str()))
            .collect();
        used.sort_by_key(|(_, used)| Reverse((used.count, used.last)));
        used.into_iter()
            .take(most)
            .map(|(text, _)| text.as_str())
            .collect()
    }

    /// How much a text is used, in any skin tone, to put it before others: every pick counts, and
    /// the last ones count more. 0 if it never was.
    pub fn weight(&self, entry: &Entry) -> u32 {
        if self.used.is_empty() {
            return 0;
        }
        let of = |text: &str| {
            let used = self.used.get(text)?;
            let fresh = match self.picks.saturating_sub(used.last) {
                0..10 => 20,
                10..50 => 10,
                50..200 => 4,
                _ => 0,
            };
            Some(used.count.min(1000) + fresh)
        };
        let tones = entry.tones().filter_map(|variant| of(variant.text));
        tones.fold(of(entry.text()).unwrap_or(0), u32::saturating_add)
    }

    /// Remembers which form of an emoji the user wants from now on: a skin tone or none, or one of
    /// its variants by gender and direction.
    pub fn prefer(&mut self, entry: &Entry, form: &str) {
        self.forms.insert(entry.text().to_owned(), form.to_owned());
    }

    /// The emoji at `index` as the user wants it: in the form chosen for it, or else in `tone`.
    pub fn form<'a>(&'a self, catalog: &'a Catalog, index: usize, tone: Tone) -> &'a str {
        let entry = &catalog.entries()[index];
        if self.forms.is_empty() || !catalog.has_forms(index) {
            return entry.toned(tone);
        }
        let chosen = self.forms.get(entry.text());
        // The file may name something that is not a form.
        let is_form = |form: &&String| {
            let of = Self::entry_of(catalog, form);
            of.is_some_and(|of| catalog.family(index).contains(&of))
        };
        chosen
            .filter(is_form)
            .map_or_else(|| entry.toned(tone), String::as_str)
    }

    /// Forgets what was picked, but not the skin tones.
    pub fn clear(&mut self) {
        self.used.clear();
        self.picks = 0;
    }

    /// Whether nothing was picked, or it was cleared.
    pub fn is_empty(&self) -> bool {
        self.used.is_empty()
    }

    /// Whether a form was chosen for a single emoji.
    pub fn has_forms(&self) -> bool {
        !self.forms.is_empty()
    }

    /// Forgets the skin tones chosen for single emojis, so that the general one counts again.
    pub fn clear_forms(&mut self) {
        self.forms.clear();
    }

    /// The entry that a recent text belongs to; none for styled text.
    pub fn entry_of(catalog: &Catalog, text: &str) -> Option<usize> {
        let index = catalog.find(text)?;
        catalog.entries()[index].is_form_of(text).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str) -> &'static Entry {
        let catalog = Catalog::get();
        &catalog.entries()[catalog.find(text).unwrap()]
    }

    #[test]
    fn recents_are_in_order_and_frequent_ones_are_not_repeated() {
        let mut usage = Usage::default();
        for text in ["😀", "→", "→", "→", "👍", "👍", "😀", "€"] {
            usage.record(text);
        }
        assert_eq!(usage.recent(3), ["€", "😀", "👍"]);
        assert_eq!(usage.frequent(5, &["😀"]), ["→", "👍"]);
        assert!(usage.weight(entry("→")) > usage.weight(entry("€")));
        assert_eq!(usage.weight(entry("π")), 0);
        usage.clear();
        assert!(usage.is_empty());
        assert!(usage.recent(3).is_empty());
    }

    #[test]
    fn a_form_is_remembered_per_emoji() {
        let mut usage = Usage::default();
        let (wave, thumb) = (entry("👋"), entry("👍"));
        let catalog = Catalog::get();
        let form = |usage: &Usage, entry: &Entry, tone: Tone| {
            let index = catalog.find(entry.text()).unwrap();
            usage.form(catalog, index, tone).to_owned()
        };
        assert_eq!(form(&usage, wave, Tone::None), "👋");
        assert_eq!(form(&usage, wave, Tone::Dark), "👋🏿");
        usage.prefer(wave, "👋🏼");
        assert_eq!(form(&usage, wave, Tone::Dark), "👋🏼");
        assert_eq!(form(&usage, thumb, Tone::Dark), "👍🏿");
        // Without a tone is a choice, too.
        usage.prefer(thumb, "👍");
        assert_eq!(form(&usage, thumb, Tone::Dark), "👍");
        usage.clear();
        assert_eq!(form(&usage, wave, Tone::Dark), "👋🏼");
        usage.record("👋🏼");
        assert!(usage.weight(wave) > 0);
        // A gender is a form, and another emoji is not.
        let runner = entry("🏃");
        usage.prefer(runner, "🏃🏽‍♀️");
        assert_eq!(form(&usage, runner, Tone::Dark), "🏃🏽‍♀️");
        usage.prefer(runner, "👍");
        assert_eq!(form(&usage, runner, Tone::Dark), "🏃🏿");
        usage.clear_forms();
        assert_eq!(form(&usage, wave, Tone::Dark), "👋🏿");
    }

    #[test]
    fn the_file_does_not_grow_without_end() {
        let mut usage = Usage::default();
        for n in 0..MOST + 20 {
            usage.record(&n.to_string());
        }
        assert_eq!(usage.recent(usize::MAX).len(), MOST);
        assert!(!usage.recent(usize::MAX).contains(&"0"));
    }
}
