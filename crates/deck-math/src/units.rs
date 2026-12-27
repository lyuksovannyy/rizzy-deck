//! The table of units and the algebra on them.
//!
//! Every unit is one row of [`UNITS`]: a dimension vector, a factor to the coherent base unit and, for
//! temperatures, an offset. Adding a unit is adding a row. A [`Unit`] in a result is a product of powers of
//! rows, so `100 km / 2 h` and `5 m * 3 m` need no rows of their own.

use crate::currency::{self, Currency, RateProvider};
use crate::error::{Fail, MathErrorKind};
use crate::number::clean;

/// Exponents of length, mass, time, temperature, data, angle and currency.
pub(crate) type Dim = [i32; 7];

const NONE: Dim = [0; 7];
const LENGTH: Dim = [1, 0, 0, 0, 0, 0, 0];
const MASS: Dim = [0, 1, 0, 0, 0, 0, 0];
pub(crate) const TIME: Dim = [0, 0, 1, 0, 0, 0, 0];
const TEMPERATURE: Dim = [0, 0, 0, 1, 0, 0, 0];
const DATA: Dim = [0, 0, 0, 0, 1, 0, 0];
pub(crate) const ANGLE: Dim = [0, 0, 0, 0, 0, 1, 0];
const CURRENCY: Dim = [0, 0, 0, 0, 0, 0, 1];
const AREA: Dim = [2, 0, 0, 0, 0, 0, 0];
const VOLUME: Dim = [3, 0, 0, 0, 0, 0, 0];
const SPEED: Dim = [1, 0, -1, 0, 0, 0, 0];
const RATE: Dim = [0, 0, -1, 0, 1, 0, 0];
const FREQUENCY: Dim = [0, 0, -1, 0, 0, 0, 0];
const FORCE: Dim = [1, 1, -2, 0, 0, 0, 0];
const PRESSURE: Dim = [-1, 1, -2, 0, 0, 0, 0];
const ENERGY: Dim = [2, 1, -2, 0, 0, 0, 0];
const POWER: Dim = [2, 1, -3, 0, 0, 0, 0];

/// The largest exponent a unit may reach by multiplication.
const MAX_POWER: i32 = 24;

/// What a unit measures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Category {
    /// Metres, feet, miles.
    Length,
    /// Grams, pounds.
    Mass,
    /// Seconds, hours, days.
    Time,
    /// Degrees Celsius and Fahrenheit, kelvins.
    Temperature,
    /// Bits and bytes.
    Data,
    /// Data over time.
    DataRate,
    /// Length over time.
    Speed,
    /// Square metres, acres.
    Area,
    /// Litres, gallons, cubic metres.
    Volume,
    /// Degrees and radians.
    Angle,
    /// Pascals, bars.
    Pressure,
    /// Joules, calories, kilowatt hours.
    Energy,
    /// Watts, horsepower.
    Power,
    /// Hertz, revolutions per minute.
    Frequency,
    /// Newtons.
    Force,
    /// Money.
    Currency,
    /// Any other combination, such as an acceleration or a price per hour.
    Other,
}

impl Category {
    fn of(dim: Dim) -> Self {
        match dim {
            LENGTH => Self::Length,
            MASS => Self::Mass,
            TIME => Self::Time,
            TEMPERATURE => Self::Temperature,
            DATA => Self::Data,
            RATE => Self::DataRate,
            SPEED => Self::Speed,
            AREA => Self::Area,
            VOLUME => Self::Volume,
            ANGLE => Self::Angle,
            PRESSURE => Self::Pressure,
            ENERGY => Self::Energy,
            POWER => Self::Power,
            FREQUENCY => Self::Frequency,
            FORCE => Self::Force,
            CURRENCY => Self::Currency,
            _ => Self::Other,
        }
    }

    /// With an article, for error messages.
    pub(crate) fn describe(self) -> &'static str {
        match self {
            Self::Length => "a length",
            Self::Mass => "a mass",
            Self::Time => "a time",
            Self::Temperature => "a temperature",
            Self::Data => "a data size",
            Self::DataRate => "a data rate",
            Self::Speed => "a speed",
            Self::Area => "an area",
            Self::Volume => "a volume",
            Self::Angle => "an angle",
            Self::Pressure => "a pressure",
            Self::Energy => "an energy",
            Self::Power => "a power",
            Self::Frequency => "a frequency",
            Self::Force => "a force",
            Self::Currency => "an amount of money",
            Self::Other => "a compound quantity",
        }
    }
}

/// One row of the unit table.
#[derive(Debug)]
pub(crate) struct UnitRow {
    /// How results show it.
    pub symbol: &'static str,
    /// Plural of `symbol`, where that is a word (`days`), else empty.
    plural: &'static str,
    /// Further case-sensitive spellings (`Mb` is not `MB`).
    symbols: &'static [&'static str],
    /// Lower-case names; case is ignored and a plural `s` understood.
    names: &'static [&'static str],
    pub dim: Dim,
    /// `base = value * factor + offset`.
    pub factor: f64,
    offset: f64,
}

const fn unit(
    dim: Dim,
    symbol: &'static str,
    symbols: &'static [&'static str],
    names: &'static [&'static str],
    factor: f64,
) -> UnitRow {
    UnitRow {
        symbol,
        plural: "",
        symbols,
        names,
        dim,
        factor,
        offset: 0.0,
    }
}

