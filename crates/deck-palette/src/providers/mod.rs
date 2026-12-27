//! The built-in providers.

mod ai;
mod applications;
mod calculator;
mod commands;
pub mod layout;
mod quick_links;
mod settings;
mod suggestions;
pub(crate) mod web;

pub use ai::AiProvider;
pub use applications::ApplicationsProvider;
pub use calculator::{
    CALCULATION_EXAMPLE, CalcProblem, CalcResult, Calculator, CalculatorProvider,
};
pub use commands::{CommandsProvider, ShortcutOf};
pub use quick_links::QuickLinksProvider;
pub(crate) use quick_links::is_path;
pub use settings::SettingsProvider;
#[cfg(feature = "http")]
pub use suggestions::HttpFetch;
pub use suggestions::{Fetch, FetchError, SuggestionsProvider, parse_suggestions};
pub use web::WebProvider;

/// The id of [`CommandsProvider`].
pub const COMMANDS: &str = "commands";
/// The id of [`ApplicationsProvider`].
pub const APPLICATIONS: &str = "applications";
/// The id of [`SettingsProvider`].
pub const SETTINGS: &str = "settings";
/// The id of [`CalculatorProvider`].
pub const CALCULATOR: &str = "calculator";
/// The id of [`WebProvider`].
pub const WEB: &str = "web";
/// The id of [`SuggestionsProvider`].
pub const SUGGESTIONS: &str = "suggestions";
/// The id of [`AiProvider`].
pub const AI: &str = "ai";
/// The id of [`QuickLinksProvider`].
pub const QUICK_LINKS: &str = "quick_links";
