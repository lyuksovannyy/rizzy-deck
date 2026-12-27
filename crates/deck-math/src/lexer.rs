//! Text to tokens. Numbers are the hard part: separators, decimal commas, dates and times all start with a
//! digit.

use crate::currency;
use crate::date::Date;
use crate::error::{MathError, MathErrorKind, Span};
use crate::format::NumberFormat;
use crate::functions;
use crate::number::Number;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tok {
    /// A number; `based` marks `0x`, `0b` and `0o` literals.
    Num {
        value: Number,
        based: bool,
    },
    Date(Date),
    /// Hour, minute, second.
    Time(u8, u8, u8),
    Ident(String),
    /// A run of superscript digits: a power.
    Sup(i32),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Percent,
    Bang,
    Tilde,
    Amp,
    Pipe,
    Shl,
    Shr,
    LParen,
    RParen,
    Comma,
    Eq,
    Arrow,
    Prime,
    DoublePrime,
    End,
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub tok: Tok,
    pub span: Span,
}

/// Splits the input into tokens, the last of which is [`Tok::End`].
///
/// Where money is in the input, `1.000` and `1,000` are read as `format` writes them, so that `1.000 EUR to USD`
/// is the same amount as `1.000 EUR` alone, see [`crate::MoneyInput`]. Elsewhere a point stays a decimal one.
pub(crate) fn lex(input: &str, format: NumberFormat) -> Result<Vec<Token>, MathError> {
    let usual = NumberFormat::default();
    let tokens = lex_as(input, usual)?;
    let is_money =
        |token: &Token| matches!(&token.tok, Tok::Ident(name) if currency::lookup(name).is_some());
    match format != usual && tokens.iter().any(is_money) {
        true => lex_as(input, format),
        false => Ok(tokens),
    }
}

fn lex_as(input: &str, format: NumberFormat) -> Result<Vec<Token>, MathError> {
    let mut lexer = Lexer::new(input, format);
    lexer.run()?;
    let end = input.trim_end().len();
    lexer.tokens.push(Token {
        tok: Tok::End,
        span: Span::new(end, end),
    });
    Ok(lexer.tokens)
}

/// Reads the number at the start of the input, by the rules of [`split_decimal`], and returns it with the
/// length of its text.
pub(crate) fn leading_number(input: &str, format: NumberFormat) -> Option<(f64, usize)> {
    let mut lexer = Lexer::new(input, format);
    let starts = lexer.digit_at(0) || (lexer.peek() == Some('.') && lexer.digit_at(1));
    match starts.then(|| lexer.decimal())?.ok()? {
        Tok::Num { value, .. } => Some((value.to_f64(), lexer.offset(lexer.pos))),
        _ => None,
    }
}

struct Lexer<'a> {
    input: &'a str,
    /// Byte offset and character.
    chars: Vec<(usize, char)>,
    /// Index into `chars`.
    pos: usize,
    tokens: Vec<Token>,
    /// For each open parenthesis, whether a comma directly inside it separates arguments.
    parens: Vec<bool>,
    /// Decides what a single separator before three digits is.
    format: NumberFormat,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a str, format: NumberFormat) -> Self {
        Self {
            input,
            chars: input.char_indices().collect(),
            pos: 0,
            tokens: Vec::new(),
            parens: Vec::new(),
            format,
        }
    }
}