const fn worded(
    symbol: &'static str,
    plural: &'static str,
    symbols: &'static [&'static str],
    names: &'static [&'static str],
    factor: f64,
) -> UnitRow {
    UnitRow {
        plural,
        ..unit(TIME, symbol, symbols, names, factor)
    }
}

const fn degrees(
    symbol: &'static str,
    symbols: &'static [&'static str],
    names: &'static [&'static str],
    factor: f64,
    offset: f64,
) -> UnitRow {
    UnitRow {
        offset,
        ..unit(TEMPERATURE, symbol, symbols, names, factor)
    }
}

const MINUTE: f64 = 60.0;
const HOUR: f64 = 3_600.0;
const DAY: f64 = 86_400.0;
/// The mean Gregorian year.
const YEAR: f64 = 365.2425 * DAY;
const POUND: f64 = 0.453_592_37;
const GRAVITY: f64 = 9.806_65;
const POUND_FORCE: f64 = POUND * GRAVITY;
const MILE: f64 = 1_609.344;
const FOOT: f64 = 0.3048;
const INCH: f64 = 0.0254;
const US_GALLON: f64 = 231.0 * INCH * INCH * INCH;
const IMPERIAL_GALLON: f64 = 0.004_546_09;
const DEGREE: f64 = std::f64::consts::PI / 180.0;
const KIB: f64 = 1_024.0;
const MIB: f64 = KIB * KIB;
const GIB: f64 = MIB * KIB;
const TIB: f64 = GIB * KIB;
const PIB: f64 = TIB * KIB;
const EIB: f64 = PIB * KIB;

