//! What the list of songs shows and what is selected in it, without a window.

use deck_core::media::SourceKind;
use deck_math::{Clock, Date};
use deck_songs::{EntryId, HistoryEntry};
use gpui_kit::SharedString;
use std::sync::Arc;

/// A line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Line {
    /// The day on which the songs below were heard.
    Day(SharedString),
    /// A song, by its place among those that are shown.
    Song(usize),
}

/// The songs that match the search, and the selected one.
#[derive(Default)]
pub(super) struct List {
    entries: Arc<[HistoryEntry]>,
    query: String,
    /// The places in `entries` of those that are shown.
    shown: Vec<usize>,
    lines: Vec<Line>,
    /// The song that the user selected. Without one it is the first.
    chosen: Option<EntryId>,
    current: usize,
    today: Option<Date>,
}

impl List {
    /// Whether there are no songs, also without a search.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many there are, also those that are not shown.
    pub fn total(&self) -> usize {
        self.entries.len()
    }

    /// What is searched for.
    pub fn query(&self) -> &str {
        self.query.trim()
    }

    /// How many songs are shown.
    pub fn count(&self) -> usize {
        self.shown.len()
    }

    /// The songs that are shown.
    pub fn entry(&self, row: usize) -> Option<&HistoryEntry> {
        self.entries.get(*self.shown.get(row)?)
    }

    /// A song by its id, also if it is not shown.
    pub fn find(&self, id: EntryId) -> Option<&HistoryEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// The lines with the days.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// The place of the selected song.
    pub fn current(&self) -> usize {
        self.current
    }

    /// The selected song.
    pub fn current_entry(&self) -> Option<&HistoryEntry> {
        self.entry(self.current)
    }

    /// Shows this history.
    pub fn take(&mut self, entries: Arc<[HistoryEntry]>, clock: &dyn Clock) {
        self.entries = entries;
        self.arrange(clock);
    }

    /// Searches for something else, and selects the first that is found.
    pub fn search(&mut self, query: &str, clock: &dyn Clock) {
        if self.query != query {
            query.clone_into(&mut self.query);
            self.chosen = None;
            self.arrange(clock);
        }
    }

    /// Names the days anew if another one has begun. Whether it has.
    pub fn follow_day(&mut self, clock: &dyn Clock) -> bool {
        let is_other = self.today != today(clock);
        if is_other {
            self.arrange(clock);
        }
        is_other
    }

    fn arrange(&mut self, clock: &dyn Clock) {
        self.today = today(clock);
        self.shown.clear();
        self.lines.clear();
        let mut last = None;
        for (place, entry) in self.entries.iter().enumerate() {
            if !entry.matches(&self.query) {
                continue;
            }
            let day = local(entry, clock).map(|(day, ..)| day);
            if self.shown.is_empty() || day != last {
                self.lines.push(Line::Day(name_of_day(day, self.today)));
                last = day;
            }
            self.lines.push(Line::Song(self.shown.len()));
            self.shown.push(place);
        }
        let Some(chosen) = self.chosen else {
            self.current = 0;
            return;
        };
        let ids = self.shown.iter().map(|place| self.entries[*place].id);
        // The one after it takes the place of one that is gone.
        let place = ids.into_iter().position(|id| id == chosen);
        self.go_to(place.unwrap_or(self.current));
    }

    /// Selects the song at this place, or the last one.
    pub fn go_to(&mut self, row: usize) {
        self.current = row.min(self.shown.len().saturating_sub(1));
        self.chosen = self.current_entry().map(|entry| entry.id);
    }

    /// Selects this song, now or as soon as it is there.
    pub fn choose(&mut self, id: EntryId) {
        self.chosen = Some(id);
        let ids = self.shown.iter().map(|place| self.entries[*place].id);
        if let Some(row) = ids.into_iter().position(|other| other == id) {
            self.current = row;
        }
    }

    /// Moves the selection by some songs, up to the ends.
    pub fn move_by(&mut self, by: isize) {
        self.go_to(self.current.saturating_add_signed(by));
    }

    /// The line of the song at this place.
    pub fn line_of(&self, row: usize) -> usize {
        let mut lines = self.lines.iter();
        lines
            .position(|line| *line == Line::Song(row))
            .unwrap_or_default()
    }
}

fn today(clock: &dyn Clock) -> Option<Date> {
    Some(clock.local(clock.unix_time())?.date)
}

/// The day, the hour and the minute when a song was heard.
fn local(entry: &HistoryEntry, clock: &dyn Clock) -> Option<(Date, u8, u8)> {
    let local = clock.local(i64::try_from(entry.heard).ok()?)?;
    let (hour, minute, _) = local.time();
    Some((local.date, hour, minute))
}

/// When a song was heard on its day: "14:32".
pub(super) fn time_of(entry: &HistoryEntry, clock: &dyn Clock) -> String {
    match local(entry, clock) {
        Some((_, hour, minute)) => format!("{hour:02}:{minute:02}"),
        None => String::new(),
    }
}

