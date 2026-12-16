use super::*;
use crate::fuzz::temporal_pool::{date_pool, timestamp_pool};

const SELECT_ALL: &str = "SELECT * FROM t";

fn temporal_row((date, timestamp): (Date, Timestamp)) -> Row {
    row([CellValue::Date(date), CellValue::Timestamp(timestamp), CellValue::TimestampTz(timestamp)])
}

fn temporal_table(rows: Vec<Row>) -> TableInstance {
    table_rows(&["d", "ts", "tz"], rows)
}

fn pool_rows() -> Vec<Row> {
    let infinite = temporal_row((Date::INFINITY, Timestamp::NEG_INFINITY));
    let extra_rows = [row([NULL, NULL, NULL]), infinite.clone(), infinite];
    date_pool().into_iter().zip(timestamp_pool()).map(temporal_row).chain(extra_rows).collect()
}

fn load(db: &mut DuckDbSession, sql: &str, rows: Vec<Row>) -> Result<TableInstance, OracleError> {
    let catalog = tables(&[("t", "d date, ts timestamp, tz timestamptz")]);
    db.execute_one(sql, &catalog, &inputs([("t", temporal_table(rows))]))
}

#[test]
fn duckdb_round_trips_temporal_cells_and_orders_both_infinities_around_finite_values() {
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let finite = |(date, timestamp): &(Date, Timestamp)| date.is_finite() && timestamp.is_finite();
    let pool = date_pool().into_iter().zip(timestamp_pool());
    let finite_rows = pool.filter(finite).map(temporal_row).collect();
    let between_infinities = concat!(
        "SELECT * FROM t WHERE d > DATE '-infinity' AND d < DATE 'infinity' ",
        "AND ts > TIMESTAMP '-infinity' AND ts < TIMESTAMP 'infinity' ",
        "AND tz > TIMESTAMPTZ '-infinity' AND tz < TIMESTAMPTZ 'infinity'",
    );
    let round_trip = |rows: Vec<Row>| (SELECT_ALL, rows.clone(), rows);
    let extremes = [(Date::MIN, Timestamp::MIN), (Date::MAX, Timestamp::MIN)].map(temporal_row);
    for (sql, rows, expected) in [
        round_trip(pool_rows()),
        round_trip(Vec::new()),
        round_trip(extremes.to_vec()),
        round_trip(vec![temporal_row((Date::MAX, duckdb_max_timestamp()))]),
        (between_infinities, pool_rows(), finite_rows),
    ] {
        let actual = load(&mut session, sql, rows.clone());
        let actual = actual.unwrap_or_else(|err| panic!("{sql} must load {rows:?}: {err:?}"));
        assert_eq!(assert_bag_eq(&temporal_table(expected), &actual), Ok(()), "{sql}");
    }
}

#[test]
fn duckdb_reads_utc_timestamptz_and_temporal_extremes_and_rejects_text_beyond_either_range() {
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let max = duckdb_max_timestamp();
    let utc_midnight = CellValue::TimestampTz(midnight(2026, 11, 1));
    for (literal, expected) in [
        ("TIMESTAMPTZ '2026-11-01 00:00:00'", utc_midnight.clone()),
        ("CAST(TIMESTAMP '2026-11-01 00:00:00' AS TIMESTAMPTZ)", utc_midnight.clone()),
        ("TIMESTAMPTZ '2026-11-01 03:00:00+03'", utc_midnight),
        ("DATE '4714-11-24 (BC)'", CellValue::Date(Date::MIN)),
        ("DATE '5874897-12-31'", CellValue::Date(Date::MAX)),
        ("TIMESTAMP '4714-11-24 (BC) 00:00:00'", CellValue::Timestamp(Timestamp::MIN)),
        ("TIMESTAMPTZ '4714-11-24 (BC) 00:00:00+00'", CellValue::TimestampTz(Timestamp::MIN)),
        ("TIMESTAMP '294247-01-10 04:00:54.775806'", CellValue::Timestamp(max)),
        ("TIMESTAMPTZ '294247-01-10 04:00:54.775806+00'", CellValue::TimestampTz(max)),
    ] {
        let sql = format!("SELECT {literal} AS v");
        let actual = session.query_current(&sql).unwrap_or_else(|err| panic!("{sql}: {err:?}"));
        assert_eq!(actual.rows, vec![row([expected])], "{sql}");
    }
    for (sql, expected_ty) in [
        ("SELECT DATE '4714-11-23 (BC)' AS v", SqlType::Date),
        ("SELECT DATE '5874898-01-01' AS v", SqlType::Date),
        ("SELECT TIMESTAMP '4714-11-23 (BC) 23:59:59.999999' AS v", SqlType::Timestamp),
        ("SELECT TIMESTAMPTZ '5000-01-01 (BC) 00:00:00+00' AS v", SqlType::TimestampTz),
    ] {
        let result = session.query_current(sql);
        let outside = matches!(result, Err(OracleError::OutsidePostgresDomain { ty, .. }) if ty == expected_ty);
        assert!(outside, "{sql}: {result:?}");
    }
    for sql in [
        "SELECT TIMESTAMP '294247-01-10 04:00:54.775807' AS v",
        "SELECT TIMESTAMPTZ '294247-01-10 04:00:54.775807+00' AS v",
    ] {
        let rejected = session.query_current(sql);
        assert!(matches!(rejected, Err(OracleError::DuckDb(_))), "{sql}: {rejected:?}");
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

    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let beyond = max.checked_add_micros(1).expect("a PostgreSQL value");
    for (index, value) in [
        (1, CellValue::Timestamp(Timestamp::MAX)),
        (2, CellValue::TimestampTz(beyond)),
        (1, CellValue::Timestamp(beyond)),
    ] {
        let result = load(&mut session, SELECT_ALL, vec![row_with(3, index, value.clone())]);
        assert_eq!(result, Err(OracleError::UnrepresentableInDuckDb { value }));
    }
}
