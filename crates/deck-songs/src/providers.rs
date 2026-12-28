//! Music providers: the sites a song can be opened on, and the addresses they make.
//!
//! A provider is a name and an address with a place for the song in it, like a search engine of the
//! palette. The list the user sees, and every change of it, is in [`SongSettings`].
//!
//! [`SongSettings`]: crate::settings::SongSettings

use crate::song::{Song, is_plain_id};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};

/// Everything except the characters that RFC 3986 calls unreserved.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Percent-encodes `text` for any part of an address, exactly as the search engines of the palette
/// do.
pub fn encode(text: &str) -> String {
    utf8_percent_encode(text, COMPONENT).to_string()
}

/// A site that a song can be opened on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MusicProvider {
    /// Identifies it in the settings. A user's provider with the id of a built-in one replaces it.
    pub id: String,
    /// The name shown.
    pub name: String,
    /// The icon, as the palette's `Icon::parse` reads it; see [`Self::icon_name`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The address of the search, with `{query}` for the artist and the title, or with `{artist}`
    /// and `{title}`. `%s` is `{query}` if there is nothing in braces.
    pub url: String,
    /// The address of the page of one song, with `{id}`, for a provider whose ids are in
    /// [`Song::ids`]. The editor does not offer it.
    ///
    /// There is none by [`Song::isrc`]: no page of a built-in provider is known that leads to a song
    /// by it, and a search for it finds nothing where the site has another release of the song.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub song_url: Option<String>,
}

/// What is wrong with a provider. As a sentence, it is the text to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// It has no name.
    #[error("a provider needs a name")]
    Unnamed,
    /// Another provider has the name.
    #[error("there already is a provider named \"{0}\"")]
    NameTaken(String),
    /// The address has no place for the song.
    #[error("say where the song goes: put {{query}} in the address")]
    NoPlaceholder,
    /// Something else is in braces.
    #[error("{{{0}}} is not known. Use {{query}}, {{artist}} or {{title}}.")]
    UnknownPlaceholder(String),
    /// The address is not a web address.
    #[error("the address must start with https:// or http://")]
    NotWeb,
    /// The song would decide which site is opened.
    #[error("the site must be fixed; {{query}} can only come after it")]
    PlaceholderInSite,
    /// There is no valid host in the address.
    #[error("the address needs a site, such as example.com")]
    NoSite,
    /// The address has a space or a control character.
    #[error("the address cannot contain spaces")]
    Space,
    /// The address of one song is not a web address with a place for the id. Only somebody who edits
    /// the settings file can get this.
    #[error("the address of a single song must be a web address with {{id}} in it")]
    SongAddress,
}

/// Where an entry of the list comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Built in. It can be switched off, but not removed.
    BuiltIn,
    /// Built in, and changed by the user. It can be reset.
    Changed,
    /// The user's own. It can be removed.
    Own,
}

/// An entry of the list of providers, as the editor shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The provider.
    pub provider: MusicProvider,
    /// Where it comes from.
    pub origin: Origin,
    /// Whether it is switched on.
    pub is_on: bool,
    /// Why it cannot be used, although it may be on.
    pub problem: Option<ProviderError>,
}

impl Listed {
    /// Whether songs can be opened with it.
    pub fn is_usable(&self) -> bool {
        self.is_on && self.problem.is_none()
    }
}

