use sqlws_ir::{
    Catalog, CellValue, CivilDate, CivilTime, Date, Row, SqlType, TableInstance, Timestamp,
};

use super::{Inputs, NULL};
use crate::fuzz::temporal_pool::{date_pool, timestamp_pool};
use crate::oracle::{
    DuckDbSession, OracleError, assert_bag_eq, duckdb_input_domain, duckdb_max_timestamp,
};
use crate::support::dsl::{catalog, inputs, null_col, row, table_rows, table_schema};

const COLUMNS: [&str; 3] = ["d", "ts", "tz"];
const SELECT_ALL: &str = "SELECT * FROM t";

fn temporal_catalog() -> Catalog {
    catalog(vec![table_schema(
        "t",
        vec![
            null_col("d", SqlType::Date),
            null_col("ts", SqlType::Timestamp),
            null_col("tz", SqlType::TimestampTz),
        ],
    )])
}

fn temporal_row(date: Date, timestamp: Timestamp) -> Row {
    row([CellValue::Date(date), CellValue::Timestamp(timestamp), CellValue::TimestampTz(timestamp)])
}

fn temporal_table(rows: Vec<Row>) -> TableInstance {
    table_rows(&COLUMNS, rows)
}

fn t_rows(rows: Vec<Row>) -> Inputs {
    inputs([("t", temporal_table(rows))])
}

fn pool_table() -> TableInstance {
    let mut rows: Vec<Row> =
        date_pool().into_iter().zip(timestamp_pool()).map(|(d, ts)| temporal_row(d, ts)).collect();
    rows.push(row([NULL, NULL, NULL]));
    rows.push(temporal_row(Date::INFINITY, Timestamp::NEG_INFINITY));
    rows.push(temporal_row(Date::INFINITY, Timestamp::NEG_INFINITY));
    temporal_table(rows)
}

fn open_session() -> DuckDbSession {
    DuckDbSession::open().expect("DuckDB session must initialize")
}

fn assert_outside_postgres(session: &mut DuckDbSession, sql: &str, expected_ty: SqlType) {
    let result = session.query_current(sql);
    assert!(
        matches!(result, Err(OracleError::OutsidePostgresDomain { ty, .. }) if ty == expected_ty),
        "{sql}: expected OutsidePostgresDomain for {expected_ty}, got {result:?}",
    );
}

#[test]
fn duckdb_round_trips_temporal_cells_with_infinities_nulls_duplicates_and_empty_tables() {
    let mut session = open_session();
    for table in [pool_table(), temporal_table(Vec::new())] {
        let dataset = inputs([("t", table.clone())]);
        let actual = session.execute_one(SELECT_ALL, &temporal_catalog(), &dataset);
        let actual = actual.expect("temporal values must load and read back");
        assert_eq!(assert_bag_eq(&table, &actual), Ok(()));
    }
}

#[test]
fn duckdb_orders_both_infinities_around_every_finite_pool_value() {
    let mut session = open_session();
    let sql = concat!(
        "SELECT * FROM t WHERE d > DATE '-infinity' AND d < DATE 'infinity' ",
        "AND ts > TIMESTAMP '-infinity' AND ts < TIMESTAMP 'infinity' ",
        "AND tz > TIMESTAMPTZ '-infinity' AND tz < TIMESTAMPTZ 'infinity'",
    );
    let actual = session
        .execute_one(sql, &temporal_catalog(), &inputs([("t", pool_table())]))
        .expect("infinity comparisons must run");
    let finite_rows = pool_table()
        .rows
        .into_iter()
        .filter(|candidate| candidate.cells.iter().all(is_finite_temporal))
        .collect();
    assert_eq!(assert_bag_eq(&temporal_table(finite_rows), &actual), Ok(()));
}

fn is_finite_temporal(cell: &CellValue) -> bool {
    match cell {
        CellValue::Date(date) => date.is_finite(),
        CellValue::Timestamp(timestamp) | CellValue::TimestampTz(timestamp) => {
            timestamp.is_finite()
        }
        CellValue::Null
        | CellValue::Int(_)
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Numeric(_)
        | CellValue::Opaque(_) => false,
    }
}

#[test]
fn session_reads_timestamptz_text_without_an_offset_as_utc() {
    let mut session = open_session();
    let actual = session
        .query_current(concat!(
            "SELECT TIMESTAMPTZ '2026-11-01 00:00:00' AS no_offset, ",
            "CAST(TIMESTAMP '2026-11-01 00:00:00' AS TIMESTAMPTZ) AS cast_from_timestamp, ",
            "TIMESTAMPTZ '2026-11-01 03:00:00+03' AS east_offset",
        ))
        .expect("timestamptz literals must parse");
    let midnight = Timestamp::from_civil(CivilDate::new(2026, 11, 1), CivilTime::default())
        .expect("valid timestamp");
    let utc_midnight = CellValue::TimestampTz(midnight);
    assert_eq!(actual.rows, vec![row([utc_midnight.clone(), utc_midnight.clone(), utc_midnight])]);
}

