//! Evaluates the flat tree of the parser, front to back.

use std::cell::{Cell, OnceCell};
use std::cmp::Ordering;

use crate::date::{DAY_SECONDS, Date, DateTime, out_of_range};
use crate::error::{Fail, MathError, MathErrorKind, Span};
use crate::format::Style;
use crate::functions::{self, AngleMode, Func};
use crate::number::{Number, add_f64, clean};
use crate::parser::{Ast, BinaryOp, Node, NodeId, RawUnit, Target, UnaryOp};
use crate::session::Session;
use crate::units::{self, ANGLE, Quantity, TIME, Unit, calendar_months, duration, duration_parts};
use crate::value::{Moment, Value};

type Outcome<T = Value> = Result<T, Fail>;

/// Evaluates to a value and how to show it.
pub(crate) fn evaluate(ast: &Ast, session: &Session) -> Result<(Value, Style), MathError> {
    let mut evaluator = Evaluator {
        ast,
        session,
        values: Vec::with_capacity(ast.nodes.len()),
        now: OnceCell::new(),
        seconds_matter: Cell::new(false),
        relative: relative_date(ast),
    };
    for (node, span) in &ast.nodes {
        let value = evaluator.node(node).map_err(|fail| {
            // For a division by zero, the zero is what to underline.
            let span = match (fail.kind, node) {
                (MathErrorKind::DivisionByZero, Node::Binary { op, right, .. })
                    if *op != BinaryOp::Pow =>
                {
                    ast.nodes[*right].1
                }
                _ => *span,
            };
            fail.at(span)
        })?;
        evaluator.values.push(value);
    }
    let Some(value) = evaluator.values.pop() else {
        return Err(
            Fail::new(MathErrorKind::Empty, "there is nothing to calculate").at(Span::default()),
        );
    };
    let style = evaluator.style(&value);
    Ok((value, style))
}

struct Evaluator<'a> {
    ast: &'a Ast,
    session: &'a Session,
    /// The value of each node evaluated so far.
    values: Vec<Value>,
    /// Read once, so that `now - now` is zero.
    now: OnceCell<Moment>,
    /// Set when a number of seconds is added to a point in time.
    seconds_matter: Cell<bool>,
    relative: Option<RelativeDate>,
}

/// The date without a year in `until dec 25` (the next one) or `since dec 25 at 9:00` (the last one).
struct RelativeDate {
    node: NodeId,
    /// 1 for the next, -1 for the last one.
    direction: i32,
    time: Option<(u8, u8, u8)>,
}

fn relative_date(ast: &Ast) -> Option<RelativeDate> {
    ast.nodes.iter().find_map(|(node, _)| {
        let (end, direction) = match node {
            Node::Between {
                from: None,
                to: Some(end),
                ..
            } => (*end, 1),
            Node::Between {
                from: Some(end),
                to: None,
                ..
            } => (*end, -1),
            _ => return None,
        };
        let (node, time) = match ast.nodes[end].0 {
            Node::Time(Some(date), time) => (date, Some(time)),
            _ => (end, None),
        };
        matches!(ast.nodes[node].0, Node::Date { year: None, .. }).then_some(RelativeDate {
            node,
            direction,
            time,
        })
    })
}