/// A piece of an address with places in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part<'a> {
    Text(&'a str),
    /// What is in braces.
    Place(&'a str),
}

/// Splits an address at its places.
fn parts(template: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut rest = template;
    while let Some(end) = rest.find('}') {
        // Of "{{query}" the last brace counts.
        let Some(start) = rest[..end].rfind('{') else {
            parts.push(Part::Text(&rest[..=end]));
            rest = &rest[end + 1..];
            continue;
        };
        parts.push(Part::Text(&rest[..start]));
        parts.push(Part::Place(&rest[start + 1..end]));
        rest = &rest[end + 1..];
    }
    parts.push(Part::Text(rest));
    if parts.iter().any(|part| matches!(part, Part::Place(_))) {
        return parts;
    }
    let mut parts = Vec::new();
    for (index, text) in template.split("%s").enumerate() {
        if index > 0 {
            parts.push(Part::Place("query"));
        }
        parts.push(Part::Text(text));
    }
    parts
}

/// Puts values into an address, in one pass: a title with "{artist}" in it stays as it is.
///
/// In a path, a slash of a value becomes a space. Several sites answer "not found" to `%2F` there,
/// and find AC/DC as "AC DC". Behind a `?` it stays.
fn fill<'a>(template: &'a str, value: impl Fn(&'a str) -> String) -> String {
    let mut address = String::new();
    let mut is_in_query = false;
    for part in parts(template) {
        match part {
            Part::Text(text) => {
                address.push_str(text);
                for c in text.chars() {
                    match c {
                        '?' => is_in_query = true,
                        // Some sites have a path of their own behind it.
                        '#' => is_in_query = false,
                        _ => {}
                    }
                }
            }
            Part::Place(name) if is_in_query => address.push_str(&encode(&value(name))),
            Part::Place(name) => {
                let value = value(name).replace(['/', '\\'], " ");
                address.push_str(&encode(&one_spaced(&value)));
            }
        }
    }
    address
}

fn one_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Checks that an address leads to a fixed site on the web.
fn check_site(template: &str) -> Result<(), ProviderError> {
    if template.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(ProviderError::Space);
    }
    let after = |scheme: &str| {
        let start = template.get(..scheme.len())?;
        (start.eq_ignore_ascii_case(scheme)).then(|| &template[scheme.len()..])
    };
    let rest = after("https://").or_else(|| after("http://"));
    let rest = rest.ok_or(ProviderError::NotWeb)?;
    // Browsers take a backslash for a slash.
    let site = rest.split(['/', '\\', '?', '#']).next().unwrap_or(rest);
    if site.contains(['{', '}']) || site.contains("%s") {
        return Err(ProviderError::PlaceholderInSite);
    }
    let host = site.rsplit_once('@').map_or(site, |(_, host)| host);
    let (host, port) = match host.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port),
        _ => (host, ""),
    };
    let is_port = port.is_empty() || port.parse::<u16>().is_ok();
    let literal = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    let is_host = match literal {
        Some(address) => address.parse::<std::net::Ipv6Addr>().is_ok(),
        None => {
            host.starts_with(char::is_alphanumeric)
                && host
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_'))
        }
    };
    if is_port && is_host {
        Ok(())
    } else {
        Err(ProviderError::NoSite)
    }
}

/// The title without "(feat. …)", "[ft. …]" and "(featuring …)", with which searches find less.
fn without_guests(title: &str) -> String {
    let mut rest = title;
    let mut kept = String::new();
    while let Some(start) = rest.find(['(', '[']) {
        let (before, inside) = rest.split_at(start);
        kept.push_str(before);
        let end = names_guests(&inside[1..])
            .then(|| closing(inside))
            .flatten();
        match end {
            Some(end) => rest = &inside[end + 1..],
            None => {
                kept.push_str(&inside[..1]);
                rest = &inside[1..];
            }
        }
    }
    kept.push_str(rest);
    let kept = one_spaced(&kept);
    if kept.is_empty() {
        title.to_owned()
    } else {
        kept
    }
}

/// Whether the text in a bracket starts with "feat", "ft" or "featuring", with or without a dot.
fn names_guests(inside: &str) -> bool {
    let Some((word, _)) = inside.trim_start().split_once(char::is_whitespace) else {
        return false;
    };
    let word = word.strip_suffix('.').unwrap_or(word);
    let words = ["feat", "ft", "featuring"];
    words.iter().any(|known| word.eq_ignore_ascii_case(known))
}

/// Where the bracket closes that `text` starts with.
fn closing(text: &str) -> Option<usize> {
    let mut open = 0;
    for (index, c) in text.char_indices() {
        match c {
            '(' | '[' => open += 1,
            ')' | ']' => open -= 1,
            _ => {}
        }
        if open == 0 {
            return Some(index);
        }
    }
    None
}

