//! Macros: a model of what they do, an engine that runs them, a recorder that writes them and a
//! catalog that lets a UI edit them.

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
pub mod validate;

pub use apps::{AppFilter, FocusedApp};
pub use catalog::{ActionCategory, ActionInfo, ActionKind, FieldError, FieldInfo, FieldKind};
pub use engine::{
    ATOMIC_HOLD_MS, Activation, ActiveMacro, DEFAULT_TAP_MS, EngineError, MIN_LOOP_PERIOD,
    MacroEngine, MacroEvent, Outcome,
};
pub use host::{ActionError, Clock, InputSink, Interrupt, MacroHost, SystemClock};
pub use library::{ImportError, ImportReport, LibraryError, Loaded, MacroLibrary};
pub use mic::{MicMute, MicRule, MicRules, MicTarget, ParseMicRuleError};
pub use model::{
    Action, ActionPath, Macro, MacroId, MoveTarget, Origin, PathSegment, Phase, RepeatCount,
    Trigger, TriggerMode, WhileRunning,
};
pub use process::{Exit, RunningProgram};
pub use validate::{Issue, IssueKind, Severity, validate};
