use crate::support::prelude::*;

fn events(seen_at_type: &str) -> Verifier {
    verifier(tables(&[("events", &format!("id int not null, seen_at {seen_at_type}"))]), 3)
}

fn days(max_bound: usize) -> Verifier {
    verifier(tables(&[("days", "id int not null, d date not null")]), max_bound)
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
    let events = events("timestamptz");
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
    let sql = "SELECT seen_at FROM events WHERE seen_at >= TIMESTAMP '2026-11-01 00:00:00' \
        AND seen_at < TIMESTAMP '2026-11-08 00:00:00'";
    let cx = events("timestamp not null").violates(&plan, &unique_law(&["seen_at"], false), sql);
    let output_instants: Vec<Timestamp> =
        column_cells(&cx.output, "seen_at").iter().map(timestamp_of).collect();
    assert!(output_instants.len() >= 2, "a duplicate needs two output rows: {cx:?}");
    assert!(output_instants.iter().all(|at| from <= *at && *at < until), "{cx:?}");
    let distinct_instants: BTreeSet<&Timestamp> = output_instants.iter().collect();
    assert!(distinct_instants.len() < output_instants.len(), "duplicate rows survive: {cx:?}");
}

#[test]
fn no_date_or_timestamptz_sorts_beyond_the_infinities() {
    let days = days(3);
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
    let events = events("timestamptz not null");
    events.proves(&project_columns(scan_where("events", beyond_timestamptz), &["id"]), &unique_id);
}

#[test]
fn strict_infinity_bounds_drop_exactly_the_infinite_dates() {
    let strictly_finite =
        and(gt(ucol("d"), date_lit(Date::NEG_INFINITY)), lt(ucol("d"), date_lit(Date::INFINITY)));
    let plan = project_columns(scan_where("days", strictly_finite), &["id", "d"]);
    let law = preserves_sum_law("days", "id", "id");
    let sql = "SELECT id, d FROM days WHERE d > DATE '-infinity' AND d < DATE 'infinity'";
    let cx = days(3).violates(&plan, &law, sql);
    let days = input_table(&cx, "days");
    let all_dates: Vec<Date> = column_cells(days, "d").iter().map(date_of).collect();
    let dropped_rows =
        days.rows.iter().zip(all_dates).filter(|(row, _)| !cx.output.rows.contains(row));
    let dropped: Vec<Date> = dropped_rows.map(|(_, date)| date).collect();
    assert!(!dropped.is_empty(), "a violation must drop a row: {cx:?}");
    assert!(dropped.iter().all(|date| !date.is_finite()), "only infinities are dropped: {cx:?}");
    let kept: Vec<Date> = column_cells(&cx.output, "d").iter().map(date_of).collect();
    assert!(kept.iter().all(|date| date.is_finite() && Date::MIN <= *date && *date <= Date::MAX));
}

#[test]
fn date_aggregates_sum_unsatisfiable_filters_to_null_and_group_null_dates_into_one_key() {
    let empty_filter = scan_where("days", gt(ucol("d"), date_lit(Date::INFINITY)));
    let totals = vec![agg_sum(uref("id"), "total"), agg_count_star("n")];
    let plan = aggregate(empty_filter, Vec::new(), totals);
    let sql = "SELECT CAST(SUM(id) AS HUGEINT) AS total, COUNT(*) AS n FROM days WHERE d > DATE 'infinity'";
    let cx = days(2).violates(&plan, &not_null_law("total"), sql);
    assert_eq!(cx.output.rows, [row([CellValue::Null, CellValue::Int(0)])]);

    let plan =
        aggregate(scan("visits", None), vec![uref("on_day")], vec![agg_count_star("visits")]);
    verifier(tables(&[("visits", "id int not null, on_day date")]), 3)
        .proves(&plan, &unique_law(&["on_day"], false));
}
