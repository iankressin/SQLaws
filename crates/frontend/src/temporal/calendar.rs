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

pub(super) const fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Last day of `month`, or `None` when `month` is not 1 to 12.
pub(super) const fn days_in_month(year: i64, month: i64) -> Option<i64> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 if is_leap_year(year) => Some(29),
        2 => Some(28),
        _ => None,
    }
}

/// `PostgreSQL` refuses to compute day numbers outside 4714-11 BC ..= 5874898-05 before checking
/// the exact range of the target type.
pub(super) const fn has_julian_day(year: i64, month: i64) -> bool {
    let after_start = year > -4_713 || (year == -4_713 && month >= 11);
    let before_end = year < 5_874_898 || (year == 5_874_898 && month < 6);
    after_start && before_end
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
    fn julian_day_window_is_month_granular() {
        assert!(has_julian_day(-4_713, 11));
        assert!(!has_julian_day(-4_713, 10));
        assert!(has_julian_day(5_874_898, 5));
        assert!(!has_julian_day(5_874_898, 6));
    }
}