impl Lexer<'_> {
    fn at(&self, index: usize) -> Option<char> {
        self.chars.get(index).map(|(_, c)| *c)
    }

    fn peek(&self) -> Option<char> {
        self.at(self.pos)
    }

    fn digit_at(&self, index: usize) -> bool {
        self.at(index).is_some_and(|c| c.is_ascii_digit())
    }

    fn digits_from(&self, index: usize) -> usize {
        self.chars[index.min(self.chars.len())..]
            .iter()
            .take_while(|(_, c)| c.is_ascii_digit())
            .count()
    }

    fn offset(&self, index: usize) -> usize {
        self.chars
            .get(index)
            .map_or(self.input.len(), |(offset, _)| *offset)
    }

    fn span_from(&self, start: usize) -> Span {
        Span::new(self.offset(start), self.offset(self.pos))
    }

    fn error(&self, start: usize, message: impl Into<String>) -> MathError {
        MathError {
            kind: MathErrorKind::Syntax,
            span: self.span_from(start),
            message: message.into(),
        }
    }

    fn push(&mut self, start: usize, tok: Tok) {
        let span = self.span_from(start);
        self.tokens.push(Token { tok, span });
    }

    fn run(&mut self) -> Result<(), MathError> {
        while let Some(c) = self.peek() {
            let start = self.pos;
            if c.is_whitespace() {
                self.pos += 1;
            } else if c.is_ascii_digit() || (c == '.' && self.digit_at(self.pos + 1)) {
                let tok = self.number()?;
                self.push(start, tok);
            } else if let Some(tok) = self.superscript() {
                self.push(start, tok);
            } else if self.word() {
                let text = self.chars[start..self.pos].iter().map(|(_, c)| c).collect();
                self.push(start, Tok::Ident(text));
            } else {
                let tok = self.symbol(c)?;
                self.push(start, tok);
            }
        }
        Ok(())
    }

    fn symbol(&mut self, c: char) -> Result<Tok, MathError> {
        let start = self.pos;
        self.pos += 1;
        let next = self.peek();
        let mut pair = |second: char, tok: Tok| {
            (next == Some(second)).then(|| {
                self.pos += 1;
                tok
            })
        };
        Ok(match c {
            '+' | '＋' => Tok::Plus,
            '-' => pair('>', Tok::Arrow).unwrap_or(Tok::Minus),
            '−' | '–' | '—' => Tok::Minus,
            '*' => pair('*', Tok::Caret).unwrap_or(Tok::Star),
            '×' | '·' | '∙' | '⋅' => Tok::Star,
            '/' | '÷' | '∕' | '⁄' => Tok::Slash,
            '^' => Tok::Caret,
            '%' => Tok::Percent,
            '!' => Tok::Bang,
            '~' => Tok::Tilde,
            '&' => Tok::Amp,
            '|' => Tok::Pipe,
            '<' => pair('<', Tok::Shl)
                .ok_or_else(|| self.error(start, "comparisons are not supported"))?,
            '>' => pair('>', Tok::Shr)
                .ok_or_else(|| self.error(start, "comparisons are not supported"))?,
            '(' => {
                self.open(start);
                Tok::LParen
            }
            ')' => {
                self.parens.pop();
                Tok::RParen
            }
            ',' | ';' => Tok::Comma,
            '=' => Tok::Eq,
            '→' | '⇒' => Tok::Arrow,
            '\'' | '′' | '’' => Tok::Prime,
            '"' | '″' | '”' => Tok::DoublePrime,
            '√' => Tok::Ident("sqrt".into()),
            '∛' => Tok::Ident("cbrt".into()),
            other => {
                return Err(self.error(start, format!("unexpected character '{other}'")));
            }
        })
    }

    /// Notes what commas mean inside the parenthesis at `start`: in `max(1,234)` they separate arguments,
    /// in `(1,234)` they group digits. A `;` anywhere in the call frees the comma to be a decimal one.
    fn open(&mut self, start: usize) {
        let is_call = self.tokens.last().is_some_and(
            |token| matches!(&token.tok, Tok::Ident(name) if functions::lookup(name).is_some()),
        );
        let mut depth = 0_usize;
        let has_semicolon = is_call
            && self.chars[start..]
                .iter()
                .map_while(|(_, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    (depth > 0).then_some(*c == ';' && depth == 1)
                })
                .any(|semicolon| semicolon);
        self.parens.push(is_call && !has_semicolon);
    }

    /// Consumes a name, or returns `false`.
    fn word(&mut self) -> bool {
        let Some(c) = self.peek() else { return false };
        if matches!(c, '°' | 'º') {
            // `°C` is one name, but in `90°cos(0)` the sign stands alone.
            let scale = self
                .at(self.pos + 1)
                .is_some_and(|c| matches!(c, 'c' | 'C' | 'f' | 'F' | 'R'));
            let ends = !self.at(self.pos + 2).is_some_and(char::is_alphabetic);
            self.pos += if scale && ends { 2 } else { 1 };
            return true;
        }
        if currency::is_sign(c) {
            self.pos += 1;
            return true;
        }
        if !(c.is_alphabetic() || c == '_') {
            return false;
        }
        let start = self.pos;
        while self.peek().is_some_and(is_word_char) {
            self.pos += 1;
        }
        // `R$` and `US$`
        if self.peek() == Some('$') {
            self.pos += 1;
            return true;
        }
        self.split_glued(start);
        true
    }

    /// `1h30m` and `5ft3in`: directly after a number, `h30m` is the unit `h` and not a name. `1920x1080` is
    /// a product.
    fn split_glued(&mut self, start: usize) {
        let glued = self.tokens.last().is_some_and(|token| {
            matches!(token.tok, Tok::Num { .. }) && token.span.end == self.offset(start)
        });
        if !glued {
            return;
        }
        let word = &self.chars[start..self.pos];
        let Some(digit) = word.iter().position(|(_, c)| c.is_ascii_digit()) else {
            return;
        };
        let letters_follow = word[digit..].iter().any(|(_, c)| c.is_alphabetic());
        let times = digit == 1 && matches!(word[0].1, 'x' | 'X');
        if letters_follow || times {
            self.pos = start + digit;
        }
    }

    fn superscript(&mut self) -> Option<Tok> {
        const DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
        let mut index = self.pos;
        let negative = self.at(index) == Some('⁻');
        index += usize::from(negative);
        let mut value = None;
        while let Some(digit) = self
            .at(index)
            .and_then(|c| DIGITS.iter().position(|d| *d == c))
        {
            let so_far: i32 = value.unwrap_or(0);
            value = Some(so_far.saturating_mul(10).saturating_add(digit as i32));
            index += 1;
        }
        let value = value?;
        self.pos = index;
        Some(Tok::Sup(if negative { -value } else { value }))
    }

    fn number(&mut self) -> Result<Tok, MathError> {
        if let Some(tok) = self.based()? {
            return Ok(tok);
        }
        if let Some(tok) = self.time()? {
            return Ok(tok);
        }
        if let Some(tok) = self.date()? {
            return Ok(tok);
        }
        self.decimal()
    }

    /// `0xff`, `0b1010`, `0o17`, with `_` between digits.
    fn based(&mut self) -> Result<Option<Tok>, MathError> {
        if self.peek() != Some('0') {
            return Ok(None);
        }
        let (radix, name) = match self.at(self.pos + 1) {
            Some('x' | 'X') => (16, "hexadecimal"),
            Some('b') => (2, "binary"),
            Some('o') => (8, "octal"),
            _ => return Ok(None),
        };
        let start = self.pos;
        self.pos += 2;
        let digits = self.pos;
        while self.peek().is_some_and(is_word_char) {
            self.pos += 1;
        }
        let mut exact = Some(0_i128);
        let mut rounded = 0.0_f64;
        let mut any = false;
        for (_, c) in &self.chars[digits..self.pos] {
            if *c == '_' {
                continue;
            }
            let Some(digit) = c.to_digit(radix) else {
                return Err(self.error(start, format!("'{c}' is not a {name} digit")));
            };
            any = true;
            exact = exact.and_then(|v| v.checked_mul(radix.into())?.checked_add(digit.into()));
            rounded = rounded * f64::from(radix) + f64::from(digit);
        }
        if !any {
            return Err(self.error(start, format!("expected {name} digits")));
        }
        if !rounded.is_finite() {
            return Err(self.too_large(start));
        }
        Ok(Some(Tok::Num {
            value: exact.map_or(Number::Float(rounded), Number::Int),
            based: true,
        }))
    }

    fn too_large(&self, start: usize) -> MathError {
        MathError {
            kind: MathErrorKind::Overflow,
            ..self.error(start, "the number is too large")
        }
    }

    fn small(&self, index: usize, len: usize) -> i32 {
        self.chars[index..index + len]
            .iter()
            .filter_map(|(_, c)| c.to_digit(10))
            .fold(0, |value, digit| value * 10 + digit as i32)
    }

    /// `17:30`, `17:30:05` and `5:30 pm`.
    fn time(&mut self) -> Result<Option<Tok>, MathError> {
        let start = self.pos;
        let hour_len = self.digits_from(start);
        let minute_at = start + hour_len + 1;
        if !(1..=2).contains(&hour_len)
            || self.at(minute_at - 1) != Some(':')
            || self.digits_from(minute_at) != 2
        {
            return Ok(None);
        }
        let mut hour = self.small(start, hour_len);
        let minute = self.small(minute_at, 2);
        let mut second = 0;
        self.pos = minute_at + 2;
        if self.peek() == Some(':') && self.digits_from(self.pos + 1) == 2 {
            second = self.small(self.pos + 1, 2);
            self.pos += 3;
        }
        let suffix = self.pos + usize::from(self.peek() == Some(' '));
        let half = self.at(suffix).map(|c| c.to_ascii_lowercase());
        let is_half = matches!(half, Some('a' | 'p'))
            && matches!(self.at(suffix + 1), Some('m' | 'M'))
            && !self.at(suffix + 2).is_some_and(is_word_char);
        let mut valid = hour < 24 && minute < 60 && second < 60;
        if is_half {
            self.pos = suffix + 2;
            valid &= (1..=12).contains(&hour);
            hour = hour % 12 + if half == Some('p') { 12 } else { 0 };
        }
        if !valid {
            return Err(MathError {
                kind: MathErrorKind::InvalidDate,
                ..self.error(start, "there is no such time of day")
            });
        }
        Ok(Some(Tok::Time(hour as u8, minute as u8, second as u8)))
    }

    /// `2026-12-24` and `24.12.2026`.
    fn date(&mut self) -> Result<Option<Tok>, MathError> {
        let start = self.pos;
        let first = self.digits_from(start);
        let separator = self.at(start + first);
        let second_at = start + first + 1;
        let second = self.digits_from(second_at);
        let third_at = second_at + second + 1;
        if second == 0 || separator != self.at(third_at - 1) {
            return Ok(None);
        }
        let third = self.digits_from(third_at);
        let (year, month, day) = match (separator, first, second, third) {
            (Some('-'), 4, 1..=2, 1..=2) => (
                self.small(start, 4),
                self.small(second_at, second),
                self.small(third_at, third),
            ),
            (Some('.'), 1..=2, 1..=2, 4) => (
                self.small(third_at, 4),
                self.small(second_at, second),
                self.small(start, first),
            ),
            _ => return Ok(None),
        };
        // `2000-50-20` can only be a subtraction.
        if separator == Some('-') && !((1..=12).contains(&month) && (1..=31).contains(&day)) {
            return Ok(None);
        }
        self.pos = third_at + third;
        let Some(date) = u8::try_from(month)
            .ok()
            .zip(u8::try_from(day).ok())
            .and_then(|(month, day)| Date::new(year, month, day))
        else {
            return Err(MathError {
                kind: MathErrorKind::InvalidDate,
                ..self.error(start, "there is no such date")
            });
        };
        // The `T` of `2026-12-24T17:30`
        if self.peek() == Some('T') && self.digit_at(self.pos + 1) {
            self.push(start, Tok::Date(date));
            self.pos += 1;
            let time = self.pos;
            return match self.time()? {
                Some(tok) => Ok(Some(tok)),
                None => Err(self.error(time, "expected a time such as 17:30")),
            };
        }
        Ok(Some(Tok::Date(date)))
    }

    /// Everything else, with grouping separators and an exponent.
    fn decimal(&mut self) -> Result<Tok, MathError> {
        let start = self.pos;
        let comma_separates = self.parens.last().copied().unwrap_or(false);
        // Digits, with '.' and ',' as typed and ' ' for separators that can only group.
        let mut text = String::new();
        while let Some(c) = self.peek() {
            let next_digits = self.digits_from(self.pos + 1);
            match c {
                '0'..='9' => text.push(c),
                '_' if next_digits > 0 => {}
                '.' if next_digits > 0 => text.push('.'),
                '.' if !text.contains(['.', ',']) => {
                    // A trailing point, as in `5.`
                    self.pos += 1;
                    break;
                }
                ',' if !comma_separates && next_digits > 0 => text.push(','),
                '\'' | '’' | '\u{a0}' | '\u{202f}' | '\u{2009}'
                    if next_digits == 3 && !text.contains(['.', ',']) =>
                {
                    text.push(' ');
                }
                ' ' if next_digits == 3 && groups_with_space(&text) => text.push(' '),
                _ => break,
            }
            self.pos += 1;
        }
        let Some((whole, fraction)) = split_decimal(&text, self.format) else {
            return Err(self.error(start, "the separators in this number are ambiguous"));
        };

        let mut exponent = 0_i32;
        if matches!(self.peek(), Some('e' | 'E')) {
            let signed = matches!(self.at(self.pos + 1), Some('+' | '-' | '−'));
            let digits_at = self.pos + 1 + usize::from(signed);
            let len = self.digits_from(digits_at);
            if len > 0 {
                let negative = signed && self.at(self.pos + 1) != Some('+');
                // Beyond four digits it is out of range either way.
                exponent = self.small(digits_at, len.min(5));
                if negative {
                    exponent = -exponent;
                }
                self.pos = digits_at + len;
            }
        }

        let fraction = fraction.trim_end_matches('0');
        if let Some(value) = exact(&whole, fraction, exponent) {
            return Ok(Tok::Num {
                value: Number::Int(value),
                based: false,
            });
        }
        let value: f64 = format!("{whole}.{fraction}e{exponent}")
            .parse()
            .map_err(|_| self.error(start, "this is not a number"))?;
        if !value.is_finite() {
            return Err(self.too_large(start));
        }
        Ok(Tok::Num {
            value: Number::Float(value),
            based: false,
        })
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphabetic() && c != 'º' || c.is_ascii_digit() || c == '_'
}

