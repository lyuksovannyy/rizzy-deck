//! What is known about a recognized song.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

/// The most characters kept of a text that a service sent.
const LONGEST_TEXT: usize = 300;
/// A longer address is not kept at all, as half of one leads nowhere.
const LONGEST_ADDRESS: usize = 2000;
/// The same for the id of a song.
const LONGEST_ID: usize = 100;
/// The same for the length of a song, which no real one has.
const LONGEST_SONG: u64 = 24 * 60 * 60 * 1000;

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
    /// The main genre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    /// The record label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_label: Option<String>,
    /// The international number of the recording: 12 letters and digits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    /// Whether it is marked as explicit. False also if nobody said so.
    #[serde(skip_serializing_if = "is_false")]
    pub is_explicit: bool,
    /// Its length in milliseconds; see [`Self::length`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length_ms: Option<u64>,
    /// Where in the song the sound that it was recognized by is, in milliseconds; see
    /// [`Self::place`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place_ms: Option<u64>,
    /// Its pictures.
    #[serde(skip_serializing_if = "Pictures::is_empty")]
    pub pictures: Pictures,
    /// A piece of it to listen to, https only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Its page at the service that recognized it, https only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

/// The addresses of the pictures of a song, https only. Getting one tells its site, by the address,
/// which song was heard.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Pictures {
    /// The cover with 400 x 400 pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    /// The cover with 800 x 800 pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_cover: Option<String>,
    /// The cover in any size, with `{w}` and `{h}` in the address; see [`Self::cover_for`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub any_cover: Option<String>,
    /// The artist.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
}

impl fmt::Debug for Pictures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pictures").finish_non_exhaustive()
    }
}

impl Pictures {
    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The address of the cover for a square of `pixels`: in that size if it can be had, or else the
    /// nearest that is known.
    pub fn cover_for(&self, pixels: u32) -> Option<String> {
        if let Some(any) = &self.any_cover {
            let size = pixels.max(1).to_string();
            let address = any.replace("{w}", &size).replace("{h}", &size);
            // There may be something else to fill in that is not known here.
            if !address.contains(['{', '}']) {
                return Some(address);
            }
        }
        let (small, large) = (self.cover.as_ref(), self.large_cover.as_ref());
        let best = match pixels {
            0..=400 => small.or(large),
            _ => large.or(small),
        };
        best.cloned()
    }

