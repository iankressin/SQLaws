use std::collections::BTreeSet;

use sqlws_ir::{Catalog, CellValue, Counterexample, Date, SqlType, Timestamp};

use crate::support::assert::verifier;
use crate::support::dsl::{
    agg_count_star, agg_sum, aggregate, and, column, column_cells, date_lit, gt, gte, input_table,
    lt, lte, midnight, not_null_col, not_null_law, preserves_sum_law, project_columns, scan,
    scan_where, table_catalog, tables, timestamp_lit, timestamptz_lit, ucol, unique_law, uref,
};

fn events_catalog(at_type: SqlType, at_nullable: bool) -> Catalog {
    let seen_at = column("seen_at", at_type, at_nullable);
    table_catalog("events", vec![not_null_col("id", SqlType::Int), seen_at])
}

fn days_catalog() -> Catalog {
    tables(&[("days", "id int not null, d date not null")])
}

fn timestamp_of(value: &CellValue) -> Timestamp {
    let CellValue::Timestamp(at) = value else { panic!("expected a timestamp, got {value:?}") };
    *at
}

fn date_of(value: &CellValue) -> Date {
    let CellValue::Date(date) = value else { panic!("expected a date, got {value:?}") };
    *date
}

#[test]
fn timestamptz_filter_proves_not_null_because_null_comparisons_are_unknown() {
    let events = verifier(events_catalog(SqlType::TimestampTz, true), 3);
    let law = not_null_law("seen_at");
    let since = gte(ucol("seen_at"), timestamptz_lit(midnight(2026, 11, 1)));
    events.proves(&project_columns(scan_where("events", since), &["seen_at"]), &law);

    let unfiltered = project_columns(scan("events", None), &["seen_at"]);
    let cx = events.violates(&unfiltered, &law, "SELECT seen_at FROM events");
    assert!(cx.output.rows.iter().any(|row| row.cells == [CellValue::Null]));
}

#[test]
fn timestamp_range_filter_violates_unique_with_duplicate_rows_inside_the_range() {
    let (from, until) = (midnight(2026, 11, 1), midnight(2026, 11, 8));
    let in_range =
        and(gte(ucol("seen_at"), timestamp_lit(from)), lt(ucol("seen_at"), timestamp_lit(until)));
    let plan = project_columns(scan_where("events", in_range), &["seen_at"]);
    let events = verifier(events_catalog(SqlType::Timestamp, false), 3);
    let sql = concat!(
        "SELECT seen_at FROM events ",
        "WHERE seen_at >= TIMESTAMP '2026-11-01 00:00:00' AND seen_at < TIMESTAMP '2026-11-08 00:00:00'",
    );
    let cx = events.violates(&plan, &unique_law(&["seen_at"], false), sql);

    let output_instants: Vec<Timestamp> =
        column_cells(&cx.output, "seen_at").iter().map(timestamp_of).collect();
    assert!(output_instants.len() >= 2, "a duplicate needs two output rows: {cx:?}");
    assert!(output_instants.iter().all(|at| from <= *at && *at < until), "{cx:?}");
    let distinct_instants: BTreeSet<&Timestamp> = output_instants.iter().collect();
    assert!(distinct_instants.len() < output_instants.len(), "duplicate rows survive: {cx:?}");
}

#[test]
fn no_date_or_timestamptz_sorts_beyond_the_infinities() {
    let days = verifier(days_catalog(), 3);
    let unique_id = unique_law(&["id"], false);
    let beyond_dates =
        [lt(ucol("d"), date_lit(Date::NEG_INFINITY)), gt(ucol("d"), date_lit(Date::INFINITY))];
    for predicate in beyond_dates {
        days.proves(&project_columns(scan_where("days", predicate), &["id"]), &unique_id);
    }
    let between_infinities =
        and(gte(ucol("d"), date_lit(Date::NEG_INFINITY)), lte(ucol("d"), date_lit(Date::INFINITY)));
    let keeps_every_row = project_columns(scan_where("days", between_infinities), &["id"]);
    days.proves(&keeps_every_row, &preserves_sum_law("days", "id", "id"));

    let beyond_timestamptz = gt(ucol("seen_at"), timestamptz_lit(Timestamp::INFINITY));
    let events = verifier(events_catalog(SqlType::TimestampTz, false), 3);
    events.proves(&project_columns(scan_where("events", beyond_timestamptz), &["id"]), &unique_id);
}

#[test]
fn strict_infinity_bounds_drop_exactly_the_infinite_dates() {
    let strictly_finite =
        and(gt(ucol("d"), date_lit(Date::NEG_INFINITY)), lt(ucol("d"), date_lit(Date::INFINITY)));
    let plan = project_columns(scan_where("days", strictly_finite), &["id", "d"]);
    let law = preserves_sum_law("days", "id", "id");
    let sql = "SELECT id, d FROM days WHERE d > DATE '-infinity' AND d < DATE 'infinity'";
    let cx = verifier(days_catalog(), 3).violates(&plan, &law, sql);

    let dropped = dropped_dates(&cx);
    assert!(!dropped.is_empty(), "a violation must drop a row: {cx:?}");
    assert!(dropped.iter().all(|date| !date.is_finite()), "only infinities are dropped: {cx:?}");
    let kept: Vec<Date> = column_cells(&cx.output, "d").iter().map(date_of).collect();
    assert!(kept.iter().all(|date| date.is_finite() && Date::MIN <= *date && *date <= Date::MAX));
}

fn dropped_dates(cx: &Counterexample) -> Vec<Date> {
    let days = input_table(cx, "days");
    let all_dates: Vec<Date> = column_cells(days, "d").iter().map(date_of).collect();
    let dropped = days.rows.iter().zip(all_dates).filter(|(row, _)| !cx.output.rows.contains(row));
    dropped.map(|(_, date)| date).collect()
}

#[test]
fn sum_over_an_unsatisfiable_date_filter_is_null_even_for_empty_tables() {
    let empty_filter = scan_where("days", gt(ucol("d"), date_lit(Date::INFINITY)));
    let totals = vec![agg_sum(uref("id"), "total"), agg_count_star("n")];
    let plan = aggregate(empty_filter, Vec::new(), totals);
    let sql = "SELECT CAST(SUM(id) AS HUGEINT) AS total, COUNT(*) AS n FROM days WHERE d > DATE 'infinity'";
    let cx = verifier(days_catalog(), 2).violates(&plan, &not_null_law("total"), sql);
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cx.output.rows[0].cells, [CellValue::Null, CellValue::Int(0)]);
}

#[test]
fn grouping_by_a_nullable_date_yields_one_row_per_key_including_null() {
    let plan =
        aggregate(scan("visits", None), vec![uref("on_day")], vec![agg_count_star("visits")]);
    verifier(tables(&[("visits", "id int not null, on_day date")]), 3)
        .proves(&plan, &unique_law(&["on_day"], false));
}
