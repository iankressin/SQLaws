use std::collections::BTreeMap;
use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};

use crate::numeric::{Decimal, Numeric};
use crate::result::CellValue;
use crate::schema::SqlType;
use crate::temporal::{CivilDate, Date, MICROS_PER_DAY, MICROS_PER_SECOND, Timestamp};

const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
const MICROS_PER_HOUR: i64 = 60 * MICROS_PER_MINUTE;
const DAYS_FROM_1970_TO_2000: i64 = 10_957;
const DAYS_PER_WEEK: i64 = 7;

/// A function of one date/time value whose other arguments are constants.
///
/// NULL gives NULL. A `timestamptz` is read as its UTC clock, so a query in another time zone
/// first shifts it to that zone's clock with a [`TimeMap`].
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum TimeOp {
    ToDate,
    ToTimestamp,
    ToTimestampTz,
    /// Maps a timestamp to a timestamp of the same type and keeps both infinities.
    Map(TimeMap),
    /// `EXTRACT(field FROM value)`, a `numeric`.
    Extract(TimeField),
}

/// A step for each stretch of time: `first` until the earliest key of `later`, then each of
/// `later` from its key on.
///
/// Time zones need more than one stretch, because their UTC offset changes over the years.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct TimeMap {
    pub first: TimeStep,
    pub later: BTreeMap<Timestamp, TimeStep>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum TimeStep {
    AddMicros(i64),
    /// Keeps the time of day, and moves to the last day of the month when that month is too short.
    AddMonths(i32),
    /// The last of the points `origin + n * stride` microseconds that is not after the value.
    Bin {
        stride: NonZeroU64,
        origin: Timestamp,
    },
    /// The start of the calendar unit that holds the value.
    Trunc(CalendarUnit),
}

/// The units whose length varies.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum CalendarUnit {
    Month,
    Quarter,
    Year,
    Decade,
    Century,
    Millennium,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum TimeField {
    /// Seconds since 1970-01-01, with their fraction.
    Epoch,
    Year,
    Quarter,
    Month,
    Day,
    /// 0 for Sunday to 6 for Saturday.
    DayOfWeek,
    /// 1 for Monday to 7 for Sunday.
    IsoDayOfWeek,
    DayOfYear,
    Hour,
    Minute,
    /// Seconds within the minute, with their fraction.
    Second,
    Milliseconds,
    Microseconds,
}

impl From<TimeStep> for TimeMap {
    fn from(first: TimeStep) -> Self {
        Self { first, later: BTreeMap::new() }
    }
}

impl TimeOp {
    /// The type of the result for an operand of type `operand`.
    #[must_use]
    pub const fn result_type(&self, operand: SqlType) -> SqlType {
        match self {
            Self::ToDate => SqlType::Date,
            Self::ToTimestamp => SqlType::Timestamp,
            Self::ToTimestampTz => SqlType::TimestampTz,
            Self::Map(_) => operand,
            Self::Extract(_) => SqlType::Numeric,
        }
    }

    /// The result, or `None` when `value` is not a date/time value or the result is outside
    /// `PostgreSQL`'s range.
    #[must_use]
    pub fn apply(&self, value: &CellValue) -> Option<CellValue> {
        match value {
            CellValue::Null => Some(CellValue::Null),
            CellValue::Date(date) => self.apply_to_date(*date),
            CellValue::Timestamp(at) => self.apply_to_timestamp(*at, CellValue::Timestamp),
            CellValue::TimestampTz(at) => self.apply_to_timestamp(*at, CellValue::TimestampTz),
            CellValue::Int(_)
            | CellValue::Bool(_)
            | CellValue::Text(_)
            | CellValue::Numeric(_)
            | CellValue::Opaque(_) => None,
        }
    }

    fn apply_to_date(&self, date: Date) -> Option<CellValue> {
        match self {
            Self::ToDate => Some(CellValue::Date(date)),
            Self::ToTimestamp => date.to_timestamp().map(CellValue::Timestamp),
            Self::ToTimestampTz => date.to_timestamp().map(CellValue::TimestampTz),
            Self::Map(_) => None,
            Self::Extract(field) => field.of(date, 0),
        }
    }