/// Whether what was read so far may continue with a space and three digits: `1` or `12 345`.
fn groups_with_space(text: &str) -> bool {
    let first = text.split(' ').next().unwrap_or("");
    (1..=3).contains(&first.len())
        && !first.starts_with('0')
        && !text.contains(['.', ','])
        && (text.contains(' ') || text.len() <= 3)
}

/// The integer a decimal literal denotes, if it is one and fits.
fn exact(whole: &str, fraction: &str, exponent: i32) -> Option<i128> {
    let shift = usize::try_from(exponent)
        .ok()?
        .checked_sub(fraction.len())?;
    let mantissa: i128 = format!("0{whole}{fraction}").parse().ok()?;
    if mantissa == 0 {
        return Some(0);
    }
    mantissa.checked_mul(10_i128.checked_pow(u32::try_from(shift).ok()?)?)
}

/// Splits a number into its whole and fractional digits, deciding what `.` and `,` mean.
///
/// * Both present: the last one is the decimal separator.
/// * One kind, several times: it groups.
/// * A single comma groups if exactly three digits follow one to three others (`1,234`), otherwise it is a
///   decimal comma (`3,14`).
/// * A single point is decimal.
///
/// The last two follow `format` where it says something else about a separator that could group: with
/// `1.234,5` a single point groups in `1.234`, and the comma in `1,234` is decimal.
fn split_decimal(text: &str, format: NumberFormat) -> Option<(String, &str)> {
    let could_group = |separator: char| {
        text.split_once(separator).is_some_and(|(before, after)| {
            after.len() == 3 && (1..=3).contains(&before.len()) && !before.starts_with('0')
        })
    };
    let points = text.matches('.').count();
    let commas = text.matches(',').count();
    let decimal = match (points, commas) {
        (0, 0) => None,
        (1, 0) => (format.group_separator != Some('.') || !could_group('.')).then_some('.'),
        (_, 0) => None,
        (0, 1) => (format.decimal_separator == ',' || !could_group(',')).then_some(','),
        (0, _) => None,
        _ => {
            let last = text.chars().rfind(|c| matches!(c, '.' | ','))?;
            if text.matches(last).count() > 1 {
                return None;
            }
            Some(last)
        }
    };
    let (whole, fraction) = match decimal {
        Some(separator) => text.rsplit_once(separator)?,
        None => (text, ""),
    };
    let grouped = whole.contains(['.', ',']);
    if grouped {
        // The last group has three digits; the others may have two, as in Indian grouping.
        let mut groups = whole.rsplit(['.', ',', ' ']);
        let last = groups.next()?;
        let well_formed =
            last.len() == 3 && groups.all(|group| (1..=3).contains(&group.len())) && {
                let mut inner = whole.split(['.', ',']).skip(1);
                inner.all(|group| (2..=3).contains(&group.len()))
            };
        if !well_formed {
            return None;
        }
    }
    Some((
        whole.chars().filter(char::is_ascii_digit).collect(),
        fraction,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(input: &str) -> Result<Vec<Token>, MathError> {
        super::lex(input, NumberFormat::default())
    }

    fn number(input: &str) -> Option<f64> {
        match lex(input).ok()?.as_slice() {
            [
                Token {
                    tok: Tok::Num { value, .. },
                    ..
                },
                _,
            ] => Some(value.to_f64()),
            _ => None,
        }
    }

    #[test]
    fn separators() {
        for (input, expected) in [
            ("1,234", 1234.0),
            ("1,234,567.5", 1_234_567.5),
            ("1.234.567,5", 1_234_567.5),
            ("1.234,56", 1234.56),
            ("12,34,567", 1_234_567.0),
            ("3,25", 3.25),
            ("0,125", 0.125),
            ("1234,567", 1234.567),
            ("1.234", 1.234),
            ("1 234 567", 1_234_567.0),
            ("1\u{202f}234,5", 1234.5),
            ("1'000'000", 1e6),
            ("1_000", 1000.0),
            ("5.", 5.0),
            (".5", 0.5),
            ("1e3", 1000.0),
            ("1.5E-3", 0.0015),
            ("0xFF_FF", 65535.0),
            ("0b101", 5.0),
            ("0o17", 15.0),
        ] {
            assert_eq!(number(input), Some(expected), "{input}");
        }
        for input in ["1,2,3", "1.2.3", "1,234.5,6", "1,23.4,5", "0x", "0b12"] {
            assert_eq!(number(input), None, "{input}");
        }
    }

    #[test]
    fn exact_literals() {
        let tokens = lex("170141183460469231731687303715884105727").unwrap();
        assert_eq!(
            tokens[0].tok,
            Tok::Num {
                value: Number::Int(i128::MAX),
                based: false
            }
        );
        assert_eq!(number("1e400"), None);
        assert_eq!(number("0e99999999999"), Some(0.0));
    }

    #[test]
    fn dates_and_times() {
        let first = |input: &str| lex(input).map(|tokens| tokens[0].tok.clone());
        let christmas = Date::new(2026, 12, 24).unwrap();
        assert_eq!(first("2026-12-24"), Ok(Tok::Date(christmas)));
        assert_eq!(first("24.12.2026"), Ok(Tok::Date(christmas)));
        assert_eq!(first("5:30 pm"), Ok(Tok::Time(17, 30, 0)));
        assert_eq!(first("12:05am"), Ok(Tok::Time(0, 5, 0)));
        assert!(first("2026-02-30").is_err());
        assert!(first("25:00").is_err());
        assert_eq!(lex("2000-50-20").unwrap().len(), 6);
        assert_eq!(lex("2026-12-24T17:30").unwrap().len(), 3);
    }

    #[test]
    fn glued_units() {
        let names = |input: &str| -> Vec<String> {
            lex(input)
                .unwrap()
                .into_iter()
                .filter_map(|token| match token.tok {
                    Tok::Ident(name) => Some(name),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(names("1h30m"), ["h", "m"]);
        assert_eq!(names("5ft3in"), ["ft", "in"]);
        assert_eq!(names("5m2"), ["m2"]);
        assert_eq!(names("3x4"), ["x"]);
        assert_eq!(names("log2(8)"), ["log2"]);
    }
}
