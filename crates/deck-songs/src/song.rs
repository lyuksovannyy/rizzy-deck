//! What is known about a recognized song.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// The most characters kept of a text that a service sent.
const LONGEST_TEXT: usize = 300;
/// A longer address is not kept at all, as half of one leads nowhere.
const LONGEST_ADDRESS: usize = 2000;
/// The same for the id of a song.
const LONGEST_ID: usize = 100;

/// A recognized song. Only the title and the artist are always known.
///
/// `Debug` says nothing about it, so that it cannot get into the log.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Song {
    /// The title, as the service writes it.
    pub title: String,
    /// The artist or artists.
    pub artist: String,
    /// The album.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// The year it came out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    /// Its ids at music providers, by the [id](crate::MusicProvider::id) of the provider, such as
    /// "apple-music".
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub ids: BTreeMap<String, String>,
    /// Its page at the service that recognized it, https only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

impl fmt::Debug for Song {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Song").finish_non_exhaustive()
    }
}

impl Song {
    /// A song of which nothing else is known.
    pub fn new(title: impl Into<String>, artist: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            artist: artist.into(),
            ..Self::default()
        }
    }

    /// Makes what a service sent fit to be shown, stored and opened: texts are cut at 300 characters
    /// and lose control characters, and addresses and ids that are not plain ones are dropped. `None`
    /// without a title or an artist.
    pub fn cleaned(self) -> Option<Self> {
        let title = clean(&self.title)?;
        let artist = clean(&self.artist)?;
        let mut ids = self.ids;
        ids.retain(|_, id| is_plain_id(id));
        Some(Self {
            title,
            artist,
            album: self.album.as_deref().and_then(clean),
            year: self.year.as_deref().and_then(clean),
            ids,
            page: self.page.filter(|page| is_plain_page(page)),
        })
    }

    /// "Artist - Title", for the clipboard.
    pub fn label(&self) -> String {
        format!("{} - {}", self.artist, self.title)
    }

    /// Whether both are the same song: the same title and artist, in any case.
    pub fn is_same(&self, other: &Self) -> bool {
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        same(&self.title, &other.title) && same(&self.artist, &other.artist)
    }
}

/// Characters that reorder the text after them, with which a title could change how the line it is
/// shown in reads.
fn is_reordering(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn clean(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| !is_reordering(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = text.chars().take(LONGEST_TEXT).collect();
    let cut = cut.trim_end();
    (!cut.is_empty()).then(|| cut.to_owned())
}

/// Whether an id can stand in an address without changing where that leads.
pub(crate) fn is_plain_id(id: &str) -> bool {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    (1..=LONGEST_ID).contains(&id.len()) && id.bytes().all(is_plain)
}

fn is_plain_page(page: &str) -> bool {
    let site = page.strip_prefix("https://");
    site.is_some_and(|site| site.starts_with(|c: char| c.is_ascii_alphanumeric()))
        && page.len() <= LONGEST_ADDRESS
        && page.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_service_sends_is_cleaned() {
        let song = Song {
            title: " One\n\u{202e}Two\0 ".into(),
            artist: "é".repeat(400),
            album: Some(" \t".into()),
            year: Some("1990".into()),
            ids: BTreeMap::from([
                ("apple-music".into(), "123".into()),
                ("other".into(), "../../x".into()),
                ("empty".into(), String::new()),
            ]),
            page: Some("https://example.com/track/1?a=b".into()),
        };
        let song = song.cleaned().unwrap();
        assert_eq!(song.title, "One Two");
        assert_eq!(song.artist, "é".repeat(300));
        assert_eq!(song.album, None);
        assert_eq!(song.year.as_deref(), Some("1990"));
        assert_eq!(song.ids.keys().collect::<Vec<_>>(), ["apple-music"]);
        assert!(song.page.is_some());
    }

    #[test]
    fn only_plain_https_pages_are_kept() {
        let long = format!("https://example.com/{}", "x".repeat(2000));
        for page in [
            "http://example.com/",
            "javascript:alert(1)",
            "https://",
            "https:///x",
            "https://example.com/a b",
            "https://example.com/\n",
            &long,
        ] {
            let mut song = Song::new("a", "b");
            song.page = Some(page.into());
            assert_eq!(song.cleaned().unwrap().page, None, "{page}");
        }
    }

    #[test]
    fn a_song_needs_a_title_and_an_artist() {
        assert!(Song::new("\u{7}", "b").cleaned().is_none());
        assert!(Song::new("a", "").cleaned().is_none());
        assert!(Song::new("a", "b").cleaned().is_some());
    }

    #[test]
    fn debug_output_has_no_title() {
        let mut song = Song::new("SECRET", "SECRET");
        song.page = Some("https://SECRET".into());
        assert_eq!(format!("{song:?}"), "Song { .. }");
        assert_eq!(Song::new("Title", "Artist").label(), "Artist - Title");
    }

    #[test]
    fn case_does_not_make_another_song() {
        assert!(Song::new("ÉTÉ", "x").is_same(&Song::new("été", "X")));
        assert!(!Song::new("a", "b").is_same(&Song::new("b", "a")));
    }
}