    fn apply_to_timestamp(
        &self,
        at: Timestamp,
        same_type: fn(Timestamp) -> CellValue,
    ) -> Option<CellValue> {
        match self {
            Self::ToDate => at.date().map(CellValue::Date),
            Self::ToTimestamp => Some(CellValue::Timestamp(at)),
            Self::ToTimestampTz => Some(CellValue::TimestampTz(at)),
            Self::Map(map) => map.apply(at).map(same_type),
            Self::Extract(field) => field.of(at.date()?, at.micros().rem_euclid(MICROS_PER_DAY)),
        }
    }
}

impl TimeMap {
    /// The step for `at`.
    #[must_use]
    pub fn step_at(&self, at: Timestamp) -> TimeStep {
        self.later.range(..=at).next_back().map_or(self.first, |(_, step)| *step)
    }

    fn apply(&self, at: Timestamp) -> Option<Timestamp> {
        if at.is_finite() { self.step_at(at).apply(at) } else { Some(at) }
    }
}

impl TimeStep {
    fn apply(self, at: Timestamp) -> Option<Timestamp> {
        match self {
            Self::AddMicros(micros) => at.checked_add_micros(micros),
            Self::AddMonths(months) => {
                let time = at.micros().rem_euclid(MICROS_PER_DAY);
                Timestamp::from_date_and_time(at.date()?.checked_add_months(months)?, time)
            }
            Self::Bin { stride, origin } => {
                let elapsed = i128::from(at.micros()) - i128::from(origin.micros());
                let past = elapsed.rem_euclid(i128::from(stride.get()));
                at.checked_add_micros(-i64::try_from(past).ok()?)
            }
            Self::Trunc(unit) => unit.start(at.date()?)?.to_timestamp(),
        }
    }
}

impl CalendarUnit {
    #[must_use]
    pub const fn months(self) -> i32 {
        match self {
            Self::Month => 1,
            Self::Quarter => 3,
            Self::Year => 12,
            Self::Decade => 120,
            Self::Century => 1_200,
            Self::Millennium => 12_000,
        }
    }

    /// A year in which the unit starts.
    // PostgreSQL: centuries and millennia start in year 1, decades in years divisible by 10.
    #[must_use]
    pub const fn first_year(self) -> i32 {
        match self {
            Self::Month | Self::Quarter | Self::Year | Self::Decade => 0,
            Self::Century | Self::Millennium => 1,
        }
    }

    fn start(self, date: Date) -> Option<Date> {
        let CivilDate { year, month, .. } = date.civil()?;
        let months_since_start = (year - self.first_year()) * 12 + i32::from(month) - 1;
        Date::from_civil(CivilDate { year, month, day: 1 })?
            .checked_add_months(-months_since_start.rem_euclid(self.months()))
    }
}

impl TimeField {
    fn of(self, date: Date, micros_of_day: i64) -> Option<CellValue> {
        let number = match date.civil() {
            Some(civil) => Some(self.of_finite(date, civil, micros_of_day)?),
            None => self.of_infinity(date),
        };
        Some(number.map_or(CellValue::Null, CellValue::Numeric))
    }

    // PostgreSQL: a field that grows without bound is infinite for an infinite value, and any
    // other field is NULL.
    fn of_infinity(self, date: Date) -> Option<Numeric> {
        if !self.grows_without_bound() {
            return None;
        }
        Some(if date == Date::INFINITY { Numeric::Infinity } else { Numeric::NegInfinity })
    }

    #[must_use]
    pub const fn grows_without_bound(self) -> bool {
        matches!(self, Self::Epoch | Self::Year)
    }

    fn of_finite(self, date: Date, civil: CivilDate, micros_of_day: i64) -> Option<Numeric> {
        let days = i64::from(date.days());
        let whole = |number: i64| Some(Numeric::from_i64(number));
        match self {
            Self::Epoch => {
                let day = i128::from(days + DAYS_FROM_1970_TO_2000) * i128::from(MICROS_PER_DAY);
                scaled(day + i128::from(micros_of_day), 6)
            }
            // PostgreSQL: there is no year 0, and years BC are negative.
            Self::Year => whole(i64::from(civil.year) - i64::from(civil.year <= 0)),
            Self::Quarter => whole((i64::from(civil.month) + 2) / 3),
            Self::Month => whole(civil.month.into()),
            Self::Day => whole(civil.day.into()),
            // PostgreSQL: 2000-01-01, day 0, is a Saturday.
            Self::DayOfWeek => whole((days - 1).rem_euclid(DAYS_PER_WEEK)),
            Self::IsoDayOfWeek => whole((days - 2).rem_euclid(DAYS_PER_WEEK) + 1),
            Self::DayOfYear => {
                let earlier_months = 1..civil.month;
                let lengths = earlier_months.map(|m| CivilDate::days_in_month(civil.year, m));
                let days_before: i64 = lengths.flatten().map(i64::from).sum();
                whole(days_before + i64::from(civil.day))
            }
            Self::Hour => whole(micros_of_day / MICROS_PER_HOUR),
            Self::Minute => whole(micros_of_day % MICROS_PER_HOUR / MICROS_PER_MINUTE),
            Self::Second => scaled((micros_of_day % MICROS_PER_MINUTE).into(), 6),
            Self::Milliseconds => scaled((micros_of_day % MICROS_PER_MINUTE).into(), 3),
            Self::Microseconds => whole(micros_of_day % MICROS_PER_MINUTE),
        }
    }
}