impl Evaluator<'_> {
    fn style(&self, value: &Value) -> Style {
        let last = self.ast.nodes.last().map(|(node, _)| node);
        match last {
            Some(Node::Convert(_, Target::Radix(radix))) => return Style::Radix(*radix),
            Some(Node::Convert(_, Target::Units(list))) if list.len() > 1 => {
                return Style::Split(sorted_units(list));
            }
            _ => {}
        }
        if matches!(value, Value::Moment(_)) && self.seconds_matter.get() {
            return Style::Seconds;
        }
        let Value::Quantity(quantity) = value else {
            return Style::Plain;
        };
        // 1.5 h reads as 1 h 30 min; less than one unit stays a fraction, as asked.
        let count = clean(quantity.value);
        if count.abs() < 1.0 || count.fract() == 0.0 {
            return Style::Plain;
        }
        let Some(parts) = duration_parts(&quantity.unit) else {
            return Style::Plain;
        };
        // A year is no whole number of minutes: 365.2425 days says more than its seconds.
        let is_days = quantity
            .unit
            .as_row()
            .is_some_and(|row| row.factor >= 86_400.0);
        let minutes = quantity.base_value() / 60.0;
        let is_clock_time = matches!(last, Some(Node::Between { .. }));
        if is_days && !is_clock_time && (minutes - minutes.round()).abs() > 1e-6 {
            return Style::Plain;
        }
        Style::Split(parts)
    }

    fn value(&self, id: NodeId) -> &Value {
        &self.values[id]
    }

    fn now(&self) -> Outcome<Moment> {
        if let Some(now) = self.now.get() {
            return Ok(*now);
        }
        let clock = self.session.clock();
        let unix_time = clock.unix_time();
        let local = clock.local(unix_time).ok_or_else(out_of_range)?;
        Ok(*self.now.get_or_init(|| Moment {
            local,
            unix_time: Some(unix_time),
        }))
    }

    fn node(&self, node: &Node) -> Outcome {
        match node {
            Node::Number { value, .. } => Ok(Value::Number(*value)),
            Node::Constant(value) => Ok(Value::Number(Number::Float(*value))),
            Node::Stored(value) => Ok(value.clone()),
            Node::Unit(raw) => self.with_unit(1.0, raw),
            Node::Scale(id, raw) => {
                let number = scalar(self.value(*id))?;
                self.with_unit(number.to_f64(), raw)
            }
            Node::Compound(parts) => {
                let quantities: Vec<_> = parts
                    .iter()
                    .filter_map(|id| match self.value(*id) {
                        Value::Quantity(quantity) => Some(quantity),
                        _ => None,
                    })
                    .collect();
                let ([first, ..], [.., last]) = (&quantities[..], &quantities[..]) else {
                    return Err(Fail::mismatch("these parts do not form an amount"));
                };
                // Summed in the smallest unit, where the parts are usually whole and the sum is exact.
                let mut total = 0.0;
                for part in &quantities {
                    total += part.value * part.factor_to(&last.unit, None)?;
                }
                quantity(
                    total * last.factor_to(&first.unit, None)?,
                    first.unit.clone(),
                )
            }
            Node::Unary(op, id) => unary(*op, self.value(*id)),
            Node::Binary {
                op, left, right, ..
            } => self.binary(*op, *left, *right),
            Node::Call { func, args, .. } => {
                let args: Vec<_> = args.iter().map(|id| self.value(*id)).collect();
                self.call(*func, &args)
            }
            Node::Convert(id, target) => {
                if let Target::Units(list) = target {
                    // Months between dates are counted, not converted from a mean length.
                    if let (Node::Between { unit, from, to }, [raw]) =
                        (&self.ast.nodes[*id].0, &list[..])
                        && Unit::from_parts(raw).dim() == TIME
                        && [Some(raw), unit.as_ref()]
                            .into_iter()
                            .flatten()
                            .any(|raw| calendar_months(&Unit::from_parts(raw)).is_some())
                    {
                        return self.between(Some(raw), *from, *to);
                    }
                    if Unit::from_parts(&list[0]).dim() == TIME
                        && let Some(weeks) = self.as_weeks(*id)
                    {
                        return self.convert(&Value::Quantity(weeks), target);
                    }
                }
                self.convert(self.value(*id), target)
            }
            Node::PercentOf { part, whole } => {
                self.percent_of(self.value(*part), self.value(*whole))
            }
            Node::WholeOf { part, percent } => {
                let Value::Percent(percent) = self.value(*percent) else {
                    return Err(Fail::mismatch("expected a percentage before 'of what'"));
                };
                let share = Value::Number(Number::exact(*percent).div(Number::Int(100))?);
                self.divide(self.value(*part), &share)
            }
            Node::Now => Ok(Value::Moment(self.now()?)),
            Node::Today(days) => add_days(self.now()?.local.date, *days).map(Value::Date),
            Node::Date { year, month, day } => {
                let date = match (year, &self.relative) {
                    (Some(year), _) => Date::new(*year, *month, *day),
                    // The date being evaluated gets the next place in `values`.
                    (None, Some(relative)) if relative.node == self.values.len() => {
                        self.nearest(relative, *month, *day)?
                    }
                    (None, _) => Date::new(self.now()?.local.date.year(), *month, *day),
                };
                date.map(Value::Date)
                    .ok_or_else(|| Fail::new(MathErrorKind::InvalidDate, "there is no such date"))
            }
            Node::Time(date, (hour, minute, second)) => {
                let date = match date.map(|id| self.value(id)) {
                    Some(Value::Date(date)) => *date,
                    Some(other) => {
                        return Err(Fail::mismatch(format!(
                            "a time of day does not go with {}",
                            other.describe()
                        )));
                    }
                    None => self.now()?.local.date,
                };
                DateTime::new(date, *hour, *minute, *second)
                    .map(moment)
                    .ok_or_else(|| Fail::new(MathErrorKind::InvalidDate, "there is no such time"))
            }
            Node::Between { unit, from, to } => self.between(unit.as_ref(), *from, *to),
            Node::Ago(id) => {
                let weeks = self.as_weeks(*id);
                let quantity = match (&weeks, self.value(*id)) {
                    (Some(weeks), _) => weeks,
                    (None, Value::Quantity(quantity)) => quantity,
                    _ => return Err(Fail::mismatch("expected a duration before 'ago'")),
                };
                let whole_days = quantity
                    .unit
                    .as_row()
                    .is_some_and(|row| row.factor >= 86_400.0);
                let start = if whole_days {
                    Value::Date(self.now()?.local.date)
                } else {
                    Value::Moment(self.now()?)
                };
                self.shift_by_node(&start, *id, -1)
            }
        }
    }

    fn with_unit(&self, value: f64, raw: &RawUnit) -> Outcome {
        let (factor, unit) = units::combine(raw, self.session.rates())?;
        amount(value * factor, unit)
    }

    fn binary(&self, op: BinaryOp, left_id: NodeId, right_id: NodeId) -> Outcome {
        let (left, right) = (self.value(left_id), self.value(right_id));
        match op {
            BinaryOp::Add | BinaryOp::Sub => {
                let sign = if op == BinaryOp::Add { 1 } else { -1 };
                match (left, right) {
                    (Value::Date(_) | Value::Moment(_), Value::Quantity(_)) => {
                        self.shift_by_node(left, right_id, sign)
                    }
                    (Value::Quantity(_), Value::Date(_) | Value::Moment(_)) if sign > 0 => {
                        self.shift_by_node(right, left_id, 1)
                    }
                    _ => {
                        // `2w + 3 days`
                        let as_time = |id, other: &Value| {
                            let is_time =
                                matches!(other, Value::Quantity(q) if q.unit.dim() == TIME);
                            self.as_weeks(id).filter(|_| is_time).map(Value::Quantity)
                        };
                        let left_weeks = as_time(left_id, right);
                        let right_weeks = as_time(right_id, left);
                        self.add(
                            left_weeks.as_ref().unwrap_or(left),
                            right_weeks.as_ref().unwrap_or(right),
                            sign,
                        )
                    }
                }
            }
            BinaryOp::Mul => self.multiply(left, right),
            BinaryOp::Div => self.divide(left, right),
            BinaryOp::Mod => self.modulo(left, right),
            BinaryOp::Pow => power(left, right),
            BinaryOp::Of => match left {
                Value::Percent(percent) => take_percent(right, *percent),
                Value::Number(_) => self.multiply(left, right),
                _ => Err(Fail::mismatch("expected a percentage before 'of'")),
            },
            BinaryOp::Off => match left {
                Value::Percent(percent) => take_percent(right, 100.0 - percent),
                _ => Err(Fail::mismatch("expected a percentage before 'off'")),
            },
            BinaryOp::And | BinaryOp::Or | BinaryOp::Xor | BinaryOp::Shl | BinaryOp::Shr => {
                bitwise(op, left, right)
            }
        }
    }

    /// `left + sign * right`
    fn add(&self, left: &Value, right: &Value, sign: i32) -> Outcome {
        let mismatch = || {
            let (verb, link) = if sign > 0 {
                ("add", "to")
            } else {
                ("subtract", "from")
            };
            Err(Fail::mismatch(format!(
                "cannot {verb} {} {link} {}",
                right.describe(),
                left.describe()
            )))
        };
        match (left, right) {
            (Value::Percent(a), Value::Percent(b)) => percent(add_f64(*a, f64::from(sign) * b)),
            (_, Value::Percent(p)) if !matches!(left, Value::Date(_) | Value::Moment(_)) => {
                let change = take_percent(left, *p)?;
                self.add(left, &change, sign)
            }
            (Value::Number(_) | Value::Percent(_), Value::Number(b)) => {
                let a = scalar(left)?;
                let sum = if sign > 0 { a.add(*b) } else { a.sub(*b) };
                sum.map(Value::Number)
            }
            (Value::Quantity(a), Value::Quantity(b)) => {
                if a.unit.dim() != b.unit.dim() {
                    return mismatch();
                }
                let factor = if a.unit == b.unit {
                    1.0
                } else {
                    b.factor_to(&a.unit, self.session.rates())?
                };
                let sum = add_f64(a.value, f64::from(sign) * b.value * factor);
                // Not rounded here: a conversion to a smaller unit would multiply the error.
                quantity(sum, a.unit.clone())
            }
            (Value::Date(_) | Value::Moment(_), Value::Date(_) | Value::Moment(_)) if sign < 0 => {
                self.difference(right, left)
            }
            _ => mismatch(),
        }
    }

    fn multiply(&self, left: &Value, right: &Value) -> Outcome {
        match (left, right) {
            (Value::Percent(_) | Value::Number(_), Value::Percent(_) | Value::Number(_)) => {
                scalar(left)?.mul(scalar(right)?).map(Value::Number)
            }
            (Value::Quantity(q), other) | (other, Value::Quantity(q))
                if matches!(other, Value::Number(_) | Value::Percent(_)) =>
            {
                quantity(q.value * scalar(other)?.to_f64(), q.unit.clone())
            }
            (Value::Quantity(a), Value::Quantity(b)) => {
                let (value, unit) = a.multiply(b, 1, self.session.rates())?;
                amount(value, unit)
            }
            _ => Err(Fail::mismatch(format!(
                "cannot multiply {} by {}",
                left.describe(),
                right.describe()
            ))),
        }
    }

    fn divide(&self, left: &Value, right: &Value) -> Outcome {
        match (left, right) {
            (Value::Percent(a), Value::Number(b)) => percent(Number::exact(*a).div(*b)?.to_f64()),
            (Value::Percent(_) | Value::Number(_), Value::Percent(_) | Value::Number(_)) => {
                scalar(left)?.div(scalar(right)?).map(Value::Number)
            }
            (Value::Quantity(q), Value::Number(_) | Value::Percent(_)) => {
                let divisor = scalar(right)?.to_f64();
                if divisor == 0.0 {
                    return Err(Fail::zero_division());
                }
                quantity(q.value / divisor, q.unit.clone())
            }
            (Value::Number(_) | Value::Percent(_), Value::Quantity(q)) => {
                let (inverse, unit) = q.powi(-1)?;
                amount(scalar(left)?.to_f64() * inverse, unit)
            }
            (Value::Quantity(a), Value::Quantity(b)) => {
                let (value, unit) = a.multiply(b, -1, self.session.rates())?;
                amount(value, unit)
            }
            _ => Err(Fail::mismatch(format!(
                "cannot divide {} by {}",
                left.describe(),
                right.describe()
            ))),
        }
    }

    fn modulo(&self, left: &Value, right: &Value) -> Outcome {
        match (left, right) {
            (Value::Quantity(a), Value::Quantity(b)) => {
                let b = b.convert(&a.unit, self.session.rates())?;
                let rest = Number::Float(a.value).rem(Number::Float(b.value))?;
                quantity(rest.to_f64(), a.unit.clone())
            }
            (Value::Quantity(a), Value::Number(b)) => {
                let rest = Number::Float(a.value).rem(*b)?;
                quantity(rest.to_f64(), a.unit.clone())
            }
            _ => scalar(left)?.rem(scalar(right)?).map(Value::Number),
        }
    }

    fn percent_of(&self, part: &Value, whole: &Value) -> Outcome {
        let ratio = scalar(&self.divide(part, whole)?)?;
        percent(clean(ratio.to_f64() * 100.0))
    }

    fn convert(&self, value: &Value, target: &Target) -> Outcome {
        match target {
            Target::Radix(radix) => {
                let number = scalar(value)?;
                if *radix == 10 {
                    return Ok(Value::Number(number));
                }
                number
                    .integer("only whole numbers can be written in another base")
                    .map(|int| Value::Number(Number::Int(int)))
            }
            Target::Percent => match value {
                Value::Percent(_) => Ok(value.clone()),
                _ => percent(clean(scalar(value)?.to_f64() * 100.0)),
            },
            Target::Units(list) => {
                // Splitting starts at the largest unit, wherever it was typed.
                let sorted = sorted_units(list);
                let unit = match list.as_slice() {
                    [raw] => self.target_unit(raw)?,
                    _ => {
                        if sorted.iter().any(|unit| unit.dim() != sorted[0].dim()) {
                            return Err(Fail::mismatch("these units measure different things"));
                        }
                        if sorted.iter().any(|unit| unit.as_row().is_none()) {
                            return Err(Fail::mismatch("a result cannot be split into these"));
                        }
                        sorted[0].clone()
                    }
                };
                self.to_unit(value, &unit).map(Value::Quantity)
            }
        }
    }

    fn target_unit(&self, raw: &RawUnit) -> Outcome<Unit> {
        match units::combine(raw, self.session.rates())? {
            // A typed `m/km` or `km*m` folds to a factor that no label could show.
            (1.0, Some(unit)) => Ok(unit),
            _ => Err(Fail::mismatch(
                "this unit mixes several units of the same kind",
            )),
        }
    }

    fn to_unit(&self, value: &Value, unit: &Unit) -> Outcome<Quantity> {
        match value {
            Value::Quantity(quantity) => quantity.convert(unit, self.session.rates()),
            // `asin(1) in deg`: a plain number is an angle in the current mode.
            Value::Number(number) if unit.dim() == ANGLE => {
                let current = match self.session.angle_mode() {
                    AngleMode::Radians => "rad",
                    AngleMode::Degrees => "°",
                };
                Quantity::new(number.to_f64(), Unit::named(current)).convert(unit, None)
            }
            _ => Err(Fail::mismatch(format!(
                "cannot convert {} to {unit}",
                value.describe()
            ))),
        }
    }

    // ---- functions ----

    fn call(&self, func: Func, args: &[&Value]) -> Outcome {
        let mode = self.session.angle_mode();
        if let ([Value::Quantity(q)], true) = (args, func.takes_angle()) {
            if q.unit.dim() != ANGLE {
                return Err(Fail::mismatch(format!(
                    "expected an angle, not {}",
                    args[0].describe()
                )));
            }
            let is_radians = q.unit.as_row().is_some_and(|row| row.symbol == "rad");
            let (value, mode) = if is_radians {
                (q.value, AngleMode::Radians)
            } else {
                let degrees = q.convert(&Unit::named("°"), None)?;
                (degrees.value, AngleMode::Degrees)
            };
            return func.call(&[Number::Float(value)], mode).map(Value::Number);
        }
        if let [Value::Quantity(q)] = args {
            match func {
                Func::Sqrt if q.value < 0.0 => {
                    return Err(Fail::domain("a negative number has no real square root"));
                }
                Func::Sqrt => return q.root(2, q.value.sqrt()).map(Value::Quantity),
                Func::Cbrt => return q.root(3, q.value.cbrt()).map(Value::Quantity),
                Func::Sign => {
                    return func
                        .call(&[Number::Float(q.value)], mode)
                        .map(Value::Number);
                }
                _ => {}
            }
        }
        // The digits of `round` are a number whatever is being rounded.
        let (list, digits) = match (func, args) {
            (Func::Round, [value, digits]) => (&args[..1], Some((value, scalar(digits)?))),
            _ => (args, None),
        };
        let wrap: Box<dyn Fn(Number) -> Outcome> = match list[0] {
            Value::Quantity(first) if func.keeps_unit() => {
                let unit = first.unit.clone();
                Box::new(move |number| quantity(number.to_f64(), unit.clone()))
            }
            Value::Percent(_)
                if func.keeps_unit() && list.iter().all(|v| matches!(v, Value::Percent(_))) =>
            {
                Box::new(|number| percent(number.to_f64()))
            }
            _ => {
                let mut numbers = args
                    .iter()
                    .map(|value| scalar(value))
                    .collect::<Outcome<Vec<_>>>()?;
                if let Some((_, digits)) = digits {
                    numbers[1] = digits;
                }
                return func.call(&numbers, mode).map(Value::Number);
            }
        };
        let mut numbers = Vec::with_capacity(args.len());
        for value in list {
            numbers.push(match (list[0], *value) {
                (Value::Quantity(first), Value::Quantity(q)) => {
                    Number::Float(q.convert(&first.unit, self.session.rates())?.value)
                }
                (Value::Percent(_), Value::Percent(p)) => Number::Float(*p),
                (first, other) => {
                    return Err(Fail::mismatch(format!(
                        "cannot mix {} and {}",
                        first.describe(),
                        other.describe()
                    )));
                }
            });
        }
        numbers.extend(digits.map(|(_, digits)| digits));
        wrap(func.call(&numbers, mode)?)
    }

    // ---- dates ----

    /// Adds a duration to a date, part by part if it was typed as `1 month 3 days`.
    fn shift_by_node(&self, start: &Value, duration: NodeId, sign: i32) -> Outcome {
        let mut parts = vec![duration];
        if let Node::Compound(typed) = &self.ast.nodes[duration].0 {
            parts.clone_from(typed);
        }
        let mut date = start.clone();
        for part in parts {
            let weeks = self.as_weeks(part);
            let quantity = match (&weeks, self.value(part)) {
                (Some(weeks), _) => weeks,
                (None, Value::Quantity(quantity)) => quantity,
                _ => return Err(Fail::mismatch("expected a duration here")),
            };
            date = self.shift(&date, quantity, sign)?;
        }
        Ok(date)
    }

    /// The amount of a node in weeks, if it was typed as `2w`. By itself that is two watts.
    fn as_weeks(&self, id: NodeId) -> Option<Quantity> {
        match self.value(id) {
            Value::Quantity(quantity) if self.ast.weeks.contains(&id) => {
                Some(Quantity::new(quantity.value, Unit::named("week")))
            }
            _ => None,
        }
    }

    fn shift(&self, start: &Value, by: &Quantity, sign: i32) -> Outcome {
        if by.unit.dim() != TIME {
            return Err(Fail::mismatch(format!(
                "cannot add {} to a date",
                by.unit.category().describe()
            )));
        }
        let sign = f64::from(sign);
        let not_a_date = || Err(Fail::mismatch("expected a date here"));
        if let Some(months) = calendar_months(&by.unit) {
            let months = sign * by.value * months;
            if months.fract() == 0.0 {
                // Saturates for absurd counts, which are then out of range.
                let move_date =
                    |date: Date| date.add_months(months as i64).ok_or_else(out_of_range);
                return match start {
                    Value::Date(date) => move_date(*date).map(Value::Date),
                    Value::Moment(at) => {
                        let date = move_date(at.local.date)?;
                        Ok(Value::Moment(
                            self.move_to(at, DateTime { date, ..at.local }),
                        ))
                    }
                    _ => not_a_date(),
                };
            }
        }
        let seconds = (sign * by.base_value()).round();
        if seconds.abs() > 1e12 {
            return Err(out_of_range());
        }
        let seconds = seconds as i64;
        match start {
            Value::Date(date) if seconds % DAY_SECONDS == 0 => {
                add_days(*date, seconds / DAY_SECONDS).map(Value::Date)
            }
            Value::Date(date) => add_seconds(DateTime::midnight(*date), seconds).map(moment),
            Value::Moment(at) => {
                let is_clock_time = by.unit.as_row().is_some_and(|row| row.factor < 86_400.0);
                let Some(unix_time) = at.unix_time.filter(|_| is_clock_time) else {
                    let local = add_seconds(at.local, seconds)?;
                    return Ok(Value::Moment(self.move_to(at, local)));
                };
                if seconds % 60 != 0 {
                    self.seconds_matter.set(true);
                }
                let unix_time = unix_time.saturating_add(seconds);
                let local = self.session.clock().local(unix_time);
                Ok(Value::Moment(Moment {
                    local: local.ok_or_else(out_of_range)?,
                    unix_time: Some(unix_time),
                }))
            }
            _ => not_a_date(),
        }
    }

    /// The moment at which the clock shows `local`, found from a known moment. There is none with a Unix
    /// time if a daylight saving change skips that local time.
    fn move_to(&self, from: &Moment, local: DateTime) -> Moment {
        let clock = self.session.clock();
        let unix_time = from.unix_time.and_then(|unix_time| {
            let guess = unix_time.checked_add(local.to_seconds() - from.local.to_seconds())?;
            // The guess is off by the change of the zone's offset, if there was one in between.
            let shown = clock.local(guess)?;
            let unix_time = guess.checked_add(local.to_seconds() - shown.to_seconds())?;
            (clock.local(unix_time) == Some(local)).then_some(unix_time)
        });
        Moment { local, unix_time }
    }

    /// Seconds from one date to another: those that pass if `elapsed`, else the difference of the wall clocks,
    /// which is what days are counted in. The two differ across a daylight saving change.
    fn seconds_between(&self, from: &Value, to: &Value, elapsed: bool) -> Outcome<i64> {
        let (start, end) = (wall(from)?, wall(to)?);
        // A typed time has no Unix time by itself, but it can be found from a known moment.
        let known = [from, to].into_iter().find_map(|value| match value {
            Value::Moment(at) if at.unix_time.is_some() => Some(at),
            _ => None,
        });
        if let (Some(known), true) = (known, elapsed) {
            let unix_time = |value: &Value, local| match value {
                Value::Moment(Moment {
                    unix_time: Some(unix_time),
                    ..
                }) => Some(*unix_time),
                _ => self.move_to(known, local).unix_time,
            };
            if let (Some(from), Some(to)) = (unix_time(from, start), unix_time(to, end)) {
                return Ok(to.saturating_sub(from));
            }
        }
        Ok(end.to_seconds() - start.to_seconds())
    }

    /// The time from one date to another, in days between dates and in what fits otherwise.
    fn difference(&self, from: &Value, to: &Value) -> Outcome {
        let seconds = self.seconds_between(from, to, true)?;
        if let (Value::Date(_), Value::Date(_)) = (from, to) {
            return quantity(seconds as f64 / DAY_SECONDS as f64, Unit::named("day"));
        }
        Ok(Value::Quantity(duration(seconds as f64)))
    }

    fn between(&self, raw: Option<&RawUnit>, from: Option<NodeId>, to: Option<NodeId>) -> Outcome {
        let unit = raw.map(|raw| self.target_unit(raw)).transpose()?;
        if let Some(unit) = &unit
            && unit.dim() != TIME
        {
            return Err(Fail::mismatch(format!(
                "the time between dates cannot be {}",
                unit.category().describe()
            )));
        }
        let counts_days = unit
            .as_ref()
            .and_then(Unit::as_row)
            .is_some_and(|row| row.factor >= 86_400.0);
        // Days are counted between calendar dates, hours from this very moment.
        let present = |other: Option<NodeId>| {
            let to_date = other.is_some_and(|id| matches!(self.value(id), Value::Date(_)));
            let now = self.now()?;
            Ok(if counts_days && to_date {
                Value::Date(now.local.date)
            } else {
                Value::Moment(now)
            })
        };
        let from_value = match from {
            Some(id) => self.value(id).clone(),
            None => present(to)?,
        };
        let to_value = match to {
            Some(id) => self.value(id).clone(),
            None => present(from)?,
        };
        let Some(unit) = unit else {
            return self.difference(&from_value, &to_value);
        };
        if let Some(months) = calendar_months(&unit) {
            let count = months_between(wall(&from_value)?, wall(&to_value)?);
            return quantity(count / months, unit);
        }
        let seconds = self.seconds_between(&from_value, &to_value, !counts_days)? as f64;
        Quantity::new(seconds, Unit::named("s"))
            .convert(&unit, None)
            .map(Value::Quantity)
    }

    /// The first day with this month and day, from today on in the direction. Leap days are at most eight
    /// years apart.
    fn nearest(&self, relative: &RelativeDate, month: u8, day: u8) -> Outcome<Option<Date>> {
        let now = self.now()?.local;
        let wrong_side = if relative.direction > 0 {
            Ordering::Less
        } else {
            Ordering::Greater
        };
        // By the day, or to the second if a time was typed.
        let side = |date: Date| match relative.time {
            Some((hour, minute, second)) => {
                DateTime::new(date, hour, minute, second).map(|at| at.cmp(&now))
            }
            None => Some(date.cmp(&now.date)),
        };
        Ok((0..=8)
            .filter_map(|years| Date::new(now.date.year() + relative.direction * years, month, day))
            .find(|date| side(*date) != Some(wrong_side)))
    }
}

