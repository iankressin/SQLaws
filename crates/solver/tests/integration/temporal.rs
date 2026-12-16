use std::collections::BTreeSet;

use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, CivilDate, CivilTime, Counterexample, Date,
    RelationalExpression, ScalarExpression, SqlType, TableInstance, TableName, Timestamp,
};
use sqlws_laws::Call;

use crate::support::assert::{assert_proven, expect_violated_oracle_ok};
use crate::support::dsl::{
    agg_item, bin, catalog, cell, date_lit, not_null_col, not_null_law, null_col,
    preserves_sum_law, proj_item, scan, spec, table_schema, timestamp_lit, timestamptz_lit, ucol,
    unique_law, uref,
};

fn midnight(year: i32, month: u8, day: u8) -> Timestamp {
    Timestamp::from_civil(CivilDate::new(year, month, day), CivilTime::default())
        .expect("valid timestamp")
}

fn filtered_projection(
    table: &str,
    predicate: ScalarExpression,
    columns: &[&str],
) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(scan(table, None)),
            predicate,
        }),
        items: columns.iter().map(|column| proj_item(ucol(column), column)).collect(),
    }
}

fn column_values<T>(
    table: &TableInstance,
    column: &str,
    decode: impl Fn(&CellValue) -> Option<T>,
) -> Vec<T> {
    (0..table.rows.len())
        .map(|row_idx| {
            let value = cell(table, row_idx, column);
            decode(value).unwrap_or_else(|| panic!("unexpected `{column}` cell {value:?}"))
        })
        .collect()
}

const fn as_date(value: &CellValue) -> Option<Date> {
    match value {
        CellValue::Date(date) => Some(*date),
        CellValue::Null
        | CellValue::Int(_)
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Numeric(_)
        | CellValue::Opaque(_) => None,
    }
}

const fn as_timestamp(value: &CellValue) -> Option<Timestamp> {
    match value {
        CellValue::Timestamp(timestamp) => Some(*timestamp),
        CellValue::Null
        | CellValue::Int(_)
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::TimestampTz(_)
        | CellValue::Numeric(_)
        | CellValue::Opaque(_) => None,
    }
}

fn and(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    bin(BinaryOp::And, left, right)
}

fn events_catalog(at_type: SqlType, at_nullable: bool) -> Catalog {
    let seen_at =
        if at_nullable { null_col("seen_at", at_type) } else { not_null_col("seen_at", at_type) };
    catalog(vec![table_schema("events", vec![not_null_col("id", SqlType::Int), seen_at])])
}

#[test]
fn timestamptz_filter_proves_not_null_because_null_comparisons_are_unknown() {
    let cat = events_catalog(SqlType::TimestampTz, true);
    let law = not_null_law("seen_at");
    let since = bin(BinaryOp::Gte, ucol("seen_at"), timestamptz_lit(midnight(2026, 11, 1)));
    let plan = filtered_projection("events", since, &["seen_at"]);
    assert_proven(&plan, &spec(cat.clone(), Vec::new(), vec![law.clone()], 3), &law, 3);

    let unfiltered = RelationalExpression::Project {
        input: Box::new(scan("events", None)),
        items: vec![proj_item(ucol("seen_at"), "seen_at")],
    };
    let cx = expect_violated_oracle_ok(
        &unfiltered,
        &spec(cat, Vec::new(), vec![law.clone()], 3),
        &law,
        "SELECT seen_at FROM events",
    );
    assert!(cx.output.rows.iter().any(|row| row.cells == [CellValue::Null]));
}

#[test]
fn timestamp_range_filter_violates_unique_with_duplicate_rows_inside_the_range() {
    let (from, until) = (midnight(2026, 11, 1), midnight(2026, 11, 8));
    let in_range = and(
        bin(BinaryOp::Gte, ucol("seen_at"), timestamp_lit(from)),
        bin(BinaryOp::Lt, ucol("seen_at"), timestamp_lit(until)),
    );
    let plan = filtered_projection("events", in_range, &["seen_at"]);
    let law = unique_law(&["seen_at"], false);
    let verification =
        spec(events_catalog(SqlType::Timestamp, false), Vec::new(), vec![law.clone()], 3);
    let sql = concat!(
        "SELECT seen_at FROM events ",
        "WHERE seen_at >= TIMESTAMP '2026-11-01 00:00:00' AND seen_at < TIMESTAMP '2026-11-08 00:00:00'",
    );
    let cx = expect_violated_oracle_ok(&plan, &verification, &law, sql);

    let output_instants = column_values(&cx.output, "seen_at", as_timestamp);
    assert!(output_instants.len() >= 2, "a duplicate needs two output rows: {cx:?}");
    assert!(output_instants.iter().all(|at| from <= *at && *at < until), "{cx:?}");
    let distinct_instants: BTreeSet<&Timestamp> = output_instants.iter().collect();
    assert!(distinct_instants.len() < output_instants.len(), "duplicate rows survive: {cx:?}");
}

