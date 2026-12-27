//! The state that outlives one input: variables, the previous answer, and settings.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::clock::{Clock, SystemClock};
use crate::currency::RateProvider;
use crate::error::{Fail, MathError, MathErrorKind, Span};
use crate::format::{self, NumberFormat};
use crate::functions::AngleMode;
use crate::parser::{Ast, parse};
use crate::units::{Rates, lookup};
use crate::value::{Evaluation, Kind, Value};
use crate::{MAX_INPUT_LEN, eval, format::Style};

/// Variables, the previous answer, and how to calculate.
///
/// A palette evaluates on every keystroke. Use [`preview`](Self::preview) for that, and
/// [`commit`](Self::commit) the evaluation once the user accepts it: otherwise `ans + 1` would grow while it
/// is being typed. [`evaluate`](crate::evaluate) does both at once.
#[derive(Clone)]
pub struct Session {
    variables: BTreeMap<String, Value>,
    answer: Option<Value>,
    angle_mode: AngleMode,
    number_format: NumberFormat,
    clock: Arc<dyn Clock>,
    rates: Option<Arc<dyn RateProvider>>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("variables", &self.variables)
            .field("answer", &self.answer)
            .field("angle_mode", &self.angle_mode)
            .field("number_format", &self.number_format)
            .field("has_rates", &self.rates.is_some())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// An empty session in radians, on the system clock, without exchange rates.
    #[must_use]
    pub fn new() -> Self {
        Self {
            variables: BTreeMap::new(),
            answer: None,
            angle_mode: AngleMode::default(),
            number_format: NumberFormat::default(),
            clock: Arc::new(SystemClock),
            rates: None,
        }
    }

    /// Replaces the clock.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Sets the unit of plain numbers in trigonometry.
    #[must_use]
    pub fn with_angle_mode(mut self, mode: AngleMode) -> Self {
        self.angle_mode = mode;
        self
    }

    /// Sets the separators of formatted results.
    #[must_use]
    pub fn with_number_format(mut self, format: NumberFormat) -> Self {
        self.number_format = format;
        self
    }

    /// Supplies exchange rates.
    #[must_use]
    pub fn with_rates(mut self, rates: Arc<dyn RateProvider>) -> Self {
        self.rates = Some(rates);
        self
    }

    /// Changes the unit of plain numbers in trigonometry.
    pub fn set_angle_mode(&mut self, mode: AngleMode) {
        self.angle_mode = mode;
    }

    /// The unit of plain numbers in trigonometry.
    #[must_use]
    pub fn angle_mode(&self) -> AngleMode {
        self.angle_mode
    }

    /// Changes the separators of formatted results.
    pub fn set_number_format(&mut self, format: NumberFormat) {
        self.number_format = format;
    }

    /// The separators of formatted results.
    #[must_use]
    pub fn number_format(&self) -> NumberFormat {
        self.number_format
    }

    /// Replaces or removes the exchange rates.
    pub fn set_rates(&mut self, rates: Option<Arc<dyn RateProvider>>) {
        self.rates = rates;
    }

    /// The value `ans` stands for.
    #[must_use]
    pub fn answer(&self) -> Option<&Value> {
        self.answer.as_ref()
    }

    /// The value of a variable. Names are case-sensitive.
    #[must_use]
    pub fn variable(&self, name: &str) -> Option<&Value> {
        self.variables.get(name)
    }

    /// All variables, by name.
    pub fn variables(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.variables
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }

    /// Forgets a variable and returns what it held.
    pub fn remove_variable(&mut self, name: &str) -> Option<Value> {
        self.variables.remove(name)
    }

    /// Forgets all variables and the previous answer.
    pub fn clear(&mut self) {
        self.variables.clear();
        self.answer = None;
    }

    /// Evaluates without changing the session.
    ///
    /// # Errors
    ///
    /// Any [`MathError`]; its span points into `input`.
    pub fn preview(&self, input: &str) -> Result<Evaluation, MathError> {
        self.run(input).1
    }

    /// Makes an evaluation the previous answer, and assigns its variable if it has one.
    pub fn commit(&mut self, evaluation: &Evaluation) {
        if let Some(name) = &evaluation.assigned {
            self.variables
                .insert(name.clone(), evaluation.value.clone());
        }
        self.answer = Some(evaluation.value.clone());
    }

    /// Like [`is_math_like`](crate::is_math_like), with the variables of this session.
    #[must_use]
    pub fn is_math_like(&self, input: &str) -> bool {
        crate::detect::is_math_like(self, input)
    }

    pub(crate) fn clock(&self) -> &dyn Clock {
        &*self.clock
    }

    pub(crate) fn rates(&self) -> Rates<'_> {
        self.rates.as_deref()
    }

    /// Parses and evaluates, returning the tree as well if there is one.
    pub(crate) fn run(&self, input: &str) -> (Option<Ast>, Result<Evaluation, MathError>) {
        if input.len() > MAX_INPUT_LEN {
            let mut start = MAX_INPUT_LEN;
            while !input.is_char_boundary(start) {
                start -= 1;
            }
            let error = Fail::new(MathErrorKind::TooLong, "this is too long to calculate");
            return (None, Err(error.at(Span::new(start, input.len()))));
        }
        let first = self.attempt(input, false);
        // A variable `m` hides the metre. If that makes no sense, the metre was meant: `10 m in ft`.
        let shadows = || self.variables.keys().any(|name| lookup(name).is_some());
        if first.1.is_err() && shadows() {
            let second = self.attempt(input, true);
            if second.1.is_ok() {
                return second;
            }
        }
        first
    }

    fn attempt(
        &self,
        input: &str,
        units_first: bool,
    ) -> (Option<Ast>, Result<Evaluation, MathError>) {
        let ast = match parse(input, self, units_first) {
            Ok(ast) => ast,
            Err(error) => return (None, Err(error)),
        };
        let result = eval::evaluate(&ast, self).map(|(value, style)| {
            let (formatted, copy_text) = format::format(&value, &style, self.number_format);
            Evaluation {
                kind: kind(&value, &style),
                formatted,
                copy_text,
                value,
                assigned: ast.assign.clone(),
            }
        });
        (Some(ast), result)
    }
}

fn kind(value: &Value, style: &Style) -> Kind {
    match (value, style) {
        (Value::Number(_), Style::Radix(radix)) if *radix != 10 => Kind::Radix(*radix),
        (Value::Number(_), _) => Kind::Number,
        (Value::Percent(_), _) => Kind::Percent,
        (Value::Quantity(quantity), _) => Kind::Quantity(quantity.unit.category()),
        (Value::Date(_), _) => Kind::Date,
        (Value::Moment(_), _) => Kind::DateTime,
    }
}