fn sorted_units(list: &[RawUnit]) -> Vec<Unit> {
    let mut units: Vec<Unit> = list.iter().map(|parts| Unit::from_parts(parts)).collect();
    let size = |unit: &Unit| unit.as_row().map_or(0.0, |row| row.factor);
    units.sort_by(|a, b| size(b).total_cmp(&size(a)));
    units.dedup();
    units
}

fn moment(local: DateTime) -> Value {
    Value::Moment(Moment {
        local,
        unix_time: None,
    })
}

fn add_days(date: Date, days: i64) -> Outcome<Date> {
    Date::from_days(date.to_days() + days).ok_or_else(out_of_range)
}

fn add_seconds(at: DateTime, seconds: i64) -> Outcome<DateTime> {
    DateTime::from_seconds(at.to_seconds() + seconds).ok_or_else(out_of_range)
}

/// What the wall clock shows at a date or a point in time.
fn wall(value: &Value) -> Outcome<DateTime> {
    match value {
        Value::Date(date) => Ok(DateTime::midnight(*date)),
        Value::Moment(at) => Ok(at.local),
        other => Err(Fail::mismatch(format!(
            "expected a date, not {}",
            other.describe()
        ))),
    }
}

/// Whole calendar months, plus the rest as a fraction of the month it falls into. This is the inverse of
/// adding months to a date.
fn months_between(from: DateTime, to: DateTime) -> f64 {
    if to < from {
        return -months_between(to, from);
    }
    let after = |months: i64| {
        let date = from.date.add_months(months)?;
        Some(DateTime { date, ..from })
    };
    let index = |date: Date| i64::from(date.year()) * 12 + i64::from(date.month());
    let mut whole = index(to.date) - index(from.date);
    if after(whole).is_none_or(|at| at > to) {
        whole -= 1;
    }
    let Some(start) = after(whole) else {
        return whole as f64;
    };
    let rest = to.to_seconds() - start.to_seconds();
    // Only December 9999, which has 31 days, has no next month.
    let length = after(whole + 1).map_or(31 * DAY_SECONDS, |end| {
        end.to_seconds() - start.to_seconds()
    });
    whole as f64 + rest as f64 / length as f64
}

