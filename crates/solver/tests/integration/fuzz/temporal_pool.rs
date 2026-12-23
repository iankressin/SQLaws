use std::num::NonZeroU64;

use crate::support::prelude::*;

const CIVIL_DAYS: [CivilDate; 3] =
    [CivilDate::new(0, 12, 31), CivilDate::new(2000, 1, 1), CivilDate::new(2026, 11, 1)];

const CIVIL_TIMES: [CivilTime; 3] = [
    CivilTime { hour: 23, minute: 59, second: 59, microsecond: 999_999 },
    CivilTime { hour: 0, minute: 0, second: 0, microsecond: 0 },
    CivilTime { hour: 12, minute: 0, second: 0, microsecond: 500_000 },
];

#[must_use]
pub(crate) fn date_pool() -> Vec<Date> {
    let civil = CIVIL_DAYS.map(|day| Date::from_civil(day).expect("valid pool date"));
    let (lowest, highest) = ([Date::NEG_INFINITY, Date::MIN], [Date::MAX, Date::INFINITY]);
    lowest.into_iter().chain(civil).chain(highest).collect()
}

#[must_use]
pub(crate) fn timestamp_pool() -> Vec<Timestamp> {
    let civil = CIVIL_DAYS
        .into_iter()
        .zip(CIVIL_TIMES)
        .map(|(day, time)| Timestamp::from_civil(day, time).expect("valid pool timestamp"));
    let lowest = [Timestamp::NEG_INFINITY, Timestamp::MIN];
    let highest = [duckdb_max_timestamp(), Timestamp::INFINITY];
    lowest.into_iter().chain(civil).chain(highest).collect()
}

/// Steps that apply only from 2000 to 2100, so that no result leaves the range of either database,
/// with the cuts on which both agree.
#[must_use]
pub(crate) fn civil_step_pool() -> Vec<TimeMap> {
    const HOUR: i64 = 3_600_000_000;
    const WEEK: u64 = 7 * 24 * 3_600_000_000;
    let start_of = |year| civil_timestamp(year, 1, 1, 0);
    let week = NonZeroU64::new(WEEK).expect("a week is longer than zero");
    let steps = [
        TimeStep::AddMicros(HOUR),
        TimeStep::AddMicros(-HOUR),
        TimeStep::AddMonths(1),
        TimeStep::AddMonths(-13),
        TimeStep::Bin { stride: week, origin: civil_timestamp(2001, 2, 3, 7) },
        TimeStep::Trunc(CalendarUnit::Month),
        TimeStep::Trunc(CalendarUnit::Quarter),
        TimeStep::Trunc(CalendarUnit::Year),
        TimeStep::Trunc(CalendarUnit::Decade),
    ];
    let unchanged = TimeStep::AddMicros(0);
    let maps = steps.map(|step| TimeMap {
        first: unchanged,
        later: [(start_of(2000), step), (start_of(2100), unchanged)].into(),
    });
    maps.into()
}

/// The fields that are NULL for an infinite value, because `DuckDB` has no infinite decimal.
#[must_use]
pub(crate) const fn total_field_pool() -> [TimeField; 11] {
    [
        TimeField::Quarter,
        TimeField::Month,
        TimeField::Day,
        TimeField::DayOfWeek,
        TimeField::IsoDayOfWeek,
        TimeField::DayOfYear,
        TimeField::Hour,
        TimeField::Minute,
        TimeField::Second,
        TimeField::Milliseconds,
        TimeField::Microseconds,
    ]
}