/// `value / 10^digits`.
fn scaled(value: i128, digits: i64) -> Option<Numeric> {
    let text = value.unsigned_abs().to_string();
    let exponent = i64::try_from(text.len()).ok()? - digits;
    Decimal::from_parts(value < 0, &text, exponent).ok().map(Numeric::Finite)
}

#[cfg(test)]
mod tests {
    use super::TimeStep::{AddMicros, AddMonths, Trunc};
    use super::*;
    use crate::temporal::CivilTime;

    const HOUR: i64 = 3_600_000_000;
    const DAY: i64 = 24 * HOUR;

    fn date(year: i32, month: u8, day: u8) -> Date {
        Date::from_civil(CivilDate::new(year, month, day)).expect("valid date")
    }

    fn at(day: Date, hour: u8, minute: u8) -> Timestamp {
        let time = CivilTime { hour, minute, ..CivilTime::default() };
        Timestamp::from_date_and_time(day, time.micros_of_day()).expect("in range")
    }

    fn midnight(year: i32, month: u8, day: u8) -> Timestamp {
        at(date(year, month, day), 0, 0)
    }

    fn bin(stride: i64, origin: Timestamp) -> TimeStep {
        let stride = u64::try_from(stride).ok().and_then(NonZeroU64::new).expect("positive");
        TimeStep::Bin { stride, origin }
    }

    fn assert_maps(cases: impl IntoIterator<Item = (TimeStep, Timestamp, Option<Timestamp>)>) {
        for (step, input, expected) in cases {
            let op = TimeOp::Map(step.into());
            for cell in [CellValue::Timestamp, CellValue::TimestampTz] {
                assert_eq!(op.apply(&cell(input)), expected.map(cell), "{step:?} {input}");
            }
        }
    }

    #[test]
    fn steps_move_or_floor_finite_timestamps_and_reject_results_out_of_range() {
        let morning = at(date(2026, 1, 31), 10, 0);
        let leap_day = midnight(2024, 2, 29);
        let quarter_past = midnight(2001, 2, 3);
        assert_maps([
            (AddMicros(DAY), morning, Some(at(date(2026, 2, 1), 10, 0))),
            (AddMonths(1), morning, Some(at(date(2026, 2, 28), 10, 0))),
            (AddMonths(-1), midnight(2026, 3, 31), Some(midnight(2026, 2, 28))),
            (AddMonths(12), leap_day, Some(midnight(2025, 2, 28))),
            (AddMonths(48), leap_day, Some(midnight(2028, 2, 29))),
            (
                bin(HOUR, midnight(2000, 1, 1)),
                at(date(1999, 12, 31), 23, 59),
                Some(at(date(1999, 12, 31), 23, 0)),
            ),
            (
                bin(7 * DAY, midnight(2000, 1, 3)),
                midnight(2026, 11, 8),
                Some(midnight(2026, 11, 2)),
            ),
            (
                bin(HOUR, at(date(2001, 2, 3), 0, 7)),
                quarter_past,
                Some(at(date(2001, 2, 2), 23, 7)),
            ),
            (AddMicros(1), Timestamp::MAX, None),
            (AddMicros(-1), Timestamp::MIN, None),
            (AddMonths(1), Timestamp::MAX, None),
            (Trunc(CalendarUnit::Month), Timestamp::MIN, None),
        ]);
    }

