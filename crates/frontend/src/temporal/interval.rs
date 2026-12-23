use std::collections::BTreeSet;

use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};
use sqlws_ir::{Decimal, Numeric};
use thiserror::Error;

use super::decode::{DecodeError, parse_clock_time};
use super::fields::{Field, FieldKind, split_fields};
use super::numbers::{exact_double, fraction_value, int_prefix, integral_f64_to_i64, long_prefix};
use super::units::{Length, TimeUnit};

const INPUT_BUFFER_BYTES: usize = 256;
const MINUTES_PER_HOUR: i64 = 60;
const MONTHS_PER_YEAR: i32 = 12;
const DAYS_PER_MONTH: i32 = 30;
const MICROS_DIGITS: i64 = 6;
const CLOCK_UNITS: [TimeUnit; 5] = [
    TimeUnit::Hour,
    TimeUnit::Minute,
    TimeUnit::Second,
    TimeUnit::Millisecond,
    TimeUnit::Microsecond,
];

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum IntervalError {
    #[error("invalid input syntax for type interval: \"{input}\"")]
    InvalidSyntax { input: String },
    #[error("interval field value out of range: \"{input}\"")]
    OutOfRange { input: String },
    #[error("ISO 8601 interval input \"{input}\" is not supported")]
    Iso8601 { input: String },
    #[error("timestamps cannot be binned into intervals containing months or years")]
    BinOfMonths,
    #[error("stride must be greater than zero")]
    StrideNotPositive,
    #[error("origin out of range")]
    OriginOutOfRange,
}

/// A constant interval. A month and a day have no fixed length, so each part stands alone.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Interval {
    pub(crate) months: i32,
    pub(crate) days: i32,
    pub(crate) micros: i64,
}

/// The arguments of `make_interval`: years, months, weeks, days, hours and minutes, then seconds.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub(crate) struct IntervalParts {
    pub(super) whole: [i32; 6],
    pub(super) seconds: f64,
}

impl IntervalParts {
    /// Reads one argument by its position, unless the number does not fit the argument's type.
    pub(crate) fn set(&mut self, position: usize, number: &str) -> Option<()> {
        match self.whole.get_mut(position) {
            Some(part) => *part = number.parse().ok()?,
            None => self.seconds = number.parse().ok()?,
        }
        Some(())
    }
}

impl Interval {
    /// Parses `interval` input as `PostgreSQL` 16 does. `field` is the one a declaration such as
    /// `INTERVAL '1' HOUR` names: the unit of a bare number, and the smallest part to keep.
    pub(crate) fn parse(input: &str, field: Option<TimeUnit>) -> Result<Self, IntervalError> {
        let interval = split_fields(input, INPUT_BUFFER_BYTES)
            .and_then(|fields| Decoder::decode(&fields, field.unwrap_or(TimeUnit::Second)))
            .map_err(|error| interval_error(&error, input))?;
        Ok(field.map_or(interval, |field| interval.truncated_to(field)))
    }

    /// The interval `make_interval` builds, unless it is out of range.
    pub(crate) fn from_parts(parts: IntervalParts) -> Option<Self> {
        let [years, months, weeks, days, hours, minutes] = parts.whole;
        let minutes = i64::from(hours) * MINUTES_PER_HOUR + i64::from(minutes);
        let seconds = integral_f64_to_i64((parts.seconds * 1e6).round_ties_even())?;
        Some(Self {
            months: years.checked_mul(MONTHS_PER_YEAR)?.checked_add(months)?,
            days: weeks.checked_mul(7)?.checked_add(days)?,
            micros: minutes.checked_mul(60 * MICROS_PER_SECOND)?.checked_add(seconds)?,
        })
    }

    pub(crate) fn negated(self) -> Option<Self> {
        Some(Self {
            months: self.months.checked_neg()?,
            days: self.days.checked_neg()?,
            micros: self.micros.checked_neg()?,
        })
    }

    /// The seconds by which intervals compare.
    // PostgreSQL: a month counts as 30 days there, and a day as 24 hours.
    pub(crate) fn compared_seconds(self) -> Option<Numeric> {
        let days = i64::from(self.months) * i64::from(DAYS_PER_MONTH) + i64::from(self.days);
        let micros = i128::from(days) * i128::from(MICROS_PER_DAY) + i128::from(self.micros);
        let digits = micros.unsigned_abs().to_string();
        let exponent = i64::try_from(digits.len()).ok()? - MICROS_DIGITS;
        Decimal::from_parts(micros < 0, &digits, exponent).ok().map(Numeric::Finite)
    }