#[test]
fn oracle_fails_loudly_on_values_only_one_side_can_represent() {
    let mut session = open_session();
    let beyond_duckdb = duckdb_max_timestamp().checked_add_micros(1).expect("PostgreSQL value");
    for (cells, value) in [
        ([NULL, CellValue::Timestamp(Timestamp::MAX), NULL], CellValue::Timestamp(Timestamp::MAX)),
        (
            [NULL, NULL, CellValue::TimestampTz(beyond_duckdb)],
            CellValue::TimestampTz(beyond_duckdb),
        ),
    ] {
        let result =
            session.execute_one(SELECT_ALL, &temporal_catalog(), &t_rows(vec![row(cells)]));
        assert_eq!(result, Err(OracleError::UnrepresentableInDuckDb { value }));
    }
    for (sql, expected_ty) in [
        ("SELECT DATE '4714-11-23 (BC)' AS v", SqlType::Date),
        ("SELECT TIMESTAMP '4714-11-23 (BC) 23:59:59.999999' AS v", SqlType::Timestamp),
        ("SELECT TIMESTAMPTZ '5000-01-01 (BC) 00:00:00+00' AS v", SqlType::TimestampTz),
    ] {
        assert_outside_postgres(&mut session, sql, expected_ty);
    }
}

#[test]
fn duckdb_accepts_its_derived_max_timestamp_and_rejects_one_microsecond_later() {
    let max = duckdb_max_timestamp();
    let clock = CivilTime { hour: 4, minute: 0, second: 54, microsecond: 775_806 };
    assert_eq!(Timestamp::from_civil(CivilDate::new(294_247, 1, 10), clock), Some(max));
    assert!(max < Timestamp::MAX, "DuckDB's maximum lies inside PostgreSQL's finite range");
    assert_eq!(duckdb_input_domain().finite_timestamp_max(), max);
    assert_eq!(duckdb_input_domain().finite_timestamp_min(), Timestamp::MIN);

    let mut session = open_session();
    let accepted = session
        .query_current(concat!(
            "SELECT TIMESTAMP '294247-01-10 04:00:54.775806' AS ts, ",
            "TIMESTAMPTZ '294247-01-10 04:00:54.775806+00' AS tz",
        ))
        .expect("DuckDB parses its maximum timestamp");
    assert_eq!(accepted.rows, vec![row([CellValue::Timestamp(max), CellValue::TimestampTz(max)])]);
    for sql in [
        "SELECT TIMESTAMP '294247-01-10 04:00:54.775807' AS v",
        "SELECT TIMESTAMPTZ '294247-01-10 04:00:54.775807+00' AS v",
    ] {
        let rejected = session.query_current(sql);
        assert!(matches!(rejected, Err(OracleError::DuckDb(_))), "{sql}: {rejected:?}");
    }

    let at_max = temporal_row(Date::MAX, max);
    let loaded = session
        .execute_one(SELECT_ALL, &temporal_catalog(), &t_rows(vec![at_max.clone()]))
        .expect("the bound loads as a query parameter");
    assert_eq!(loaded.rows, vec![at_max]);
    let beyond = CellValue::Timestamp(max.checked_add_micros(1).expect("a PostgreSQL value"));
    let over = t_rows(vec![row([NULL, beyond.clone(), NULL])]);
    let result = session.execute_one(SELECT_ALL, &temporal_catalog(), &over);
    assert_eq!(result, Err(OracleError::UnrepresentableInDuckDb { value: beyond }));
}

#[test]
fn duckdb_timestamp_minimum_and_date_range_cover_postgresql_so_need_no_narrowing() {
    let mut session = open_session();
    let extremes = session
        .query_current(concat!(
            "SELECT DATE '4714-11-24 (BC)' AS d_min, DATE '5874897-12-31' AS d_max, ",
            "TIMESTAMP '4714-11-24 (BC) 00:00:00' AS ts_min, ",
            "TIMESTAMPTZ '4714-11-24 (BC) 00:00:00+00' AS tz_min",
        ))
        .expect("DuckDB parses PostgreSQL's extreme values");
    let expected = row([
        CellValue::Date(Date::MIN),
        CellValue::Date(Date::MAX),
        CellValue::Timestamp(Timestamp::MIN),
        CellValue::TimestampTz(Timestamp::MIN),
    ]);
    assert_eq!(extremes.rows, vec![expected]);
    assert_outside_postgres(&mut session, "SELECT DATE '4714-11-23 (BC)' AS v", SqlType::Date);
    assert_outside_postgres(&mut session, "SELECT DATE '5874898-01-01' AS v", SqlType::Date);

    let extreme_rows =
        vec![temporal_row(Date::MIN, Timestamp::MIN), temporal_row(Date::MAX, Timestamp::MIN)];
    let loaded = session
        .execute_one(SELECT_ALL, &temporal_catalog(), &t_rows(extreme_rows.clone()))
        .expect("PostgreSQL's extreme dates load as query parameters");
    assert_eq!(assert_bag_eq(&temporal_table(extreme_rows), &loaded), Ok(()));
}
