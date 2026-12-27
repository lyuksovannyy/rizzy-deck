//! Tokens to a flat expression tree.
//!
//! The tree is an arena in which every node comes after its children. Evaluation walks it front to back, so
//! neither evaluating nor dropping a long `1+1+1+...` recurses. Only the parser itself recurses, and it
//! counts how deep.
//!
//! Precedence, loosest first: conversions (`in`, `to`, `as`, `ago`, `from`), `or`, `xor`, `and`, shifts, `+ -`,
//! `* / mod of off` and implicit multiplication, signs and `not`, `^` (to the right), postfix `! % unit`.

use crate::date::{Date, month_from_name};
use crate::error::{Fail, MathError, MathErrorKind, Span};
use crate::functions::{self, Func};
use crate::lexer::{Tok, Token, lex};
use crate::number::Number;
use crate::session::Session;
use crate::units::{self, Dim, MAX_UNIT_WORDS, TIME, Unit, UnitRef};
use crate::value::Value;
use crate::{MAX_DEPTH, currency};

pub(crate) type NodeId = usize;

/// A product of units as typed, not yet folded together.
pub(crate) type RawUnit = Vec<(UnitRef, i32)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    /// `15% of 80`
    Of,
    /// `20% off 50`
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    Neg,
    Plus,
    Not,
    Percent,
    Factorial,
}

#[derive(Clone, Debug)]
pub(crate) enum Target {
    Radix(u32),
    Percent,
    /// One unit, or several to split into (`ft in`).
    Units(Vec<RawUnit>),
}

#[derive(Clone, Debug)]
pub(crate) enum Node {
    /// A literal; `based` marks `0x` and friends.
    Number {
        value: Number,
        based: bool,
    },
    Constant(f64),
    /// A variable or `ans`.
    Stored(Value),
    /// A unit without a number, which counts as one.
    Unit(RawUnit),
    /// A value followed by a unit.
    Scale(NodeId, RawUnit),
    /// `5 ft 3 in`
    Compound(Vec<NodeId>),
    Unary(UnaryOp, NodeId),
    Binary {
        op: BinaryOp,
        left: NodeId,
        right: NodeId,
        /// Multiplication without a sign.
        implicit: bool,
    },
    Call {
        func: Func,
        args: Vec<NodeId>,
        parens: bool,
    },
    Convert(NodeId, Target),
    /// `part as % of whole`
    PercentOf {
        part: NodeId,
        whole: NodeId,
    },
    /// `part is percent of what`
    WholeOf {
        part: NodeId,
        percent: NodeId,
    },
    Now,
    /// Days from today.
    Today(i64),
    /// A date, without a year if none was given.
    Date {
        year: Option<i32>,
        month: u8,
        day: u8,
    },
    /// A time on a day, today if none was given.
    Time(Option<NodeId>, (u8, u8, u8)),
    /// The time from one moment to another; a missing end is now.
    Between {
        unit: Option<RawUnit>,
        from: Option<NodeId>,
        to: Option<NodeId>,
    },
    /// A duration before now.
    Ago(NodeId),
}

/// A parsed input: nodes in dependency order, the last of which is the result.
#[derive(Debug)]
pub(crate) struct Ast {
    pub nodes: Vec<(Node, Span)>,
    /// The variable to assign the result to.
    pub assign: Option<String>,
    /// Amounts typed with a lower-case `w`. They are watts, or weeks where only a duration makes sense.
    pub weeks: Vec<NodeId>,
}

/// Parses an input. With `units_first`, a name that is both a variable and a unit means the unit.
pub(crate) fn parse(input: &str, session: &Session, units_first: bool) -> Result<Ast, MathError> {
    let tokens = lex(input, session.number_format())?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        nodes: Vec::new(),
        session,
        units_first,
        depth: 0,
        no_units: false,
        weeks: Vec::new(),
    };
    let assign = parser.statement()?;
    Ok(Ast {
        nodes: parser.nodes,
        assign,
        weeks: parser.weeks,
    })
}

struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    nodes: Vec<(Node, Span)>,
    session: &'a Session,
    units_first: bool,
    depth: usize,
    /// Set in exponents: the unit in `10^3 km` belongs to the power.
    no_units: bool,
    /// See [`Ast::weeks`].
    weeks: Vec<NodeId>,
}

type Parsed<T = NodeId> = Result<T, MathError>;

/// Words with a grammatical role, which therefore are never operands.
/// Whether a lower-case word has a meaning of its own in a calculation.
pub(crate) fn is_reserved(word: &str) -> bool {
    is_keyword(word)
        || constant(word).is_some()
        || matches!(
            word,
            "ans" | "now" | "today" | "tomorrow" | "yesterday" | "x"
        )
}

fn is_keyword(word: &str) -> bool {
    matches!(
        word,
        "to" | "in"
            | "into"
            | "as"
            | "of"
            | "off"
            | "per"
            | "and"
            | "or"
            | "not"
            | "xor"
            | "mod"
            | "is"
            | "what"
            | "until"
            | "till"
            | "since"
            | "between"
            | "from"
            | "after"
            | "before"
            | "ago"
            | "percent"
            | "percentage"
            | "pct"
    )
}