    // PostgreSQL: `INTERVAL '1 day 90 minutes' HOUR` drops the parts below an hour and keeps the
    // day. `SECOND` keeps fractions of a second.
    const fn truncated_to(self, field: TimeUnit) -> Self {
        match field.length() {
            Length::Months(months) => {
                Self { months: self.months - self.months % months, days: 0, micros: 0 }
            }
            Length::Days(_) => Self { micros: 0, ..self },
            Length::Micros(MICROS_PER_SECOND) => self,
            Length::Micros(stride) => Self { micros: self.micros - self.micros % stride, ..self },
        }
    }
}

fn interval_error(error: &DecodeError, input: &str) -> IntervalError {
    let is_range = matches!(error, DecodeError::FieldOutOfRange);
    let input = input.to_owned();
    if is_range {
        return IntervalError::OutOfRange { input };
    }
    // PostgreSQL: reads text that starts with `P` as ISO 8601 when the usual form does not fit.
    if input.starts_with('P') {
        return IntervalError::Iso8601 { input };
    }
    IntervalError::InvalidSyntax { input }
}

/// What the number to the left of the fields read so far counts.
#[derive(Copy, Clone, Debug)]
enum Counted {
    Unit(TimeUnit),
    /// A word `PostgreSQL` accepts but cannot count with.
    Nothing,
}

/// Reads fields from right to left, so that a unit comes before its number.
struct Decoder {
    counted: Counted,
    seen: BTreeSet<TimeUnit>,
    months: i64,
    days: i32,
    micros: i64,
    is_ago: bool,
}

impl Decoder {
    fn decode(fields: &[Field], bare_number: TimeUnit) -> Result<Interval, DecodeError> {
        let mut decoder = Self {
            counted: Counted::Unit(bare_number),
            seen: BTreeSet::new(),
            months: 0,
            days: 0,
            micros: 0,
            is_ago: false,
        };
        for field in fields.iter().rev() {
            decoder.field(field)?;
        }
        if decoder.seen.is_empty() {
            return Err(DecodeError::Malformed);
        }
        decoder.finish().ok_or(DecodeError::FieldOutOfRange)
    }

    fn finish(self) -> Option<Interval> {
        let months = i32::try_from(self.months).ok()?;
        let interval = Interval { months, days: self.days, micros: self.micros };
        if self.is_ago { interval.negated() } else { Some(interval) }
    }

    fn field(&mut self, field: &Field) -> Result<(), DecodeError> {
        let text = field.text.as_str();
        match field.kind {
            FieldKind::Time => self.clock(text, false),
            FieldKind::SignedNumber => match self.signed_clock(text) {
                Some(clock) => clock,
                None => self.number(text),
            },
            FieldKind::Number | FieldKind::Date => self.number(text),
            FieldKind::Word | FieldKind::SignedWord => self.word(text),
        }
    }

    // PostgreSQL: `ago` negates the whole interval wherever it stands.
    fn word(&mut self, word: &str) -> Result<(), DecodeError> {
        self.counted = match (word, TimeUnit::named(word)) {
            ("ago", _) => {
                self.is_ago = true;
                Counted::Nothing
            }
            ("timezone", _) | (_, Some(TimeUnit::Quarter)) => Counted::Nothing,
            (_, Some(unit)) => Counted::Unit(unit),
            (_, None) => return Err(DecodeError::Malformed),
        };
        Ok(())
    }

    fn signed_clock(&mut self, text: &str) -> Option<Result<(), DecodeError>> {
        let (sign, clock) = text.split_at_checked(1)?;
        let is_clock = clock.contains(':') && clock_micros(clock).is_ok();
        is_clock.then(|| self.clock(clock, sign == "-"))
    }

    // PostgreSQL: a clock time replaces the fraction of a day to its right, and a bare number to
    // its left counts days.
    fn clock(&mut self, text: &str, is_negative: bool) -> Result<(), DecodeError> {
        let micros = clock_micros(text)?;
        self.see(&CLOCK_UNITS)?;
        self.micros = if is_negative { -micros } else { micros };
        self.counted = Counted::Unit(TimeUnit::Day);
        Ok(())
    }

    fn see(&mut self, units: &[TimeUnit]) -> Result<(), DecodeError> {
        let all_are_new = units.iter().all(|unit| self.seen.insert(*unit));
        if all_are_new { Ok(()) } else { Err(DecodeError::Malformed) }
    }

