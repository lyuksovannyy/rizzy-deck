//! Exact integers with a floating point fallback.

use crate::error::{Fail, MathErrorKind};

/// The largest magnitude below which every integer has an exact `f64`.
const EXACT_F64: f64 = 9_007_199_254_740_992.0;

/// A larger distance from a whole number was typed or calculated, however large the number is.
const MAX_NOISE: f64 = 1e-4;

/// A plain number: an exact integer as long as possible, otherwise a finite `f64`.
#[derive(Clone, Copy, Debug)]
pub enum Number {
    /// An exact integer.
    Int(i128),
    /// A finite floating point number.
    Float(f64),
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a == b,
            _ => self.to_f64() == other.to_f64(),
        }
    }
}

impl From<i128> for Number {
    fn from(value: i128) -> Self {
        Self::Int(value)
    }
}

impl Number {
    /// The value as `f64`, rounded when the integer has more than 53 significant bits.
    #[must_use]
    pub fn to_f64(self) -> f64 {
        match self {
            Self::Int(i) => i as f64,
            Self::Float(f) => f,
        }
    }

    /// The value as an exact integer, if it is one.
    #[must_use]
    pub fn as_int(self) -> Option<i128> {
        match self {
            Self::Int(i) => Some(i),
            Self::Float(f) if f.fract() == 0.0 && f.abs() <= EXACT_F64 => Some(f as i128),
            Self::Float(_) => None,
        }
    }

    /// The whole number a result is shown as: `4.35 * 100` is one, although its binary value is just short of
    /// 435. Fails with `message` for fractions, and as an overflow where floats no longer count in ones.
    pub(crate) fn integer(self, message: &str) -> Result<i128, Fail> {
        if let Some(int) = self.as_int() {
            return Ok(int);
        }
        let value = self.to_f64();
        if value.abs() > EXACT_F64 {
            return Err(Fail::new(
                MathErrorKind::Overflow,
                "this number is too large to be written exactly",
            ));
        }
        let shown = clean(value);
        if shown.fract() == 0.0 && (shown - value).abs() <= MAX_NOISE {
            Ok(shown as i128)
        } else {
            Err(Fail::domain(message))
        }
    }

    /// An integer if `f` is exactly one, so that later integer operations stay exact.
    pub(crate) fn exact(f: f64) -> Self {
        Self::Float(f).as_int().map_or(Self::Float(f), Self::Int)
    }

    pub(crate) fn is_zero(self) -> bool {
        match self {
            Self::Int(i) => i == 0,
            Self::Float(f) => f == 0.0,
        }
    }

    /// Wraps a computed float, turning NaN and infinity into errors.
    pub(crate) fn finite(f: f64) -> Result<Self, Fail> {
        if f.is_nan() {
            Err(Fail::domain("the result is not a real number"))
        } else if f.is_infinite() {
            Err(Fail::overflow())
        } else {
            Ok(Self::Float(f))
        }
    }

    pub(crate) fn neg(self) -> Self {
        match self {
            Self::Int(i) => i.checked_neg().map_or(Self::Float(-(i as f64)), Self::Int),
            Self::Float(f) => Self::Float(-f),
        }
    }

    pub(crate) fn abs(self) -> Self {
        if self.to_f64() < 0.0 {
            self.neg()
        } else {
            self
        }
    }

    pub(crate) fn add(self, other: Self) -> Result<Self, Fail> {
        if let (Self::Int(a), Self::Int(b)) = (self, other)
            && let Some(sum) = a.checked_add(b)
        {
            return Ok(Self::Int(sum));
        }
        Self::finite(add_f64(self.to_f64(), other.to_f64()))
    }

    pub(crate) fn sub(self, other: Self) -> Result<Self, Fail> {
        if let (Self::Int(a), Self::Int(b)) = (self, other)
            && let Some(difference) = a.checked_sub(b)
        {
            return Ok(Self::Int(difference));
        }
        Self::finite(add_f64(self.to_f64(), -other.to_f64()))
    }

    pub(crate) fn mul(self, other: Self) -> Result<Self, Fail> {
        if let (Self::Int(a), Self::Int(b)) = (self, other)
            && let Some(product) = a.checked_mul(b)
        {
            return Ok(Self::Int(product));
        }
        Self::finite(self.to_f64() * other.to_f64())
    }

    pub(crate) fn div(self, other: Self) -> Result<Self, Fail> {
        if other.is_zero() {
            return Err(Fail::zero_division());
        }
        if let (Self::Int(a), Self::Int(b)) = (self, other)
            && a.checked_rem(b) == Some(0)
        {
            return Ok(Self::Int(a / b));
        }
        Self::finite(self.to_f64() / other.to_f64())
    }