/// Base units: metre, kilogram, second, kelvin, byte, radian.
///
/// Where a lower-case spelling is ambiguous (`mb`), the first row that matches wins, so bytes come before
/// bits and milliwatts before megawatts. A lone `w` is a watt; the parser finds the weeks in `2w 3d`.
#[rustfmt::skip]
static UNITS: &[UnitRow] = &[
    // Length
    unit(LENGTH, "nm", &[], &["nanometer", "nanometre"], 1e-9),
    unit(LENGTH, "µm", &["μm", "um"], &["micrometer", "micrometre", "micron"], 1e-6),
    unit(LENGTH, "mm", &[], &["millimeter", "millimetre"], 1e-3),
    unit(LENGTH, "cm", &[], &["centimeter", "centimetre"], 1e-2),
    unit(LENGTH, "dm", &[], &["decimeter", "decimetre"], 1e-1),
    unit(LENGTH, "m", &[], &["meter", "metre"], 1.0),
    unit(LENGTH, "km", &[], &["kilometer", "kilometre", "klick"], 1e3),
    unit(LENGTH, "in", &["″"], &["inch", "inches"], INCH),
    unit(LENGTH, "ft", &["′"], &["foot", "feet"], FOOT),
    unit(LENGTH, "yd", &[], &["yard"], 3.0 * FOOT),
    unit(LENGTH, "mi", &[], &["mile"], MILE),
    unit(LENGTH, "nmi", &["NM"], &["nautical mile"], 1_852.0),
    unit(LENGTH, "mil", &[], &["thou"], INCH / 1_000.0),
    unit(LENGTH, "ftm", &[], &["fathom"], 6.0 * FOOT),
    unit(LENGTH, "fur", &[], &["furlong"], 660.0 * FOOT),
    unit(LENGTH, "Å", &["Å"], &["angstrom", "ångström"], 1e-10),
    unit(LENGTH, "au", &["AU"], &["astronomical unit"], 149_597_870_700.0),
    unit(LENGTH, "ly", &[], &["light year", "lightyear"], 9_460_730_472_580_800.0),
    unit(LENGTH, "pc", &[], &["parsec"], 3.085_677_581_491_367e16),
    // Mass
    unit(MASS, "µg", &["μg", "ug", "mcg"], &["microgram"], 1e-9),
    unit(MASS, "mg", &[], &["milligram"], 1e-6),
    unit(MASS, "g", &[], &["gram", "gramme"], 1e-3),
    unit(MASS, "kg", &[], &["kilogram", "kilogramme", "kilo"], 1.0),
    unit(MASS, "t", &[], &["tonne", "metric ton"], 1e3),
    unit(MASS, "ct", &[], &["carat"], 2e-4),
    unit(MASS, "gr", &[], &["grain"], POUND / 7_000.0),
    unit(MASS, "oz", &[], &["ounce"], POUND / 16.0),
    unit(MASS, "lb", &["lbs"], &["pound"], POUND),
    unit(MASS, "st", &[], &["stone"], 14.0 * POUND),
    unit(MASS, "short ton", &[], &["us ton", "ton"], 2_000.0 * POUND),
    unit(MASS, "long ton", &[], &["imperial ton", "uk ton"], 2_240.0 * POUND),
    unit(MASS, "ozt", &["oz t"], &["troy ounce"], 0.031_103_476_8),
    // Time
    unit(TIME, "ns", &[], &["nanosecond"], 1e-9),
    unit(TIME, "µs", &["μs", "us"], &["microsecond"], 1e-6),
    unit(TIME, "ms", &[], &["millisecond", "msec"], 1e-3),
    unit(TIME, "s", &["sec"], &["second", "sec"], 1.0),
    unit(TIME, "min", &[], &["minute", "min"], MINUTE),
    unit(TIME, "h", &["hr"], &["hour", "hr"], HOUR),
    worded("day", "days", &["d"], &["day"], DAY),
    worded("week", "weeks", &["wk"], &["week", "wk"], 7.0 * DAY),
    worded("fortnight", "fortnights", &[], &["fortnight"], 14.0 * DAY),
    worded("month", "months", &["mo"], &["month"], YEAR / 12.0),
    worded("year", "years", &["yr", "y"], &["year", "yr"], YEAR),
    worded("decade", "decades", &[], &["decade"], 10.0 * YEAR),
    worded("century", "centuries", &[], &["century", "centuries"], 100.0 * YEAR),
    // Temperature
    degrees("°C", &["C", "c", "ºC", "degC"], &["celsius", "centigrade", "°c", "degree celsius", "degrees celsius", "degree c", "degrees c"], 1.0, 273.15),
    degrees("°F", &["F", "f", "ºF", "degF"], &["fahrenheit", "°f", "degree fahrenheit", "degrees fahrenheit", "degree f", "degrees f"], 5.0 / 9.0, 459.67 * 5.0 / 9.0),
    degrees("K", &["k"], &["kelvin"], 1.0, 0.0),
    degrees("°R", &["degR"], &["rankine"], 5.0 / 9.0, 0.0),
    // Data, decimal and binary bytes, then bits
    unit(DATA, "B", &[], &["byte"], 1.0),
    unit(DATA, "kB", &["KB"], &["kilobyte"], 1e3),
    unit(DATA, "MB", &[], &["megabyte", "meg"], 1e6),
    unit(DATA, "GB", &[], &["gigabyte", "gig"], 1e9),
    unit(DATA, "TB", &[], &["terabyte"], 1e12),
    unit(DATA, "PB", &[], &["petabyte"], 1e15),
    unit(DATA, "EB", &[], &["exabyte"], 1e18),
    unit(DATA, "KiB", &[], &["kibibyte"], KIB),
    unit(DATA, "MiB", &[], &["mebibyte"], MIB),
    unit(DATA, "GiB", &[], &["gibibyte"], GIB),
    unit(DATA, "TiB", &[], &["tebibyte"], TIB),
    unit(DATA, "PiB", &[], &["pebibyte"], PIB),
    unit(DATA, "EiB", &[], &["exbibyte"], EIB),
    unit(DATA, "bit", &["b"], &["bit"], 0.125),
    unit(DATA, "kbit", &["Kb", "Kbit"], &["kilobit"], 1e3 / 8.0),
    unit(DATA, "Mbit", &["Mb"], &["megabit"], 1e6 / 8.0),
    unit(DATA, "Gbit", &["Gb"], &["gigabit"], 1e9 / 8.0),
    unit(DATA, "Tbit", &["Tb"], &["terabit"], 1e12 / 8.0),
    unit(DATA, "Kibit", &["Kib"], &["kibibit"], KIB / 8.0),
    unit(DATA, "Mibit", &["Mib"], &["mebibit"], MIB / 8.0),
    unit(DATA, "Gibit", &["Gib"], &["gibibit"], GIB / 8.0),
    unit(DATA, "Tibit", &["Tib"], &["tebibit"], TIB / 8.0),
    // Data rate; `MB/s` and the like come from the algebra
    unit(RATE, "bps", &[], &["bit per second"], 0.125),
    unit(RATE, "kbps", &["Kbps"], &[], 1e3 / 8.0),
    unit(RATE, "Mbps", &[], &[], 1e6 / 8.0),
    unit(RATE, "Gbps", &[], &[], 1e9 / 8.0),
    unit(RATE, "Tbps", &[], &[], 1e12 / 8.0),
    unit(RATE, "kB/s", &["KBps", "kBps"], &[], 1e3),
    unit(RATE, "MB/s", &["MBps"], &[], 1e6),
    unit(RATE, "GB/s", &["GBps"], &[], 1e9),
    // Speed; `m/s` and the like come from the algebra
    unit(SPEED, "km/h", &["kph", "kmh", "kmph"], &[], 1_000.0 / HOUR),
    unit(SPEED, "mph", &[], &[], MILE / HOUR),
    unit(SPEED, "kn", &["kt", "kts"], &["knot"], 1_852.0 / HOUR),
    unit(SPEED, "ft/s", &["fps"], &[], FOOT),
    unit(SPEED, "Mach", &[], &["mach"], 340.29),
    // Area; squares of lengths come from the algebra
    unit(AREA, "ha", &[], &["hectare"], 1e4),
    unit(AREA, "ac", &[], &["acre"], 43_560.0 * FOOT * FOOT),
    // Volume; cubes of lengths come from the algebra
    unit(VOLUME, "mL", &["ml", "cc"], &["milliliter", "millilitre"], 1e-6),
    unit(VOLUME, "cL", &["cl"], &["centiliter", "centilitre"], 1e-5),
    unit(VOLUME, "dL", &["dl"], &["deciliter", "decilitre"], 1e-4),
    unit(VOLUME, "L", &["l", "ℓ"], &["liter", "litre"], 1e-3),
    unit(VOLUME, "tsp", &[], &["teaspoon"], US_GALLON / 768.0),
    unit(VOLUME, "tbsp", &[], &["tablespoon"], US_GALLON / 256.0),
    unit(VOLUME, "fl oz", &["floz"], &["fluid ounce", "us fl oz"], US_GALLON / 128.0),
    unit(VOLUME, "cup", &[], &["cup"], US_GALLON / 16.0),
    unit(VOLUME, "pt", &[], &["pint"], US_GALLON / 8.0),
    unit(VOLUME, "qt", &[], &["quart"], US_GALLON / 4.0),
    unit(VOLUME, "gal", &[], &["gallon", "us gal", "us gallon"], US_GALLON),
    unit(VOLUME, "imp gal", &["uk gal"], &["imperial gallon", "uk gallon"], IMPERIAL_GALLON),
    unit(VOLUME, "imp pt", &["uk pt"], &["imperial pint", "uk pint"], IMPERIAL_GALLON / 8.0),
    unit(VOLUME, "bbl", &[], &["oil barrel", "barrel"], 42.0 * US_GALLON),
    // Angle
    unit(ANGLE, "rad", &[], &["radian"], 1.0),
    unit(ANGLE, "mrad", &[], &["milliradian"], 1e-3),
    unit(ANGLE, "°", &["º"], &["deg", "degree"], DEGREE),
    unit(ANGLE, "arcmin", &[], &["arcminute"], DEGREE / 60.0),
    unit(ANGLE, "arcsec", &[], &["arcsecond"], DEGREE / 3_600.0),
    unit(ANGLE, "grad", &["gon"], &["gradian"], DEGREE * 0.9),
    unit(ANGLE, "turn", &["rev"], &["turn", "revolution"], 360.0 * DEGREE),
    // Pressure
    unit(PRESSURE, "Pa", &[], &["pascal"], 1.0),
    unit(PRESSURE, "hPa", &[], &["hectopascal"], 1e2),
    unit(PRESSURE, "kPa", &[], &["kilopascal"], 1e3),
    unit(PRESSURE, "MPa", &[], &["megapascal"], 1e6),
    unit(PRESSURE, "GPa", &[], &["gigapascal"], 1e9),
    unit(PRESSURE, "mbar", &[], &["millibar"], 1e2),
    unit(PRESSURE, "bar", &[], &["bar"], 1e5),
    unit(PRESSURE, "atm", &[], &["atmosphere"], 101_325.0),
    unit(PRESSURE, "psi", &[], &[], POUND_FORCE / (INCH * INCH)),
    unit(PRESSURE, "mmHg", &[], &[], 133.322_387_415),
    unit(PRESSURE, "inHg", &[], &[], 3_386.388_640_341),
    unit(PRESSURE, "Torr", &["torr"], &["torr"], 101_325.0 / 760.0),
    // Energy
    unit(ENERGY, "J", &[], &["joule"], 1.0),
    unit(ENERGY, "kJ", &[], &["kilojoule"], 1e3),
    unit(ENERGY, "MJ", &[], &["megajoule"], 1e6),
    unit(ENERGY, "mJ", &[], &["millijoule"], 1e-3),
    unit(ENERGY, "GJ", &[], &["gigajoule"], 1e9),
    unit(ENERGY, "cal", &[], &["calorie"], 4.184),
    unit(ENERGY, "kcal", &["Cal"], &["kilocalorie"], 4_184.0),
    unit(ENERGY, "Wh", &[], &["watt hour", "watthour"], HOUR),
    unit(ENERGY, "mWh", &[], &["milliwatt hour"], HOUR / 1e3),
    unit(ENERGY, "kWh", &[], &["kilowatt hour"], 1e3 * HOUR),
    unit(ENERGY, "MWh", &[], &["megawatt hour"], 1e6 * HOUR),
    unit(ENERGY, "GWh", &[], &["gigawatt hour"], 1e9 * HOUR),
    unit(ENERGY, "eV", &[], &["electronvolt", "electron volt"], 1.602_176_634e-19),
    unit(ENERGY, "BTU", &["Btu"], &[], 1_055.055_852_62),
    unit(ENERGY, "therm", &[], &["therm"], 105_505_585.262),
    unit(ENERGY, "N·m", &["Nm"], &["newton meter", "newton metre"], 1.0),
    unit(ENERGY, "ft·lbf", &["ftlb", "ftlbf"], &["foot pound"], FOOT * POUND_FORCE),
    // Power
    unit(POWER, "µW", &["μW", "uW"], &["microwatt"], 1e-6),
    unit(POWER, "mW", &[], &["milliwatt"], 1e-3),
    unit(POWER, "W", &["w"], &["watt"], 1.0),
    unit(POWER, "kW", &[], &["kilowatt"], 1e3),
    unit(POWER, "MW", &[], &["megawatt"], 1e6),
    unit(POWER, "GW", &[], &["gigawatt"], 1e9),
    unit(POWER, "hp", &[], &["horsepower"], 550.0 * FOOT * POUND_FORCE),
    unit(POWER, "PS", &[], &["metric horsepower"], 75.0 * GRAVITY),
    unit(POWER, "BTU/h", &[], &[], 1_055.055_852_62 / HOUR),
    // Frequency
    unit(FREQUENCY, "Hz", &[], &["hertz"], 1.0),
    unit(FREQUENCY, "kHz", &[], &["kilohertz"], 1e3),
    unit(FREQUENCY, "MHz", &[], &["megahertz"], 1e6),
    unit(FREQUENCY, "GHz", &[], &["gigahertz"], 1e9),
    unit(FREQUENCY, "THz", &[], &["terahertz"], 1e12),
    unit(FREQUENCY, "rpm", &["RPM"], &["revolution per minute"], 1.0 / MINUTE),
    unit(FREQUENCY, "bpm", &["BPM"], &["beats per minute"], 1.0 / MINUTE),
    // Force
    unit(FORCE, "N", &[], &["newton"], 1.0),
    unit(FORCE, "kN", &[], &["kilonewton"], 1e3),
    unit(FORCE, "lbf", &[], &["pound force"], POUND_FORCE),
    unit(FORCE, "kgf", &[], &["kilogram force"], GRAVITY),
];

