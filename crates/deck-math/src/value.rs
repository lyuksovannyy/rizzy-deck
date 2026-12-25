//! What an evaluation produces.

use crate::date::{Date, DateTime};
use crate::number::Number;
use crate::units::{Category, Quantity};

/// A point in time as a local clock shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    /// The date and time of day.
    pub local: DateTime,
    /// The Unix time, known if this derives from `now`. Adding hours goes through it, so that it stays right
    /// across a daylight saving change.
    pub unix_time: Option<i64>,
}

/// The typed result of an evaluation, which is also what variables and `ans` hold.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A plain number.
    Number(Number),
    /// A percentage: `15%` is `Percent(15.0)`.
    Percent(f64),
    /// A number with a unit, money included.
    Quantity(Quantity),
    /// A date.
    Date(Date),
    /// A date with a time of day.
    Moment(Moment),
}

impl Value {
    /// The number in the value: of a quantity in its own unit, of a percentage as a fraction. Dates have none.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(number) => Some(number.to_f64()),
            Self::Percent(percent) => Some(percent / 100.0),
            Self::Quantity(quantity) => Some(quantity.value),
            Self::Date(_) | Self::Moment(_) => None,
        }
    }

    /// With an article, for error messages.
    pub(crate) fn describe(&self) -> &'static str {
        match self {
            Self::Number(_) => "a plain number",
            Self::Percent(_) => "a percentage",
            Self::Quantity(quantity) => quantity.unit.category().describe(),
            Self::Date(_) => "a date",
            Self::Moment(_) => "a point in time",
        }
    }
}

/// How a result is shown, for picking an icon or a subtitle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// A decimal number.
    Number,
    /// An integer written in another base.
    Radix(u32),
    /// A percentage.
    Percent,
    /// A number with a unit of the category, [`Category::Currency`] for money.
    Quantity(Category),
    /// A date.
    Date,
    /// A date with a time of day.
    DateTime,
}

/// The result of [`evaluate`](crate::evaluate).
#[derive(Clone, Debug, PartialEq)]
pub struct Evaluation {
    /// The value, unrounded.
    pub value: Value,
    /// The value for display: rounded sensibly, grouped, with its unit.
    pub formatted: String,
    /// What sort of result it is.
    pub kind: Kind,
    /// The value for the clipboard: up to 15 digits, a decimal point, and no grouping, so that other
    /// programs (and this one) can read it.
    pub copy_text: String,
    /// The variable this assigns, for `x = 5`.
    pub assigned: Option<String>,
}
