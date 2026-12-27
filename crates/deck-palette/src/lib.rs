//! The engine behind the command palette, without any UI.
//!
//! A UI makes one [`Palette`], calls [`Palette::query`] on every keystroke and draws the
//! [`Results`]: a flat list of [`Item`]s in order, grouped by [`Section`](item::Section), each with
//! a primary action for Enter and secondary ones for an action panel. Rows that take time arrive
//! through [`Palette::updates`], again as complete lists. [`Palette::choose`] carries out an
//! [`Action`] and says what is left for the UI, such as the clipboard.
//!
//! ```
//! use deck_core::prelude::*;
//! use deck_palette::{Action, Palette, PaletteDeps, Performed};
//! use deck_palette::cache::Catalog;
//! use std::sync::Arc;
//!
//! # let dir = tempfile::tempdir().unwrap();
//! # let paths = Paths::with_root(dir.path());
//! let commands = CommandRegistry::new();
//! commands.register(
//!     Command::new("recorder.toggle", "Toggle Recording"),
//!     Arc::new(|_| Ok(())),
//! );
//! let mut deps = PaletteDeps::system(SettingsStore::in_memory(), commands, &paths);
//! # deps.apps = Catalog::fixed(Vec::new());
//! # deps.browsers = Catalog::fixed(Vec::new());
//! let palette = Palette::new(deps);
//!
//! let results = palette.query("rec");
//! let best = &results.items[0];
//! assert_eq!(best.title, "Toggle Recording");
//! assert_eq!(palette.choose(best, &best.primary.action).unwrap(), Performed::Done);
//!
//! let results = palette.query("gh gpui");
//! let Action::OpenUrl { url, .. } = &results.items[0].primary.action else { panic!() };
//! assert_eq!(url, "https://github.com/search?q=gpui&type=repositories");
//! ```
//!
//! # From a keystroke to a list
//!
//! 1. [`query::route`] reads the start of the input. "=" is for the calculator, "?" for a web
//!    search, ">" for commands and "@" for the AI; the keyword of a search engine or quick link and
//!    a space is for that one ("g rust", "yt lofi"). Everything else is for everybody. Prefixes and
//!    keywords are [settings](settings::PaletteSettings), and those of a provider that is switched off
//!    mean nothing.
//! 2. Each [`Provider`] that [accepts](Provider::accepts) the query adds rows, on the calling
//!    thread. They only look at memory.
//! 3. Each [`StreamProvider`] that accepts it gets it on a thread of its own. Every query has a
//!    number, the generation: a new query makes the old one's [`Query::is_cancelled`] true, takes its
//!    place in the queue, and results of the old one are refused.
//! 4. [`ranking::rank`] adds the [usage](mod@usage) of each row to its match score, keeps the best and
//!    groups them by section. An exact [alias](settings::Alias) beats everything.
//!
//! The built-in [`providers`] cover commands, applications, settings, calculations (through a
//! [`Calculator`](providers::Calculator) of the application), addresses and web search with
//! suggestions, the AI chat, and quick links. More can be added.
//!
//! [`providers::layout`] has the rows for a text that was typed in the wrong keyboard layout. It is no
//! provider: the palette shows them in a view of their own, whose text is no query and goes nowhere
//! else.
//!
//! # What leaves the machine
//!
//! Only the text of a web search, to the engine it names, for suggestions; and only once the user
//! typed "?" or a keyword. The setting `palette.suggestions` turns it off. The usage file holds ids
//! of rows, never text that was typed: a search counts for its engine if one was named.
//!
//! # Platforms
//!
//! | | Linux | Windows | macOS |
//! |---|---|---|---|
//! | [Applications](apps) | desktop entries, theme icons | Start Menu shortcuts, `shell:AppsFolder` | bundles |
//! | [Browsers](browsers) | desktop entries, xdg-utils | registry | known bundle ids, Launch Services preferences |
//! | [Opening](open) | xdg-open, gio, D-Bus | `ShellExecuteW` | `open` |
//! | Status | runs and is tested | compiles; not run on this OS yet | not run on this OS yet |
//!
//! Launching does not hand over a Wayland activation token, so a compositor that insists on one may
//! open the new window without focus.
//!
//! # Features
//!
//! `http` (default) gives [`providers::HttpFetch`] for suggestions, with `ureq` and `rustls`, whose
//! `ring` needs a C compiler. Without it, pass another [`Fetch`](providers::Fetch) or go without
//! suggestions.

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod address;
pub mod apps;
pub mod browsers;
pub mod cache;
pub mod engines;
pub mod item;
pub mod matching;
pub mod open;
mod palette;
pub mod provider;
pub mod providers;
pub mod query;
pub mod ranking;
pub mod settings;
pub mod usage;
#[cfg(windows)]
pub mod windows_shell;

pub use browsers::BrowserId;
pub use item::{Accessory, Action, FixedText, Icon, Item, ItemAction, View};
pub use palette::{Palette, PaletteDeps, PerformError, Performed, Results};
pub use provider::{Provider, Sink, StreamProvider, StreamSink};
pub use query::Query;
pub use ranking::Start;
pub use settings::PaletteSettings;
