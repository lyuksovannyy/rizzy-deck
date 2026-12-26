//! What is on a clipboard: the same thing in several formats.
//!
//! Formats are named by MIME type on every OS, and text formats have one
//! canonical name, however the application spelled it. The backends translate.

use crate::role::Role;
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Plain text, always UTF-8.
pub const TEXT: &str = "text/plain;charset=utf-8";
/// Formatted text as HTML.
pub const HTML: &str = "text/html";
/// Formatted text as RTF.
pub const RTF: &str = "text/rtf";
/// Files, as one URI per line.
pub const URIS: &str = "text/uri-list";
/// An image, in the format that everything reads.
pub const PNG: &str = "image/png";

/// The mark of a secret, as KDE's and most other password managers on Linux set it.
pub const KDE_SECRET: &str = "x-kde-passwordManagerHint";

/// Files the way GNOME's file manager wants them: "copy" or "cut", then the URIs.
const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// Whether KDE's file manager cut the files ("1") or copied them.
const KDE_CUT: &str = "application/x-kde-cutselection";

/// How applications spell [`TEXT`], the best first.
const TEXT_NAMES: [&str; 7] = [
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "text/plain; charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// How applications spell [`RTF`].
const RTF_NAMES: [&str; 3] = ["text/rtf", "application/rtf", "text/richtext"];

/// Images that are kept, the best first. An application often offers the same image in twenty
/// formats that it converts on demand; one is enough.
const IMAGES: [&str; 7] = [
    PNG,
    "image/webp",
    "image/jpeg",
    "image/gif",
    "image/tiff",
    "image/bmp",
    "image/svg+xml",
];

/// Formats of single applications that make their own copies paste better, such as a table or the
/// objects of a web app. They are kept next to the text.
const EXTRAS: [&str; 8] = [
    "text/markdown",
    "text/csv",
    "application/json",
    "text/x-moz-url",
    "text/_moz_htmlcontext",
    "text/_moz_htmlinfo",
    "chromium/x-web-custom-data",
    "org.chromium.web-custom-data",
];

/// More than this is not kept of any one of the [`EXTRAS`].
const MAX_EXTRA: usize = 256 * 1024;

/// One format of a [`Content`].
#[derive(Clone, PartialEq, Eq)]
pub struct Format {
    /// The MIME type.
    pub mime: String,
    /// The data.
    pub data: Arc<[u8]>,
}

// Content never reaches a log, not even by accident.
impl std::fmt::Debug for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({} bytes)", self.mime, self.data.len())
    }
}

/// The same thing in one or more formats, the best first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    formats: Vec<Format>,
}

impl Content {
    /// Nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Plain text.
    pub fn text(text: impl Into<String>) -> Self {
        Self::new().with(TEXT, text.into().into_bytes())
    }

    /// Adds a format, or replaces it.
    pub fn with(mut self, mime: impl Into<String>, data: impl Into<Arc<[u8]>>) -> Self {
        self.set(mime, data);
        self
    }

    /// Adds a format, or replaces it.
    pub fn set(&mut self, mime: impl Into<String>, data: impl Into<Arc<[u8]>>) {
        let (mime, data) = (mime.into(), data.into());
        match self.formats.iter_mut().find(|format| format.mime == mime) {
            Some(format) => format.data = data,
            None => self.formats.push(Format { mime, data }),
        }
    }

    /// Takes a format out.
    pub fn remove(&mut self, mime: &str) {
        self.formats.retain(|format| format.mime != mime);
    }

    /// Whether there is nothing.
    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    /// Every format.
    pub fn formats(&self) -> &[Format] {
        &self.formats
    }

    /// The data of a format.
    pub fn get(&self, mime: &str) -> Option<&Arc<[u8]>> {
        let format = self.formats.iter().find(|format| format.mime == mime)?;
        Some(&format.data)
    }

    /// The plain text.
    pub fn plain_text(&self) -> Option<String> {
        self.get(TEXT).map(|data| decode_text(data))
    }

    /// The image, and its type.
    pub fn image(&self) -> Option<&Format> {
        self.formats
            .iter()
            .find(|format| format.mime.starts_with("image/"))
    }

