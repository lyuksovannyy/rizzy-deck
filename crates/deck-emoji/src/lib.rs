//! Everything the emoji picker knows, without its window: every emoji of the standard, the
//! characters of Unicode that work like icons, kaomoji, the search over all of them, and texts
//! rewritten in the styles that Unicode has letters for.
//!
//! - [`Catalog`]: the entries by category, with names and aliases.
//! - [`search`]: finds entries by name, shortcode, keyword, emoticon, code point, or by themselves.
//! - [`style`]: "hello" as 𝓱𝓮𝓵𝓵𝓸, ⓗⓔⓛⓛⓞ or ollǝɥ.
//! - [`Usage`]: what the user picked, and with which skin tone.
//!
//! ```
//! use deck_emoji::{Catalog, Usage, search, style};
//!
//! let found = search(Catalog::get(), "thumbs up", &Usage::default());
//! assert_eq!(found.emojis[0].text(), "👍");
//! let keycaps = style::styled("123").next().unwrap();
//! assert_eq!(keycaps.text, "1️⃣2️⃣3️⃣");
//! ```
//!
//! # Where the data comes from
//!
//! Unicode 18.0 and CLDR 49.1, with the shortcodes of GitHub, Slack and Discord (JoyPixels) and the
//! keywords of emojilib. `data/generate.py` downloads the published files, pinned to a version, and
//! writes the compact tables `data/emoji.txt`, `data/symbols.txt` and `data/styles.txt`, which are
//! part of the program and read when the catalog is first used. The crates that were looked at know
//! an older standard and only the shortcodes of GitHub, and their tables could not have been checked
//! against the standard's own test file, as `tests/standard.rs` does. The licences are beside the
//! tables.
#![warn(missing_docs)]

mod data;
mod search;
pub mod style;
mod usage;

pub use data::{Catalog, Category, Entry, Group, Kind, Tone, Variant, bare};
pub use search::{Found, Hit, Results, Tier, code_points, search};
pub use usage::Usage;
