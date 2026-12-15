mod calendar;
mod decode;
mod fields;
mod keywords;
mod numbers;
mod posix;
mod rules;
mod session;
mod zones;

#[cfg(test)]
mod tests;

use sqlws_ir::temporal::MICROS_PER_DAY;
use sqlws_ir::{Date, SqlType, Timestamp};
use thiserror::Error;

use calendar::{JULIAN_DAY_OF_2000_01_01, YearMonthDay};
use decode::{CivilInput, DecodeError, Decoded, InputZone, SpecialValue};
use fields::FieldBuffer;
pub(crate) use rules::{TZDB_RELEASE, ZoneRules};
pub use session::{DateOrder, SessionSettings, SessionTimeZone, TextCollation, UtcOffset};

const UNIX_EPOCH: YearMonthDay = YearMonthDay { year: 1970, month: 1, day: 1 };
const UNIX_EPOCH_MICROS: i64 = -946_684_800_000_000;

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum TemporalError {
    #[error("invalid input syntax for type {}: \"{input}\"", postgres_type_name(*.ty))]
    InvalidSyntax { ty: SqlType, input: String },
    #[error("date/time field value out of range: \"{input}\"")]
    FieldOutOfRange { ty: SqlType, input: String },
    #[error("time zone displacement out of range: \"{input}\"")]
    TimeZoneDisplacementOutOfRange { ty: SqlType, input: String },
    #[error("{} out of range: \"{input}\"", range_subject(*.ty))]
    OutOfRange { ty: SqlType, input: String },
    #[error(
        "{} input \"{input}\" depends on the current time, which sqlws does not model",
        postgres_type_name(*.ty)
    )]
    ClockDependent { ty: SqlType, input: String },
    #[error("time zone \"{zone}\" not recognized")]
    NamedTimeZone { zone: String },
}

const fn postgres_type_name(ty: SqlType) -> &'static str {
    match ty {
        SqlType::Int => "integer",
        SqlType::Bool => "boolean",
        SqlType::Text => "text",
        SqlType::Date => "date",
        SqlType::Timestamp => "timestamp",
        SqlType::TimestampTz => "timestamp with time zone",
        SqlType::Numeric => "numeric",
        SqlType::Opaque => "opaque",
    }
}