    /// The files, if every URI is one of a local file.
    pub fn files(&self) -> Option<Vec<PathBuf>> {
        files_of(&decode_text(self.get(URIS)?))
    }

    /// How much there is, in bytes.
    pub fn size(&self) -> usize {
        self.formats.iter().map(|format| format.data.len()).sum()
    }

    /// Without the formats that are not content, such as notes to clipboard managers; see [`Role`].
    pub fn without_notes(mut self) -> Self {
        (self.formats).retain(|format| Role::of(&format.mime) == Role::Content);
        self
    }

    /// The formats to give to applications on Linux, under every name that they ask for. A name that
    /// is there already keeps its data. Notes about the offer that this was read from are left out.
    pub fn offered(&self) -> Content {
        let mut offered = self.clone().without_notes();
        let is_cut = self.get(KDE_CUT).is_some_and(|data| **data == *b"1");
        let mut add = |name: &str, data: Arc<[u8]>| {
            if offered.get(name).is_none() {
                offered.set(name, data);
            }
        };
        for Format { mime, data } in &self.formats {
            match mime.as_str() {
                TEXT => TEXT_NAMES.iter().for_each(|name| add(name, data.clone())),
                RTF => RTF_NAMES.iter().for_each(|name| add(name, data.clone())),
                URIS => {
                    let uris = decode_text(data);
                    let lines: Vec<&str> = uri_lines(&uris).collect();
                    let gnome = format!(
                        "{}\n{}",
                        if is_cut { "cut" } else { "copy" },
                        lines.join("\n")
                    );
                    add(GNOME_FILES, gnome.into_bytes().into());
                }
                _ => {}
            }
        }
        offered
    }
}

impl From<String> for Content {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}

impl From<&str> for Content {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

/// Text as applications hand it over: UTF-8, sometimes with a zero at the end.
pub fn decode_text(data: &[u8]) -> String {
    let end = data
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |i| i + 1);
    String::from_utf8_lossy(&data[..end]).into_owned()
}

/// The text of HTML that came without one. It is for the list, the search and pasting as plain text,
/// so blocks become lines and everything else about the layout is lost.
pub(crate) fn text_of_html(html: &str) -> String {
    let mut text = String::new();
    let mut hidden = false;
    let mut rest = html;
    loop {
        let (shown, tag) = rest.split_once('<').unwrap_or((rest, ""));
        if !hidden {
            for c in shown.chars() {
                let c = if c.is_whitespace() { ' ' } else { c };
                if c != ' ' || !text.ends_with([' ', '\n']) {
                    text.push(c);
                }
            }
        }
        if tag.is_empty() {
            break;
        }
        let (tag, after) = tag.split_once('>').unwrap_or((tag, ""));
        rest = after;
        let name: String = (tag.trim_start_matches('/').chars())
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        match name.to_ascii_lowercase().as_str() {
            "style" | "script" | "head" => hidden = !tag.starts_with('/'),
            "br" | "p" | "div" | "li" | "tr" | "ul" | "ol" | "table" | "pre" | "blockquote"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                if !text.ends_with('\n') =>
            {
                text.push('\n');
            }
            _ => {}
        }
    }
    // The ampersand last, or "&amp;lt;" would become "<".
    let entities = [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ];
    let text = entities
        .iter()
        .fold(text, |text, (entity, c)| text.replace(entity, c));
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines.join("\n").trim().to_owned()
}

fn uri_lines(list: &str) -> impl Iterator<Item = &str> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// The files of a list of URIs, or `None` if one of them is something else.
fn files_of(list: &str) -> Option<Vec<PathBuf>> {
    let files: Option<Vec<_>> = uri_lines(list).map(path_of).collect();
    files.filter(|files| !files.is_empty())
}

fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // A host is allowed, and it is this computer.
    let path = &rest[rest.find('/')?..];
    let bytes: Vec<u8> = percent_decode_str(path).collect();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        Some(std::ffi::OsString::from_vec(bytes).into())
    }
    #[cfg(not(unix))]
    {
        let path = String::from_utf8(bytes).ok()?;
        // "/C:/Users" is "C:\Users".
        let path = path.strip_prefix('/').unwrap_or(&path);
        Some(path.replace('/', "\\").into())
    }
}

