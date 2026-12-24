//! Civil dates and times in the proleptic Gregorian calendar.

use crate::error::{Fail, MathErrorKind};

pub(crate) const DAY_SECONDS: i64 = 86_400;

/// A calendar date between the years 1 and 9999.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

/// A date and a time of day, without a time zone: what a wall clock and a calendar show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime {
    /// The day.
    pub date: Date,
    pub(crate) seconds: u32,
}

impl Date {
    /// The date, or `None` if there is no such day or the year is not within 1 to 9999.
    #[must_use]
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        ((1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day))
        .then_some(Self { year, month, day })
    }

    /// The year.
    #[must_use]
    pub fn year(self) -> i32 {
        self.year
    }

    /// The month, 1 to 12.
    #[must_use]
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    #[must_use]
    pub fn day(self) -> u8 {
        self.day
    }

    /// Days since 1970-01-01.
    #[must_use]
    pub fn to_days(self) -> i64 {
        // Howard Hinnant's days_from_civil: years start in March, so the leap day comes last.
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let year_of_era = year.rem_euclid(400);
        let month = (i64::from(self.month) + 9) % 12;
        let day_of_year = (153 * month + 2) / 5 + i64::from(self.day) - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    /// The date `days` after 1970-01-01, or `None` outside the supported years.
    #[must_use]
    pub fn from_days(days: i64) -> Option<Self> {
        // Rules out overflow below; about 27,000 years either way.
        if days.abs() > 10_000_000 {
            return None;
        }
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_index + 2) / 5 + 1;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        Self::new(year as i32, month as u8, day as u8)
    }

    /// Moves by whole months, keeping the day or using the last one of a shorter month.
    #[must_use]
    pub fn add_months(self, months: i64) -> Option<Self> {
        let total = (i64::from(self.year) * 12 + i64::from(self.month) - 1).checked_add(months)?;
        let year = i32::try_from(total.div_euclid(12)).ok()?;
        let month = total.rem_euclid(12) as u8 + 1;
        Self::new(year, month, self.day.min(days_in_month(year, month)))
    }

    /// The English weekday name.
    #[must_use]
    pub fn weekday(self) -> &'static str {
        const NAMES: [&str; 7] = [
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
        ];
        NAMES[self.to_days().rem_euclid(7) as usize]
    }
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl DateTime {
    /// The date at a time of day, or `None` if the time does not exist.
    #[must_use]
    pub fn new(date: Date, hour: u8, minute: u8, second: u8) -> Option<Self> {
        (hour < 24 && minute < 60 && second < 60).then_some(Self {
            date,
            seconds: u32::from(hour) * 3600 + u32::from(minute) * 60 + u32::from(second),
        })
    }

    /// The start of a day.
    #[must_use]
    pub fn midnight(date: Date) -> Self {
        Self { date, seconds: 0 }
    }

    /// Hour, minute and second.
    #[must_use]
    pub fn time(self) -> (u8, u8, u8) {
        (
            (self.seconds / 3600) as u8,
            (self.seconds / 60 % 60) as u8,
            (self.seconds % 60) as u8,
        )
    }

    /// Seconds since 1970-01-01 00:00 on the same wall clock (not a Unix time unless it is UTC).
    #[must_use]
    pub fn to_seconds(self) -> i64 {
        self.date.to_days() * DAY_SECONDS + i64::from(self.seconds)
    }

    /// The inverse of [`to_seconds`](Self::to_seconds), or `None` outside the supported years.
    #[must_use]
    pub fn from_seconds(seconds: i64) -> Option<Self> {
        Some(Self {
            date: Date::from_days(seconds.div_euclid(DAY_SECONDS))?,
            seconds: seconds.rem_euclid(DAY_SECONDS) as u32,
        })
    }
}

impl std::fmt::Display for DateTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (hour, minute, second) = self.time();
        write!(f, "{} {hour:02}:{minute:02}", self.date)?;
        if second != 0 {
            write!(f, ":{second:02}")?;
        }
        Ok(())
    }
}

/// The range error of every date operation.
pub(crate) fn out_of_range() -> Fail {
    Fail::new(
        MathErrorKind::InvalidDate,
        "the date is outside the years 1 to 9999",
    )
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The month an English name or its three-letter abbreviation stands for.
pub(crate) fn month_from_name(name: &str) -> Option<u8> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let name = name.to_lowercase();
    if name == "sept" {
        return Some(9);
    }
    MONTHS
        .iter()
        .position(|month| *month == name || (name.len() == 3 && month.starts_with(&name)))
        .map(|index| index as u8 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_numbers_round_trip_over_the_whole_range() {
        let first = Date::new(1, 1, 1).unwrap();
        let last = Date::new(9999, 12, 31).unwrap();
        let mut expected = first;
        for days in first.to_days()..=last.to_days() {
            let date = Date::from_days(days).unwrap();
            assert_eq!(date, expected);
            assert_eq!(date.to_days(), days);
            expected = Date::new(date.year, date.month, date.day + 1)
                .or_else(|| Date::new(date.year, date.month + 1, 1))
                .or_else(|| Date::new(date.year + 1, 1, 1))
                .unwrap_or(expected);
        }
        assert_eq!(Date::from_days(last.to_days() + 1), None);
        assert_eq!(Date::from_days(first.to_days() - 1), None);
        assert_eq!(Date::from_days(i64::MIN + 1), None);
    }

    #[test]
    fn known_days() {
        assert_eq!(Date::new(1970, 1, 1).unwrap().to_days(), 0);
        assert_eq!(Date::new(2000, 3, 1).unwrap().to_days(), 11_017);
        assert_eq!(Date::new(2026, 12, 24).unwrap().weekday(), "Thursday");
        assert_eq!(Date::new(2023, 2, 29), None);
        assert_eq!(Date::new(1900, 2, 29), None);
        assert!(Date::new(2000, 2, 29).is_some());
    }

    #[test]
    fn months_clamp_to_the_last_day() {
        let date = Date::new(2024, 1, 31).unwrap();
        assert_eq!(date.add_months(1), Date::new(2024, 2, 29));
        assert_eq!(date.add_months(-2), Date::new(2023, 11, 30));
        assert_eq!(date.add_months(i64::MAX), None);
    }
}
