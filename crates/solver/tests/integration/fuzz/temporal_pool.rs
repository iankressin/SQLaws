use sqlws_ir::{CivilDate, CivilTime, Date, Timestamp};

use crate::oracle::duckdb_max_timestamp;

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