/// One factor of a unit.
#[derive(Clone, Copy, Debug)]
pub(crate) enum UnitRef {
    Row(&'static UnitRow),
    Currency(&'static Currency),
}

impl UnitRef {
    fn dim(self) -> Dim {
        match self {
            Self::Row(row) => row.dim,
            Self::Currency(_) => CURRENCY,
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Self::Row(row) => row.symbol,
            Self::Currency(currency) => currency.code(),
        }
    }

    /// Derived units (watts, litres) as opposed to plain ones (metres).
    fn is_composite(self) -> bool {
        self.dim().iter().map(|d| d.abs()).sum::<i32>() != 1
    }
}

impl PartialEq for UnitRef {
    fn eq(&self, other: &Self) -> bool {
        // Symbols are unique in the table; a test checks it.
        self.symbol() == other.symbol()
    }
}

/// Finds a unit or currency by symbol or name.
pub(crate) fn lookup(name: &str) -> Option<UnitRef> {
    fn row(matches: impl Fn(&UnitRow) -> bool) -> Option<UnitRef> {
        UNITS.iter().find(|u| matches(u)).map(UnitRef::Row)
    }
    let lower = name.to_lowercase();
    row(|u| u.symbol == name || u.symbols.contains(&name))
        .or_else(|| row(|u| u.names.contains(&lower.as_str())))
        .or_else(|| {
            let singular = lower.strip_suffix('s')?;
            row(|u| {
                u.names.contains(&singular) || (singular.len() > 1 && u.symbols.contains(&singular))
            })
        })
        .or_else(|| {
            // Case may be sloppy for `KM` or `mb`, but a lone letter has to be right: `M` is no metre.
            (name.chars().count() > 1)
                .then(|| row(|u| u.symbol.to_lowercase() == lower))
                .flatten()
        })
        .or_else(|| currency::lookup(name).map(UnitRef::Currency))
}

/// Whether a name is a unit of measure, not of money.
pub(crate) fn is_measure(name: &str) -> bool {
    matches!(lookup(name), Some(UnitRef::Row(_)))
}

/// The longest unit name, in words.
pub(crate) const MAX_UNIT_WORDS: usize = 3;

/// The row with a symbol that is known to be in the table.
fn known(symbol: &str) -> UnitRef {
    UNITS
        .iter()
        .find(|u| u.symbol == symbol)
        .map(UnitRef::Row)
        // Only called with literals; the test `known_symbols_exist` covers every one of them.
        .unwrap_or(UnitRef::Row(&UNITS[0]))
}

/// A unit of measurement: a product of powers of named units, such as `km/h`.
#[derive(Clone, Debug, PartialEq)]
pub struct Unit {
    pub(crate) parts: Vec<(UnitRef, i32)>,
}

impl Unit {
    pub(crate) fn single(unit: UnitRef) -> Self {
        Self {
            parts: vec![(unit, 1)],
        }
    }

    pub(crate) fn from_parts(parts: &[(UnitRef, i32)]) -> Self {
        Self {
            parts: parts.to_vec(),
        }
    }

    pub(crate) fn named(symbol: &str) -> Self {
        Self::single(known(symbol))
    }

    pub(crate) fn dim(&self) -> Dim {
        let mut dim = NONE;
        for (unit, power) in &self.parts {
            for (total, part) in dim.iter_mut().zip(unit.dim()) {
                *total += part * power;
            }
        }
        dim
    }

    /// What the unit measures.
    #[must_use]
    pub fn category(&self) -> Category {
        Category::of(self.dim())
    }

    /// The only unit, if this is one to the first power.
    pub(crate) fn as_single(&self) -> Option<UnitRef> {
        match self.parts[..] {
            [(unit, 1)] => Some(unit),
            _ => None,
        }
    }

    pub(crate) fn as_row(&self) -> Option<&'static UnitRow> {
        match self.as_single() {
            Some(UnitRef::Row(row)) => Some(row),
            _ => None,
        }
    }

    pub(crate) fn as_currency(&self) -> Option<&'static Currency> {
        match self.as_single() {
            Some(UnitRef::Currency(currency)) => Some(currency),
            _ => None,
        }
    }

