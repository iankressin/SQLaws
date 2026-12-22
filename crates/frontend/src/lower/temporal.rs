use std::fmt;

use sqlws_ir::{Date, Literal, ScalarExpression, SqlType, TimeOp, Timestamp};

use crate::temporal::{
    SessionSettings, Step, TemporalError, parse_date, parse_timestamp, parse_timestamptz,
};

const MAX_TIMESTAMP_PRECISION: u64 = 6;

// PostgreSQL: implicit casts widen date -> timestamp -> timestamptz, never the other way, so each
// type implicitly casts to itself and to the types declared after it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum TemporalType {
    Date,
    Timestamp,
    TimestampTz,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum TemporalValue {
    Date(Date),
    Timestamp(Timestamp),
    TimestampTz(Timestamp),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Placement {
    Exact(TemporalValue),
    Between { below: TemporalValue, above: TemporalValue },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Position {
    BelowFinite,
    At(Timestamp),
    AboveFinite,
}

impl TemporalType {
    pub(super) const fn from_sql_type(ty: SqlType) -> Option<Self> {
        match ty {
            SqlType::Date => Some(Self::Date),
            SqlType::Timestamp => Some(Self::Timestamp),
            SqlType::TimestampTz => Some(Self::TimestampTz),
            SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Numeric | SqlType::Opaque => {
                None
            }
        }
    }

    pub(super) const fn sql_type(self) -> SqlType {
        match self {
            Self::Date => SqlType::Date,
            Self::Timestamp => SqlType::Timestamp,
            Self::TimestampTz => SqlType::TimestampTz,
        }
    }

    /// The operation that gives a timestamp of either kind this type.
    pub(super) const fn conversion(self) -> TimeOp {
        match self {
            Self::Date => TimeOp::ToDate,
            Self::Timestamp => TimeOp::ToTimestamp,
            Self::TimestampTz => TimeOp::ToTimestampTz,
        }
    }

    pub(super) fn is_narrower_than(self, other: Self) -> bool {
        self < other
    }

    pub(super) fn implicitly_casts_to(self, target: Self) -> bool {
        self <= target
    }

    pub(super) const fn neg_infinity(self) -> TemporalValue {
        match self {
            Self::Date => TemporalValue::Date(Date::NEG_INFINITY),
            Self::Timestamp => TemporalValue::Timestamp(Timestamp::NEG_INFINITY),
            Self::TimestampTz => TemporalValue::TimestampTz(Timestamp::NEG_INFINITY),
        }
    }

    pub(super) const fn infinity(self) -> TemporalValue {
        match self {
            Self::Date => TemporalValue::Date(Date::INFINITY),
            Self::Timestamp => TemporalValue::Timestamp(Timestamp::INFINITY),
            Self::TimestampTz => TemporalValue::TimestampTz(Timestamp::INFINITY),
        }
    }

    /// The finite value that lies `count` days or microseconds after 2000-01-01.
    pub(super) fn finite_value(self, count: i64) -> Option<TemporalValue> {
        let timestamp = || Timestamp::from_micros(count).filter(|value| value.is_finite());
        match self {
            Self::Date => {
                let date = i32::try_from(count).ok().and_then(Date::from_days);
                date.filter(|date| date.is_finite()).map(TemporalValue::Date)
            }
            Self::Timestamp => timestamp().map(TemporalValue::Timestamp),
            Self::TimestampTz => timestamp().map(TemporalValue::TimestampTz),
        }
    }
}

/// The steps an explicit cast takes on finite values, in the session time zone.
pub(super) fn conversion_steps(
    source: TemporalType,
    target: TemporalType,
    session: &SessionSettings,
) -> Result<Vec<Step>, TemporalError> {
    use TemporalType::{Date, Timestamp, TimestampTz};
    Ok(match (source, target) {
        (Date, Date) | (Timestamp, Timestamp) | (TimestampTz, TimestampTz) => Vec::new(),
        (Date, Timestamp) => vec![Step::Midnight, Step::CheckRange],
        (Timestamp, Date) => vec![Step::Day],
        (Timestamp, TimestampTz) => {
            vec![Step::LocalToInstant(session.zone_rules()?), Step::CheckRange]
        }
        (TimestampTz, Timestamp) => {
            vec![Step::InstantToLocal(session.zone_rules()?), Step::CheckRange]
        }
        // PostgreSQL: the local date of an instant may lie past the end of the timestamp range.
        (TimestampTz, Date) => vec![Step::InstantToLocal(session.zone_rules()?), Step::Day],
        (Date, TimestampTz) => vec![
            Step::Midnight,
            Step::CheckRange,
            Step::LocalToInstant(session.zone_rules()?),
            Step::CheckRange,
        ],
    })
}

impl TemporalValue {
    pub(super) fn parse(
        ty: TemporalType,
        input: &str,
        session: &SessionSettings,
    ) -> Result<Self, TemporalError> {
        match ty {
            TemporalType::Date => parse_date(input, session).map(Self::Date),
            TemporalType::Timestamp => parse_timestamp(input, session).map(Self::Timestamp),
            TemporalType::TimestampTz => parse_timestamptz(input, session).map(Self::TimestampTz),
        }
    }

    pub(super) const fn from_literal(literal: &Literal) -> Option<Self> {
        match literal {
            Literal::Date(date) => Some(Self::Date(*date)),
            Literal::Timestamp(timestamp) => Some(Self::Timestamp(*timestamp)),
            Literal::TimestampTz(timestamp) => Some(Self::TimestampTz(*timestamp)),
            Literal::Null
            | Literal::TypedNull(_)
            | Literal::Int(_)
            | Literal::Bool(_)
            | Literal::Text(_)
            | Literal::Numeric(_) => None,
        }
    }

    pub(super) const fn ty(self) -> TemporalType {
        match self {
            Self::Date(_) => TemporalType::Date,
            Self::Timestamp(_) => TemporalType::Timestamp,
            Self::TimestampTz(_) => TemporalType::TimestampTz,
        }
    }

    /// The days or microseconds since 2000-01-01 of a finite value.
    pub(super) fn finite_count(self) -> Option<i64> {
        match self {
            Self::Date(date) => date.is_finite().then(|| i64::from(date.days())),
            Self::Timestamp(timestamp) | Self::TimestampTz(timestamp) => {
                timestamp.is_finite().then(|| timestamp.micros())
            }
        }
    }

    pub(super) const fn literal(self) -> Literal {
        match self {
            Self::Date(date) => Literal::Date(date),
            Self::Timestamp(timestamp) => Literal::Timestamp(timestamp),
            Self::TimestampTz(timestamp) => Literal::TimestampTz(timestamp),
        }
    }

    pub(super) const fn expr(self) -> ScalarExpression {
        ScalarExpression::Literal(self.literal())
    }

    /// Runs `steps`, which give a value of `ty`.
    // PostgreSQL: every step maps `infinity` and `-infinity` to themselves.
    pub(super) fn through(self, steps: &[Step], ty: TemporalType) -> Result<Self, TemporalError> {
        let Some(count) = self.finite_count() else {
            let is_negative = self == self.ty().neg_infinity();
            return Ok(if is_negative { ty.neg_infinity() } else { ty.infinity() });
        };
        let result = steps.iter().try_fold(count, |count, step| step.apply(count));
        result.and_then(|count| ty.finite_value(count)).ok_or_else(|| {
            let ty = ty.sql_type();
            match self {
                Self::Date(date) => out_of_range(ty, date),
                Self::Timestamp(timestamp) => out_of_range(ty, timestamp),
                Self::TimestampTz(instant) => out_of_range(ty, instant.display_utc()),
            }
        })
    }

    /// Converts like an explicit `PostgreSQL` cast (`date_timestamp`, `timestamptz_date`, ...),
    /// reading and writing wall-clock values in the session time zone.
    pub(super) fn cast(
        self,
        target: TemporalType,
        session: &SessionSettings,
    ) -> Result<Self, TemporalError> {
        match (self, target) {
            (Self::Date(_), TemporalType::Date)
            | (Self::Timestamp(_), TemporalType::Timestamp)
            | (Self::TimestampTz(_), TemporalType::TimestampTz) => Ok(self),
            (Self::Date(date), TemporalType::Timestamp) => date_midnight(date).map(Self::Timestamp),
            (Self::Date(date), TemporalType::TimestampTz) => {
                session.local_to_instant(date_midnight(date)?).map(Self::TimestampTz)
            }
            (Self::Timestamp(timestamp), TemporalType::Date) => {
                timestamp_date(timestamp).map(Self::Date)
            }
            (Self::Timestamp(timestamp), TemporalType::TimestampTz) => {
                session.local_to_instant(timestamp).map(Self::TimestampTz)
            }
            (Self::TimestampTz(instant), TemporalType::Date) => {
                session.instant_to_local_date(instant).map(Self::Date)
            }
            (Self::TimestampTz(instant), TemporalType::Timestamp) => {
                session.instant_to_local(instant).map(Self::Timestamp)
            }
        }
    }

    /// Applies a `timestamp(p)` type modifier, as `PostgreSQL`'s `AdjustTimestampForTypmod`.
    pub(super) fn round_to_precision(self, precision: u8) -> Result<Self, TemporalError> {
        match self {
            Self::Date(_) => Ok(self),
            Self::Timestamp(timestamp) => timestamp
                .round_to_precision(precision)
                .map(Self::Timestamp)
                .ok_or_else(|| out_of_range(SqlType::Timestamp, timestamp)),
            Self::TimestampTz(instant) => instant
                .round_to_precision(precision)
                .map(Self::TimestampTz)
                .ok_or_else(|| out_of_range(SqlType::TimestampTz, instant.display_utc())),
        }
    }

    /// Places this value in the domain of `target` the way `PostgreSQL`'s cross-type comparison
    /// operators compare it with a `target` value: the narrower operand is converted to the wider
    /// type, so for a wider `self` the placement is its preimage among `target` values.
    pub(super) fn place_in(
        self,
        target: TemporalType,
        session: &SessionSettings,
    ) -> Result<Placement, TemporalError> {
        match (self, target) {
            (Self::Date(_), TemporalType::Date)
            | (Self::Timestamp(_), TemporalType::Timestamp)
            | (Self::TimestampTz(_), TemporalType::TimestampTz) => Ok(Placement::Exact(self)),
            (Self::Date(date), TemporalType::Timestamp) => {
                Ok(timestamp_placement(date_position(date), Self::Timestamp))
            }
            (Self::Date(_) | Self::Timestamp(_), TemporalType::TimestampTz) => {
                Ok(timestamp_placement(self.instant_position(session)?, Self::TimestampTz))
            }
            (Self::Timestamp(timestamp), TemporalType::Date) => {
                date_placement(Position::At(timestamp))
            }
            (Self::TimestampTz(instant), TemporalType::Date) => {
                date_placement(local_position(instant, session)?)
            }
            (Self::TimestampTz(instant), TemporalType::Timestamp) => {
                Ok(timestamp_placement(local_position(instant, session)?, Self::Timestamp))
            }
        }
    }

    /// Where this value lands among instants once converted to `timestamptz` in the session zone.
    fn instant_position(self, session: &SessionSettings) -> Result<Position, TemporalError> {
        let local = match self {
            Self::Date(date) => date_position(date),
            Self::Timestamp(timestamp) => Position::At(timestamp),
            Self::TimestampTz(instant) => return Ok(Position::At(instant)),
        };
        match local {
            Position::At(timestamp) => {
                shifted_position(timestamp, session.local_to_instant(timestamp))
            }
            Position::BelowFinite | Position::AboveFinite => Ok(local),
        }
    }
}

// PostgreSQL: caps a timestamp(p) type modifier at 6 fractional digits (with a WARNING), the
// microsecond resolution values are stored at, so only p < 6 rounds.
pub(super) fn rounding_precision(precision: Option<u64>) -> Option<u8> {
    precision.filter(|digits| *digits < MAX_TIMESTAMP_PRECISION).and_then(|p| u8::try_from(p).ok())
}

pub(super) fn out_of_range(ty: SqlType, input: impl fmt::Display) -> TemporalError {
    TemporalError::OutOfRange { ty, input: input.to_string() }
}

fn date_midnight(date: Date) -> Result<Timestamp, TemporalError> {
    date.to_timestamp().ok_or_else(|| out_of_range(SqlType::Timestamp, date))
}

fn timestamp_date(timestamp: Timestamp) -> Result<Date, TemporalError> {
    timestamp.date().ok_or_else(|| out_of_range(SqlType::Date, timestamp))
}

// PostgreSQL: date2timestamp_opt_overflow: a date past the timestamp range compares greater than
// every finite timestamp and less than infinity, whatever the session time zone.
fn date_position(date: Date) -> Position {
    date.to_timestamp().map_or(Position::AboveFinite, Position::At)
}

fn local_position(
    instant: Timestamp,
    session: &SessionSettings,
) -> Result<Position, TemporalError> {
    shifted_position(instant, session.instant_to_local(instant))
}

// PostgreSQL: cross-type comparisons treat a time-zone shift that leaves the timestamp range as
// landing between the finite range and the infinity on that side, instead of raising an error.
fn shifted_position(
    origin: Timestamp,
    shifted: Result<Timestamp, TemporalError>,
) -> Result<Position, TemporalError> {
    match shifted {
        Ok(timestamp) => Ok(Position::At(timestamp)),
        Err(TemporalError::OutOfRange { .. }) if origin.micros() < 0 => Ok(Position::BelowFinite),
        Err(TemporalError::OutOfRange { .. }) => Ok(Position::AboveFinite),
        Err(
            err @ (TemporalError::InvalidSyntax { .. }
            | TemporalError::FieldOutOfRange { .. }
            | TemporalError::TimeZoneDisplacementOutOfRange { .. }
            | TemporalError::ClockDependent { .. }
            | TemporalError::NamedTimeZone { .. }
            | TemporalError::Interval(_)),
        ) => Err(err),
    }
}

fn timestamp_placement(position: Position, wrap: fn(Timestamp) -> TemporalValue) -> Placement {
    match position {
        Position::BelowFinite => {
            Placement::Between { below: wrap(Timestamp::NEG_INFINITY), above: wrap(Timestamp::MIN) }
        }
        Position::At(timestamp) => Placement::Exact(wrap(timestamp)),
        Position::AboveFinite => {
            Placement::Between { below: wrap(Timestamp::MAX), above: wrap(Timestamp::INFINITY) }
        }
    }
}

// PostgreSQL: A date compares with a timestamp as its midnight, so a timestamp lies exactly on the date
// containing it when it is that midnight, and strictly between that date and the next otherwise.
fn date_placement(local: Position) -> Result<Placement, TemporalError> {
    let floor = match local {
        Position::BelowFinite => Date::NEG_INFINITY,
        Position::At(timestamp) => timestamp_date(timestamp)?,
        Position::AboveFinite => timestamp_date(Timestamp::MAX)?,
    };
    if let Position::At(timestamp) = local
        && floor.to_timestamp() == Some(timestamp)
    {
        return Ok(Placement::Exact(TemporalValue::Date(floor)));
    }
    Ok(Placement::Between {
        below: TemporalValue::Date(floor),
        above: TemporalValue::Date(date_successor(floor)),
    })
}

fn date_successor(date: Date) -> Date {
    if date == Date::NEG_INFINITY {
        return Date::MIN;
    }
    date.checked_add_days(1).unwrap_or(Date::INFINITY)
}

#[cfg(test)]
mod tests {
    use super::{Placement, TemporalType, TemporalValue, rounding_precision};
    use crate::temporal::{SessionSettings, SessionTimeZone, TemporalError, UtcOffset};

    // PostgreSQL: reads a local time that a named zone skips or repeats as the later instant.
    const CASTS: &str = "
+05 | timestamp 2026-11-01 10:00:00 | timestamptz 2026-11-01 05:00:00+00
+05 | timestamp 2026-11-01 23:00:00.9 | date 2026-11-01
+05 | timestamptz 2026-11-01 22:00:00+00 | date 2026-11-02
+05 | timestamptz 2026-11-01 22:00:00+00 | timestamp 2026-11-02 03:00:00
America/New_York | timestamp 2026-03-08 02:00:00 | timestamptz 2026-03-08 07:00:00+00
America/New_York | timestamp 2026-11-01 01:00:00 | timestamptz 2026-11-01 06:00:00+00
America/Sao_Paulo | date 2018-11-04 | timestamptz 2018-11-04 03:00:00+00
America/Sao_Paulo | timestamptz 2018-11-04 02:00:00.999999+00 | date 2018-11-03
America/Sao_Paulo | timestamptz 2018-11-04 03:00:00+00 | timestamp 2018-11-04 01:00:00
+05 | timestamptz 294276-12-31 23:00:00+00 | date 294277-01-01
+05 | timestamptz 294276-12-31 23:59:59.999999+00 | date 294277-01-01
+05 | timestamptz 294276-12-31 18:00:00.999999+00 | date 294276-12-31
-05 | timestamptz 4714-11-24 05:00:00+00 BC | date 4714-11-24 BC
America/Sao_Paulo | timestamptz -infinity | timestamp -infinity
";

    // PostgreSQL: v16 returns 4714-11-23 BC for the last cast, a value below the date range that
    // DATE input rejects with "date out of range".
    const OUT_OF_RANGE_CASTS: &str = "
+00 | date 294277-01-01 | timestamp 294277-01-01
+05 | timestamp 4714-11-24 00:00:00 BC | timestamptz 4714-11-24 00:00:00 BC
+05 | timestamptz 294276-12-31 23:00:00+00 | timestamp 294276-12-31 23:00:00
-05 | timestamptz 4714-11-24 00:00:00+00 BC | date 4714-11-24 00:00:00+00 BC
";

    const PLACEMENTS: &str = "
America/Sao_Paulo | date infinity | timestamptz infinity
America/Sao_Paulo | timestamp -infinity | timestamptz -infinity
America/Sao_Paulo | timestamptz -infinity | date -infinity
America/Sao_Paulo | timestamptz infinity | timestamp infinity
+05 | date 2026-11-01 | timestamp 2026-11-01 00:00:00
+05 | date 2026-11-01 | timestamptz 2026-10-31 19:00:00+00
+05 | date 294277-01-01 | timestamp 294276-12-31 23:59:59.999999 .. timestamp infinity
+05 | date 294277-01-01 | timestamptz 294276-12-31 23:59:59.999999+00 .. timestamptz infinity
+05 | date 4714-11-24 BC | timestamptz -infinity .. timestamptz 4714-11-24 00:00:00+00 BC
+05 | timestamp 4714-11-24 00:00:00 BC | timestamptz -infinity .. timestamptz 4714-11-24 00:00:00+00 BC
+05 | date infinity | timestamptz infinity
+05 | timestamp 2026-11-01 12:00:00 | date 2026-11-01 .. date 2026-11-02
+05 | timestamp 2026-11-01 00:00:00 | date 2026-11-01
+05 | timestamptz 2026-11-01 19:00:00+00 | date 2026-11-02
+05 | timestamptz 2026-11-01 20:00:00+00 | date 2026-11-02 .. date 2026-11-03
+05 | timestamptz 2026-11-01 00:00:00+00 | timestamp 2026-11-01 05:00:00
+05 | timestamptz 294276-12-31 23:59:59.999999+00 | date 294276-12-31 .. date 294277-01-01
+05 | timestamptz 294276-12-31 23:59:59.999999+00 | timestamp 294276-12-31 23:59:59.999999 .. timestamp infinity
+05 | timestamptz -infinity | date -infinity
-05 | timestamptz 4714-11-24 00:00:00+00 BC | date -infinity .. date 4714-11-24 BC
-05 | timestamptz 4714-11-24 00:00:00+00 BC | timestamp -infinity .. timestamp 4714-11-24 00:00:00 BC
";

    const UTC: &str = "+00";

    fn rows(table: &str) -> impl Iterator<Item = (SessionSettings, TemporalValue, &str)> {
        table.lines().filter(|line| !line.is_empty()).map(|line| {
            let cells: Vec<&str> = line.split(" | ").collect();
            let [zone, typed, last] = cells.as_slice() else { panic!("three cells in {line}") };
            (session(zone), value(typed), *last)
        })
    }

    fn session(zone: &str) -> SessionSettings {
        let time_zone = match zone.parse::<i32>() {
            Ok(hours_east) => {
                SessionTimeZone::Fixed(UtcOffset::from_seconds_east(hours_east * 3600))
            }
            Err(_) => SessionTimeZone::Named(zone.into()),
        };
        SessionSettings { time_zone, ..SessionSettings::default() }
    }

    fn temporal_type(name: &str) -> TemporalType {
        match name {
            "date" => TemporalType::Date,
            "timestamp" => TemporalType::Timestamp,
            "timestamptz" => TemporalType::TimestampTz,
            other => panic!("unknown temporal type {other}"),
        }
    }

    fn value(typed: &str) -> TemporalValue {
        let (ty, text) = typed.split_once(' ').expect("a type and a value");
        TemporalValue::parse(temporal_type(ty), text, &session(UTC)).expect("valid value")
    }

    fn placement(text: &str) -> Placement {
        match text.split_once(" .. ") {
            Some((below, above)) => Placement::Between { below: value(below), above: value(above) },
            None => Placement::Exact(value(text)),
        }
    }

    #[test]
    fn casts_between_temporal_types_through_the_session_zone() {
        // PostgreSQL: casts to the value that an exact cross-type placement compares equal to.
        let exact_placements = rows(PLACEMENTS).filter(|(.., placed)| !placed.contains(" .. "));
        for (session, source, expected) in rows(CASTS).chain(exact_placements) {
            let expected = value(expected);
            let cast = source.cast(expected.ty(), &session);
            assert_eq!(cast, Ok(expected), "{source:?} as {expected:?}");
        }
    }

    #[test]
    fn casts_past_the_timestamp_or_date_range_fail() {
        for (session, source, expected_error) in rows(OUT_OF_RANGE_CASTS) {
            let (target, input) = expected_error.split_once(' ').expect("a type and an input");
            let target = temporal_type(target);
            let error = TemporalError::OutOfRange { ty: target.sql_type(), input: input.into() };
            assert_eq!(source.cast(target, &session), Err(error), "{source:?} as {target:?}");
        }
    }

    #[test]
    fn places_values_among_the_values_of_another_type_like_postgres_comparisons() {
        for (session, source, expected) in rows(PLACEMENTS) {
            let expected = placement(expected);
            let (Placement::Exact(target) | Placement::Between { below: target, .. }) = expected;
            let placed = source.place_in(target.ty(), &session);
            assert_eq!(placed, Ok(expected), "{source:?} in {target:?}");
        }
    }

    #[test]
    fn rounds_timestamps_like_postgres_typmod_and_caps_precision_at_six() {
        let roundings = [
            ("timestamp 2026-11-01 00:00:00.25", 1, "timestamp 2026-11-01 00:00:00.3"),
            ("timestamp 1999-12-31 23:59:59.5", 0, "timestamp 1999-12-31 23:59:59"),
        ];
        for (timestamp, digits, expected) in roundings {
            assert_eq!(value(timestamp).round_to_precision(digits), Ok(value(expected)));
        }
        let precision_cases = [(None, None), (Some(3), Some(3)), (Some(6), None), (Some(7), None)];
        for (precision, expected) in precision_cases {
            assert_eq!(rounding_precision(precision), expected, "precision {precision:?}");
        }
    }
}