impl MusicProvider {
    /// A provider with a search only. An empty id gets one when it is
    /// [put into the settings](crate::SongSettings::put).
    pub fn new(id: impl Into<String>, name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            url: url.into(),
            ..Self::default()
        }
    }

    /// Checks the name and the addresses. Whether the name is free, only
    /// [`SongSettings::put`](crate::SongSettings::put) can tell.
    pub fn check(&self) -> Result<(), ProviderError> {
        if self.name.trim().is_empty() {
            return Err(ProviderError::Unnamed);
        }
        let parts = parts(&self.url);
        let mut places = parts.iter().filter_map(|part| match part {
            Part::Place(name) => Some(*name),
            Part::Text(_) => None,
        });
        if let Some(unknown) = places
            .clone()
            .find(|name| !matches!(*name, "query" | "artist" | "title"))
        {
            return Err(ProviderError::UnknownPlaceholder(unknown.to_owned()));
        }
        if places.next().is_none() {
            return Err(ProviderError::NoPlaceholder);
        }
        check_site(&self.url)?;
        if let Some(song_url) = &self.song_url {
            let is_place = |part: &Part| !matches!(part, Part::Text(_) | Part::Place("id"));
            let parts = self::parts(song_url);
            let has_id = parts.contains(&Part::Place("id"));
            if !has_id || parts.iter().any(is_place) || check_site(song_url).is_err() {
                return Err(ProviderError::SongAddress);
            }
        }
        Ok(())
    }

    /// The address to open for a song: its own page, if its id at this provider is known, or else
    /// the search for it.
    ///
    /// Only for a provider that passes [`Self::check`].
    pub fn link(&self, song: &Song) -> String {
        let id = song.ids.get(&self.id).filter(|id| is_plain_id(id));
        match (&self.song_url, id) {
            (Some(url), Some(id)) => fill(url, |_| id.clone()),
            _ => self.search_link(song),
        }
    }

    /// The address of the search for a song.
    pub fn search_link(&self, song: &Song) -> String {
        fill(&self.url, |place| match place {
            "artist" => song.artist.clone(),
            "title" => without_guests(&song.title),
            _ => {
                let title = without_guests(&song.title);
                format!("{} {title}", song.artist).trim().to_owned()
            }
        })
    }

    /// The icon, or a note.
    pub fn icon_name(&self) -> &str {
        let icon = self.icon.as_deref().map(str::trim);
        icon.filter(|icon| !icon.is_empty()).unwrap_or("music")
    }

    /// The id of the built-in provider whose mark stands for this one. `None` for the user's own providers,
    /// and for a built-in one that the user gave another icon or another site.
    pub fn mark(&self) -> Option<&'static str> {
        let known = BUILT_IN.iter().find(|known| known.0 == self.id)?;
        let is_same = self.icon_name() == known.3 && site(&self.url) == site(known.2);
        is_same.then_some(known.0)
    }
}

/// The part of an address that says where it leads, such as `https://example.com`.
fn site(url: &str) -> &str {
    let end = url.match_indices('/').nth(2);
    end.map_or(url, |(end, _)| &url[..end])
}

/// A built-in provider: id, name, address of the search, icon, and whether it is on.
type BuiltIn = (&'static str, &'static str, &'static str, &'static str, bool);

/// The built-in providers, in their order. The settings never hold them, so a new or corrected one
/// arrives with an update of the program.
///
/// Nobody has seen the results of TIDAL, Bandcamp and Amazon Music in a browser yet, so they are off.
const BUILT_IN: [BuiltIn; 11] = [
    (
        "spotify",
        "Spotify",
        "https://open.spotify.com/search/{query}",
        "circle-play",
        true,
    ),
    (
        "soundcloud",
        "SoundCloud",
        "https://soundcloud.com/search?q={query}",
        "cloud",
        true,
    ),
    (
        "youtube-music",
        "YouTube Music",
        "https://music.youtube.com/search?q={query}",
        "music-2",
        true,
    ),
    (
        "youtube",
        "YouTube",
        "https://www.youtube.com/results?search_query={query}",
        "square-play",
        true,
    ),
    (
        "apple-music",
        "Apple Music",
        "https://music.apple.com/search?term={query}",
        "apple",
        true,
    ),
    (
        "deezer",
        "Deezer",
        "https://www.deezer.com/search/{query}",
        "audio-lines",
        true,
    ),
    (
        "tidal",
        "TIDAL",
        "https://tidal.com/search?q={query}",
        "audio-waveform",
        false,
    ),
    (
        "bandcamp",
        "Bandcamp",
        "https://bandcamp.com/search?q={query}",
        "disc-album",
        false,
    ),
    (
        "amazon-music",
        "Amazon Music",
        "https://music.amazon.com/search/{query}",
        "shopping-bag",
        false,
    ),
    (
        "yandex-music",
        "Yandex Music",
        "https://music.yandex.com/search?text={query}",
        "list-music",
        false,
    ),
    (
        "genius",
        "Genius (lyrics)",
        "https://genius.com/search?q={query}",
        "mic-vocal",
        false,
    ),
];

