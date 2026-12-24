//! An extension's code, from its entry to an app Native Shell runs.

use std::path::{Path, PathBuf};

use nsh_core::element::Root;
use nsh_engine::App;

use crate::error::ExtError;
use crate::manifest::{EntryKind, Manifest};

#[cfg(feature = "tsx")]
const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;

/// An extension compiled into the app: a manifest and a Native Shell component in Rust.
#[derive(Clone, Copy)]
pub struct BuiltIn {
    /// The text of its manifest. The entry names the source for people; it is not read.
    pub manifest: &'static str,
    /// Makes its root component.
    pub root: fn() -> Root,
}

/// Where an extension's code comes from.
#[derive(Debug, Clone)]
pub(crate) enum Source {
    BuiltIn(fn() -> Root),
    Directory(PathBuf),
}

/// Code ready to run; it can move between threads.
pub(crate) enum Program {
    Rust(fn() -> Root),
    #[cfg(feature = "tsx")]
    Script(String),
}

/// Whether this build runs extensions whose code is TSX, TypeScript or JavaScript.
pub const fn runs_scripts() -> bool {
    cfg!(feature = "tsx")
}

impl Source {
    /// The extension's directory; none for a built-in one.
    pub(crate) fn directory(&self) -> Option<&Path> {
        match self {
            Self::BuiltIn(_) => None,
            Self::Directory(dir) => Some(dir),
        }
    }

    /// Reads and compiles the entry. Blocks; call it off the main thread.
    pub(crate) fn load(&self, manifest: &Manifest) -> Result<Program, ExtError> {
        match self {
            Self::BuiltIn(root) => Ok(Program::Rust(*root)),
            Self::Directory(dir) => load_script(dir, manifest),
        }
    }
}

#[cfg(not(feature = "tsx"))]
fn load_script(_: &Path, manifest: &Manifest) -> Result<Program, ExtError> {
    let _: EntryKind = manifest.entry_kind()?;
    Err(ExtError::NoRuntime {
        entry: manifest.entry.clone(),
    })
}

#[cfg(feature = "tsx")]
fn load_script(dir: &Path, manifest: &Manifest) -> Result<Program, ExtError> {
    let path = manifest.entry_path(dir)?;
    let size = std::fs::metadata(&path)
        .map_err(ExtError::io("cannot read", &path))?
        .len();
    if size > MAX_SOURCE_BYTES {
        return Err(ExtError::TooLarge {
            path,
            limit: format!("{} MiB of code", MAX_SOURCE_BYTES / 1024 / 1024),
        });
    }
    let text = std::fs::read_to_string(&path).map_err(ExtError::io("cannot read", &path))?;
    match manifest.entry_kind()? {
        EntryKind::Bundle => Ok(Program::Script(text)),
        EntryKind::Source => {
            let sets: Vec<_> = crate::ui_sets().iter().map(Into::into).collect();
            nsh_bundler::compile_module(&manifest.entry, &text, &sets)
                .map(Program::Script)
                .map_err(|message| ExtError::Compile {
                    file: manifest.entry.clone(),
                    message,
                })
        }
    }
}

impl Program {
    /// The app, in the sandbox of the manifest's capabilities.
    pub(crate) fn into_app(self, manifest: &Manifest) -> App {
        let sandbox = manifest.capabilities.sandbox();
        let id = manifest.command_prefix();
        match self {
            Self::Rust(root) => App::Rust(root().app_id(&id).capabilities(sandbox)),
            #[cfg(feature = "tsx")]
            Self::Script(code) => App::Js(
                nsh_engine::Bundle::source(code)
                    .with_policy(nsh_engine::Policy {
                        harden: true,
                        declared: Some(sandbox.clone()),
                        granted: Some(sandbox),
                    })
                    .with_app_id(Some(&id)),
            ),
        }
    }
}