const fn range_subject(ty: SqlType) -> &'static str {
    match ty {
        SqlType::Date => "date",
        SqlType::Timestamp | SqlType::TimestampTz => "timestamp",
        SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Numeric | SqlType::Opaque => {
            postgres_type_name(ty)
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Target {
    Date,
    Timestamp,
    TimestampTz,
}

impl Target {
    const fn sql_type(self) -> SqlType {
        match self {
            Self::Date => SqlType::Date,
            Self::Timestamp => SqlType::Timestamp,
            Self::TimestampTz => SqlType::TimestampTz,
        }
    }

    const fn field_buffer(self) -> FieldBuffer {
        match self {
            Self::Date => FieldBuffer::DATE,
            Self::Timestamp | Self::TimestampTz => FieldBuffer::TIMESTAMP,
        }
    }

    fn error(self, kind: DecodeError, input: &str) -> TemporalError {
        let (ty, input) = (self.sql_type(), input.to_owned());
        match kind {
            DecodeError::Malformed => TemporalError::InvalidSyntax { ty, input },
            DecodeError::FieldOutOfRange => TemporalError::FieldOutOfRange { ty, input },
            DecodeError::OffsetOutOfRange => {
                TemporalError::TimeZoneDisplacementOutOfRange { ty, input }
            }
            DecodeError::UnknownTimeZone { name } => TemporalError::NamedTimeZone { zone: name },
        }
    }

    fn out_of_range(self, input: &str) -> TemporalError {
        TemporalError::OutOfRange { ty: self.sql_type(), input: input.to_owned() }
    }

    fn decode(self, input: &str, session: &SessionSettings) -> Result<Decoded, TemporalError> {
        let fields = fields::split_fields(input, self.field_buffer())
            .map_err(|_| self.error(DecodeError::Malformed, input))?;
        decode::decode(&fields, session.date_order).map_err(|kind| self.error(kind, input))
    }

    fn reject_clock(self, civil: &CivilInput, input: &str) -> Result<(), TemporalError> {
        if civil.reads_clock {
            return Err(TemporalError::ClockDependent {
                ty: self.sql_type(),
                input: input.to_owned(),
            });
        }
        Ok(())
    }
}

/// Parses `date` input as `PostgreSQL` 16 does under `session`.
pub(crate) fn parse_date(input: &str, session: &SessionSettings) -> Result<Date, TemporalError> {
    let target = Target::Date;
    let date = match target.decode(input, session)? {
        Decoded::Special(SpecialValue::Epoch) => date_value(UNIX_EPOCH),
        Decoded::Special(SpecialValue::Infinity) => Some(Date::INFINITY),
        Decoded::Special(SpecialValue::NegativeInfinity) => Some(Date::NEG_INFINITY),
        Decoded::Civil(civil) => {
            target.reject_clock(&civil, input)?;
            date_value(civil.date)
        }
    };
    date.ok_or_else(|| target.out_of_range(input))
}

/// Parses `timestamp` (without time zone) input as `PostgreSQL` 16 does under `session`.
pub(crate) fn parse_timestamp(
    input: &str,
    session: &SessionSettings,
) -> Result<Timestamp, TemporalError> {
    let target = Target::Timestamp;
    let timestamp = match target.decode(input, session)? {
        Decoded::Special(special) => special_timestamp(special),
        Decoded::Civil(civil) => {
            target.reject_clock(&civil, input)?;
            local_micros(&civil).and_then(finite_timestamp)
        }
    };
    timestamp.ok_or_else(|| target.out_of_range(input))
}

/// Parses `timestamptz` input as `PostgreSQL` 16 does under `session`: a literal without a zone
/// is read in the session time zone.
pub(crate) fn parse_timestamptz(
    input: &str,
    session: &SessionSettings,
) -> Result<Timestamp, TemporalError> {
    let target = Target::TimestampTz;
    let timestamp = match target.decode(input, session)? {
        Decoded::Special(special) => special_timestamp(special),
        Decoded::Civil(civil) => {
            target.reject_clock(&civil, input)?;
            let local = local_micros(&civil).ok_or_else(|| target.out_of_range(input))?;
            let offset = input_offset(&civil.zone, session, local)?;
            local.checked_sub(offset.micros_east()).and_then(finite_timestamp)
        }
    };
    timestamp.ok_or_else(|| target.out_of_range(input))
}

// A literal's own zone overrides the session time zone. PostgreSQL's date and timestamp
// (without time zone) input checks that zone and then ignores it.
fn input_offset(
    zone: &InputZone,
    session: &SessionSettings,
    local: i64,
) -> Result<UtcOffset, TemporalError> {
    Ok(match zone {
        InputZone::Session => session.zone_rules()?.offset_of_local(local),
        InputZone::Fixed { seconds_east } => UtcOffset::from_seconds_east(*seconds_east),
        InputZone::Named { zone } => zone.offset_of_local(local),
        InputZone::Abbreviated { abbreviation, zone } => {
            zone.offset_of_local_abbreviation(local, abbreviation)
        }
    })
}

fn special_timestamp(special: SpecialValue) -> Option<Timestamp> {
    match special {
        SpecialValue::Epoch => finite_timestamp(UNIX_EPOCH_MICROS),
        SpecialValue::Infinity => Some(Timestamp::INFINITY),
        SpecialValue::NegativeInfinity => Some(Timestamp::NEG_INFINITY),
    }
}

fn days_since_2000(date: YearMonthDay) -> Option<i64> {
    if !calendar::has_julian_day(date.year, date.month) {
        return None;
    }
    Some(calendar::julian_day(date) - JULIAN_DAY_OF_2000_01_01)
}

fn date_value(date: YearMonthDay) -> Option<Date> {
    let days = i32::try_from(days_since_2000(date)?).ok()?;
    Date::from_days(days).filter(|value| value.is_finite())
}

fn local_micros(civil: &CivilInput) -> Option<i64> {
    let days = days_since_2000(civil.date)?;
    let micros = days.checked_mul(MICROS_PER_DAY)?.checked_add(civil.time.total_micros()?)?;
    // PostgreSQL rejects a timestamp whose date lies before 1999-12-31 but whose time of day
    // (which may exceed 24 hours in run-together `hhmmss` input) carries it past 2000-01-01.
    if micros > 0 && days < -1 {
        return None;
    }
    Some(micros)
}

fn finite_timestamp(micros: i64) -> Option<Timestamp> {
    Timestamp::from_micros(micros).filter(|value| value.is_finite())
}