    #[test]
    fn calendar_units_start_where_postgres_starts_them() {
        let input = at(date(2026, 11, 8), 10, 30);
        assert_maps([
            (Trunc(CalendarUnit::Month), input, Some(midnight(2026, 11, 1))),
            (Trunc(CalendarUnit::Quarter), input, Some(midnight(2026, 10, 1))),
            (Trunc(CalendarUnit::Year), input, Some(midnight(2026, 1, 1))),
            (Trunc(CalendarUnit::Decade), input, Some(midnight(2020, 1, 1))),
            (Trunc(CalendarUnit::Century), input, Some(midnight(2001, 1, 1))),
            (Trunc(CalendarUnit::Millennium), input, Some(midnight(2001, 1, 1))),
            (Trunc(CalendarUnit::Century), midnight(2000, 12, 31), Some(midnight(1901, 1, 1))),
            (Trunc(CalendarUnit::Year), midnight(0, 2, 29), Some(midnight(0, 1, 1))),
        ]);
    }

    #[test]
    fn a_map_uses_the_last_step_that_starts_at_or_before_the_value_and_keeps_infinities() {
        let change = at(date(2026, 11, 1), 6, 0);
        let map =
            TimeMap { first: AddMicros(-4 * HOUR), later: [(change, AddMicros(-5 * HOUR))].into() };
        let op = TimeOp::Map(map);
        let before = change.checked_add_micros(-1).expect("in range");
        for (input, shift) in [
            (before, -4 * HOUR),
            (change, -5 * HOUR),
            (Timestamp::INFINITY, 0),
            (Timestamp::NEG_INFINITY, 0),
        ] {
            let expected = input.checked_add_micros(shift).map(CellValue::Timestamp);
            assert_eq!(op.apply(&CellValue::Timestamp(input)), expected, "{input}");
        }
    }

    #[test]
    fn casts_keep_null_and_infinities_and_reject_dates_past_the_timestamp_range() {
        use CellValue::{Date as D, Null, Timestamp as T, TimestampTz as Tz};
        let (day, noon) = (date(1969, 7, 20), at(date(1969, 7, 20), 12, 0));
        for (op, input, expected) in [
            (TimeOp::ToDate, T(noon), Some(D(day))),
            (TimeOp::ToDate, Tz(Timestamp::INFINITY), Some(D(Date::INFINITY))),
            (TimeOp::ToTimestamp, D(day), Some(T(midnight(1969, 7, 20)))),
            (TimeOp::ToTimestamp, Tz(noon), Some(T(noon))),
            (TimeOp::ToTimestampTz, D(Date::NEG_INFINITY), Some(Tz(Timestamp::NEG_INFINITY))),
            (TimeOp::ToTimestampTz, D(Date::MAX), None),
            (TimeOp::ToDate, Null, Some(Null)),
            (TimeOp::ToDate, CellValue::Int(1), None),
            (TimeOp::Map(AddMicros(1).into()), D(day), None),
        ] {
            assert_eq!(op.apply(&input), expected, "{op:?} {input:?}");
        }
    }

    #[test]
    fn fields_read_the_calendar_and_clock() {
        use TimeField::*;
        let sunday = at(date(2026, 11, 8), 10, 30).checked_add_micros(5_250_000).expect("in range");
        let first_bc = midnight(0, 2, 29);
        for (field, input, expected) in [
            (Epoch, sunday, "1794133805.25"),
            (Epoch, at(date(1969, 12, 31), 23, 59), "-60"),
            (Year, sunday, "2026"),
            (Year, first_bc, "-1"),
            (Quarter, sunday, "4"),
            (Month, sunday, "11"),
            (Day, sunday, "8"),
            (DayOfWeek, sunday, "0"),
            (IsoDayOfWeek, sunday, "7"),
            (DayOfYear, sunday, "312"),
            (DayOfYear, Timestamp::MIN, "328"),
            (Hour, sunday, "10"),
            (Minute, sunday, "30"),
            (Second, sunday, "5.25"),
            (Milliseconds, sunday, "5250"),
            (Microseconds, sunday, "5250000"),
            (Epoch, Timestamp::INFINITY, "Infinity"),
            (Year, Timestamp::NEG_INFINITY, "-Infinity"),
        ] {
            let expected = Numeric::parse_output(expected).map(CellValue::Numeric).ok();
            assert_eq!(
                TimeOp::Extract(field).apply(&CellValue::Timestamp(input)),
                expected,
                "{field}"
            );
        }
        for field in [Quarter, Month, Day, DayOfWeek, DayOfYear, Hour, Second] {
            let endless = CellValue::Date(Date::INFINITY);
            assert_eq!(TimeOp::Extract(field).apply(&endless), Some(CellValue::Null), "{field}");
        }
    }
}
