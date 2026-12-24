//! Macros: a model of what they do, an engine that runs them, a recorder that writes them and a
//! catalog that lets a UI edit them.

#![warn(missing_docs)]

pub mod apps;
pub mod catalog;
pub mod mic;
pub mod model;
pub mod validate;

pub use apps::{AppFilter, FocusedApp};
pub use catalog::{ActionCategory, ActionInfo, ActionKind, FieldError, FieldInfo, FieldKind};
pub use mic::{MicMute, MicRule, MicRules, MicTarget, ParseMicRuleError};
pub use model::{
    Action, ActionPath, Macro, MacroId, MoveTarget, Origin, PathSegment, Phase, RepeatCount,
    Trigger, TriggerMode, WhileRunning,
};
pub use validate::{Issue, IssueKind, Severity, validate};