fn quantity(value: f64, unit: Unit) -> Outcome {
    match Number::finite(value)? {
        Number::Float(value) => Ok(Value::Quantity(Quantity::new(value, unit))),
        // `finite` only makes floats.
        Number::Int(int) => Ok(Value::Quantity(Quantity::new(int as f64, unit))),
    }
}

/// A quantity, or a plain number if its units cancelled out.
fn amount(value: f64, unit: Option<Unit>) -> Outcome {
    match unit {
        Some(unit) => quantity(value, unit),
        None => {
            Number::finite(value)?;
            Ok(Value::Number(Number::exact(value)))
        }
    }
}

fn percent(value: f64) -> Outcome {
    Number::finite(value).map(|number| Value::Percent(number.to_f64()))
}

/// The value as a plain number; a percentage counts as its fraction.
fn scalar(value: &Value) -> Outcome<Number> {
    match value {
        Value::Number(number) => Ok(*number),
        Value::Percent(percent) => Number::exact(*percent).div(Number::Int(100)),
        other => Err(Fail::mismatch(format!(
            "expected a plain number, not {}",
            other.describe()
        ))),
    }
}

/// `percent` percent of a value. Multiplies first, so that 15% of 80 is exact.
fn take_percent(value: &Value, percent_value: f64) -> Outcome {
    let share = Number::exact(percent_value);
    let hundred = Number::Int(100);
    match value {
        Value::Quantity(q) => quantity(q.value * percent_value / 100.0, q.unit.clone()),
        Value::Percent(p) => percent(Number::exact(*p).mul(share)?.div(hundred)?.to_f64()),
        _ => scalar(value)?.mul(share)?.div(hundred).map(Value::Number),
    }
}

