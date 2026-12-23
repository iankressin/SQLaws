use sqlws_ir::CivilDate;

pub(super) const JULIAN_DAY_OF_2000_01_01: i64 = 2_451_545;
const JULIAN_DAY_OF_1970_01_01: i64 = 2_440_588;
const DAYS_PER_400_YEARS: i64 = 146_097;
const DAYS_FROM_0000_03_01_TO_1970_01_01: i64 = 719_468;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct YearMonthDay {
    pub(super) year: i64,
    pub(super) month: i64,
    pub(super) day: i64,
}

/// Julian day number of a proleptic Gregorian date on astronomical years (year 0 is 1 BC).
pub(super) fn julian_day(date: YearMonthDay) -> i64 {
    let year = date.year - i64::from(date.month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_from_march = (date.month + 9).rem_euclid(12);
    let day_of_year = (153 * month_from_march + 2) / 5 + date.day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * DAYS_PER_400_YEARS + day_of_era - DAYS_FROM_0000_03_01_TO_1970_01_01
        + JULIAN_DAY_OF_1970_01_01
}

pub(super) fn date_from_julian_day(julian_day: i64) -> YearMonthDay {
    let shifted = julian_day - JULIAN_DAY_OF_1970_01_01 + DAYS_FROM_0000_03_01_TO_1970_01_01;
    let era = shifted.div_euclid(DAYS_PER_400_YEARS);
    let day_of_era = shifted - era * DAYS_PER_400_YEARS;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
    YearMonthDay { year: year_of_era + era * 400 + i64::from(month <= 2), month, day }
}

/// Last day of `month`, or `None` when `month` is not 1 to 12. The Gregorian calendar repeats
/// every 400 years, so only the year modulo 400 matters.
pub(super) fn days_in_month(year: i64, month: i64) -> Option<i64> {
    let year_in_cycle = i32::try_from(year.rem_euclid(400)).ok()?;
    let month = u8::try_from(month).ok()?;
    CivilDate::days_in_month(year_in_cycle, month).map(i64::from)
}

/// `PostgreSQL` refuses to compute day numbers outside 4714-11 BC ..= 5874898-05 before checking
/// the exact range of the target type.
pub(super) const fn has_julian_day(year: i64, month: i64) -> bool {
    let after_start = year > -4_713 || (year == -4_713 && month >= 11);
    let before_end = year < 5_874_898 || (year == 5_874_898 && month < 6);
    after_start && before_end
}

/// The month that holds a day (days since 2000-01-01), counted from January of year 0.
pub(super) fn month_index(day: i64) -> i64 {
    let date = date_from_julian_day(day.saturating_add(JULIAN_DAY_OF_2000_01_01));
    date.year * 12 + date.month - 1
}

/// The first day of a month that [`month_index`] numbers, as days since 2000-01-01.
pub(super) fn month_start(index: i64) -> i64 {
    let first =
        YearMonthDay { year: index.div_euclid(12), month: index.rem_euclid(12) + 1, day: 1 };
    julian_day(first) - JULIAN_DAY_OF_2000_01_01
}

/// The day (days since 2000-01-01) `months` later, or the last day of its month when that month
/// is too short.
pub(super) fn add_months(day: i64, months: i32) -> i64 {
    let month = month_index(day);
    let target = month + i64::from(months);
    let last = month_start(target + 1) - 1;
    (month_start(target) + day - month_start(month)).min(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ymd(year: i64, month: i64, day: i64) -> YearMonthDay {
        YearMonthDay { year, month, day }
    }

    #[test]
    fn julian_day_round_trips() {
        assert_eq!(julian_day(ymd(2000, 1, 1)), JULIAN_DAY_OF_2000_01_01);
        assert_eq!(julian_day(ymd(-4_713, 11, 24)), 0);
        assert_eq!(julian_day(ymd(2026, 11, 1)), 2_461_346);
        for day in [0, 1, 59, 60, 2_451_545, 2_461_346, 2_147_483_494] {
            assert_eq!(julian_day(date_from_julian_day(day)), day);
        }
        assert_eq!(date_from_julian_day(2_147_483_647), ymd(5_874_898, 6, 3));
    }

    #[test]
    fn adding_months_keeps_the_day_or_takes_the_last_one() {
        let day = |year, month, day| julian_day(ymd(year, month, day)) - JULIAN_DAY_OF_2000_01_01;
        let cases = [
            (day(2026, 1, 31), 1, day(2026, 2, 28)),
            (day(2024, 1, 31), 1, day(2024, 2, 29)),
            (day(2024, 2, 29), 12, day(2025, 2, 28)),
            (day(2026, 3, 31), -1, day(2026, 2, 28)),
            (day(2026, 2, 28), 1, day(2026, 3, 28)),
            (day(1, 1, 15), -1, day(0, 12, 15)),
        ];
        for (from, months, expected) in cases {
            assert_eq!(add_months(from, months), expected, "{from} {months}");
        }
    }

    #[test]
    fn julian_day_window_is_month_granular() {
        assert!(has_julian_day(-4_713, 11));
        assert!(!has_julian_day(-4_713, 10));
        assert!(has_julian_day(5_874_898, 5));
        assert!(!has_julian_day(5_874_898, 6));
    }
}