    /// The symbol to show after `value`.
    pub(crate) fn label(&self, value: f64) -> String {
        if let Some(row) = self.as_row() {
            let plural = !row.plural.is_empty() && value.abs() != 1.0;
            return if plural { row.plural } else { row.symbol }.to_owned();
        }
        let list = |positive: bool| {
            self.parts
                .iter()
                .filter(|(_, power)| (*power > 0) == positive)
                .map(|(unit, power)| format!("{}{}", unit.symbol(), superscript(power.abs())))
                .collect::<Vec<_>>()
        };
        let (over, under) = (list(true), list(false));
        let over = if over.is_empty() {
            "1".to_owned()
        } else {
            over.join("·")
        };
        match under.len() {
            0 => over,
            1 => format!("{over}/{}", under[0]),
            _ => format!("{over}/({})", under.join("·")),
        }
    }
}

impl std::fmt::Display for Unit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label(1.0))
    }
}

fn superscript(power: i32) -> String {
    if power == 1 {
        return String::new();
    }
    power
        .to_string()
        .chars()
        .filter_map(|c| "⁰¹²³⁴⁵⁶⁷⁸⁹".chars().nth(c.to_digit(10)? as usize))
        .collect()
}

/// A number with a unit. The number counts the shown unit, so `72 °F` holds 72.
#[derive(Clone, Debug, PartialEq)]
pub struct Quantity {
    /// How many of `unit`.
    pub value: f64,
    /// The unit.
    pub unit: Unit,
}