fn unary(op: UnaryOp, value: &Value) -> Outcome {
    match (op, value) {
        (UnaryOp::Plus, Value::Number(_) | Value::Percent(_) | Value::Quantity(_)) => {
            Ok(value.clone())
        }
        (UnaryOp::Neg, Value::Number(number)) => Ok(Value::Number(number.neg())),
        (UnaryOp::Neg, Value::Percent(p)) => Ok(Value::Percent(-p)),
        (UnaryOp::Neg, Value::Quantity(q)) => quantity(-q.value, q.unit.clone()),
        (UnaryOp::Neg | UnaryOp::Plus, other) => {
            Err(Fail::mismatch(format!("{} has no sign", other.describe())))
        }
        (UnaryOp::Not, _) => Ok(Value::Number(Number::Int(!integer(value)?))),
        (UnaryOp::Percent, _) => percent(scalar(value)?.to_f64()),
        (UnaryOp::Factorial, _) => functions::factorial(scalar(value)?).map(Value::Number),
    }
}

fn power(base: &Value, exponent: &Value) -> Outcome {
    let exponent = scalar(exponent)?;
    let Value::Quantity(q) = base else {
        return scalar(base)?.pow(exponent).map(Value::Number);
    };
    let whole = exponent.integer("").ok();
    match whole.and_then(|i| i32::try_from(i).ok()) {
        Some(0) => Ok(Value::Number(Number::Int(1))),
        Some(exponent) => {
            let (value, unit) = q.powi(exponent)?;
            amount(value, unit)
        }
        None => Err(Fail::mismatch(format!(
            "{} can only be raised to a whole power",
            base.describe()
        ))),
    }
}

fn integer(value: &Value) -> Outcome<i128> {
    let message = "bitwise operations need whole numbers";
    match value {
        Value::Number(number) => number.integer(message),
        _ => Err(Fail::domain(message)),
    }
}

fn bitwise(op: BinaryOp, left: &Value, right: &Value) -> Outcome {
    let (a, b) = (integer(left)?, integer(right)?);
    if !matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
        return Ok(Value::Number(Number::Int(match op {
            BinaryOp::And => a & b,
            BinaryOp::Or => a | b,
            _ => a ^ b,
        })));
    }
    let Ok(count) = u32::try_from(b) else {
        return Err(if b < 0 {
            Fail::domain("cannot shift by a negative number of bits")
        } else {
            Fail::overflow()
        });
    };
    if op == BinaryOp::Shr {
        // Shifting everything out leaves the sign.
        return Ok(Value::Number(Number::Int(a >> count.min(127))));
    }
    // Multiplying by the power of two falls back to floating point like all integer arithmetic.
    let factor = Number::Int(2).pow(Number::Int(count.into()))?;
    Number::Int(a).mul(factor).map(Value::Number)
}
