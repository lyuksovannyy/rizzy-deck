//! A palette without a system: it finds no programs and opens nothing. For the window that shows why the
//! application cannot start, and for tests.

use deck_core::command::CommandRegistry;
use deck_core::paths::Paths;
use deck_core::settings::SettingsStore;
use deck_palette::cache::Catalog;
use deck_palette::open::{CommandLine, OpenError, Opener};
use deck_palette::{PaletteDeps, Start};
use std::path::Path;
use std::sync::Arc;

struct OpensNothing;

impl Opener for OpensNothing {
    fn open_url(&self, _: &str) -> Result<(), OpenError> {
        Ok(())
    }

    fn open_path(&self, _: &Path) -> Result<(), OpenError> {
        Ok(())
    }

    fn reveal_path(&self, _: &Path) -> Result<(), OpenError> {
        Ok(())
    }

    fn run(&self, _: &CommandLine) -> Result<(), OpenError> {
        Ok(())
    }
}

pub(super) fn palette(
    settings: SettingsStore,
    commands: CommandRegistry,
    _: &Paths,
) -> PaletteDeps {
    PaletteDeps {
        settings,
        commands,
        shortcut_of: None,
        calculator: None,
        fetch: None,
        opener: Arc::new(OpensNothing),
        apps: Catalog::fixed(Vec::new()),
        browsers: Catalog::fixed(Vec::new()),
        usage_file: None,
        start: Start::default(),
        more_settings: Vec::new(),
    }
}