/// Exchange rates as the unit algebra needs them.
pub(crate) type Rates<'a> = Option<&'a dyn RateProvider>;

/// How many `to` make one `from`; offsets of temperatures are not applied.
fn ratio(from: UnitRef, to: UnitRef, rates: Rates<'_>) -> Result<f64, Fail> {
    match (from, to) {
        (UnitRef::Row(from), UnitRef::Row(to)) => Ok(from.factor / to.factor),
        (UnitRef::Currency(from), UnitRef::Currency(to)) => exchange(from, to, rates),
        _ => Err(Fail::mismatch("money does not convert to other units")),
    }
}

fn exchange(from: &Currency, to: &Currency, rates: Rates<'_>) -> Result<f64, Fail> {
    if from.code() == to.code() {
        return Ok(1.0);
    }
    let Some(rates) = rates else {
        return Err(Fail::new(
            MathErrorKind::NoRate,
            "exchange rates are not available",
        ));
    };
    rates
        .rate(from.code(), to.code())
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .ok_or_else(|| {
            Fail::new(
                MathErrorKind::NoRate,
                format!("no exchange rate from {} to {}", from.code(), to.code()),
            )
        })
}

/// The factor from a unit to base units, counting money in `money`.
fn factor(unit: &Unit, money: Option<UnitRef>, rates: Rates<'_>) -> Result<f64, Fail> {
    let mut product = 1.0;
    for (part, power) in &unit.parts {
        let one = match (part, money) {
            (UnitRef::Row(row), _) => row.factor,
            (UnitRef::Currency(_), Some(money)) => ratio(*part, money, rates)?,
            (UnitRef::Currency(_), None) => 1.0,
        };
        product *= one.powi(*power);
    }
    Ok(product)
}

/// Removes the error of the division if a whole number of one unit makes the other: a yard is 36 inches.
fn whole_ratio(ratio: f64) -> f64 {
    let whole = |x: f64| {
        let nearest = x.round();
        (nearest != 0.0 && (x - nearest).abs() <= 4.0 * f64::EPSILON * nearest.abs())
            .then_some(nearest)
    };
    whole(ratio)
        .or_else(|| whole(1.0 / ratio).map(|inverse| 1.0 / inverse))
        .unwrap_or(ratio)
}

fn finite(value: f64) -> Result<f64, Fail> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(Fail::overflow())
    }
}

impl Quantity {
    pub(crate) fn new(value: f64, unit: Unit) -> Self {
        Self { value, unit }
    }

    /// Converts to another unit of the same dimension.
    pub(crate) fn convert(&self, to: &Unit, rates: Rates<'_>) -> Result<Self, Fail> {
        if self.unit == *to {
            return Ok(self.clone());
        }
        if self.unit.dim() != to.dim() {
            return Err(Fail::mismatch(format!(
                "cannot convert {} ({}) to {} ({to})",
                self.unit.category().describe(),
                self.unit,
                to.category().describe(),
            )));
        }
        let value = match (self.unit.as_row(), to.as_row()) {
            (Some(from), Some(to)) if from.dim == TEMPERATURE => {
                let kelvin = self.value * from.factor + from.offset;
                let value = (kelvin - to.offset) / to.factor;
                // The subtraction leaves noise relative to the offsets, not to the result.
                if value.abs() < 1e5 {
                    (value * 1e12).round() / 1e12
                } else {
                    value
                }
            }
            _ => self.value * self.factor_to(to, rates)?,
        };
        // Not rounded here: the error would grow in a further conversion.
        Ok(Self::new(finite(value)?, to.clone()))
    }

    /// How many `to` one of this unit makes, ignoring temperature offsets.
    pub(crate) fn factor_to(&self, to: &Unit, rates: Rates<'_>) -> Result<f64, Fail> {
        let money = to
            .parts
            .iter()
            .map(|(unit, _)| *unit)
            .find(|unit| matches!(unit, UnitRef::Currency(_)));
        let ratio = factor(&self.unit, money, rates)? / factor(to, money, rates)?;
        Ok(whole_ratio(ratio))
    }

