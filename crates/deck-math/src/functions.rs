//! The named functions on plain numbers and lists.

use crate::error::{Fail, MathErrorKind};
use crate::number::{Number, clean, whole_tolerance};

/// The unit plain numbers are in when they are used as angles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AngleMode {
    /// `sin(pi / 2) = 1`
    #[default]
    Radians,
    /// `sin(90) = 1`
    Degrees,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Func {
    Sqrt,
    Cbrt,
    Abs,
    Round,
    Floor,
    Ceil,
    Trunc,
    Sign,
    Exp,
    Ln,
    Log,
    Log2,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Min,
    Max,
    Sum,
    Avg,
    Median,
    Gcd,
    Lcm,
    Ncr,
    Npr,
    Factorial,
}

/// The function with a name, in any case.
pub(crate) fn lookup(name: &str) -> Option<Func> {
    Some(match name.to_lowercase().as_str() {
        "sqrt" => Func::Sqrt,
        "cbrt" => Func::Cbrt,
        "abs" => Func::Abs,
        "round" => Func::Round,
        "floor" => Func::Floor,
        "ceil" => Func::Ceil,
        "trunc" => Func::Trunc,
        "sign" | "sgn" => Func::Sign,
        "exp" => Func::Exp,
        "ln" => Func::Ln,
        "log" | "log10" | "lg" => Func::Log,
        "log2" => Func::Log2,
        "sin" => Func::Sin,
        "cos" => Func::Cos,
        "tan" => Func::Tan,
        "asin" | "arcsin" => Func::Asin,
        "acos" | "arccos" => Func::Acos,
        "atan" | "arctan" => Func::Atan,
        "atan2" => Func::Atan2,
        "sinh" => Func::Sinh,
        "cosh" => Func::Cosh,
        "tanh" => Func::Tanh,
        "asinh" | "arsinh" => Func::Asinh,
        "acosh" | "arcosh" => Func::Acosh,
        "atanh" | "artanh" => Func::Atanh,
        "min" => Func::Min,
        "max" => Func::Max,
        "sum" => Func::Sum,
        "avg" | "average" | "mean" => Func::Avg,
        "median" => Func::Median,
        "gcd" => Func::Gcd,
        "lcm" => Func::Lcm,
        "ncr" | "choose" => Func::Ncr,
        "npr" => Func::Npr,
        "factorial" | "fact" => Func::Factorial,
        _ => return None,
    })
}

impl Func {
    /// The least and the largest number of arguments.
    pub fn arity(self) -> (usize, usize) {
        match self {
            Self::Round | Self::Log => (1, 2),
            Self::Atan2 | Self::Ncr | Self::Npr => (2, 2),
            Self::Min
            | Self::Max
            | Self::Sum
            | Self::Avg
            | Self::Median
            | Self::Gcd
            | Self::Lcm => (1, usize::MAX),
            _ => (1, 1),
        }
    }

    /// Whether the result is in the unit of the arguments, so that quantities make sense.
    pub fn keeps_unit(self) -> bool {
        matches!(
            self,
            Self::Abs
                | Self::Round
                | Self::Floor
                | Self::Ceil
                | Self::Trunc
                | Self::Min
                | Self::Max
                | Self::Sum
                | Self::Avg
                | Self::Median
        )
    }

    /// Whether the argument is an angle.
    pub fn takes_angle(self) -> bool {
        matches!(self, Self::Sin | Self::Cos | Self::Tan)
    }

