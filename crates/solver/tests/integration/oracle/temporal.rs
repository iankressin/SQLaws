use duckdb::core::LogicalTypeId;
use duckdb::types::{TimeUnit, Value};
use sqlws_ir::{CellValue, Date, SqlType, Timestamp};
use sqlws_solver::InputDomain;

use super::error::OracleError;
use super::numeric::{BOUNDED_NUMERIC_PRECISION, UNCONSTRAINED_NUMERIC_SCALE};

const UNIX_EPOCH_DAYS_BEFORE_2000: i64 = 10_957;
const UNIX_EPOCH_MICROS_BEFORE_2000: i64 = 946_684_800_000_000;
const DUCKDB_DATE_INFINITY: i32 = i32::MAX;
const DUCKDB_DATE_NEG_INFINITY: i32 = -i32::MAX;
const DUCKDB_TIMESTAMP_INFINITY: i64 = i64::MAX;
const DUCKDB_TIMESTAMP_NEG_INFINITY: i64 = -i64::MAX;

// DuckDB stores TIMESTAMP and TIMESTAMPTZ as microseconds since 1970-01-01 and reserves i64::MAX
// for 'infinity', so its largest finite value is 294247-01-10 04:00:54.775806, short of
// PostgreSQL's 294276-12-31 23:59:59.999999; its minimum and its DATE range cover PostgreSQL's.
pub(crate) fn duckdb_max_timestamp() -> Timestamp {
    let unix_micros = DUCKDB_TIMESTAMP_INFINITY - 1;
    Timestamp::from_micros(unix_micros - UNIX_EPOCH_MICROS_BEFORE_2000)
        .expect("DuckDB's largest finite timestamp lies inside PostgreSQL's range")
}

pub(crate) fn duckdb_input_domain() -> InputDomain {
    InputDomain::with_finite_timestamp_range(Timestamp::MIN, duckdb_max_timestamp())
        .and_then(|domain| {
            domain.with_bounded_numeric(
                BOUNDED_NUMERIC_PRECISION,
                u16::from(UNCONSTRAINED_NUMERIC_SCALE),
            )
        })
        .expect(
            "DuckDB represents every finite timestamp from PostgreSQL's minimum to its own maximum \
             and every bounded decimal",
        )
}

pub(super) fn date_value(date: Date) -> Option<Value> {
    let days = match date {
        Date::NEG_INFINITY => DUCKDB_DATE_NEG_INFINITY,
        Date::INFINITY => DUCKDB_DATE_INFINITY,
        finite => i32::try_from(i64::from(finite.days()) + UNIX_EPOCH_DAYS_BEFORE_2000)
            .ok()
            .filter(|days| DUCKDB_DATE_NEG_INFINITY < *days && *days < DUCKDB_DATE_INFINITY)?,
    };
    Some(Value::Date32(days))
}

pub(super) fn timestamp_value(timestamp: Timestamp) -> Option<Value> {
    let micros = match timestamp {
        Timestamp::NEG_INFINITY => DUCKDB_TIMESTAMP_NEG_INFINITY,
        Timestamp::INFINITY => DUCKDB_TIMESTAMP_INFINITY,
        finite => finite.micros().checked_add(UNIX_EPOCH_MICROS_BEFORE_2000).filter(|micros| {
            DUCKDB_TIMESTAMP_NEG_INFINITY < *micros && *micros < DUCKDB_TIMESTAMP_INFINITY
        })?,
    };
    Some(Value::Timestamp(TimeUnit::Microsecond, micros))
}

pub(super) fn date_cell(days: i32) -> Result<CellValue, OracleError> {
    let date = match days {
        DUCKDB_DATE_NEG_INFINITY => Some(Date::NEG_INFINITY),
        DUCKDB_DATE_INFINITY => Some(Date::INFINITY),
        finite => i32::try_from(i64::from(finite) - UNIX_EPOCH_DAYS_BEFORE_2000)
            .ok()
            .and_then(Date::from_days)
            .filter(|date| date.is_finite()),
    };
    let outside = || OracleError::OutsidePostgresDomain { ty: SqlType::Date, raw: days.into() };
    date.map(CellValue::Date).ok_or_else(outside)
}

pub(super) fn timestamp_cell(
    unit: TimeUnit,
    micros: i64,
    column_type: LogicalTypeId,
) -> Result<CellValue, OracleError> {
    let (ty, wrap): (SqlType, fn(Timestamp) -> CellValue) =
        if column_type == LogicalTypeId::Timestamp {
            (SqlType::Timestamp, CellValue::Timestamp)
        } else if column_type == LogicalTypeId::TimestampTZ {
            (SqlType::TimestampTz, CellValue::TimestampTz)
        } else {
            let column = format!("timestamp value in a {column_type:?} column");
            return Err(OracleError::UnsupportedDuckDbValue(column));
        };
    if !matches!(unit, TimeUnit::Microsecond) {
        return Err(OracleError::UnsupportedDuckDbValue(format!("{ty} in {unit:?}")));
    }
    let timestamp = match micros {
        DUCKDB_TIMESTAMP_NEG_INFINITY => Some(Timestamp::NEG_INFINITY),
        DUCKDB_TIMESTAMP_INFINITY => Some(Timestamp::INFINITY),
        finite => finite
            .checked_sub(UNIX_EPOCH_MICROS_BEFORE_2000)
            .and_then(Timestamp::from_micros)
            .filter(|timestamp| timestamp.is_finite()),
    };
    timestamp.map(wrap).ok_or(OracleError::OutsidePostgresDomain { ty, raw: micros })
}