    /// The value in base units of the same dimension, ignoring temperature offsets.
    pub(crate) fn base_value(&self) -> f64 {
        self.value * factor(&self.unit, None, None).unwrap_or(1.0)
    }

    /// `self * other^sign`, merging units of the same dimension. `None` as the unit means a plain number.
    pub(crate) fn multiply(
        &self,
        other: &Self,
        sign: i32,
        rates: Rates<'_>,
    ) -> Result<(f64, Option<Unit>), Fail> {
        if sign < 0 && other.value == 0.0 {
            return Err(Fail::zero_division());
        }
        let mut parts = self.unit.parts.clone();
        let mut value = if sign < 0 {
            self.value / other.value
        } else {
            self.value * other.value
        };
        for (unit, power) in &other.unit.parts {
            merge(&mut parts, *unit, power * sign, &mut value, rates)?;
        }
        normalize(value, parts)
    }

    /// Raises to an integer power.
    pub(crate) fn powi(&self, exponent: i32) -> Result<(f64, Option<Unit>), Fail> {
        if exponent < 0 && self.value == 0.0 {
            return Err(Fail::zero_division());
        }
        let mut parts = self.unit.parts.clone();
        for (_, power) in &mut parts {
            *power = checked_power(power.checked_mul(exponent))?;
        }
        normalize(self.value.powi(exponent), parts)
    }

    /// The `n`-th root, if every unit has a power divisible by `n`.
    pub(crate) fn root(&self, n: i32, value: f64) -> Result<Self, Fail> {
        let mut parts = self.unit.parts.clone();
        for (_, power) in &mut parts {
            if *power % n != 0 {
                return Err(Fail::mismatch(format!(
                    "the root of {} has no unit",
                    self.unit.category().describe()
                )));
            }
            *power /= n;
        }
        Ok(Self::new(finite(value)?, Unit { parts }))
    }
}

/// Builds a unit from what was typed after a number, folding units of the same dimension together
/// (`km/m`). Returns the factor the number has to be multiplied by.
pub(crate) fn combine(
    raw: &[(UnitRef, i32)],
    rates: Rates<'_>,
) -> Result<(f64, Option<Unit>), Fail> {
    if let [_] = raw {
        checked_power(Some(raw[0].1))?;
        return Ok((1.0, Some(Unit { parts: raw.into() })));
    }
    let mut value = 1.0;
    let mut parts = Vec::new();
    for (unit, power) in raw {
        merge(&mut parts, *unit, *power, &mut value, rates)?;
    }
    let unit = Unit { parts };
    if unit.dim() == NONE {
        return Ok((value * factor(&unit, None, None)?, None));
    }
    Ok((value, Some(unit)))
}

fn checked_power(power: Option<i32>) -> Result<i32, Fail> {
    power.filter(|p| p.abs() <= MAX_POWER).ok_or_else(|| {
        Fail::new(
            MathErrorKind::Overflow,
            "the power of the unit is too large",
        )
    })
}

fn merge(
    parts: &mut Vec<(UnitRef, i32)>,
    unit: UnitRef,
    power: i32,
    value: &mut f64,
    rates: Rates<'_>,
) -> Result<(), Fail> {
    if let Some(index) = parts.iter().position(|(u, _)| u.dim() == unit.dim()) {
        let (present, total) = parts[index];
        *value *= ratio(unit, present, rates)?.powi(power);
        let total = checked_power(total.checked_add(power))?;
        if total == 0 {
            parts.remove(index);
        } else {
            parts[index].1 = total;
        }
    } else {
        parts.push((unit, checked_power(Some(power))?));
    }
    Ok(())
}

/// Turns the product of units into something worth showing: no unit at all if everything cancelled, and
/// joules rather than `N·m` or seconds rather than `GB/Mbps`.
fn normalize(value: f64, parts: Vec<(UnitRef, i32)>) -> Result<(f64, Option<Unit>), Fail> {
    let unit = Unit { parts };
    let dim = unit.dim();
    if dim == NONE {
        return Ok((clean(finite(value * factor(&unit, None, None)?)?), None));
    }
    let opaque = match unit.parts[..] {
        [(_, 1)] => false,
        [(part, _)] => part.is_composite() || dim == FREQUENCY,
        _ => unit.parts.iter().any(|(part, _)| part.is_composite()),
    };
    if opaque && dim[6] == 0 {
        let quantity = Quantity::new(value, unit.clone());
        let base = clean(quantity.base_value());
        let is_long = unit
            .parts
            .iter()
            .any(|(part, _)| matches!(part.symbol(), "h" | "min"));
        // Watts over hours are watt hours, not thousands of joules.
        let simple = if dim == ENERGY && is_long && base.abs() < 3.6e6 {
            Some(Unit::named("Wh"))
        } else {
            everyday(dim, base)
        };
        if let Some(simple) = simple {
            let converted = quantity.convert(&simple, None)?;
            return Ok((converted.value, Some(converted.unit)));
        }
    }
    Ok((finite(value)?, Some(unit)))
}