    /// Evaluates. The number of arguments has been checked against [`arity`](Self::arity).
    pub fn call(self, args: &[Number], mode: AngleMode) -> Result<Number, Fail> {
        let [first, rest @ ..] = args else {
            return Err(Fail::new(MathErrorKind::Arguments, "a value is missing"));
        };
        let x = first.to_f64();
        let second = rest.first().copied();
        let angle = |radians: f64| match mode {
            AngleMode::Radians => Number::finite(radians),
            AngleMode::Degrees => Number::finite(radians.to_degrees()),
        };
        match self {
            Self::Sqrt => sqrt(*first),
            Self::Cbrt => Ok(cbrt(*first)),
            Self::Abs => Ok(first.abs()),
            Self::Round => round(*first, second.unwrap_or(Number::Int(0))),
            Self::Floor => Ok(integral(*first, f64::floor)),
            Self::Ceil => Ok(integral(*first, f64::ceil)),
            Self::Trunc => Ok(integral(*first, f64::trunc)),
            Self::Sign => Ok(Number::Int(if first.is_zero() {
                0
            } else if x < 0.0 {
                -1
            } else {
                1
            })),
            Self::Exp => Number::finite(x.exp()),
            Self::Ln => logarithm(x, f64::ln),
            Self::Log2 => logarithm(x, f64::log2),
            Self::Log => match second {
                None => logarithm(x, f64::log10),
                Some(base) => log_base(x, base.to_f64()),
            },
            Self::Sin => trig(self, x, mode),
            Self::Cos => trig(self, x, mode),
            Self::Tan => trig(self, x, mode),
            Self::Asin | Self::Acos if x.abs() > 1.0 => Err(Fail::domain(
                "inverse sine and cosine need a value from -1 to 1",
            )),
            Self::Asin => angle(x.asin()),
            Self::Acos => angle(x.acos()),
            Self::Atan => angle(x.atan()),
            Self::Atan2 => angle(x.atan2(second.map_or(1.0, Number::to_f64))),
            Self::Sinh => Number::finite(x.sinh()),
            Self::Cosh => Number::finite(x.cosh()),
            Self::Tanh => Number::finite(x.tanh()),
            Self::Asinh => Number::finite(x.asinh()),
            Self::Acosh if x < 1.0 => Err(Fail::domain("acosh needs a value of at least 1")),
            Self::Acosh => Number::finite(x.acosh()),
            Self::Atanh if x.abs() >= 1.0 => {
                Err(Fail::domain("atanh needs a value between -1 and 1"))
            }
            Self::Atanh => Number::finite(x.atanh()),
            Self::Min => Ok(pick(args, |new, best| new < best)),
            Self::Max => Ok(pick(args, |new, best| new > best)),
            Self::Sum => sum(args),
            Self::Avg => sum(args)?.div(Number::Int(args.len() as i128)),
            Self::Median => median(args),
            Self::Gcd => {
                let mut result = 0;
                for arg in args {
                    result = gcd(result, natural(arg.abs())?);
                }
                Ok(Number::Int(result))
            }
            Self::Lcm => lcm(args),
            Self::Ncr | Self::Npr => {
                let n = natural(*first)?;
                let k = natural(second.unwrap_or(Number::Int(0)))?;
                if self == Self::Ncr {
                    combinations(n, k)
                } else {
                    permutations(n, k)
                }
            }
            Self::Factorial => factorial(*first),
        }
    }
}

fn natural(x: Number) -> Result<i128, Fail> {
    let message = "this needs whole numbers that are not negative";
    let int = x.integer(message)?;
    if int < 0 {
        return Err(Fail::domain(message));
    }
    Ok(int)
}

fn sqrt(x: Number) -> Result<Number, Fail> {
    if x.to_f64() < 0.0 {
        return Err(Fail::domain("a negative number has no real square root"));
    }
    if let Number::Int(i) = x {
        let root = i.isqrt();
        if root * root == i {
            return Ok(Number::Int(root));
        }
    }
    Number::finite(x.to_f64().sqrt())
}

fn cbrt(x: Number) -> Number {
    let root = x.to_f64().cbrt();
    let rounded = root.round() as i128;
    match x {
        Number::Int(i) if rounded.checked_pow(3) == Some(i) => Number::Int(rounded),
        _ => Number::Float(root),
    }
}

fn integral(x: Number, f: fn(f64) -> f64) -> Number {
    match x {
        Number::Int(_) => x,
        Number::Float(value) => {
            // floor(4.35 * 100) is 435, although the product is just below it.
            let nearest = value.round();
            let means_nearest = (value - nearest).abs() <= whole_tolerance(value);
            Number::exact(if means_nearest { nearest } else { f(value) })
        }
    }
}

fn round(x: Number, digits: Number) -> Result<Number, Fail> {
    let digits = digits.integer("the number of digits has to be a whole number")?;
    if digits >= 0 {
        let (Number::Float(value), 0..=20) = (x, digits) else {
            return Ok(x);
        };
        let scale = 10_f64.powi(digits as i32);
        // 1.005 * 100 is just short of the half it stands for.
        let scaled = value * scale;
        let magnitude = (scaled.abs() + whole_tolerance(scaled)).round();
        let scaled = magnitude.copysign(scaled) / scale;
        return Ok(if scaled.is_finite() {
            Number::exact(scaled)
        } else {
            x
        });
    }
    let exact_scale = u32::try_from(digits.unsigned_abs())
        .ok()
        .and_then(|d| 10_i128.checked_pow(d));
    if let (Some(value), Some(scale)) = (x.as_int(), exact_scale) {
        let (quotient, remainder) = (value / scale, value % scale);
        let up = i128::from(remainder.unsigned_abs() >= (scale / 2).unsigned_abs());
        if let Some(rounded) = (quotient + up * value.signum()).checked_mul(scale) {
            return Ok(Number::Int(rounded));
        }
    }
    // Read as decimals, because `powi` is off in the last digits for large powers.
    let decimal = |text: String| text.parse().unwrap_or(f64::INFINITY);
    let power = digits.unsigned_abs();
    let scale: f64 = decimal(format!("1e{power}"));
    let value = x.to_f64();
    if value.abs() < scale / 2.0 {
        return Ok(Number::Int(0));
    }
    let quotient = value / scale;
    if quotient.fract() == 0.0 {
        return Ok(x);
    }
    Number::finite(decimal(format!("{}e{power}", quotient.round())))
}