fn days_catalog() -> Catalog {
    catalog(vec![table_schema(
        "days",
        vec![not_null_col("id", SqlType::Int), not_null_col("d", SqlType::Date)],
    )])
}

fn sum_law() -> Call {
    preserves_sum_law("days", "id", "id")
}

#[test]
fn no_date_sorts_below_negative_infinity_or_above_infinity() {
    let law = unique_law(&["id"], false);
    for predicate in [
        bin(BinaryOp::Lt, ucol("d"), date_lit(Date::NEG_INFINITY)),
        bin(BinaryOp::Gt, ucol("d"), date_lit(Date::INFINITY)),
    ] {
        let plan = filtered_projection("days", predicate, &["id"]);
        assert_proven(&plan, &spec(days_catalog(), Vec::new(), vec![law.clone()], 3), &law, 3);
    }

    let between_infinities = and(
        bin(BinaryOp::Gte, ucol("d"), date_lit(Date::NEG_INFINITY)),
        bin(BinaryOp::Lte, ucol("d"), date_lit(Date::INFINITY)),
    );
    let keeps_every_row = filtered_projection("days", between_infinities, &["id"]);
    let law = sum_law();
    assert_proven(
        &keeps_every_row,
        &spec(days_catalog(), Vec::new(), vec![law.clone()], 3),
        &law,
        3,
    );
}

#[test]
fn strict_infinity_bounds_drop_exactly_the_infinite_dates() {
    let strictly_finite = and(
        bin(BinaryOp::Gt, ucol("d"), date_lit(Date::NEG_INFINITY)),
        bin(BinaryOp::Lt, ucol("d"), date_lit(Date::INFINITY)),
    );
    let plan = filtered_projection("days", strictly_finite, &["id", "d"]);
    let law = sum_law();
    let sql = "SELECT id, d FROM days WHERE d > DATE '-infinity' AND d < DATE 'infinity'";
    let cx = expect_violated_oracle_ok(
        &plan,
        &spec(days_catalog(), Vec::new(), vec![law.clone()], 3),
        &law,
        sql,
    );

    let dropped = dropped_dates(&cx);
    assert!(!dropped.is_empty(), "a violation must drop a row: {cx:?}");
    assert!(dropped.iter().all(|date| !date.is_finite()), "only infinities are dropped: {cx:?}");
    let kept = column_values(&cx.output, "d", as_date);
    assert!(kept.iter().all(|date| date.is_finite() && Date::MIN <= *date && *date <= Date::MAX));
}

fn dropped_dates(cx: &Counterexample) -> Vec<Date> {
    let days = &cx.inputs[&TableName::public("days")];
    let all_dates = column_values(days, "d", as_date);
    days.rows
        .iter()
        .zip(all_dates)
        .filter(|(row, _)| !cx.output.rows.contains(row))
        .map(|(_, date)| date)
        .collect()
}

#[test]
fn sum_over_an_unsatisfiable_date_filter_is_null_even_for_empty_tables() {
    let empty_filter = RelationalExpression::Filter {
        input: Box::new(scan("days", None)),
        predicate: bin(BinaryOp::Gt, ucol("d"), date_lit(Date::INFINITY)),
    };
    let plan = RelationalExpression::Aggregate {
        input: Box::new(empty_filter),
        group_by: Vec::new(),
        aggregates: vec![
            agg_item(AggOp::of(AggFunc::Sum, uref("id")), "total"),
            agg_item(AggOp::count_star(), "n"),
        ],
    };
    let law = not_null_law("total");
    let sql = "SELECT CAST(SUM(id) AS HUGEINT) AS total, COUNT(*) AS n FROM days WHERE d > DATE 'infinity'";
    let cx = expect_violated_oracle_ok(
        &plan,
        &spec(days_catalog(), Vec::new(), vec![law.clone()], 2),
        &law,
        sql,
    );
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cx.output.rows[0].cells, [CellValue::Null, CellValue::Int(0)]);
}

#[test]
fn grouping_by_a_nullable_date_yields_one_row_per_key_including_null() {
    let cat = catalog(vec![table_schema(
        "visits",
        vec![not_null_col("id", SqlType::Int), null_col("on_day", SqlType::Date)],
    )]);
    let plan = RelationalExpression::Aggregate {
        input: Box::new(scan("visits", None)),
        group_by: vec![uref("on_day")],
        aggregates: vec![agg_item(AggOp::count_star(), "visits")],
    };
    let law = unique_law(&["on_day"], false);
    assert_proven(&plan, &spec(cat, Vec::new(), vec![law.clone()], 3), &law, 3);
}

#[test]
fn timestamptz_beyond_infinity_filters_every_row() {
    let law = unique_law(&["id"], false);
    let plan = filtered_projection(
        "events",
        bin(BinaryOp::Gt, ucol("seen_at"), timestamptz_lit(Timestamp::INFINITY)),
        &["id"],
    );
    let verification =
        spec(events_catalog(SqlType::TimestampTz, false), Vec::new(), vec![law.clone()], 3);
    assert_proven(&plan, &verification, &law, 3);
}
