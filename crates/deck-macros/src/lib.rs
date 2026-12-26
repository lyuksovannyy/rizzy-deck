//! Macros: a model of what they do, an engine that runs them, a recorder that writes them and a
//! catalog that lets a UI edit them.
//!
//! It does everything [pushie](https://github.com/lyuksovannyy/pushie) does and can
//! [import](pushie) its macros.
//!
//! # Parts
//!
//! - [`Macro`] is plain data: a [`Trigger`], an [`AppFilter`] and two lists of [`Action`]s, one for
//!   the press and one for the release of the shortcut. [`MacroLibrary`] keeps each as a JSON file.
//! - [`MacroEngine`] runs them. It never registers a shortcut itself: the app gets shortcut events
//!   from `deck-hotkeys` and passes them on with [`MacroEngine::activate`] and
//!   [`MacroEngine::deactivate`]. The [module documentation](engine) explains how runs start and
//!   stop, and why no key is ever left down.
//! - Everything with an effect outside of this crate goes through [`InputSink`] and [`MacroHost`],
//!   which the app implements, and [`Clock`], which it normally leaves at [`SystemClock`]. Features
//!   of the deck such as the soundboard and the recorder are reached with
//!   [`Action::InvokeCommand`] and the app's command registry.
//! - [`ActionKind`] and [`ActionInfo`] describe the actions for an editor, [`validate()`] finds
//!   mistakes, and [`MacroRecorder`] turns recorded input into actions.
//!
//! ```no_run
//! # use deck_macros::*;
//! # use deck_core::paths::Paths;
//! # use std::sync::Arc;
//! # fn start(sink: Arc<dyn InputSink>, host: Arc<dyn MacroHost>) -> Result<(), Box<dyn std::error::Error>> {
//! let library = MacroLibrary::open(&Paths::resolve()?)?;
//! // Once, or when the user asks for it: macros deleted since the last import would come back.
//! if let Some(dir) = pushie::default_dir() {
//!     library.import_pushie(dir)?;
//! }
//! let engine = MacroEngine::new(sink, host);
//! engine.set_macros(library.load()?.macros);
//! let events = engine.subscribe();
//!
//! // For every event of the shortcut registered for a macro:
//! engine.activate("macro_c867e2ec")?;
//! engine.deactivate("macro_c867e2ec");
//!
//! // Before the app exits, so that release actions such as muting the microphone run:
//! engine.stop_all();
//! engine.wait_idle(std::time::Duration::from_secs(2));
//! # Ok(()) }
//! ```
//!
//! # Platforms
//!
//! The crate is the same on Linux, Windows and macOS; what differs per system is in the app's
//! [`InputSink`] and [`MacroHost`]. Two small things here depend on it: [`Action::Paste`] uses Cmd
//! on macOS and Ctrl elsewhere, and [`process::spawn`] starts programs in a process group of their
//! own on Unix. The tests have run on Linux only. For Windows and macOS the crate is compiled, but
//! has not been run on either yet.

#![warn(missing_docs)]

pub mod apps;
pub mod catalog;
pub mod engine;
pub mod host;
pub mod library;
pub mod mic;
pub mod model;
pub mod process;
pub mod pushie;
pub mod recorder;
pub mod validate;

pub use apps::{AppFilter, FocusedApp};
pub use catalog::{ActionCategory, ActionInfo, ActionKind, FieldError, FieldInfo, FieldKind};
pub use engine::{
    ATOMIC_CLICKS, ATOMIC_HOLD_MS, Activation, ActiveMacro, DEFAULT_TAP_MS, EngineError,
    MIN_LOOP_PERIOD, MacroEngine, MacroEvent, Outcome,
};
pub use host::{ActionError, Clock, InputSink, Interrupt, MacroHost, SystemClock};
pub use library::{ImportError, ImportReport, LibraryError, Loaded, MacroLibrary};
pub use mic::{MicMute, MicRule, MicRules, MicTarget, ParseMicRuleError};
pub use model::{
    Action, ActionPath, Macro, MacroId, MoveTarget, Origin, PathSegment, Phase, RepeatCount,
    Trigger, TriggerMode, WhileRunning,
};
pub use process::{Exit, RunningProgram};
pub use recorder::{MacroRecorder, RawInput, RecordMoves, RecorderOptions};
pub use validate::{Issue, IssueKind, OwnKeys, Severity, ShortcutUse, ShortcutsOn, validate};