/// "Today", "Yesterday", "Friday, 26 December", and with the year if it is another one.
fn name_of_day(day: Option<Date>, today: Option<Date>) -> SharedString {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let Some(day) = day else {
        return "Some day".into();
    };
    let age = today.map(|today| today.to_days() - day.to_days());
    match age {
        Some(0) => return "Today".into(),
        Some(1) => return "Yesterday".into(),
        _ => {}
    }
    // A date has a month from 1 to 12.
    let month = MONTHS[usize::from(day.month() - 1) % 12];
    let name = format!("{}, {} {month}", day.weekday(), day.day());
    match today.is_some_and(|today| today.year() == day.year()) {
        true => name.into(),
        false => format!("{name} {}", day.year()).into(),
    }
}

/// What a song was heard from, as far as the history says it.
pub(super) fn heard_from(source: SourceKind) -> &'static str {
    match source {
        SourceKind::SystemAudio => "What I hear",
        SourceKind::AppAudio => "An application",
        SourceKind::Microphone => "Microphone",
        SourceKind::Soundboard => "Soundboard",
        SourceKind::DiscordUserAudio => "A voice",
        SourceKind::Mix => "Mixer",
        // Nothing with a sound.
        _ => "Another source",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_math::FixedClock;
    use deck_songs::{History, Song};
    use std::time::{Duration, UNIX_EPOCH};
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    /// Noon of 28 December 2026.
    const NOW: i64 = 1_798_459_200;
    const HOUR: i64 = 3600;

    fn entries(songs: &[(&str, i64)]) -> Arc<[HistoryEntry]> {
        let mut history = History::in_memory(100);
        for (title, ago) in songs.iter().rev() {
            let time = UNIX_EPOCH + Duration::from_secs((NOW - ago) as u64);
            let (_, saved) = history.add(Song::new(*title, "Artist"), SourceKind::Mix, time);
            saved.unwrap();
        }
        history.entries().into()
    }

    fn list(songs: &[(&str, i64)]) -> List {
        let mut list = List::default();
        list.take(entries(songs), &clock());
        list
    }

    fn clock() -> FixedClock {
        FixedClock::at_unix(NOW, 0)
    }

    fn title(list: &List) -> &str {
        &list.current_entry().unwrap().song.title
    }

    #[test]
    fn songs_are_below_their_days() {
        let songs = [
            ("a", 0),
            ("b", 12 * HOUR),
            ("c", 13 * HOUR),
            ("d", 72 * HOUR),
            ("e", 400 * 24 * HOUR),
        ];
        let list = list(&songs);
        let lines: Vec<_> = (list.lines().iter())
            .map(|line| match line {
                Line::Day(day) => day.to_string(),
                Line::Song(row) => list.entry(*row).unwrap().song.title.clone(),
            })
            .collect();
        assert_eq!(
            lines,
            [
                "Today",
                "a",
                "b",
                "Yesterday",
                "c",
                "Friday, 25 December",
                "d",
                "Sunday, 23 November 2025",
                "e",
            ]
        );
        assert_eq!([0, 2, 4].map(|row| list.line_of(row)), [1, 4, 8]);
        let entry = list.entry(2).unwrap();
        assert_eq!(time_of(entry, &clock()), "23:00");
        // Two hours farther east it was still today.
        assert_eq!(time_of(entry, &FixedClock::at_unix(NOW, 7200)), "01:00");
    }

    #[test]
    fn the_days_get_other_names_at_midnight() {
        let mut list = list(&[("a", 0)]);
        assert!(!list.follow_day(&clock()));
        assert!(list.follow_day(&FixedClock::at_unix(NOW + 24 * HOUR, 0)));
        assert_eq!(list.lines()[0], Line::Day("Yesterday".into()));
    }

    #[test]
    fn the_selection_stays_with_its_song() {
        let mut list = list(&[("b", 1), ("c", 2), ("d", 3)]);
        assert_eq!(title(&list), "b");
        let more = entries(&[("a", 0), ("b", 1), ("c", 2), ("d", 3)]);
        list.take(more.clone(), &clock());
        assert_eq!(title(&list), "a", "nobody chose \"b\"");
        list.move_by(2);
        assert_eq!(title(&list), "c");
        // It is removed, and the next one takes its place.
        let without = |title: &str| -> Arc<[HistoryEntry]> {
            let rest = more.iter().filter(|entry| entry.song.title != title);
            rest.cloned().collect::<Vec<_>>().into()
        };
        let removed = list.current_entry().unwrap().id;
        list.take(without("c"), &clock());
        assert_eq!(title(&list), "d");
        // It comes back.
        list.choose(removed);
        list.take(more.clone(), &clock());
        assert_eq!(title(&list), "c");
        list.move_by(isize::MAX);
        list.take(without("d"), &clock());
        assert_eq!(title(&list), "c", "the last one now");
        list.move_by(isize::MIN);
        assert_eq!(list.current(), 0);
    }

    #[test]
    fn a_search_shows_what_matches() {
        let mut list = list(&[("Blue Boat", 0), ("Red", 1), ("Boat Song", 30 * HOUR)]);
        list.move_by(1);
        list.search("BOAT artist", &clock());
        assert_eq!((list.count(), list.total()), (2, 3));
        assert_eq!(title(&list), "Blue Boat");
        assert_eq!(list.lines().len(), 4);
        list.search("nothing", &clock());
        assert!(list.lines().is_empty() && list.current_entry().is_none());
        list.move_by(1);
        assert!(!list.is_empty() && list.current_entry().is_none());
        list.search("", &clock());
        assert_eq!(title(&list), "Blue Boat");
    }
}
