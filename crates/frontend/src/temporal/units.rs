use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};

use super::calendar::{month_index, month_start};

// PostgreSQL: compares only the first 10 characters of a unit name, so `microseconds` is
// `microsecon`.
const UNIT_NAME_LENGTH: usize = 10;
const DAYS_FROM_2000_01_01_TO_MONDAY: i64 = 2;
const MONTHS_PER_YEAR: i64 = 12;
const MONTHS_PER_CENTURY: i64 = 100 * MONTHS_PER_YEAR;

/// The names of each unit, shortened to the characters that count.
const UNIT_NAMES: [(TimeUnit, &str); 13] = [
    (TimeUnit::Microsecond, "microsecon us usec usecond useconds usecs"),
    (TimeUnit::Millisecond, "millisecon ms msec msecond mseconds msecs"),
    (TimeUnit::Second, "s sec second seconds secs"),
    (TimeUnit::Minute, "m min mins minute minutes"),
    (TimeUnit::Hour, "h hour hours hr hrs"),
    (TimeUnit::Day, "d day days"),
    (TimeUnit::Week, "w week weeks"),
    (TimeUnit::Month, "mon mons month months"),
    (TimeUnit::Quarter, "qtr quarter"),
    (TimeUnit::Year, "y year years yr yrs"),
    (TimeUnit::Decade, "dec decade decades decs"),
    (TimeUnit::Century, "c cent centuries century"),
    (TimeUnit::Millennium, "mil millennia millennium mils"),
];

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum TimeUnit {
    Microsecond,
    Millisecond,
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
    Decade,
    Century,
    Millennium,
}

/// How long a unit is, in the part of an interval that counts it.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum Length {
    Micros(i64),
    Days(i32),
    Months(i32),
}

/// Evenly spaced points on the line of microseconds since 2000-01-01 00:00: every `stride`
/// microseconds, or the first instant of every `stride` months.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Grid {
    Micros { stride: i64, origin: i64 },
    Months { stride: i64, origin: i64 },
}

impl TimeUnit {
    /// The unit `PostgreSQL` knows by `name`, in any letter case.
    pub(crate) fn named(name: &str) -> Option<Self> {
        let name: String =
            name.chars().take(UNIT_NAME_LENGTH).map(|c| c.to_ascii_lowercase()).collect();
        let is_known = |names: &str| names.split_ascii_whitespace().any(|known| known == name);
        UNIT_NAMES.iter().find(|(_, names)| is_known(names)).map(|(unit, _)| *unit)
    }

    pub(super) const fn length(self) -> Length {
        match self {
            Self::Microsecond => Length::Micros(1),
            Self::Millisecond => Length::Micros(1_000),
            Self::Second => Length::Micros(MICROS_PER_SECOND),
            Self::Minute => Length::Micros(60 * MICROS_PER_SECOND),
            Self::Hour => Length::Micros(3_600 * MICROS_PER_SECOND),
            Self::Day => Length::Days(1),
            Self::Week => Length::Days(7),
            Self::Month => Length::Months(1),
            Self::Quarter => Length::Months(3),
            Self::Year => Length::Months(12),
            Self::Decade => Length::Months(120),
            Self::Century => Length::Months(1_200),
            Self::Millennium => Length::Months(12_000),
        }
    }

    /// The stride of a unit shorter than a day, which `date_trunc` cuts without looking at the
    /// calendar.
    pub(crate) const fn clock_stride(self) -> Option<i64> {
        match self.length() {
            Length::Micros(stride) => Some(stride),
            Length::Days(_) | Length::Months(_) => None,
        }
    }

    /// Where the unit starts on a wall clock.
    // PostgreSQL: weeks start on Monday, decades in years divisible by 10, and centuries and
    // millennia in year 1.
    pub(crate) fn grid(self) -> Grid {
        match self.length() {
            Length::Micros(stride) => Grid::Micros { stride, origin: 0 },
            Length::Days(days) => {
                let origin = if days == 7 { DAYS_FROM_2000_01_01_TO_MONDAY } else { 0 };
                Grid::Micros {
                    stride: i64::from(days) * MICROS_PER_DAY,
                    origin: origin * MICROS_PER_DAY,
                }
            }
            Length::Months(months) => {
                let stride = i64::from(months);
                let origin = if stride >= MONTHS_PER_CENTURY { MONTHS_PER_YEAR } else { 0 };
                Grid::Months { stride, origin }
            }
        }
    }
}

impl Grid {
    /// The last point at or before `micros`, unless it lies outside the integer range.
    pub(super) fn floor(self, micros: i64) -> Option<i64> {
        match self {
            Self::Micros { stride, origin } => {
                micros.checked_sub(micros.checked_sub(origin)?.rem_euclid(stride))
            }
            Self::Months { stride, origin } => {
                let month = month_index(micros.div_euclid(MICROS_PER_DAY));
                month_start(month - (month - origin).rem_euclid(stride)).checked_mul(MICROS_PER_DAY)
            }
        }
    }

    /// The first point at or after `micros`.
    pub(super) fn ceiling(self, micros: i64) -> i64 {
        match self {
            Self::Micros { stride, origin } => {
                let past = (i128::from(micros) - i128::from(origin)).rem_euclid(i128::from(stride));
                let past = i64::try_from(past).unwrap_or(0);
                if past == 0 { micros } else { micros.saturating_add(stride - past) }
            }
            Self::Months { stride, origin } => {
                let month = month_index(micros.div_euclid(MICROS_PER_DAY));
                let first = month - (month - origin).rem_euclid(stride);
                let starts = [first, first + stride]
                    .map(|month| month_start(month).saturating_mul(MICROS_PER_DAY));
                let [start, next] = starts;
                if start == micros { micros } else { next }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn unit_names_are_listed_once_and_fit_the_compared_length() {
        let names: Vec<&str> =
            UNIT_NAMES.iter().flat_map(|(_, names)| names.split_ascii_whitespace()).collect();
        assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), names.len());
        assert!(names.iter().all(|name| name.len() <= UNIT_NAME_LENGTH));
        let cases = [
            ("Microseconds", Some(TimeUnit::Microsecond)),
            ("millenniums", Some(TimeUnit::Millennium)),
            ("m", Some(TimeUnit::Minute)),
            ("mon", Some(TimeUnit::Month)),
            ("epoch", None),
            ("", None),
        ];
        for (name, unit) in cases {
            assert_eq!(TimeUnit::named(name), unit, "{name}");
        }
    }

    #[test]
    fn a_grid_point_is_its_own_floor_and_ceiling() {
        for (unit, _) in UNIT_NAMES {
            let grid = unit.grid();
            for micros in [-90_000_000_000_000_001, -1, 0, 1, 846_842_400_123_456] {
                let (floor, ceiling) = (grid.floor(micros).unwrap(), grid.ceiling(micros));
                assert!(floor <= micros && micros <= ceiling, "{unit:?} {micros}");
                assert_eq!(grid.floor(ceiling), Some(ceiling), "{unit:?} {micros}");
                assert_eq!(grid.ceiling(floor), floor, "{unit:?} {micros}");
                let is_point = floor == ceiling;
                assert!(is_point || grid.floor(ceiling - 1) == Some(floor), "{unit:?} {micros}");
            }
        }
    }
}
