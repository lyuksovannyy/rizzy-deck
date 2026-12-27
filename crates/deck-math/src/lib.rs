//! The calculator behind the command palette.
//!
//! [`evaluate`] turns one line of text into an [`Evaluation`]: the value, the text to show, and the text to
//! copy. [`is_math_like`] tells whether a line is a calculation at all, so that `open settings` shows no
//! calculator row and `2+2` does. The crate has no dependencies, no I/O and no network access.
//!
//! ```
//! use deck_math::{Session, evaluate, is_math_like};
//!
//! let mut session = Session::new();
//! let mut show = |input| evaluate(input, &mut session).unwrap().formatted;
//! assert_eq!(show("0.1 + 0.2"), "0.3");
//! assert_eq!(show("200 + 10%"), "220");
//! assert_eq!(show("ans / 2"), "110");
//! assert_eq!(show("10 km in mi"), "6.21371192 mi");
//! assert_eq!(show("90 min in h"), "1 h 30 min");
//! assert_eq!(show("255 in hex"), "0xFF");
//! assert_eq!(show("2026-12-24 + 90 days"), "2027-03-24 (Wednesday)");
//!
//! assert!(is_math_like("15% of 80"));
//! assert!(!is_math_like("hello"));
//! ```
//!
//! # What it understands
//!
//! | Topic | Examples |
//! |---|---|
//! | Arithmetic | `2 + 3 * 4`, `2^3^2`, `-2^2`, `17 % 5`, `17 mod 5`, `5!`, `2(3 + 4)`, `3 x 4` |
//! | Numbers | `1,234.5`, `1.234,5`, `3,14`, `1 000 000`, `1e-3`, `0xff`, `0b1010`, `0o17` |
//! | Functions | `sqrt cbrt abs round floor ceil trunc sign exp ln log log2 sin cos tan` (with `a`, `h`), `atan2 min max sum avg median gcd lcm ncr npr`; also without parentheses, `sqrt 9` |
//! | Constants | `pi`, `e`, `tau`, `phi` |
//! | Percentages | `200 + 10%`, `15% of 80`, `20% off 50`, `50 as % of 200`, `80 is what % of 200`, `80 is 40% of what` |
//! | Bases and bits | `255 in hex`, `5 to bin`, `0b1010 and 6`, `1 << 10`, `not 5` |
//! | Units | `5 ft 3 in to cm`, `72 f to c`, `100 km / 2 h`, `1 GiB in MB`, `175 cm to ft in` |
//! | Money | `100 usd in eur`, `$5 + €3`, through a [`RateProvider`] |
//! | Dates | `days until 2027-01-01`, `now + 3 h`, `3 weeks from today`, `2026-12-24 - 1 month`, `time until 17:30` |
//! | Memory | `x = 5`, `2x`, `ans + 1` |
//!
//! Choices where the notation is ambiguous:
//!
//! * Implicit multiplication binds like `*`: `6/2(1+2)` is 9. A unit binds to its number: `100 km / 2 h`.
//! * `%` is a modulo if a value follows and a percentage otherwise. Modulo takes the sign of the divisor.
//! * `1,234` groups digits, `3,14` and `0,125` are decimal. Between the arguments of a function a comma
//!   separates; write `max(1,5; 2,5)` for decimal commas there.
//! * `1/2 inch` and `5 1/2 in` are fractions if the slash has no spaces around it. With spaces it divides:
//!   `100 / 4 s` is 25 Hz.
//! * `mb` means megabytes; bits need their case (`Mb`) or name (`Mbit`).
//! * `w` means watts, and weeks where only a time makes sense: `2w 3d`, `today + 2w`, `2w in days`.
//! * `in` is an inch where a unit belongs and a conversion everywhere else: `5 in in cm`.
//! * Variables hide units of the same name, unless the input only makes sense with the unit.
//! * `log` is the decimal logarithm; `log(x, b)` has the base `b`.
//! * A missing `)` at the end is supplied, as the user is still typing.
//!
//! # An amount of money and nothing else
//!
//! `10,3 USD` is not a calculation, so [`is_math_like`] says no to it. [`MoneyInput::parse`] reads it instead:
//! the amount, and the currencies that the text after it can mean, also when it is not finished (`10 us`,
//! `10 canadian d`). [`convert_all`] turns the amount into a list of currencies.
//!
//! # Design
//!
//! Text becomes tokens (`lexer`), then a flat tree whose nodes follow their children (`parser`), which is
//! evaluated front to back (`eval`) and written out (`format`). Only the parser recurses, at most
//! [`MAX_DEPTH`] levels, and inputs are at most [`MAX_INPUT_LEN`] bytes, so no input can exhaust the stack or
//! take noticeable time.
//!
//! Integers are exact `i128`s and fall back to `f64` when they overflow. Results are shown with 15 digits at
//! most, which hides binary noise, and unending fractions with 12 (9 with a unit).
//!
//! The unit table (`units`) has one row per unit: its dimension, factor and names. Units multiply and divide
//! by dimension, so `km/h` and `100 MB / 50 Mbps` need no rows of their own. `month` and `year` are calendar
//! steps when added to a date or counted between dates, and mean lengths (30.436875 and 365.2425 days)
//! otherwise.
//!
//! # Platforms
//!
//! Everything is portable except the local time zone, which only matters for `now`, `today` and the like and
//! which [`SystemClock`] asks the operating system for:
//!
//! | OS | How | Status |
//! |---|---|---|
//! | Linux | `localtime_r` | tested |
//! | macOS | `localtime_r` | compiles, not run on this OS yet |
//! | Windows | `SystemTimeToTzSpecificLocalTime` | compiles, not run on this OS yet |
//! | other | UTC | |