/// The built-in providers, in their order.
pub fn built_in() -> Vec<MusicProvider> {
    let provider = |(id, name, url, icon, _): BuiltIn| MusicProvider {
        icon: Some(icon.to_owned()),
        song_url: (id == "apple-music").then(|| "https://music.apple.com/song/{id}".to_owned()),
        ..MusicProvider::new(id, name, url)
    };
    BUILT_IN.into_iter().map(provider).collect()
}

/// Whether a provider is on as long as the user did not switch it: the user's own ones are.
pub fn is_on_at_first(id: &str) -> bool {
    let known = BUILT_IN.iter().find(|provider| provider.0 == id);
    known.is_none_or(|provider| provider.4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_built_in_provider_has_a_mark() {
        for provider in built_in() {
            assert_eq!(provider.mark(), Some(provider.id.as_str()));
        }
        let spotify = built_in().remove(0);
        let changed = |change: fn(&mut MusicProvider)| {
            let mut provider = spotify.clone();
            change(&mut provider);
            provider.mark()
        };
        let other_search =
            |it: &mut MusicProvider| it.url = "https://open.spotify.com/x/{query}".into();
        assert_eq!(changed(other_search), Some("spotify"));
        assert_eq!(changed(|it| it.icon = Some("radio".into())), None);
        assert_eq!(
            changed(|it| it.url = "https://example.com/{query}".into()),
            None
        );
        assert_eq!(changed(|it| it.id = "own-spotify".into()), None);
    }
    use deck_core::text::sentence;

    fn built(id: &str) -> MusicProvider {
        built_in().into_iter().find(|p| p.id == id).unwrap()
    }

    fn search(url: &str, title: &str, artist: &str) -> String {
        MusicProvider::new("x", "X", url).search_link(&Song::new(title, artist))
    }

    #[test]
    fn the_built_in_providers_are_sound() {
        let all = built_in();
        for (index, provider) in all.iter().enumerate() {
            assert_eq!(provider.check(), Ok(()), "{}", provider.id);
            assert!(provider.url.starts_with("https://"));
            for other in &all[..index] {
                assert!(other.id != provider.id && other.name != provider.name);
            }
        }
        let on: Vec<_> = all.iter().filter(|p| is_on_at_first(&p.id)).collect();
        let on: Vec<_> = on.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            on,
            [
                "Spotify",
                "SoundCloud",
                "YouTube Music",
                "YouTube",
                "Apple Music",
                "Deezer"
            ]
        );
        assert_eq!(all.len(), 11);
        assert!(is_on_at_first("my-radio"));
    }

    #[test]
    fn a_slash_is_a_space_in_a_path_only() {
        let song = Song::new("Thunderstruck", "AC/DC");
        assert_eq!(
            built("deezer").link(&song),
            "https://www.deezer.com/search/AC%20DC%20Thunderstruck"
        );
        assert_eq!(
            built("soundcloud").link(&song),
            "https://soundcloud.com/search?q=AC%2FDC%20Thunderstruck"
        );
        let at = |url| search(url, "a / b\\c", "x");
        assert_eq!(at("https://x.org/{title}"), "https://x.org/a%20b%20c");
        assert_eq!(
            at("https://x.org/?q={title}"),
            "https://x.org/?q=a%20%2F%20b%5Cc"
        );
        // A path behind a "#".
        assert_eq!(
            at("https://x.org/?a=1#/find/{title}"),
            "https://x.org/?a=1#/find/a%20b%20c"
        );
        assert_eq!(
            at("https://x.org/#/find?q={title}"),
            "https://x.org/#/find?q=a%20%2F%20b%5Cc"
        );
    }

    #[test]
    fn values_are_encoded_and_filled_once() {
        assert_eq!(
            search("https://x.org/?q={query}", "a&b #1 100% \"c\"", "Ц"),
            "https://x.org/?q=%D0%A6%20a%26b%20%231%20100%25%20%22c%22"
        );
        assert_eq!(
            search("https://x.org/?q={query}", "夜", "Y"),
            "https://x.org/?q=Y%20%E5%A4%9C"
        );
        assert_eq!(
            search(
                "https://x.org/{title}?by={artist}",
                "{artist} %s",
                "{title}"
            ),
            "https://x.org/%7Bartist%7D%20%25s?by=%7Btitle%7D"
        );
        assert_eq!(encode("a-b_c.d~e+é"), "a-b_c.d~e%2B%C3%A9");
    }

    #[test]
    fn a_percent_s_counts_only_without_braces() {
        assert_eq!(search("https://x.org/%s", "b", "a"), "https://x.org/a%20b");
        assert_eq!(
            search("https://x.org/%s/{title}", "b", "a"),
            "https://x.org/%s/b"
        );
    }

    #[test]
    fn guests_are_cut_from_the_search_only() {
        for (title, expected) in [
            ("Song (feat. Guest)", "Song"),
            ("Song [ft. Guest] (Remix)", "Song (Remix)"),
            ("Song (Featuring A & B (of C)) Live", "Song Live"),
            ("Song (FT Guest)", "Song"),
            ("Song (Feature Presentation)", "Song (Feature Presentation)"),
            ("Song (feat. Guest", "Song (feat. Guest"),
            ("(feat. Guest)", "(feat. Guest)"),
            ("Ça (été) (feat. É)", "Ça (été)"),
            ("Defeat. Again", "Defeat. Again"),
            ("Song (feat.)", "Song (feat.)"),
        ] {
            assert_eq!(without_guests(title), expected);
        }
        let song = Song::new("Song (feat. Guest)", "A");
        assert_eq!(
            built("youtube").link(&song),
            "https://www.youtube.com/results?search_query=A%20Song"
        );
        assert_eq!(song.label(), "A - Song (feat. Guest)");
    }

    #[test]
    fn a_known_id_opens_the_song_itself() {
        let mut song = Song::new("T", "A");
        let id = |song: &mut Song, id: &str| song.ids.insert("apple-music".into(), id.into());
        id(&mut song, "1440");
        let apple = built("apple-music");
        assert_eq!(apple.link(&song), "https://music.apple.com/song/1440");
        assert_eq!(
            apple.search_link(&song),
            "https://music.apple.com/search?term=A%20T"
        );
        assert_eq!(
            built("spotify").link(&song),
            "https://open.spotify.com/search/A%20T"
        );
        id(&mut song, "..");
        assert_eq!(apple.link(&song), apple.search_link(&song));
    }

    #[test]
    fn broken_providers_are_told_what_is_wrong() {
        let text = |name: &str, url: &str| {
            let error = MusicProvider::new("x", name, url).check().unwrap_err();
            sentence(&error.to_string())
        };
        assert_eq!(
            text(" ", "https://x.org/{query}"),
            "A provider needs a name."
        );
        assert_eq!(
            text("X", "https://x.org/"),
            "Say where the song goes: put {query} in the address."
        );
        assert_eq!(
            text("X", "https://x.org/{song}"),
            "{song} is not known. Use {query}, {artist} or {title}."
        );
        let not_web = "The address must start with https:// or http://.";
        for url in ["x.org/{query}", "file:///{query}", "{query}", "é://{query}"] {
            assert_eq!(text("X", url), not_web, "{url}");
        }
        let fixed = "The site must be fixed; {query} can only come after it.";
        for url in [
            "https://{query}.org/",
            "https://x.org{query}",
            "https://%s/",
            "https://{artist}@x.org/{title}",
        ] {
            assert_eq!(text("X", url), fixed, "{url}");
        }
        for url in [
            "https:///{query}",
            "https://?q={query}",
            "https://x.org:port/{query}",
            "https://x%41.org/{query}",
            "https://[x]/{query}",
        ] {
            assert_eq!(
                text("X", url),
                "The address needs a site, such as example.com."
            );
        }
        assert_eq!(
            text("X", "https://x.org/a b?q={query}"),
            "The address cannot contain spaces."
        );
        let taken = ProviderError::NameTaken("X".into()).to_string();
        assert_eq!(sentence(&taken), "There already is a provider named \"X\".");
    }

    #[test]
    fn unusual_addresses_are_fine() {
        for url in [
            "HTTPS://x.org/{query}",
            "http://localhost:8080/%s",
            "https://[::1]:80/?q={title}",
            "https://müsik.example/{artist}/{title}",
            "https://me:pass@x.org/{query}",
            "https://x.org/{{query}}",
        ] {
            assert_eq!(MusicProvider::new("x", "X", url).check(), Ok(()), "{url}");
        }
        assert_eq!(
            search("https://x.org/{{query}}", "b", "a"),
            "https://x.org/{a%20b}"
        );
        let mut provider = MusicProvider::new("x", "X", "https://x.org/{query}");
        for url in ["https://x.org/", "https://x.org/{id}/{query}", "x/{id}"] {
            provider.song_url = Some(url.into());
            assert_eq!(provider.check(), Err(ProviderError::SongAddress), "{url}");
        }
    }
}
