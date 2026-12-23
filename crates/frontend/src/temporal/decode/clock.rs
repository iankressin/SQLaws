use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};

use super::DecodeError;
use crate::temporal::numbers::{fraction_micros, int_prefix, integral_f64_to_i64, long_prefix};

const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
const MICROS_PER_HOUR: i64 = 60 * MICROS_PER_MINUTE;
const MICROS_PER_DAY_AS_DOUBLE: f64 = 86_400_000_000.0;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::temporal) struct TimeOfDay {
    pub(super) hour: i64,
    pub(super) minute: i64,
    pub(super) second: i64,
    pub(super) micros: i64,
}

impl TimeOfDay {
    pub(in crate::temporal) fn total_micros(self) -> Option<i64> {
        let minutes = self.hour.checked_mul(60)?.checked_add(self.minute)?;
        let seconds = minutes.checked_mul(60)?.checked_add(self.second)?;
        seconds.checked_mul(MICROS_PER_SECOND)?.checked_add(self.micros)
    }

    // PostgreSQL: accepts 24:00:00 and leap second 60, but nothing past the end of the day.
    pub(super) fn exceeds_one_day(self) -> bool {
        let fields_in_range = self.hour <= 24 && self.has_interval_fields();
        !fields_in_range || self.total_micros().is_none_or(|micros| micros > MICROS_PER_DAY)
    }

    /// Whether an interval may hold these fields: its hours have no upper limit.
    pub(in crate::temporal) fn has_interval_fields(self) -> bool {
        self.hour >= 0
            && (0..60).contains(&self.minute)
            && (0..=60).contains(&self.second)
            && (0..=MICROS_PER_SECOND).contains(&self.micros)
    }

    /// The time of day a fractional Julian day stands for, truncated to whole microseconds.
    pub(super) fn from_day_fraction(fraction: f64) -> Option<Self> {
        let micros = integral_f64_to_i64((fraction * MICROS_PER_DAY_AS_DOUBLE).trunc())?;
        Some(Self {
            hour: micros / MICROS_PER_HOUR,
            minute: micros % MICROS_PER_HOUR / MICROS_PER_MINUTE,
            second: micros % MICROS_PER_MINUTE / MICROS_PER_SECOND,
            micros: micros % MICROS_PER_SECOND,
        })
    }
}

/// Reads `h:m`, `h:m:s[.f]` or `m:s.f` (two fields with a fraction are minutes and seconds)
/// without checking field ranges, which [`TimeOfDay::exceeds_one_day`] does.
pub(in crate::temporal) fn parse_clock_time(text: &str) -> Result<TimeOfDay, DecodeError> {
    let (hour, rest) = long_prefix(text).map_err(|_| DecodeError::FieldOutOfRange)?;
    let rest = rest.strip_prefix(':').ok_or(DecodeError::Malformed)?;
    let (minute, rest) = int_prefix(rest).map_err(|_| DecodeError::FieldOutOfRange)?;
    let minute = i64::from(minute);
    if rest.is_empty() {
        return Ok(TimeOfDay { hour, minute, second: 0, micros: 0 });
    }
    if rest.starts_with('.') {
        let micros = fraction_micros(rest).ok_or(DecodeError::Malformed)?;
        return Ok(TimeOfDay { hour: 0, minute: hour, second: minute, micros });
    }
    let rest = rest.strip_prefix(':').ok_or(DecodeError::Malformed)?;
    let (second, rest) = int_prefix(rest).map_err(|_| DecodeError::FieldOutOfRange)?;
    let micros =
        if rest.is_empty() { 0 } else { fraction_micros(rest).ok_or(DecodeError::Malformed)? };
    Ok(TimeOfDay { hour, minute, second: i64::from(second), micros })
}
