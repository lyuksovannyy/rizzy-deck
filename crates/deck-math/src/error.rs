//! Errors with the place in the input they belong to.

use std::fmt;

/// A half-open range of byte offsets into the input that was evaluated.
///
/// Both ends always lie on character boundaries, so `&input[span.start..span.end]` never panics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    /// Offset of the first byte.
    pub start: usize,
    /// Offset just past the last byte.
    pub end: usize,
}

impl Span {
    /// The range `start..end`.
    #[must_use]
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// The smallest range covering both.
    #[must_use]
    pub fn join(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// What went wrong, for code that reacts differently per case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MathErrorKind {
    /// The input holds nothing to calculate.
    Empty,
    /// The input is longer than [`MAX_INPUT_LEN`](crate::MAX_INPUT_LEN).
    TooLong,
    /// Brackets, signs or powers nest deeper than [`MAX_DEPTH`](crate::MAX_DEPTH).
    TooDeep,
    /// The input is not a well-formed expression.
    Syntax,
    /// A name that is no variable, constant, function or unit.
    UnknownName,
    /// `ans` was used before anything was calculated.
    NoAnswer,
    /// Division (or modulo) by zero.
    DivisionByZero,
    /// An argument outside of what the operation is defined for, such as `sqrt(-1)`.
    Domain,
    /// The result is too large to represent.
    Overflow,
    /// A function was called with the wrong number of arguments.
    Arguments,
    /// The operands have units (or types) that do not go together.
    UnitMismatch,
    /// A date that does not exist, or one outside the years 1 to 9999.
    InvalidDate,
    /// A currency conversion for which no exchange rate is known.
    NoRate,
}

/// Why an input could not be evaluated: a kind, the place, and a sentence for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MathError {
    /// The category of the problem.
    pub kind: MathErrorKind,
    /// The part of the input to underline.
    pub span: Span,
    /// A short human-readable explanation, without the position.
    pub message: String,
}

impl fmt::Display for MathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MathError {}

/// A failure inside an operation that does not know its place in the input yet.
#[derive(Clone, Debug)]
pub(crate) struct Fail {
    pub kind: MathErrorKind,
    pub message: String,
}

impl Fail {
    pub fn new(kind: MathErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn domain(message: impl Into<String>) -> Self {
        Self::new(MathErrorKind::Domain, message)
    }

    pub fn mismatch(message: impl Into<String>) -> Self {
        Self::new(MathErrorKind::UnitMismatch, message)
    }

    pub fn overflow() -> Self {
        Self::new(MathErrorKind::Overflow, "the result is too large")
    }

    pub fn zero_division() -> Self {
        Self::new(MathErrorKind::DivisionByZero, "division by zero")
    }

    pub fn at(self, span: Span) -> MathError {
        MathError {
            kind: self.kind,
            span,
            message: self.message,
        }
    }
}