fn logarithm(x: f64, f: fn(f64) -> f64) -> Result<Number, Fail> {
    if x <= 0.0 {
        return Err(Fail::domain("only positive numbers have a logarithm"));
    }
    Number::finite(f(x))
}

fn log_base(x: f64, base: f64) -> Result<Number, Fail> {
    if base <= 0.0 || base == 1.0 {
        return Err(Fail::domain(
            "the base of a logarithm has to be positive and not 1",
        ));
    }
    let Number::Float(log) = logarithm(x, f64::ln)? else {
        return Err(Fail::overflow());
    };
    let result = log / base.ln();
    let rounded = result.round();
    // Exact powers of the base have exact logarithms.
    if (result - rounded).abs() < 1e-9 && base.powf(rounded) == x {
        return Ok(Number::Float(rounded));
    }
    Number::finite(result)
}

fn trig(func: Func, x: f64, mode: AngleMode) -> Result<Number, Fail> {
    let undefined = || Err(Fail::domain("the tangent of a right angle is undefined"));
    if mode == AngleMode::Degrees {
        let degrees = clean(x % 360.0);
        let sine = sin_degrees(degrees);
        let cosine = sin_degrees(degrees + 90.0);
        return match func {
            Func::Sin => Number::finite(sine),
            Func::Cos => Number::finite(cosine),
            _ if cosine == 0.0 => undefined(),
            // sin/cos of 45° differ in the last bit
            _ => Number::finite(clean(sine / cosine)),
        };
    }
    let value = match func {
        Func::Sin => x.sin(),
        Func::Cos => x.cos(),
        _ => x.tan(),
    };
    // sin(pi) is not zero because pi is not pi; the error grows with the argument.
    let is_noise =
        |value: f64| x.abs() > 1e-3 && value.abs() <= (2.0 * f64::EPSILON * x.abs()).min(1e-9);
    if func == Func::Tan && is_noise(x.cos()) {
        return undefined();
    }
    Number::finite(if is_noise(value) { 0.0 } else { value })
}

/// The sine of an angle in degrees, exact where the result is rational.
fn sin_degrees(degrees: f64) -> f64 {
    let angle = degrees.rem_euclid(360.0);
    if angle == 0.0 || angle == 180.0 {
        0.0
    } else if angle == 30.0 || angle == 150.0 {
        0.5
    } else if angle == 210.0 || angle == 330.0 {
        -0.5
    } else if angle == 90.0 {
        1.0
    } else if angle == 270.0 {
        -1.0
    } else {
        angle.to_radians().sin()
    }
}

fn less(a: Number, b: Number) -> bool {
    match (a, b) {
        (Number::Int(a), Number::Int(b)) => a < b,
        _ => a.to_f64() < b.to_f64(),
    }
}

fn pick(args: &[Number], better: fn(f64, f64) -> bool) -> Number {
    let wants_less = better(0.0, 1.0);
    let mut best = args[0];
    for arg in &args[1..] {
        let replace = if wants_less {
            less(*arg, best)
        } else {
            less(best, *arg)
        };
        if replace {
            best = *arg;
        }
    }
    best
}

fn sum(args: &[Number]) -> Result<Number, Fail> {
    args.iter()
        .try_fold(Number::Int(0), |total, arg| total.add(*arg))
}