/// A list of URIs for these files.
pub fn uris_of<P: AsRef<Path>>(files: &[P]) -> String {
    const ESCAPED: &AsciiSet = &CONTROLS
        .add(b' ')
        .add(b'"')
        .add(b'#')
        .add(b'%')
        .add(b'<')
        .add(b'>')
        .add(b'?')
        .add(b'[')
        .add(b'\\')
        .add(b']')
        .add(b'^')
        .add(b'`')
        .add(b'{')
        .add(b'|')
        .add(b'}');
    let mut list = String::new();
    for file in files {
        let file = file.as_ref();
        list.push_str("file://");
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let bytes = file.as_os_str().as_bytes();
            list.extend(percent_encoding::percent_encode(bytes, ESCAPED));
        }
        #[cfg(not(unix))]
        {
            list.push('/');
            let path = file.to_string_lossy().replace('\\', "/");
            list.extend(percent_encoding::utf8_percent_encode(&path, ESCAPED));
        }
        list.push_str("\r\n");
    }
    list
}

/// Whether nothing is lost without the format `missing`, because `content` has the same thing in
/// another one.
pub(crate) fn is_spare(missing: &str, content: &Content) -> bool {
    let missing = missing.to_ascii_lowercase();
    let is_text = |name: &str| {
        name.starts_with("text/plain")
            || name == "compound_text"
            || (TEXT_NAMES.iter()).any(|known| known.eq_ignore_ascii_case(name))
    };
    let is_rtf = |name: &str| RTF_NAMES.contains(&name);
    // Applications convert an image into every format they know when somebody asks.
    let is_image = |name: &str| {
        let others = ["application/x-qt-image", "pixmap", "bitmap"];
        (name.starts_with("image/") && name != "image/svg+xml") || others.contains(&name)
    };
    let has = |is_it: &dyn Fn(&str) -> bool| {
        let mut formats = content.formats.iter();
        formats.any(|format| is_it(&format.mime.to_ascii_lowercase()))
    };
    [&is_text as &dyn Fn(&str) -> bool, &is_rtf, &is_image]
        .into_iter()
        .any(|is_it| is_it(&missing) && has(is_it))
}

/// What to read of an offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    /// The type to ask for, spelled as the application did.
    pub offered: String,
    /// The type to keep it as.
    pub mime: String,
    /// More than this many bytes are too many.
    pub limit: usize,
    /// Without it the rest is no use.
    pub essential: bool,
}

/// Which kinds of content are kept, and how much of each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keep {
    /// Plain text, links and colors.
    pub text: bool,
    /// The formatted form next to the plain one.
    pub formatted: bool,
    /// Images.
    pub images: bool,
    /// Lists of files.
    pub files: bool,
    /// The largest text, in bytes, plain or formatted.
    pub max_text: usize,
    /// The largest image, in bytes.
    pub max_image: usize,
}

impl Default for Keep {
    fn default() -> Self {
        Self {
            text: true,
            formatted: true,
            images: true,
            files: true,
            max_text: 1024 * 1024,
            max_image: 20 * 1024 * 1024,
        }
    }
}