    fn number(&mut self, text: &str) -> Result<(), DecodeError> {
        let (whole, rest) = long_prefix(text).map_err(|_| DecodeError::FieldOutOfRange)?;
        let is_negative = text.starts_with('-');
        if let Some(months) = rest.strip_prefix('-') {
            return self.years_and_months(whole, months, is_negative);
        }
        let fraction = if rest.is_empty() {
            0.0
        } else {
            fraction_value(rest).ok_or(DecodeError::Malformed)?
        };
        let Counted::Unit(unit) = self.counted else {
            return Err(DecodeError::Malformed);
        };
        let has_fraction = fraction > 0.0;
        let fraction = if is_negative { -fraction } else { fraction };
        self.add(unit, whole, fraction).ok_or(DecodeError::FieldOutOfRange)?;
        self.see(&[unit])?;
        if unit == TimeUnit::Second && has_fraction {
            self.see(&[TimeUnit::Millisecond, TimeUnit::Microsecond])?;
        }
        if unit == TimeUnit::Hour {
            self.counted = Counted::Unit(TimeUnit::Day);
        }
        Ok(())
    }

    /// The SQL form `years-months`.
    fn years_and_months(
        &mut self,
        years: i64,
        months: &str,
        is_negative: bool,
    ) -> Result<(), DecodeError> {
        let (months, rest) = int_prefix(months).map_err(|_| DecodeError::FieldOutOfRange)?;
        if !(0..MONTHS_PER_YEAR).contains(&months) {
            return Err(DecodeError::FieldOutOfRange);
        }
        if !rest.is_empty() {
            return Err(DecodeError::Malformed);
        }
        let months = i64::from(if is_negative { -months } else { months });
        let total = years.checked_mul(i64::from(MONTHS_PER_YEAR));
        self.months = total
            .and_then(|total| total.checked_add(months)?.checked_add(self.months))
            .ok_or(DecodeError::FieldOutOfRange)?;
        self.counted = Counted::Unit(TimeUnit::Month);
        self.see(&[TimeUnit::Month])
    }

    fn add(&mut self, unit: TimeUnit, whole: i64, fraction: f64) -> Option<()> {
        match unit.length() {
            Length::Micros(stride) => {
                self.micros = whole.checked_mul(stride)?.checked_add(self.micros)?;
                self.add_fraction_of_micros(fraction, stride)
            }
            Length::Days(days) => {
                self.add_days(whole.checked_mul(i64::from(days))?)?;
                self.add_fraction_of_days(fraction, days)
            }
            Length::Months(1) => {
                self.months = self.months.checked_add(whole)?;
                self.add_fraction_of_days(fraction, DAYS_PER_MONTH)
            }
            Length::Months(months) => {
                let years = f64::from(months / MONTHS_PER_YEAR);
                let part = (fraction * years * f64::from(MONTHS_PER_YEAR)).round_ties_even();
                let whole = whole.checked_mul(i64::from(months))?;
                let months = whole.checked_add(integral_f64_to_i64(part)?)?;
                self.months = self.months.checked_add(months)?;
                Some(())
            }
        }
    }

    fn add_days(&mut self, days: i64) -> Option<()> {
        self.days = self.days.checked_add(i32::try_from(days).ok()?)?;
        Some(())
    }

    fn add_fraction_of_days(&mut self, fraction: f64, days: i32) -> Option<()> {
        let scaled = fraction * f64::from(days);
        self.add_days(integral_f64_to_i64(scaled.trunc())?)?;
        self.add_fraction_of_micros(scaled.fract(), MICROS_PER_DAY)
    }

    // PostgreSQL: rounds half a microsecond toward zero.
    fn add_fraction_of_micros(&mut self, fraction: f64, micros: i64) -> Option<()> {
        let scaled = fraction * exact_double(micros)?;
        let past_half = i64::from(scaled.fract() > 0.5) - i64::from(scaled.fract() < -0.5);
        let part = integral_f64_to_i64(scaled.trunc())?.checked_add(past_half)?;
        self.micros = self.micros.checked_add(part)?;
        Some(())
    }
}

fn clock_micros(text: &str) -> Result<i64, DecodeError> {
    let time = parse_clock_time(text)?;
    if !time.has_interval_fields() {
        return Err(DecodeError::FieldOutOfRange);
    }
    time.total_micros().ok_or(DecodeError::FieldOutOfRange)
}