fn is_percent_word(word: &str) -> bool {
    matches!(word, "percent" | "percentage" | "pct")
}

fn constant(name: &str) -> Option<f64> {
    use std::f64::consts;
    Some(match name.to_lowercase().as_str() {
        "pi" | "π" => consts::PI,
        "e" => consts::E,
        "tau" | "τ" => consts::TAU,
        "phi" | "φ" => consts::GOLDEN_RATIO,
        _ => return None,
    })
}

/// Whether a name has a fixed meaning. Units do not: `m = 3` is too common to forbid.
fn reserved(name: &str) -> bool {
    let lower = name.to_lowercase();
    is_keyword(&lower)
        || constant(&lower).is_some()
        || functions::lookup(&lower).is_some()
        || month_from_name(&lower).is_some_and(|_| lower.len() > 3)
        || !name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        || matches!(
            lower.as_str(),
            "ans" | "not" | "now" | "today" | "tomorrow" | "yesterday"
        )
}

impl Parser<'_> {
    fn tok(&self, ahead: usize) -> &Tok {
        // The last token is always `End`.
        let index = (self.pos + ahead).min(self.tokens.len() - 1);
        &self.tokens[index].tok
    }

    fn span(&self) -> Span {
        self.tokens[self.pos.min(self.tokens.len() - 1)].span
    }

    fn previous_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    /// The name `ahead` tokens from here, as typed.
    fn ident(&self, ahead: usize) -> Option<&str> {
        match self.tok(ahead) {
            Tok::Ident(name) => Some(name),
            _ => None,
        }
    }

    /// The name `ahead` tokens from here in lower case, empty for any other token.
    fn word(&self, ahead: usize) -> String {
        self.ident(ahead).map(str::to_lowercase).unwrap_or_default()
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        let found = self.tok(0) == tok;
        self.pos += usize::from(found);
        found
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.word(0) == word;
        self.pos += usize::from(found);
        found
    }

    fn push(&mut self, node: Node, span: Span) -> NodeId {
        self.nodes.push((node, span));
        self.nodes.len() - 1
    }

    fn span_of(&self, id: NodeId) -> Span {
        self.nodes[id].1
    }

    fn unary(&mut self, op: UnaryOp, operand: NodeId, span: Span) -> NodeId {
        let span = span.join(self.span_of(operand));
        self.push(Node::Unary(op, operand), span)
    }

    fn binary(&mut self, op: BinaryOp, left: NodeId, right: NodeId, implicit: bool) -> NodeId {
        let span = self.span_of(left).join(self.span_of(right));
        self.push(
            Node::Binary {
                op,
                left,
                right,
                implicit,
            },
            span,
        )
    }

    fn syntax<T>(&self, message: impl Into<String>) -> Parsed<T> {
        Err(Fail::new(MathErrorKind::Syntax, message).at(self.span()))
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(
                Fail::new(MathErrorKind::TooDeep, "this is nested too deeply").at(self.span()),
            );
        }
        let result = parse(self);
        self.depth -= 1;
        result
    }

    // ---- statements ----

    fn statement(&mut self) -> Parsed<Option<String>> {
        // `= 2 + 2`, `what is 2 + 2`, `how many days until ...`
        self.eat(&Tok::Eq);
        if matches!(
            (self.word(0).as_str(), self.word(1).as_str()),
            ("what", "is") | ("how", "many")
        ) {
            self.pos += 2;
        }
        if *self.tok(0) == Tok::End {
            return Err(
                Fail::new(MathErrorKind::Empty, "there is nothing to calculate").at(self.span()),
            );
        }

        let mut assign = None;
        if let Some(name) = self.ident(0)
            && *self.tok(1) == Tok::Eq
            && *self.tok(2) != Tok::End
        {
            if reserved(name) {
                return self.syntax(format!("'{name}' cannot be used as a variable name"));
            }
            assign = Some(name.to_owned());
            self.pos += 2;
        }

        if !(self.what_percent()? || self.between()?) {
            let result = self.expression()?;
            self.is_what(result)?;
        }
        self.eat(&Tok::Eq);
        match self.tok(0) {
            Tok::End => Ok(assign),
            Tok::RParen => self.syntax("this parenthesis was never opened"),
            Tok::Ident(name) => {
                let message = format!("did not expect '{name}' here");
                self.syntax(message)
            }
            _ => self.syntax("expected an operator here"),
        }
    }

    fn eat_percent(&mut self) -> bool {
        self.eat_word("a");
        let found = *self.tok(0) == Tok::Percent || is_percent_word(&self.word(0));
        self.pos += usize::from(found);
        found
    }

    fn expect_word(&mut self, word: &str) -> Parsed<()> {
        if self.eat_word(word) {
            Ok(())
        } else {
            self.syntax(format!("expected '{word}' here"))
        }
    }

    /// `what % of 200 is 80` and `what % is 80 of 200`
    fn what_percent(&mut self) -> Parsed<bool> {
        if self.word(0) != "what" {
            return Ok(false);
        }
        self.pos += 1;
        if !self.eat_percent() {
            return self.syntax("expected '%' after 'what'");
        }
        let start = self.previous_span();
        let (part, whole) = if self.eat_word("of") {
            let whole = self.level(ADDITIVE)?;
            self.expect_word("is")?;
            (self.level(ADDITIVE)?, whole)
        } else {
            self.expect_word("is")?;
            let part = self.sign()?;
            self.expect_word("of")?;
            (part, self.level(ADDITIVE)?)
        };
        let span = start.join(self.previous_span());
        self.push(Node::PercentOf { part, whole }, span);
        Ok(true)
    }

    /// `80 is what % of 200` and `80 is 40% of what`
    fn is_what(&mut self, part: NodeId) -> Parsed<()> {
        if !self.eat_word("is") {
            return Ok(());
        }
        let node = if self.eat_word("what") {
            if !self.eat_percent() {
                return self.syntax("expected '%' after 'what'");
            }
            self.expect_word("of")?;
            let whole = self.level(ADDITIVE)?;
            Node::PercentOf { part, whole }
        } else {
            let percent = self.sign()?;
            self.expect_word("of")?;
            self.expect_word("what")?;
            Node::WholeOf { part, percent }
        };
        let span = self.span_of(part).join(self.previous_span());
        self.push(node, span);
        Ok(())
    }

    /// `days until X`, `hours since X`, `weeks between X and Y`, `time from X to Y`
    fn between(&mut self) -> Parsed<bool> {
        let start = self.pos;
        let first = self.span();
        let unit = if self.eat_word("time") {
            None
        } else {
            let is_lone_w = self.ident(0) == Some("w");
            match self.unit(false)? {
                Some(unit) if is_lone_w && is_symbol(&unit, "W") => Some(Unit::named("week").parts),
                Some(unit) => Some(unit),
                None => return Ok(false),
            }
        };
        // The clause is over before a conversion, as in `time until 17:00 in min`.
        let (from, to) = match self.word(0).as_str() {
            "until" | "till" => {
                self.pos += 1;
                (None, Some(self.level(ADDITIVE)?))
            }
            "since" => {
                self.pos += 1;
                (Some(self.level(ADDITIVE)?), None)
            }
            word @ ("between" | "from") => {
                let separator = if word == "from" { "to" } else { "and" };
                self.pos += 1;
                let from = self.level(ADDITIVE)?;
                if separator == "to" && (self.eat_word("until") || self.eat_word("till")) {
                    // `from X until Y`
                } else {
                    self.expect_word(separator)?;
                }
                (Some(from), Some(self.level(ADDITIVE)?))
            }
            _ => {
                self.pos = start;
                return Ok(false);
            }
        };
        let span = first.join(self.previous_span());
        let node = self.push(Node::Between { unit, from, to }, span);
        self.conversions(node)?;
        Ok(true)
    }

    // ---- expressions ----

    fn expression(&mut self) -> Parsed {
        let node = self.level(0)?;
        self.conversions(node)
    }

    fn conversions(&mut self, mut node: NodeId) -> Parsed {
        loop {
            let word = self.word(0);
            let is_arrow = *self.tok(0) == Tok::Arrow;
            if is_arrow || matches!(word.as_str(), "in" | "to" | "into" | "as") {
                self.pos += 1;
                node = self.target(node)?;
            } else if word == "ago" {
                let span = self.span_of(node).join(self.span());
                self.pos += 1;
                node = self.push(Node::Ago(node), span);
            } else if matches!(word.as_str(), "from" | "after" | "before") {
                self.pos += 1;
                let date = self.level(ADDITIVE)?;
                let op = if word == "before" {
                    BinaryOp::Sub
                } else {
                    BinaryOp::Add
                };
                node = self.binary(op, date, node, false);
            } else {
                return Ok(node);
            }
        }
    }

    fn target(&mut self, node: NodeId) -> Parsed {
        let start = self.span_of(node);
        if *self.tok(0) == Tok::Percent
            || is_percent_word(&self.word(0))
            || (self.word(0) == "a"
                && (*self.tok(1) == Tok::Percent || is_percent_word(&self.word(1))))
        {
            self.eat_percent();
            let made = if self.eat_word("of") {
                let whole = self.level(ADDITIVE)?;
                Node::PercentOf { part: node, whole }
            } else {
                Node::Convert(node, Target::Percent)
            };
            return Ok(self.push(made, start.join(self.previous_span())));
        }
        let radix = match self.word(0).as_str() {
            "hex" | "hexadecimal" => Some(16),
            "bin" | "binary" => Some(2),
            "oct" | "octal" => Some(8),
            "dec" | "decimal" => Some(10),
            "base" => {
                self.pos += 1;
                match self.tok(0) {
                    Tok::Num { value, .. } => match value.as_int() {
                        Some(base @ 2..=36) => Some(base as u32),
                        _ => return self.syntax("a number base is from 2 to 36"),
                    },
                    _ => return self.syntax("expected a number base from 2 to 36"),
                }
            }
            _ => None,
        };
        if let Some(radix) = radix {
            self.pos += 1;
            let span = start.join(self.previous_span());
            return Ok(self.push(Node::Convert(node, Target::Radix(radix)), span));
        }

        let Some(first) = self.unit(true)? else {
            let message = match self.ident(0) {
                Some(name) => format!("unknown unit '{name}'"),
                None => "expected a unit here".to_owned(),
            };
            let kind = if self.ident(0).is_some() {
                MathErrorKind::UnknownName
            } else {
                MathErrorKind::Syntax
            };
            return Err(Fail::new(kind, message).at(self.span()));
        };
        let mut units = vec![first];
        loop {
            let saved = self.pos;
            if !self.eat_word("and") {
                self.eat(&Tok::Comma);
            }
            match self.unit(false)? {
                Some(unit) => units.push(unit),
                None => {
                    self.pos = saved;
                    break;
                }
            }
        }
        let span = start.join(self.previous_span());
        Ok(self.push(Node::Convert(node, Target::Units(units)), span))
    }

    /// The binary operator at this position: itself, its level, and whether it is written at all.
    fn operator(&self) -> Option<(BinaryOp, u8, bool)> {
        let found = match self.tok(0) {
            Tok::Pipe => (BinaryOp::Or, 1),
            Tok::Amp => (BinaryOp::And, 3),
            Tok::Shl => (BinaryOp::Shl, 4),
            Tok::Shr => (BinaryOp::Shr, 4),
            Tok::Plus => (BinaryOp::Add, ADDITIVE),
            Tok::Minus => (BinaryOp::Sub, ADDITIVE),
            Tok::Star => (BinaryOp::Mul, MULTIPLICATIVE),
            Tok::Slash => (BinaryOp::Div, MULTIPLICATIVE),
            // A percentage was taken by the postfix rule already.
            Tok::Percent => (BinaryOp::Mod, MULTIPLICATIVE),
            Tok::LParen => return Some((BinaryOp::Mul, MULTIPLICATIVE, false)),
            Tok::Ident(name) => match name.to_lowercase().as_str() {
                "or" => (BinaryOp::Or, 1),
                "xor" => (BinaryOp::Xor, 2),
                "and" => (BinaryOp::And, 3),
                "mod" => (BinaryOp::Mod, MULTIPLICATIVE),
                "of" => (BinaryOp::Of, MULTIPLICATIVE),
                "off" => (BinaryOp::Off, MULTIPLICATIVE),
                "per" => (BinaryOp::Div, MULTIPLICATIVE),
                _ if self.is_times_sign() => (BinaryOp::Mul, MULTIPLICATIVE),
                word if is_keyword(word) => return None,
                _ => return Some((BinaryOp::Mul, MULTIPLICATIVE, false)),
            },
            _ => return None,
        };
        Some((found.0, found.1, true))
    }

    /// The `x` in `3 x 4`: directly between operands it can only mean "times", unless `x` is a variable that
    /// is itself multiplied.
    fn is_times_sign(&self) -> bool {
        self.ident(0).is_some_and(|x| matches!(x, "x" | "X"))
            && match self.tok(1) {
                Tok::Num { .. } => true,
                Tok::LParen | Tok::Ident(_) => {
                    !is_keyword(&self.word(1)) && self.session.variable("x").is_none()
                }
                _ => false,
            }
    }

    /// Binary operators of at least a level, all of which associate to the left.
    fn level(&mut self, minimum: u8) -> Parsed {
        let mut left = self.sign()?;
        while let Some((op, level, written)) = self.operator() {
            if level < minimum {
                break;
            }
            if written {
                self.pos += 1;
            } else if self.starts_unit() {
                return self.syntax("did not expect a unit here");
            }
            let right = self.level(level + 1)?;
            left = self.binary(op, left, right, !written);
        }
        Ok(left)
    }

    fn starts_unit(&mut self) -> bool {
        let saved = self.pos;
        let found = matches!(self.unit(false), Ok(Some(_)));
        self.pos = saved;
        found
    }

    fn sign(&mut self) -> Parsed {
        let op = match self.tok(0) {
            Tok::Minus => UnaryOp::Neg,
            Tok::Plus => UnaryOp::Plus,
            Tok::Tilde => UnaryOp::Not,
            _ if self.word(0) == "not" => UnaryOp::Not,
            _ => return self.power(),
        };
        let span = self.span();
        self.pos += 1;
        let operand = self.nested(Self::sign)?;
        Ok(self.unary(op, operand, span))
    }

    fn power(&mut self) -> Parsed {
        let base = self.postfix()?;
        if !self.eat(&Tok::Caret) {
            return Ok(base);
        }
        let outer = std::mem::replace(&mut self.no_units, true);
        let exponent = self.nested(Self::sign);
        self.no_units = outer;
        let node = self.binary(BinaryOp::Pow, base, exponent?, false);
        self.with_unit(node)
    }

    fn postfix(&mut self) -> Parsed {
        let mut node = self.primary()?;
        loop {
            let span = self.span();
            let op = match self.tok(0) {
                Tok::Bang => UnaryOp::Factorial,
                Tok::Percent if self.is_percentage() => UnaryOp::Percent,
                Tok::Ident(name) if is_percent_word(&name.to_lowercase()) => UnaryOp::Percent,
                Tok::Sup(power) => {
                    let power = Number::Int(i128::from(*power));
                    self.pos += 1;
                    let exponent = self.push(
                        Node::Number {
                            value: power,
                            based: false,
                        },
                        span,
                    );
                    node = self.binary(BinaryOp::Pow, node, exponent, false);
                    continue;
                }
                _ => break,
            };
            self.pos += 1;
            node = self.unary(op, node, span);
        }
        self.with_unit(node)
    }

    /// Whether the `%` here makes a percentage, as opposed to a modulo, which needs a right operand.
    fn is_percentage(&self) -> bool {
        match self.tok(1) {
            Tok::Num { .. } | Tok::LParen => false,
            Tok::Ident(name) => {
                is_keyword(&name.to_lowercase())
                    || (name.eq_ignore_ascii_case("x") && self.session.variable(name).is_none())
            }
            _ => true,
        }
    }

    /// Attaches the unit that follows a number, and further parts as in `5 ft 3 in`.
    fn with_unit(&mut self, node: NodeId) -> Parsed {
        if self.no_units || matches!(self.nodes[node].0, Node::Unit(_) | Node::Scale(..)) {
            return Ok(node);
        }
        let is_lone_w = self.ident(0) == Some("w");
        let Some(mut first) = self.part_unit(None)? else {
            return Ok(node);
        };
        // In `2w 3d`, `w` means weeks.
        let is_lone_w = is_lone_w && is_symbol(&first, "W");
        if is_lone_w && self.is_time_next() {
            first = Unit::named("week").parts;
        }
        let start = self.span_of(node);
        // In `5m 30s`, `m` means minutes.
        if is_symbol(&first, "m")
            && matches!(self.tok(0), Tok::Num { .. })
            && matches!(self.word(1).as_str(), "s" | "sec" | "secs" | "seconds")
        {
            first = Unit::named("min").parts;
        }
        let mut last = single_row(&first);
        let span = start.join(self.previous_span());
        let is_watt = is_symbol(&first, "W");
        let whole = self.push(Node::Scale(node, first), span);
        if is_lone_w && is_watt {
            self.weeks.push(whole);
        }
        let mut parts = vec![whole];
        while let Some((dim, factor)) = last {
            let saved = (self.pos, self.nodes.len());
            if self.word(0) == "and" {
                self.pos += 1;
            }
            let begin = self.span();
            let number = if let Some(fraction) = self.fraction(Some(dim)) {
                fraction
            } else if let Tok::Num {
                value,
                based: false,
            } = *self.tok(0)
            {
                self.pos += 1;
                let based = false;
                self.push(Node::Number { value, based }, begin)
            } else {
                self.pos = saved.0;
                break;
            };
            let unit = self.part_unit(Some(dim))?;
            let next = unit.as_ref().and_then(single_row);
            match (unit, next) {
                (Some(unit), Some((next_dim, next_factor)))
                    if next_dim == dim && next_factor < factor =>
                {
                    let span = begin.join(self.previous_span());
                    parts.push(self.push(Node::Scale(number, unit), span));
                    last = next;
                }
                _ => {
                    self.pos = saved.0;
                    self.nodes.truncate(saved.1);
                    break;
                }
            }
        }
        if parts.len() == 1 {
            return Ok(whole);
        }
        let span = start.join(self.previous_span());
        Ok(self.push(Node::Compound(parts), span))
    }

    /// Whether an amount of time comes next, as after `2w` in `2w 3d`.
    fn is_time_next(&self) -> bool {
        let ahead = usize::from(self.word(0) == "and");
        matches!(self.tok(ahead), Tok::Num { based: false, .. })
            && self.ident(ahead + 1).is_some_and(|name| {
                name == "m"
                    || units::lookup(name).is_some_and(|unit| Unit::single(unit).dim() == TIME)
            })
    }

    /// The numerator and denominator of an `a/b` written without spaces, `ahead` tokens from here.
    fn slashed(&self, ahead: usize) -> Option<(Number, Number)> {
        let integer = |ahead| match self.tok(ahead) {
            Tok::Num {
                value: Number::Int(int),
                based: false,
            } => Some(*int),
            _ => None,
        };
        let (a, b) = (integer(ahead)?, integer(ahead + 2)?);
        let is_tight = |ahead| self.is_glued(ahead) && self.is_glued(ahead + 1);
        (*self.tok(ahead + 1) == Tok::Slash && is_tight(ahead + 1) && b != 0)
            .then_some((Number::Int(a), Number::Int(b)))
    }

    /// Whether nothing separates the token `ahead` of here from the one before it.
    fn is_glued(&self, ahead: usize) -> bool {
        let index = self.pos + ahead;
        index > 0
            && index < self.tokens.len()
            && self.tokens[index - 1].span.end == self.tokens[index].span.start
    }

    /// The amount in `1/2 inch` and `5 1/2 in`, if a unit follows it. Everywhere else `/` is a division,
    /// also in `100 / 4 s` with spaces and in `6/1/2 in`.
    fn fraction(&mut self, context: Option<Dim>) -> Option<NodeId> {
        let after_division =
            self.pos > 0 && self.tokens[self.pos - 1].tok == Tok::Slash && self.is_glued(0);
        if self.no_units || after_division {
            return None;
        }
        let start = self.pos;
        let (whole, (a, b)) = match (self.tok(0), self.slashed(0), self.slashed(1)) {
            (_, Some(fraction), _) => (None, fraction),
            (
                Tok::Num {
                    value: value @ Number::Int(_),
                    based: false,
                },
                _,
                Some((a, b)),
            ) if a.to_f64() < b.to_f64() => (Some(*value), (a, b)),
            _ => return None,
        };
        let slash = start + usize::from(whole.is_some()) + 1;
        self.pos = slash + 2;
        let after = self.pos;
        let has_unit = matches!(self.part_unit(context), Ok(Some(_)));
        self.pos = after;
        if !has_unit {
            self.pos = start;
            return None;
        }
        let mut literal = |value, token: usize| {
            let span = self.tokens[token].span;
            let based = false;
            self.push(Node::Number { value, based }, span)
        };
        let whole = whole.map(|whole| literal(whole, start));
        let (a, b) = (literal(a, slash - 1), literal(b, slash + 1));
        let fraction = self.binary(BinaryOp::Div, a, b, false);
        Some(match whole {
            Some(whole) => self.binary(BinaryOp::Add, whole, fraction, false),
            None => fraction,
        })
    }

    /// The unit after a number, including `'` and `"`. `context` is the dimension of the part before, which
    /// tells feet from arc minutes and metres from minutes.
    fn part_unit(&mut self, context: Option<Dim>) -> Parsed<Option<RawUnit>> {
        let named = |symbol: &str| Some(Unit::named(symbol).parts);
        let angle = context == Some(units::ANGLE);
        match self.tok(0) {
            Tok::Prime => {
                self.pos += 1;
                return Ok(named(if angle { "arcmin" } else { "ft" }));
            }
            Tok::DoublePrime => {
                self.pos += 1;
                return Ok(named(if angle { "arcsec" } else { "in" }));
            }
            _ => {}
        }
        if context == Some(TIME)
            && let Some(unit) = match self.ident(0) {
                Some("m") => Some("min"),
                Some("w") => Some("week"),
                _ => None,
            }
        {
            self.pos += 1;
            return Ok(named(unit));
        }
        self.unit(false)
    }

    fn primary(&mut self) -> Parsed {
        let span = self.span();
        if let Some(fraction) = self.fraction(None) {
            return Ok(fraction);
        }
        match self.tok(0).clone() {
            Tok::Num { value, based } => {
                self.pos += 1;
                if let Some(day @ 1..=31) = value.as_int()
                    && !based
                    && let Some(month) = self.month(0)
                {
                    self.pos += 1;
                    return self.date(month, day as u8, span);
                }
                Ok(self.push(Node::Number { value, based }, span))
            }
            Tok::Date(date) => {
                self.pos += 1;
                Ok(self.with_time(date, span))
            }
            Tok::Time(h, m, s) => {
                self.pos += 1;
                Ok(self.push(Node::Time(None, (h, m, s)), span))
            }
            Tok::LParen => {
                self.pos += 1;
                let inner = self.parenthesized(Self::expression)?;
                self.close()?;
                // Widened to include the parentheses, for errors about the group.
                self.nodes[inner].1 = span.join(self.previous_span());
                Ok(inner)
            }
            Tok::Ident(name) => self.name(&name, span),
            Tok::End => self.syntax("the expression is not finished"),
            Tok::RParen => self.syntax("expected a value before ')'"),
            _ => self.syntax("expected a value here"),
        }
    }

    fn parenthesized<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        let outer = std::mem::replace(&mut self.no_units, false);
        let result = self.nested(parse);
        self.no_units = outer;
        result
    }

    /// A closing parenthesis; at the end of the input it may be missing, as the user is still typing.
    fn close(&mut self) -> Parsed<()> {
        match self.tok(0) {
            Tok::RParen => {
                self.pos += 1;
                Ok(())
            }
            Tok::End => Ok(()),
            Tok::Eq if *self.tok(1) == Tok::End => Ok(()),
            _ => self.syntax("expected an operator or ')' here"),
        }
    }

    fn name(&mut self, name: &str, span: Span) -> Parsed {
        let lower = name.to_lowercase();
        if is_keyword(&lower) {
            return self.syntax(format!("expected a value before '{name}'"));
        }
        // `$5`
        if name.chars().last().is_some_and(currency::is_sign)
            && let Tok::Num {
                value,
                based: false,
            } = *self.tok(1)
            && let Some(unit) = units::lookup(name)
        {
            self.pos += 2;
            let amount = self.previous_span();
            let number = self.push(
                Node::Number {
                    value,
                    based: false,
                },
                amount,
            );
            let mut unit = vec![(unit, 1)];
            self.unit_tail(&mut unit, false)?;
            let span = span.join(self.previous_span());
            return Ok(self.push(Node::Scale(number, unit), span));
        }

        // Checked here because the rand is also a currency.
        if matches!(lower.as_str(), "rand" | "random") && *self.tok(1) == Tok::LParen {
            let message = "random numbers are not supported";
            return Err(Fail::new(MathErrorKind::UnknownName, message).at(span));
        }

        let variable = self.session.variable(name).cloned();
        if let (Some(value), false) = (&variable, self.units_first) {
            self.pos += 1;
            return Ok(self.push(Node::Stored(value.clone()), span));
        }
        if let Some(func) = functions::lookup(name) {
            self.pos += 1;
            return self.call(name, func, span);
        }
        let simple = match lower.as_str() {
            "ans" => match self.session.answer() {
                Some(value) => Some(Node::Stored(value.clone())),
                None => {
                    return Err(Fail::new(
                        MathErrorKind::NoAnswer,
                        "there is no previous answer yet",
                    )
                    .at(span));
                }
            },
            "now" => Some(Node::Now),
            "today" => Some(Node::Today(0)),
            "tomorrow" => Some(Node::Today(1)),
            "yesterday" => Some(Node::Today(-1)),
            _ => constant(name).map(Node::Constant),
        };
        if let Some(node) = simple {
            self.pos += 1;
            let is_day = matches!(node, Node::Today(_));
            let node = self.push(node, span);
            return Ok(if is_day { self.at_time(node) } else { node });
        }
        if let Some(month) = self.month(0)
            && let Tok::Num { value, .. } = self.tok(1)
            && let Some(day @ 1..=31) = value.as_int()
        {
            self.pos += 2;
            return self.date(month, day as u8, span);
        }
        if let Some(unit) = self.unit(false)? {
            let span = span.join(self.previous_span());
            return Ok(self.push(Node::Unit(unit), span));
        }
        if let Some(value) = variable {
            self.pos += 1;
            return Ok(self.push(Node::Stored(value), span));
        }
        let message = if *self.tok(1) == Tok::LParen {
            format!("unknown function '{name}'")
        } else {
            format!("unknown name '{name}'")
        };
        Err(Fail::new(MathErrorKind::UnknownName, message).at(span))
    }

    fn call(&mut self, name: &str, func: Func, span: Span) -> Parsed {
        let mut args = Vec::new();
        let parens = self.eat(&Tok::LParen);
        if parens {
            if !matches!(self.tok(0), Tok::RParen | Tok::End) {
                loop {
                    args.push(self.parenthesized(Self::expression)?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
            }
            self.close()?;
        } else {
            // `sqrt 9`, `sin 2pi`
            let mut arg = self.nested(Self::sign)?;
            while self.ident(0).is_some_and(|n| constant(n).is_some()) {
                let factor = self.power()?;
                arg = self.binary(BinaryOp::Mul, arg, factor, true);
            }
            args.push(arg);
        }
        let span = span.join(self.previous_span());
        let (least, most) = func.arity();
        if args.len() < least || args.len() > most {
            let expected = match (least, most) {
                (1, 1) => "one value".to_owned(),
                (2, 2) => "two values".to_owned(),
                (_, usize::MAX) => "at least one value".to_owned(),
                _ => format!("{least} or {most} values"),
            };
            let message = format!("{name} takes {expected}, not {}", args.len());
            return Err(Fail::new(MathErrorKind::Arguments, message).at(span));
        }
        Ok(self.push(Node::Call { func, args, parens }, span))
    }

    // ---- dates ----

    fn month(&self, ahead: usize) -> Option<u8> {
        month_from_name(self.ident(ahead)?)
    }

    /// The optional year after a day and a month, then the optional time.
    fn date(&mut self, month: u8, day: u8, span: Span) -> Parsed {
        let mut year = None;
        let comma = usize::from(*self.tok(0) == Tok::Comma);
        if let Tok::Num {
            value,
            based: false,
        } = self.tok(comma)
            && let Some(typed @ 1000..=9999) = value.as_int()
        {
            year = Some(typed as i32);
            self.pos += comma + 1;
        }
        let span = span.join(self.previous_span());
        // A leap year accepts every day that exists in some year.
        if Date::new(year.unwrap_or(2000), month, day).is_none() {
            return Err(Fail::new(MathErrorKind::InvalidDate, "there is no such date").at(span));
        }
        let node = self.push(Node::Date { year, month, day }, span);
        Ok(self.at_time(node))
    }

    fn with_time(&mut self, date: Date, span: Span) -> NodeId {
        let node = self.push(
            Node::Date {
                year: Some(date.year()),
                month: date.month(),
                day: date.day(),
            },
            span,
        );
        self.at_time(node)
    }

    fn at_time(&mut self, date: NodeId) -> NodeId {
        let ahead = usize::from(self.word(0) == "at");
        let Tok::Time(h, m, s) = *self.tok(ahead) else {
            return date;
        };
        self.pos += ahead + 1;
        let span = self.span_of(date).join(self.previous_span());
        self.push(Node::Time(Some(date), (h, m, s)), span)
    }

    // ---- units ----

    /// A unit such as `km`, `sq ft`, `m^2` or `km/h`, or `None` without consuming anything. A conversion
    /// `target` is always a unit, so variables do not shadow it and products (`N*m`) are possible.
    fn unit(&mut self, target: bool) -> Parsed<Option<RawUnit>> {
        let mut parts = Vec::new();
        if !self.unit_factor(&mut parts, 1, target)? {
            return Ok(None);
        }
        self.unit_tail(&mut parts, target)?;
        Ok(Some(parts))
    }

    /// `/s`, `per hour`, and `*m` in targets.
    fn unit_tail(&mut self, parts: &mut RawUnit, target: bool) -> Parsed<()> {
        loop {
            let saved = self.pos;
            let sign = if *self.tok(0) == Tok::Slash || self.word(0) == "per" {
                -1
            } else if target && *self.tok(0) == Tok::Star {
                1
            } else {
                return Ok(());
            };
            self.pos += 1;
            if !self.unit_factor(parts, sign, target)? {
                self.pos = saved;
                return Ok(());
            }
        }
    }

    fn unit_factor(&mut self, parts: &mut RawUnit, sign: i32, target: bool) -> Parsed<bool> {
        let saved = self.pos;
        let prefix = match self.word(0).as_str() {
            "sq" | "square" => 2,
            "cu" | "cubic" => 3,
            _ => 1,
        };
        self.pos += usize::from(prefix > 1);
        let Some((unit, mut power)) = self.unit_name(target) else {
            self.pos = saved;
            return Ok(false);
        };
        if prefix > 1 && !Self::is_length(unit) {
            self.pos = saved;
            return Ok(false);
        }
        power *= prefix;
        if let Tok::Sup(typed) = *self.tok(0) {
            self.pos += 1;
            power = power.saturating_mul(typed);
        } else if *self.tok(0) == Tok::Caret {
            let negative = *self.tok(1) == Tok::Minus;
            let ahead = 1 + usize::from(negative);
            if let Tok::Num { value, .. } = self.tok(ahead)
                && let Some(typed) = value.as_int().and_then(|i| i32::try_from(i).ok())
            {
                self.pos += ahead + 1;
                power = power.saturating_mul(if negative { -typed } else { typed });
            } else {
                self.pos += 1;
                return self.syntax("the power of a unit has to be a whole number");
            }
        }
        if power == 0 {
            return Err(
                Fail::new(MathErrorKind::Syntax, "the power of a unit cannot be zero")
                    .at(self.previous_span()),
            );
        }
        parts.push((unit, power.saturating_mul(sign)));
        Ok(true)
    }

    fn is_length(unit: UnitRef) -> bool {
        Unit::single(unit).category() == crate::Category::Length
    }

    /// One unit name of up to [`MAX_UNIT_WORDS`] words, with a power for `m2` and `cm3`.
    fn unit_name(&mut self, target: bool) -> Option<(UnitRef, i32)> {
        let first = self.ident(0)?.to_owned();
        let lower = first.to_lowercase();
        if lower == "in" && !target && !self.is_inch() {
            return None;
        }
        if lower != "in" && is_keyword(&lower) {
            return None;
        }
        // `min(` is the function.
        if functions::lookup(&first).is_some() && *self.tok(1) == Tok::LParen {
            return None;
        }
        if !target && !self.units_first && self.session.variable(&first).is_some() {
            return None;
        }
        for words in (1..=MAX_UNIT_WORDS).rev() {
            let Some(name) = (0..words)
                .map(|i| self.ident(i))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            if let Some(unit) = units::lookup(&name.join(" ")) {
                self.pos += words;
                return Some((unit, 1));
            }
        }
        // `sqft`, `cuft`
        let prefix = match lower.get(..2) {
            Some("sq") => 2,
            Some("cu") => 3,
            _ => 1,
        };
        if prefix > 1
            && let Some(unit) = first
                .get(2..)
                .and_then(units::lookup)
                .or_else(|| units::lookup(lower.get(2..)?))
            && Self::is_length(unit)
        {
            self.pos += 1;
            return Some((unit, prefix));
        }
        let power = match first.chars().last()? {
            '2' => 2,
            '3' => 3,
            _ => return None,
        };
        // The digit is ASCII, so this cuts at a character boundary.
        let unit =
            units::lookup(&first[..first.len() - 1]).filter(|unit| Self::is_length(*unit))?;
        self.pos += 1;
        Some((unit, power))
    }

    /// Whether the word `in` here is the unit: it is not if the name of a target follows.
    fn is_inch(&self) -> bool {
        match self.tok(1) {
            Tok::Percent => false,
            Tok::Ident(_) => {
                let next = self.word(1);
                is_keyword(&next) && !is_percent_word(&next)
            }
            _ => true,
        }
    }
}

const ADDITIVE: u8 = 5;
const MULTIPLICATIVE: u8 = 6;

fn single_row(raw: &RawUnit) -> Option<(Dim, f64)> {
    match raw[..] {
        [(UnitRef::Row(row), 1)] => Some((row.dim, row.factor)),
        _ => None,
    }
}

fn is_symbol(raw: &RawUnit, symbol: &str) -> bool {
    matches!(raw[..], [(UnitRef::Row(row), 1)] if row.symbol == symbol)
}