/// The usual unit for an amount of a dimension given in base units.
fn everyday(dim: Dim, base: f64) -> Option<Unit> {
    let base = base.abs();
    let symbol = match Category::of(dim) {
        Category::Length => "m",
        Category::Mass => "kg",
        Category::Time => time_symbol(base),
        Category::Data if base < 1e6 => "B",
        Category::Data if base < 1e9 => "MB",
        Category::Data => "GB",
        Category::DataRate => "MB/s",
        Category::Speed => "km/h",
        Category::Volume => "L",
        Category::Area => {
            return Some(Unit {
                parts: vec![(known("m"), 2)],
            });
        }
        Category::Pressure => "Pa",
        Category::Energy if base < 3.6e6 => "J",
        Category::Energy => "kWh",
        Category::Power if base < 1e3 => "W",
        Category::Power => "kW",
        Category::Frequency => "Hz",
        Category::Force => "N",
        _ => return None,
    };
    Some(Unit::named(symbol))
}

fn time_symbol(seconds: f64) -> &'static str {
    match seconds {
        s if s < MINUTE => "s",
        s if s < HOUR => "min",
        s if s < DAY => "h",
        _ => "day",
    }
}

/// A duration in the largest unit that fits.
pub(crate) fn duration(seconds: f64) -> Quantity {
    let unit = Unit::named(time_symbol(seconds.abs()));
    let factor = unit.as_row().map_or(1.0, |row| row.factor);
    Quantity::new(seconds / factor, unit)
}

/// The units a duration in `unit` is split into, largest first, or `None` if it is not split.
pub(crate) fn duration_parts(unit: &Unit) -> Option<Vec<Unit>> {
    const CHAIN: [&str; 5] = ["week", "day", "h", "min", "s"];
    let symbol = unit.as_row()?.symbol;
    let first = CHAIN.iter().position(|s| *s == symbol)?;
    (first + 1 < CHAIN.len()).then(|| CHAIN[first..].iter().map(|s| Unit::named(s)).collect())
}

/// How many calendar months one unit is, for units that have no fixed number of days.
pub(crate) fn calendar_months(unit: &Unit) -> Option<f64> {
    match unit.as_row()?.symbol {
        "month" => Some(1.0),
        "year" => Some(12.0),
        "decade" => Some(120.0),
        "century" => Some(1_200.0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_are_unique_and_resolve_to_themselves() {
        for (index, row) in UNITS.iter().enumerate() {
            assert!(row.factor > 0.0);
            for name in [&row.symbol]
                .into_iter()
                .chain(row.symbols)
                .chain(row.names)
            {
                let found = lookup(name).unwrap();
                assert_eq!(found.symbol(), row.symbol, "{name}");
            }
            assert!(!UNITS[index + 1..].iter().any(|u| u.symbol == row.symbol));
            assert!(currency::lookup(row.symbol).is_none(), "{}", row.symbol);
        }
    }

    #[test]
    fn known_symbols_exist() {
        let used = [
            "m", "kg", "s", "min", "h", "day", "week", "B", "MB", "GB", "MB/s", "km/h", "L", "Pa",
            "J", "Wh", "kWh", "W", "kW", "Hz", "N", "ft", "in", "arcmin", "arcsec", "°", "rad",
        ];
        for symbol in used {
            assert_eq!(known(symbol).symbol(), symbol);
        }
    }

    #[test]
    fn case_and_plurals() {
        let symbol = |name: &str| lookup(name).map(UnitRef::symbol);
        assert_eq!(symbol("Mb"), Some("Mbit"));
        assert_eq!(symbol("mb"), Some("MB"));
        assert_eq!(symbol("KM"), Some("km"));
        assert_eq!(symbol("Kilometres"), Some("km"));
        assert_eq!(symbol("hrs"), Some("h"));
        assert_eq!(symbol("mins"), Some("min"));
        assert_eq!(symbol("mw"), Some("mW"));
        assert_eq!(symbol("w"), Some("W"));
        assert_eq!(symbol("MW"), Some("MW"));
        assert_eq!(symbol("M"), None);
        assert_eq!(symbol("hello"), None);
    }

    #[test]
    fn whole_ratios_are_exact() {
        for (from, to, expected) in [
            ("yd", "in", 36.0),
            ("mi", "ft", 5_280.0),
            ("lb", "oz", 16.0),
            ("gal", "tsp", 768.0),
            ("in", "ft", 1.0 / 12.0),
            ("min", "day", 1.0 / 1_440.0),
        ] {
            let one = Quantity::new(1.0, Unit::named(from));
            let ratio = one.factor_to(&Unit::named(to), None).unwrap();
            assert_eq!(ratio, expected, "{from} in {to}");
        }
    }

    #[test]
    fn labels() {
        let unit = |parts: &[(&str, i32)]| Unit {
            parts: parts.iter().map(|(s, p)| (known(s), *p)).collect(),
        };
        assert_eq!(unit(&[("m", 2)]).to_string(), "m²");
        assert_eq!(unit(&[("m", 1), ("s", -2)]).to_string(), "m/s²");
        assert_eq!(unit(&[("s", -1)]).to_string(), "1/s");
        assert_eq!(
            unit(&[("J", 1), ("kg", -1), ("s", -12)]).to_string(),
            "J/(kg·s¹²)"
        );
        assert_eq!(unit(&[("day", 1)]).label(2.0), "days");
    }
}