fn median(args: &[Number]) -> Result<Number, Fail> {
    let mut sorted = args.to_vec();
    sorted.sort_by(|a, b| {
        if less(*a, *b) {
            std::cmp::Ordering::Less
        } else if less(*b, *a) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Ok(sorted[middle])
    } else {
        sorted[middle - 1].add(sorted[middle])?.div(Number::Int(2))
    }
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn lcm(args: &[Number]) -> Result<Number, Fail> {
    let args = args
        .iter()
        .map(|arg| natural(arg.abs()))
        .collect::<Result<Vec<_>, _>>()?;
    if args.contains(&0) {
        return Ok(Number::Int(0));
    }
    let mut result = Number::Int(1);
    for (index, next) in args.iter().enumerate() {
        let common = match result {
            Number::Int(so_far) => gcd(so_far, *next),
            // gcd(lcm(a, b), c) = lcm(gcd(a, c), gcd(b, c)), which divides c and therefore is still exact.
            Number::Float(_) => args[..index].iter().fold(1, |common, arg| {
                let shared = gcd(*arg, *next);
                common / gcd(common, shared) * shared
            }),
        };
        result = result.mul(Number::Int(next / common))?;
    }
    Ok(result)
}

pub(crate) fn factorial(x: Number) -> Result<Number, Fail> {
    let message = "only whole numbers from 0 have a factorial";
    if x.to_f64() > 170.0 {
        return Err(Fail::new(
            MathErrorKind::Overflow,
            "factorials above 170! are too large",
        ));
    }
    let n = x.integer(message)?;
    if n < 0 {
        return Err(Fail::domain(message));
    }
    (2..=n).try_fold(Number::Int(1), |product, i| product.mul(Number::Int(i)))
}

fn combinations(n: i128, k: i128) -> Result<Number, Fail> {
    if k > n {
        return Ok(Number::Int(0));
    }
    let k = k.min(n - k);
    let mut exact = Some(1_i128);
    let mut rounded = 1.0_f64;
    for i in 1..=k {
        // Every prefix of the product is itself a binomial coefficient, so the division is exact.
        // Dividing first keeps the intermediate results below the final one.
        exact = exact.and_then(|v| {
            let common = gcd(v, i);
            (v / common).checked_mul((n - k + i) / (i / common))
        });
        rounded *= (n - k + i) as f64 / i as f64;
        // Each factor is at least 2, so this ends the loop after about a thousand steps.
        if rounded.is_infinite() {
            return Err(Fail::overflow());
        }
    }
    exact.map_or_else(|| Number::finite(rounded.round()), |v| Ok(Number::Int(v)))
}

fn permutations(n: i128, k: i128) -> Result<Number, Fail> {
    if k > n {
        return Ok(Number::Int(0));
    }
    let mut product = Number::Int(1);
    // The factors only drop to 1 at the very end, so overflow ends long loops early.
    for i in 0..k {
        product = product.mul(Number::Int(n - i))?;
    }
    Ok(product)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: &[f64], mode: AngleMode) -> Result<f64, Fail> {
        let args: Vec<_> = args.iter().map(|x| Number::exact(*x)).collect();
        lookup(name).unwrap().call(&args, mode).map(Number::to_f64)
    }

    #[test]
    fn combinatorics_against_pascal() {
        let mut row = vec![1_i128];
        let mut n = 0;
        loop {
            for (k, expected) in row.iter().enumerate() {
                let got = combinations(n, k as i128).unwrap();
                assert!(
                    matches!(got, Number::Int(got) if got == *expected),
                    "ncr({n}, {k})"
                );
            }
            let sums = row.windows(2).map(|pair| pair[0].checked_add(pair[1]));
            let Some(sums) = sums.collect::<Option<Vec<_>>>() else {
                break;
            };
            row = [vec![1], sums, vec![1]].concat();
            n += 1;
        }
        assert_eq!(n, 130);
        let next = combinations(132, 66).unwrap();
        assert!(matches!(next, Number::Float(f) if (f / 3.773_9e38 - 1.0).abs() < 1e-2));
        assert!(combinations(10_i128.pow(18), 5 * 10_i128.pow(17)).is_err());
        assert!(permutations(i128::MAX, i128::MAX - 1).is_err());
        assert_eq!(permutations(5, 2).unwrap(), Number::Int(20));
        assert_eq!(permutations(2, 5).unwrap(), Number::Int(0));
    }

    #[test]
    fn exact_degrees() {
        let deg = AngleMode::Degrees;
        for (angle, sin) in [
            (0.0, 0.0),
            (30.0, 0.5),
            (90.0, 1.0),
            (180.0, 0.0),
            (-30.0, -0.5),
        ] {
            assert_eq!(call("sin", &[angle], deg).unwrap(), sin);
            assert_eq!(call("cos", &[90.0 - angle], deg).unwrap(), sin);
            assert_eq!(call("sin", &[angle + 3600.0], deg).unwrap(), sin);
        }
        assert_eq!(call("tan", &[45.0], deg).unwrap(), 1.0);
        assert!(call("tan", &[90.0], deg).is_err());
        for odd in [1.0, -1.0, 3.0, 1001.0, 123_457.0] {
            let right = odd * std::f64::consts::FRAC_PI_2;
            assert!(call("tan", &[right], AngleMode::Radians).is_err(), "{odd}");
            // Close to a right angle is not a right angle.
            assert!(call("tan", &[right + 1e-6], AngleMode::Radians).is_ok());
        }
        assert_eq!(call("tan", &[0.0], AngleMode::Radians).unwrap(), 0.0);
    }

    #[test]
    fn least_common_multiples() {
        let big = 10_i128.pow(30);
        let lcm = |args: &[i128]| {
            let args: Vec<_> = args.iter().map(|i| Number::Int(*i)).collect();
            super::lcm(&args).unwrap()
        };
        assert!(matches!(lcm(&[4, -6, 10]), Number::Int(60)));
        assert!(matches!(lcm(&[big, big + 1, 0]), Number::Int(0)));
        let float = lcm(&[big, big + 1]).to_f64();
        assert!((float / 1e60 - 1.0).abs() < 1e-14);
        // Arguments that share factors with an overflowed result do not count twice.
        assert_eq!(lcm(&[big, big + 1, 1000, big, big + 1]).to_f64(), float);
        assert_eq!(lcm(&[big, big + 1, 3 * big]).to_f64(), float * 3.0);
    }

    #[test]
    fn pythagoras_holds() {
        for i in -200..200 {
            let x = f64::from(i) * 0.37;
            for mode in [AngleMode::Degrees, AngleMode::Radians] {
                let sin = call("sin", &[x], mode).unwrap();
                let cos = call("cos", &[x], mode).unwrap();
                assert!((sin * sin + cos * cos - 1.0).abs() < 1e-14);
            }
        }
    }

    #[test]
    fn rounding() {
        let r = AngleMode::Radians;
        assert_eq!(call("round", &[2.5], r).unwrap(), 3.0);
        assert_eq!(call("round", &[-2.5], r).unwrap(), -3.0);
        assert_eq!(call("round", &[1.005, 2.0], r).unwrap(), 1.01);
        assert_eq!(call("round", &[1250.0, -2.0], r).unwrap(), 1300.0);
        assert_eq!(call("round", &[-1250.0, -2.0], r).unwrap(), -1300.0);
        assert_eq!(call("round", &[1249.0, -2.0], r).unwrap(), 1200.0);
        assert_eq!(call("round", &[5.0, -300.0], r).unwrap(), 0.0);
        assert_eq!(call("round", &[1e200, -100.0], r).unwrap(), 1e200);
        assert_eq!(call("round", &[1.26e200, -199.0], r).unwrap(), 1.3e200);
        assert_eq!(call("round", &[-1.26e200, -199.0], r).unwrap(), -1.3e200);
        assert!(call("round", &[1.79e308, -308.0], r).is_err());
        assert_eq!(call("round", &[1e200, -201.0], r).unwrap(), 0.0);
        assert_eq!(call("round", &[6e199, -200.0], r).unwrap(), 1e200);
        assert_eq!(call("round", &[1e200, -1e12], r).unwrap(), 0.0);
        assert_eq!(
            call("round", &[123_456_789_012_344.5], r).unwrap(),
            123_456_789_012_345.0
        );
        assert_eq!(call("floor", &[4.35 * 100.0], r).unwrap(), 435.0);
        assert_eq!(call("ceil", &[1.1 * 1.1 * 100.0], r).unwrap(), 121.0);
        for (name, x, expected) in [
            ("floor", 123_456_789_012_345.7, 123_456_789_012_345.0),
            ("trunc", 123_456_789_012_345.7, 123_456_789_012_345.0),
            ("floor", 99_999_999_999_999.96, 99_999_999_999_999.0),
            ("ceil", 100_000_000_000_000.1, 100_000_000_000_001.0),
            ("ceil", 1e300, 1e300),
        ] {
            assert_eq!(call(name, &[x], r).unwrap(), expected, "{name}({x})");
        }
        assert_eq!(call("ceil", &[-1.5], r).unwrap(), -1.0);
        assert_eq!(call("trunc", &[-1.5], r).unwrap(), -1.0);
    }

    #[test]
    fn roots_and_logs_of_exact_powers() {
        let r = AngleMode::Radians;
        assert_eq!(
            sqrt(Number::Int(10_i128.pow(30))).unwrap(),
            Number::Int(10_i128.pow(15))
        );
        assert_eq!(cbrt(Number::Int(-27)), Number::Int(-3));
        assert_eq!(call("log", &[243.0, 3.0], r).unwrap(), 5.0);
        assert_eq!(call("log", &[1000.0], r).unwrap(), 3.0);
        assert!(call("log", &[10.0, 1.0], r).is_err());
        assert!(call("ln", &[0.0], r).is_err());
    }
}