#![deny(unsafe_code)]
#![warn(missing_docs)]

mod clock;
mod currency;
mod date;
mod detect;
mod error;
mod eval;
mod format;
mod functions;
mod lexer;
mod local_time;
mod money;
mod number;
mod parser;
mod session;
mod units;
mod value;

pub use clock::{Clock, FixedClock, SystemClock};
pub use currency::{AsOf, Currency, Quote, RateProvider, RateTable};
pub use date::{Date, DateTime};
pub use error::{MathError, MathErrorKind, Span};
pub use format::NumberFormat;
pub use functions::AngleMode;
pub use money::{
    Conversion, Converted, MoneyInput, amount_text, complete_currency, convert_all, money_text,
    rate_text, typed_text,
};
pub use number::Number;
pub use session::Session;
pub use units::{Category, Quantity, Unit};
pub use value::{Evaluation, Kind, Moment, Value};

/// The longest input that is evaluated, in bytes.
pub const MAX_INPUT_LEN: usize = 4096;

/// How deep parentheses, signs, powers and functions may nest.
pub const MAX_DEPTH: usize = 64;

/// Evaluates one line, makes the result the previous answer, and assigns the variable of `x = 5`.
///
/// To show a result while the user is typing, use [`Session::preview`], which leaves the session alone.
///
/// # Errors
///
/// Any [`MathError`]; its span points into `input`. The session is unchanged then.
pub fn evaluate(input: &str, session: &mut Session) -> Result<Evaluation, MathError> {
    let evaluation = session.preview(input)?;
    session.commit(&evaluation);
    Ok(evaluation)
}

/// Whether a line is a calculation worth a result row.
///
/// True for `2+2`, `15% of 80`, `10 km in mi` and `0xff`; also for a calculation with an instructive error
/// such as `5 / 0`. False for words, unfinished input, and for a bare value such as `42` or `10 km`, whose
/// result would only repeat it. Inputs with variables need [`Session::is_math_like`].
#[must_use]
pub fn is_math_like(input: &str) -> bool {
    Session::new().is_math_like(input)
}
