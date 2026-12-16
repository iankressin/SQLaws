use super::*;
use crate::fuzz::temporal_pool::{date_pool, timestamp_pool};
use crate::oracle::{
    DuckDbSession, OracleError, assert_bag_eq, duckdb_input_domain, duckdb_max_timestamp,
};

const SELECT_ALL: &str = "SELECT * FROM t";

enum Rejection {
    OutsidePostgres(SqlType),
    ByDuckDb,
}

fn temporal_row(date: Date, timestamp: Timestamp) -> Row {
    row([CellValue::Date(date), CellValue::Timestamp(timestamp), CellValue::TimestampTz(timestamp)])
}

fn temporal_table(rows: Vec<Row>) -> TableInstance {
    table_rows(&["d", "ts", "tz"], rows)
}

fn pool_rows() -> Vec<Row> {
    let mut rows: Vec<Row> =
        date_pool().into_iter().zip(timestamp_pool()).map(|(d, ts)| temporal_row(d, ts)).collect();
    rows.push(row([NULL, NULL, NULL]));
    rows.push(temporal_row(Date::INFINITY, Timestamp::NEG_INFINITY));
    rows.push(temporal_row(Date::INFINITY, Timestamp::NEG_INFINITY));
    rows
}

fn load(
    session: &mut DuckDbSession,
    sql: &str,
    rows: Vec<Row>,
) -> Result<TableInstance, OracleError> {
    let catalog = tables(&[("t", "d date, ts timestamp, tz timestamptz")]);
    session.execute_one(sql, &catalog, &inputs([("t", temporal_table(rows))]))
}

fn open_session() -> DuckDbSession {
    DuckDbSession::open().expect("DuckDB session must initialize")
}

#[test]
fn duckdb_round_trips_temporal_cells_with_infinities_nulls_duplicates_extremes_and_empty_tables() {
    let mut session = open_session();
    let max = duckdb_max_timestamp();
    for rows in [
        pool_rows(),
        Vec::new(),
        vec![temporal_row(Date::MIN, Timestamp::MIN), temporal_row(Date::MAX, Timestamp::MIN)],
        vec![temporal_row(Date::MAX, max)],
    ] {
        let actual = load(&mut session, SELECT_ALL, rows.clone());
        let actual =
            actual.unwrap_or_else(|err| panic!("{rows:?} must load as parameters: {err:?}"));
        assert_eq!(assert_bag_eq(&temporal_table(rows), &actual), Ok(()));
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
    let actual = load(&mut session, sql, pool_rows()).expect("infinity comparisons must run");
    let finite = |cell: &CellValue| {
        matches!(cell, CellValue::Date(date) if date.is_finite())
            || matches!(cell, CellValue::Timestamp(ts) | CellValue::TimestampTz(ts) if ts.is_finite())
    };
    let finite_rows = pool_rows().into_iter().filter(|row| row.cells.iter().all(finite)).collect();
    assert_eq!(assert_bag_eq(&temporal_table(finite_rows), &actual), Ok(()));
}

#[test]
fn duckdb_reads_utc_timestamptz_text_and_postgresql_extremes_and_its_own_max() {
    let mut session = open_session();
    let max = duckdb_max_timestamp();
    let utc_midnight = CellValue::TimestampTz(midnight(2026, 11, 1));
    let cases = [
        (
            concat!(
                "SELECT TIMESTAMPTZ '2026-11-01 00:00:00' AS no_offset, ",
                "CAST(TIMESTAMP '2026-11-01 00:00:00' AS TIMESTAMPTZ) AS cast_from_timestamp, ",
                "TIMESTAMPTZ '2026-11-01 03:00:00+03' AS east_offset",
            ),
            vec![utc_midnight.clone(), utc_midnight.clone(), utc_midnight],
        ),
        (
            concat!(
                "SELECT DATE '4714-11-24 (BC)' AS d_min, DATE '5874897-12-31' AS d_max, ",
                "TIMESTAMP '4714-11-24 (BC) 00:00:00' AS ts_min, ",
                "TIMESTAMPTZ '4714-11-24 (BC) 00:00:00+00' AS tz_min",
            ),
            vec![
                CellValue::Date(Date::MIN),
                CellValue::Date(Date::MAX),
                CellValue::Timestamp(Timestamp::MIN),
                CellValue::TimestampTz(Timestamp::MIN),
            ],
        ),
        (
            concat!(
                "SELECT TIMESTAMP '294247-01-10 04:00:54.775806' AS ts, ",
                "TIMESTAMPTZ '294247-01-10 04:00:54.775806+00' AS tz",
            ),
            vec![CellValue::Timestamp(max), CellValue::TimestampTz(max)],
        ),
    ];
    for (sql, cells) in cases {
        let actual = session.query_current(sql).unwrap_or_else(|err| panic!("{sql}: {err:?}"));
        assert_eq!(actual.rows, vec![Row { cells }], "{sql}");
    }
}

#[test]
fn duckdb_rejects_temporal_text_outside_postgresql_or_its_own_range() {
    let mut session = open_session();
    for (sql, expected) in [
        ("SELECT DATE '4714-11-23 (BC)' AS v", Rejection::OutsidePostgres(SqlType::Date)),
        ("SELECT DATE '5874898-01-01' AS v", Rejection::OutsidePostgres(SqlType::Date)),
        (
            "SELECT TIMESTAMP '4714-11-23 (BC) 23:59:59.999999' AS v",
            Rejection::OutsidePostgres(SqlType::Timestamp),
        ),
        (
            "SELECT TIMESTAMPTZ '5000-01-01 (BC) 00:00:00+00' AS v",
            Rejection::OutsidePostgres(SqlType::TimestampTz),
        ),
        ("SELECT TIMESTAMP '294247-01-10 04:00:54.775807' AS v", Rejection::ByDuckDb),
        ("SELECT TIMESTAMPTZ '294247-01-10 04:00:54.775807+00' AS v", Rejection::ByDuckDb),
    ] {
        let result = session.query_current(sql);
        let rejected = match expected {
            Rejection::OutsidePostgres(expected_ty) => matches!(
                result,
                Err(OracleError::OutsidePostgresDomain { ty, .. }) if ty == expected_ty
            ),
            Rejection::ByDuckDb => matches!(result, Err(OracleError::DuckDb(_))),
        };
        assert!(rejected, "{sql}: {result:?}");
    }
}

#[test]
fn duckdb_max_timestamp_bounds_the_input_domain_and_later_cells_are_unrepresentable() {
    let max = duckdb_max_timestamp();
    let clock = CivilTime { hour: 4, minute: 0, second: 54, microsecond: 775_806 };
    assert_eq!(Timestamp::from_civil(CivilDate::new(294_247, 1, 10), clock), Some(max));
    assert!(max < Timestamp::MAX, "DuckDB's maximum lies inside PostgreSQL's finite range");
    assert_eq!(duckdb_input_domain().finite_timestamp_max(), max);
    assert_eq!(duckdb_input_domain().finite_timestamp_min(), Timestamp::MIN);

    let mut session = open_session();
    let beyond = max.checked_add_micros(1).expect("a PostgreSQL value");
    for (index, value) in [
        (1, CellValue::Timestamp(Timestamp::MAX)),
        (2, CellValue::TimestampTz(beyond)),
        (1, CellValue::Timestamp(beyond)),
    ] {
        let mut cells = [NULL, NULL, NULL];
        cells[index] = value.clone();
        let result = load(&mut session, SELECT_ALL, vec![row(cells)]);
        assert_eq!(result, Err(OracleError::UnrepresentableInDuckDb { value }));
    }
}