    fn cleaned(self) -> Self {
        let plain = |address: Option<String>| address.filter(|address| is_plain_page(address));
        let has_size = |address: &String| address.contains("{w}") && address.contains("{h}");
        Self {
            cover: plain(self.cover),
            large_cover: plain(self.large_cover),
            any_cover: plain(self.any_cover).filter(has_size),
            artist: plain(self.artist),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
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
        let length = self.length_ms;
        let length = length.filter(|length| (1..=LONGEST_SONG).contains(length));
        let place = self.place_ms;
        let place = place.filter(|place| *place <= length.unwrap_or(LONGEST_SONG));
        Some(Self {
            title,
            artist,
            album: self.album.as_deref().and_then(clean),
            year: self.year.as_deref().and_then(clean),
            ids,
            genre: self.genre.as_deref().and_then(clean),
            record_label: self.record_label.as_deref().and_then(clean),
            isrc: self.isrc.as_deref().and_then(clean_isrc),
            is_explicit: self.is_explicit,
            length_ms: length,
            place_ms: place,
            pictures: self.pictures.cleaned(),
            preview: self.preview.filter(|preview| is_plain_page(preview)),
            page: self.page.filter(|page| is_plain_page(page)),
        })
    }

    /// This song with what only an earlier answer about the same one had. The place in the song belongs to
    /// one recognition, and is not taken over.
    pub(crate) fn completed_with(self, earlier: Self) -> Self {
        let mut ids = earlier.ids;
        ids.extend(self.ids);
        let (new, old) = (self.pictures, earlier.pictures);
        Self {
            title: self.title,
            artist: self.artist,
            album: self.album.or(earlier.album),
            year: self.year.or(earlier.year),
            ids,
            genre: self.genre.or(earlier.genre),
            record_label: self.record_label.or(earlier.record_label),
            isrc: self.isrc.or(earlier.isrc),
            is_explicit: self.is_explicit || earlier.is_explicit,
            length_ms: self.length_ms.or(earlier.length_ms),
            place_ms: self.place_ms,
            pictures: Pictures {
                cover: new.cover.or(old.cover),
                large_cover: new.large_cover.or(old.large_cover),
                any_cover: new.any_cover.or(old.any_cover),
                artist: new.artist.or(old.artist),
            },
            preview: self.preview.or(earlier.preview),
            page: self.page.or(earlier.page),
        }
    }

    /// "Artist - Title", for the clipboard.
    pub fn label(&self) -> String {
        format!("{} - {}", self.artist, self.title)
    }

    /// How long it is.
    pub fn length(&self) -> Option<Duration> {
        self.length_ms.map(Duration::from_millis)
    }

    /// Where in the song the sound that it was recognized by is.
    pub fn place(&self) -> Option<Duration> {
        self.place_ms.map(Duration::from_millis)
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

/// An ISRC as 12 letters and digits: it is also written in groups, as in "QZ-XYZ-26-00001".
fn clean_isrc(isrc: &str) -> Option<String> {
    let isrc = isrc.trim().replace('-', "").to_ascii_uppercase();
    let is_isrc = isrc.len() == 12 && isrc.bytes().all(|b| b.is_ascii_alphanumeric());
    is_isrc.then_some(isrc)
}

pub(crate) fn is_plain_page(page: &str) -> bool {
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
            genre: Some("Rock\n".into()),
            isrc: Some(" qz-xyz-26-00001".into()),
            length_ms: Some(1000),
            place_ms: Some(1001),
            pictures: Pictures {
                cover: Some("http://example.com/a.jpg".into()),
                any_cover: Some("https://example.com/{w}.jpg".into()),
                artist: Some("https://example.com/b.jpg".into()),
                ..Pictures::default()
            },
            preview: Some("file:///etc/passwd".into()),
            ..Song::default()
        };
        let song = song.cleaned().unwrap();
        assert_eq!(song.title, "One Two");
        assert_eq!(song.artist, "é".repeat(300));
        assert_eq!(song.album, None);
        assert_eq!(song.year.as_deref(), Some("1990"));
        assert_eq!(song.ids.keys().collect::<Vec<_>>(), ["apple-music"]);
        assert!(song.page.is_some());
        assert_eq!(song.genre.as_deref(), Some("Rock"));
        assert_eq!(song.isrc.as_deref(), Some("QZXYZ2600001"));
        assert_eq!(song.length(), Some(Duration::from_secs(1)));
        // It cannot be behind the end.
        assert_eq!(song.place(), None);
        assert_eq!((song.pictures.cover, song.preview), (None, None));
        assert_eq!(song.pictures.any_cover, None);
        assert!(song.pictures.artist.is_some());

        let mut song = Song::new("a", "b");
        song.isrc = Some("12345".into());
        (song.length_ms, song.place_ms) = (Some(0), Some(5));
        let song = song.cleaned().unwrap();
        assert_eq!((song.isrc, song.length_ms), (None, None));
        assert_eq!(song.place_ms, Some(5));
    }

    #[test]
    fn the_cover_comes_in_the_size_that_is_needed() {
        let mut pictures = Pictures::default();
        assert!(pictures.is_empty());
        assert_eq!(pictures.cover_for(64), None);
        pictures.large_cover = Some("https://x.org/800".into());
        assert_eq!(pictures.cover_for(64).unwrap(), "https://x.org/800");
        pictures.cover = Some("https://x.org/400".into());
        assert_eq!(pictures.cover_for(400).unwrap(), "https://x.org/400");
        assert_eq!(pictures.cover_for(401).unwrap(), "https://x.org/800");
        pictures.any_cover = Some("https://x.org/{w}x{h}.{f}".into());
        assert_eq!(pictures.cover_for(64).unwrap(), "https://x.org/400");
        pictures.any_cover = Some("https://x.org/{w}x{h}.jpg".into());
        assert_eq!(pictures.cover_for(64).unwrap(), "https://x.org/64x64.jpg");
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
        song.pictures.cover = Some("https://SECRET".into());
        assert_eq!(format!("{song:?}"), "Song { .. }");
        assert_eq!(format!("{:?}", song.pictures), "Pictures { .. }");
        assert_eq!(Song::new("Title", "Artist").label(), "Artist - Title");
    }

    #[test]
    fn case_does_not_make_another_song() {
        assert!(Song::new("ÉTÉ", "x").is_same(&Song::new("été", "X")));
        assert!(!Song::new("a", "b").is_same(&Song::new("b", "a")));
    }
}