    /// Modulo whose result takes the sign of the divisor, as in mathematics (`-7 mod 3 = 2`).
    pub(crate) fn rem(self, other: Self) -> Result<Self, Fail> {
        if other.is_zero() {
            return Err(Fail::new(MathErrorKind::DivisionByZero, "modulo by zero"));
        }
        if let (Self::Int(a), Self::Int(b)) = (self, other) {
            // Only `i128::MIN % -1` is `None`, and its remainder is zero.
            let r = a.checked_rem(b).unwrap_or(0);
            let wrong_sign = r != 0 && (r < 0) != (b < 0);
            return Ok(Self::Int(if wrong_sign { r + b } else { r }));
        }
        let (a, b) = (self.to_f64(), other.to_f64());
        let mut r = a % b;
        if r != 0.0 && (r < 0.0) != (b < 0.0) {
            r += b;
        }
        // 0.3 % 0.1 is just short of 0.1 in binary; it means zero. The error is that of the larger operand,
        // and whole numbers have none.
        if a.fract() != 0.0 || b.fract() != 0.0 {
            let tolerance = noise(a.abs().max(b.abs())).min(1e-3 * b.abs());
            if r.abs() <= tolerance || (r - b).abs() <= tolerance {
                r = 0.0;
            }
        }
        Self::finite(r)
    }

    pub(crate) fn pow(self, exponent: Self) -> Result<Self, Fail> {
        if self.is_zero() && exponent.to_f64() < 0.0 {
            return Err(Fail::zero_division());
        }
        if let (Self::Int(base), Some(e)) = (self, exponent.as_int())
            && let Ok(e) = u32::try_from(e)
            && let Some(power) = base.checked_pow(e)
        {
            return Ok(Self::Int(power));
        }
        let (a, b) = (self.to_f64(), exponent.to_f64());
        if a < 0.0 && b.fract() != 0.0 {
            return Err(Fail::domain(
                "a negative number has no real fractional power",
            ));
        }
        Self::finite(a.powf(b))
    }
}

/// The representation error to expect in a value after a few operations.
fn noise(magnitude: f64) -> f64 {
    4.0 * f64::EPSILON * magnitude
}

/// How far a value may be from a whole number (or a half) and still mean it. Unlike [`clean`], this keeps the
/// fraction of `123456789012345.7`.
pub(crate) fn whole_tolerance(x: f64) -> f64 {
    noise(x.abs()).min(MAX_NOISE)
}

/// Adds, treating what is only cancellation noise (`0.1 + 0.2 - 0.3`) as zero.
pub(crate) fn add_f64(a: f64, b: f64) -> f64 {
    let sum = a + b;
    if sum.abs() <= noise(a.abs().max(b.abs())) {
        0.0
    } else {
        sum
    }
}

/// Rounds to 15 significant digits, which removes binary representation noise.
pub(crate) fn clean(x: f64) -> f64 {
    if x.is_finite() {
        format!("{x:.14e}").parse().unwrap_or(x)
    } else {
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(i: i128) -> Number {
        Number::Int(i)
    }

    #[test]
    fn integers_stay_exact_until_they_overflow() {
        assert!(matches!(int(i128::MAX).sub(int(1)), Ok(Number::Int(_))));
        assert!(matches!(int(i128::MAX).add(int(1)), Ok(Number::Float(_))));
        assert!(matches!(int(i128::MIN).div(int(-1)), Ok(Number::Float(_))));
        assert!(matches!(int(i128::MIN).neg(), Number::Float(_)));
        assert_eq!(int(i128::MIN).rem(int(-1)).unwrap(), int(0));
        assert!(matches!(int(7).div(int(2)), Ok(Number::Float(f)) if f == 3.5));
        assert!(matches!(int(6).div(int(2)), Ok(Number::Int(3))));
    }

    #[test]
    fn modulo_follows_the_divisor() {
        assert_eq!(int(-7).rem(int(3)).unwrap(), int(2));
        assert_eq!(int(7).rem(int(-3)).unwrap(), int(-2));
        assert_eq!(
            Number::Float(0.3).rem(Number::Float(0.1)).unwrap(),
            Number::Float(0.0)
        );
        for (a, b, expected) in [
            (1000.3, 0.1, 0.0),
            (100_000.3, 0.1, 0.0),
            (1e9 + 0.3, 0.1, 0.0),
            (-1000.3, 0.1, 0.0),
            (1000.3, -0.1, 0.0),
            (1000.35, 0.5, 0.35),
            (5.5, 2.0, 1.5),
            // Whole floats have an exact remainder, however large they are.
            (1e40, 7.0, 1e40 % 7.0),
        ] {
            let got = Number::Float(a).rem(Number::Float(b)).unwrap().to_f64();
            assert!((got - expected).abs() < 1e-12, "{a} % {b} = {got}");
            assert_eq!(got == 0.0, expected == 0.0, "{a} % {b} = {got}");
        }
    }

    #[test]
    fn integers_hidden_behind_noise() {
        let integer = |x: f64| Number::Float(x).integer("no").map_err(|fail| fail.kind);
        assert_eq!(integer(4.35 * 100.0), Ok(435));
        assert_eq!(integer(9_007_199_254_740_991.0), Ok(9_007_199_254_740_991));
        for fraction in [2.5, 1e-20, 123_456_789_012_345.7, 99_999_999_999_999.96] {
            assert_eq!(integer(fraction), Err(MathErrorKind::Domain), "{fraction}");
        }
        assert_eq!(integer(2_f64.powi(127)), Err(MathErrorKind::Overflow));
    }

    #[test]
    fn cancellation_noise_is_zero() {
        assert_eq!(add_f64(0.1 + 0.2, -0.3), 0.0);
        assert_ne!(add_f64(1.0 + 1e-14, -1.0), 0.0);
    }
}
