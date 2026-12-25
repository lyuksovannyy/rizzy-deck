//! An extension's code, from its entry to an app Native Shell runs.

use std::path::{Path, PathBuf};

use std::sync::{Arc, Once};

use nsh_core::element::{Root, engine_context};
use nsh_engine::{App, EngineContext};
use serde_json::{Map, Value};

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

/// What an instance written in Rust reads as TSX does `host.params`.
#[derive(Debug, Clone, Default)]
pub(crate) struct LaunchParams(pub(crate) Map<String, Value>);

/// Hears of every panic on the thread of an instance's engine, on that thread; what it does must
/// be short.
#[derive(Clone)]
pub(crate) struct OnPanic(Arc<dyn Fn(String) + Send + Sync>);

impl OnPanic {
    pub(crate) fn new(f: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
}

/// Makes panics of extensions in Rust reach their [`OnPanic`].
///
/// Native Shell catches a panic of a component and goes on, and tells nobody: those of tasks and
/// of listeners to the host's events only go to its log, past any error boundary. The panic hook is
/// the one place that sees all of them. The one there was before still runs.
pub(crate) fn watch_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            before(info);
            // Only the threads of our engines have one.
            if let Some(on_panic) = engine_context::<OnPanic>() {
                let what = info.payload_as_str().unwrap_or("a panic");
                (on_panic.0)(match info.location() {
                    Some(at) => format!("{what}\n    at {at}"),
                    None => what.to_owned(),
                });
            }
        }));
    });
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
    /// The app, in the sandbox of the manifest's capabilities, and what its engine's context has.
    pub(crate) fn launch(
        self,
        manifest: &Manifest,
        params: Map<String, Value>,
        on_panic: OnPanic,
    ) -> (App, EngineContext) {
        let context = EngineContext::default()
            .with(LaunchParams(params))
            .with(on_panic);
        let sandbox = manifest.capabilities.sandbox();
        let id = manifest.command_prefix();
        let app = match self {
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
        };
        (app, context)
    }
}