/// Chooses what to read of the types an application offers. Nothing means that no kind in it is
/// kept.
///
/// An application that offers text *and* an image, as spreadsheets do, is asked for the text only:
/// it would have to draw the image for this, and the text is what was meant.
pub fn choose(offered: &[String], keep: &Keep) -> Vec<Want> {
    let find = |names: &[&str]| {
        names.iter().find_map(|name| {
            offered
                .iter()
                .find(|offer| offer.eq_ignore_ascii_case(name))
        })
    };
    let want = |offered: &String, mime: &str, limit, essential| Want {
        offered: offered.clone(),
        mime: mime.to_owned(),
        limit,
        essential,
    };
    let files = find(&[URIS]);
    let text = find(&TEXT_NAMES);
    let image = find(&IMAGES);
    let mut wants = Vec::new();
    if let Some(uris) = files {
        // Links dragged from a browser are such a list as well, with their text next to them.
        if keep.files || keep.text {
            wants.push(want(uris, URIS, keep.max_text, text.is_none()));
        }
    }
    if let Some(text) = text
        && (keep.text || (files.is_some() && keep.files))
    {
        wants.push(want(text, TEXT, keep.max_text, true));
    }
    if let Some(image) = image
        && keep.images
        && text.is_none()
    {
        let mime = image.to_ascii_lowercase();
        wants.push(want(image, &mime, keep.max_image, files.is_none()));
    }
    if wants.is_empty() {
        // Some applications offer nothing but HTML. Its text is taken out of it later.
        if let Some(html) = find(&[HTML])
            && keep.text
            && image.is_none()
            && files.is_none()
        {
            wants.push(want(html, HTML, keep.max_text, true));
        }
        return wants;
    }
    if keep.formatted {
        for (names, mime) in [(&[HTML][..], HTML), (&RTF_NAMES, RTF)] {
            if let Some(offer) = find(names) {
                wants.push(want(offer, mime, keep.max_text, false));
            }
        }
        for extra in EXTRAS {
            if let Some(offer) = find(&[extra]) {
                wants.push(want(offer, extra, MAX_EXTRA, false));
            }
        }
    }
    wants
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn chosen(names: &[&str], keep: &Keep) -> Vec<String> {
        let wants = choose(&types(names), keep).into_iter();
        wants.map(|want| want.mime).collect()
    }

    #[test]
    fn text_is_read_once_in_its_best_spelling() {
        let offered = types(&["TIMESTAMP", "TEXT", "STRING", "UTF8_STRING", "text/plain"]);
        let wants = choose(&offered, &Keep::default());
        assert_eq!(wants.len(), 1);
        assert_eq!(wants[0].offered, "UTF8_STRING");
        assert_eq!(wants[0].mime, TEXT);
        assert!(wants[0].essential);
    }

    #[test]
    fn html_comes_with_its_plain_text() {
        let browser = [
            "text/html",
            "text/_moz_htmlcontext",
            "text/plain",
            "SAVE_TARGETS",
            "chromium/x-web-custom-data",
        ];
        assert_eq!(
            chosen(&browser, &Keep::default()),
            [
                TEXT,
                HTML,
                "text/_moz_htmlcontext",
                "chromium/x-web-custom-data"
            ]
        );
        let plain = Keep {
            formatted: false,
            ..Keep::default()
        };
        assert_eq!(chosen(&browser, &plain), [TEXT]);
    }

    #[test]
    fn one_format_of_an_image_is_enough() {
        let offered = ["image/x-icon", "image/bmp", "image/jpeg", "image/png"];
        assert_eq!(chosen(&offered, &Keep::default()), [PNG]);
        // A spreadsheet draws its cells when somebody asks for the image.
        assert_eq!(
            chosen(&["image/png", "text/plain", "text/rtf"], &Keep::default()),
            [TEXT, RTF]
        );
        // A picture from a web page has no text.
        assert_eq!(
            chosen(&["text/html", "image/png"], &Keep::default()),
            [PNG, HTML]
        );
    }

    #[test]
    fn kinds_that_are_turned_off_are_not_read() {
        let none = Keep {
            text: false,
            images: false,
            files: false,
            ..Keep::default()
        };
        for offered in [
            &["text/plain", "text/html"][..],
            &["image/png"],
            &["text/uri-list", "text/plain"],
            &["application/x-unknown"],
        ] {
            assert_eq!(chosen(offered, &none), [""; 0]);
        }
        let files = Keep {
            files: true,
            ..none
        };
        assert_eq!(
            chosen(&["text/uri-list", "text/plain"], &files),
            [URIS, TEXT]
        );
        assert_eq!(chosen(&["text/plain"], &files), [""; 0]);
    }

    #[test]
    fn applications_get_every_name_they_ask_for() {
        let content = Content::text("hi").with(HTML, *b"<b>hi</b>");
        let offered = content.offered();
        for name in TEXT_NAMES {
            assert_eq!(offered.get(name).unwrap()[..], *b"hi");
        }
        assert_eq!(offered.get(HTML).unwrap()[..], *b"<b>hi</b>");

        let files = Content::new().with(URIS, *b"file:///a%20b\r\nfile:///c\r\n");
        let gnome = files.offered().get(GNOME_FILES).unwrap().to_vec();
        assert_eq!(gnome, b"copy\nfile:///a%20b\nfile:///c");
    }

    #[test]
    fn notes_about_an_offer_are_not_offered_again() {
        let content = Content::text("hi")
            .with("application/x-kde-onlyReplaceEmpty", *b"1")
            .with("application/x-kde-syncselection", *b"1")
            .with(KDE_SECRET, *b"secret")
            .with("SAVE_TARGETS", *b"");
        assert_eq!(content.offered(), Content::text("hi").offered());
        assert_eq!(content.without_notes(), Content::text("hi"));
    }

    #[test]
    fn files_that_were_cut_are_still_cut() {
        let files = Content::new().with(URIS, *b"file:///a\r\n");
        for (mark, verb) in [("1", "cut"), ("0", "copy")] {
            let offered = files.clone().with(KDE_CUT, mark.as_bytes()).offered();
            assert_eq!(offered.get(KDE_CUT).unwrap()[..], *mark.as_bytes());
            let gnome = offered.get(GNOME_FILES).unwrap().to_vec();
            assert_eq!(gnome, format!("{verb}\nfile:///a").into_bytes());
        }
    }

    #[test]
    #[cfg(unix)]
    fn files_survive_their_uris() {
        let files = [
            PathBuf::from("/home/me/a b#1 100%.txt"),
            PathBuf::from("/tmp/ä.png"),
        ];
        let list = uris_of(&files);
        assert!(list.starts_with("file:///home/me/a%20b%231%20100%25.txt\r\n"));
        assert_eq!(
            Content::new().with(URIS, list.into_bytes()).files(),
            Some(files.to_vec())
        );
    }

    #[test]
    fn a_list_with_a_link_is_no_list_of_files() {
        let list = |text: &str| Content::new().with(URIS, text.as_bytes()).files();
        assert_eq!(list("https://example.com\r\n"), None);
        assert_eq!(list("# nothing\r\n"), None);
        assert_eq!(list("file://host/a").map(|files| files.len()), Some(1));
    }

    #[test]
    fn a_format_does_not_show_its_data_in_a_log() {
        let shown = format!("{:?}", Content::text("hunter2"));
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("7 bytes"));
    }

    #[test]
    fn html_without_a_text_gets_one() {
        let html = "<html><head><style>p{}</style></head><p>One <b>two</b>\n  three</p>\
                    <ul><li>a &amp;lt; b</li><li>c&nbsp;d</li></ul><br>";
        assert_eq!(text_of_html(html), "One two three\na &lt; b\nc d");
        assert_eq!(text_of_html("<img src=x>"), "");
        assert_eq!(text_of_html("1 < "), "1");
        assert_eq!(chosen(&["text/html"], &Keep::default()), [HTML]);
    }

    #[test]
    fn a_format_is_spare_if_another_one_says_the_same() {
        let text = Content::text("hi").with("image/bmp", *b"x");
        for name in [
            "STRING",
            "text/plain;charset=utf-16",
            "image/png",
            "application/x-qt-image",
        ] {
            assert!(is_spare(name, &text), "{name}");
        }
        for name in [
            "text/html",
            "application/rtf",
            "application/x-office",
            "image/svg+xml",
        ] {
            assert!(!is_spare(name, &text), "{name}");
        }
        assert!(!is_spare("image/png", &Content::text("hi")));
        assert!(!is_spare("image/png", &Content::new()));
    }

    #[test]
    fn zeros_at_the_end_of_a_text_are_dropped() {
        assert_eq!(decode_text(b"abc\0\0"), "abc");
        assert_eq!(decode_text(b"\0"), "");
    }
}
