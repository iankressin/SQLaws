use std::num::NonZeroU64;

use crate::support::pin::largest_table;
use crate::support::prelude::*;

const DAY: i64 = 24 * 3_600_000_000;

fn events(seen_at_type: &str) -> Verifier {
    verifier(tables(&[("events", &format!("id int not null, seen_at {seen_at_type}"))]), 3)
}

fn days(max_bound: usize) -> Verifier {
    verifier(tables(&[("days", "id int not null, d date not null")]), max_bound)
}

fn date_of(value: &CellValue) -> Date {
    let CellValue::Date(date) = value else { panic!("expected a date, got {value:?}") };
    *date
}

#[test]
fn timestamp_filters_drop_unknown_null_comparisons_and_keep_duplicate_rows_inside_the_range() {
    let nullable_events = events("timestamptz");
    let law = not_null_law("seen_at");
    let since = gte(ucol("seen_at"), timestamptz_lit(civil_timestamp(2026, 11, 1, 0)));
    nullable_events.proves(&project_columns(scan_where("events", since), &["seen_at"]), &law);
    let unfiltered = project_columns(scan("events", None), &["seen_at"]);
    let cx = nullable_events.violates(&unfiltered, &law, "SELECT seen_at FROM events");
    assert!(cx.output.rows.iter().any(|row| row.cells == [CellValue::Null]));

    let (from, until) = (civil_timestamp(2026, 11, 1, 0), civil_timestamp(2026, 11, 8, 0));
    let in_range =
        and(gte(ucol("seen_at"), timestamp_lit(from)), lt(ucol("seen_at"), timestamp_lit(until)));
    let plan = project_columns(scan_where("events", in_range), &["seen_at"]);
    let sql = "SELECT seen_at FROM events WHERE seen_at >= TIMESTAMP '2026-11-01 00:00:00' \
        AND seen_at < TIMESTAMP '2026-11-08 00:00:00'";
    let cx = events("timestamp not null").violates(&plan, &unique_law(&["seen_at"], false), sql);
    let timestamp_of = |value: &CellValue| {
        let CellValue::Timestamp(at) = value else { panic!("expected a timestamp, got {value:?}") };
        *at
    };
    let output_instants: Vec<Timestamp> =
        column_cells(&cx.output, "seen_at").iter().map(timestamp_of).collect();
    assert!(output_instants.len() >= 2, "a duplicate needs two output rows: {cx:?}");
    assert!(output_instants.iter().all(|at| from <= *at && *at < until), "{cx:?}");
    let distinct_instants: BTreeSet<&Timestamp> = output_instants.iter().collect();
    assert!(distinct_instants.len() < output_instants.len(), "duplicate rows survive: {cx:?}");
}

#[test]
fn no_date_sorts_beyond_the_infinities_strict_bounds_drop_only_them_and_null_dates_group_as_one() {
    let days_table = days(3);
    let unique_id = unique_law(&["id"], false);
    let preserves_ids = preserves_sum_law("days", "id", "id");
    let beyond_dates =
        [lt(ucol("d"), date_lit(Date::NEG_INFINITY)), gt(ucol("d"), date_lit(Date::INFINITY))];
    for predicate in beyond_dates {
        days_table.proves(&project_columns(scan_where("days", predicate), &["id"]), &unique_id);
    }
    let between_infinities =
        and(gte(ucol("d"), date_lit(Date::NEG_INFINITY)), lte(ucol("d"), date_lit(Date::INFINITY)));
    let keeps_every_row = project_columns(scan_where("days", between_infinities), &["id"]);
    days_table.proves(&keeps_every_row, &preserves_ids);
    let beyond_timestamptz = gt(ucol("seen_at"), timestamptz_lit(Timestamp::INFINITY));
    let no_events = project_columns(scan_where("events", beyond_timestamptz), &["id"]);
    events("timestamptz not null").proves(&no_events, &unique_id);

    let strictly_finite =
        and(gt(ucol("d"), date_lit(Date::NEG_INFINITY)), lt(ucol("d"), date_lit(Date::INFINITY)));
    let plan = project_columns(scan_where("days", strictly_finite), &["id", "d"]);
    let sql = "SELECT id, d FROM days WHERE d > DATE '-infinity' AND d < DATE 'infinity'";
    let cx = days_table.violates(&plan, &preserves_ids, sql);
    let input_days = input_table(&cx, "days");
    let all_dates: Vec<Date> = column_cells(input_days, "d").iter().map(date_of).collect();
    let dropped_rows =
        input_days.rows.iter().zip(all_dates).filter(|(row, _)| !cx.output.rows.contains(row));
    let dropped: Vec<Date> = dropped_rows.map(|(_, date)| date).collect();
    assert!(!dropped.is_empty(), "a violation must drop a row: {cx:?}");
    assert!(dropped.iter().all(|date| !date.is_finite()), "only infinities are dropped: {cx:?}");
    let kept: Vec<Date> = column_cells(&cx.output, "d").iter().map(date_of).collect();
    assert!(kept.iter().all(|date| date.is_finite() && Date::MIN <= *date && *date <= Date::MAX));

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

fn moved(step: TimeStep, column: ScalarExpression) -> ScalarExpression {
    unary(UnaryOp::Time(TimeOp::Map(step.into())), column)
}

fn next_day(column: ScalarExpression) -> ScalarExpression {
    moved(TimeStep::AddMicros(DAY), column)
}

/// The counterexample to `law` over exactly the rows of `db`.
fn violation_on(db: &Db, plan: &RelationalExpression, law: &Call) -> Counterexample {
    let max_bound = largest_table(&db.tables).max(2);
    violated(pinned_outcome(&db.catalog, plan, law, &db.tables, max_bound)).0
}

fn events_at(rows: Vec<Row>) -> Db {
    let catalog = tables(&[("events", "at timestamp")]);
    Db { catalog, tables: inputs([("events", table_rows(&["at"], rows))]) }
}

fn seen_at(times: &[Timestamp]) -> Db {
    let rows =
        (1..).zip(times).map(|(id, at)| row([CellValue::Int(id), CellValue::Timestamp(*at)]));
    let table = table_rows(&["id", "seen_at"], rows.collect());
    let catalog = tables(&[("events", "id int not null, seen_at timestamp")]);
    Db { catalog, tables: inputs([("events", table)]) }
}

/// Checks each known result in the solver, for a value that occurs twice, and in `DuckDB`.
fn assert_computes(op: TimeOp, known: &[(CellValue, CellValue)]) {
    let plan = project(scan("events", None), vec![(unary(UnaryOp::Time(op), ucol("at")), "at")]);
    let twice = |cell: &CellValue| vec![row([cell.clone()]); 2];
    let (inputs, results): (Vec<_>, Vec<_>) =
        known.iter().map(|(input, result)| (twice(input), twice(result))).unzip();
    events_at(inputs.concat()).assert_replays_to(&plan, &table_rows(&["at"], results.concat()));
    for (input, result) in inputs.into_iter().zip(results) {
        let cx = violation_on(&events_at(input), &plan, &unique_law(&["at"], false));
        assert_eq!(cx.output.rows, result, "{plan}");
    }
}

fn assert_moves(step: TimeStep, known: &[(Timestamp, Timestamp)]) {
    let endless = [Timestamp::NEG_INFINITY, Timestamp::INFINITY].map(|at| (at, at));
    let times = known.iter().copied().chain(endless);
    let times = times.map(|(at, moved)| (CellValue::Timestamp(at), CellValue::Timestamp(moved)));
    let known: Vec<_> = times.chain([(CellValue::Null, CellValue::Null)]).collect();
    assert_computes(TimeOp::Map(step.into()), &known);
}

#[test]
fn month_shifts_and_cuts_clamp_to_the_last_day_and_keep_null_and_infinities() {
    let on = civil_timestamp;
    let late_january =
        [(on(2026, 1, 31, 10), on(2026, 2, 28, 10)), (on(0, 1, 31, 10), on(0, 2, 29, 10))];
    assert_moves(TimeStep::AddMonths(1), &late_january);
    assert_moves(TimeStep::AddMonths(-12), &[(on(2024, 2, 29, 0), on(2023, 2, 28, 0))]);
    let year_zero = (on(0, 12, 31, 23), on(0, 12, 1, 0));
    assert_moves(TimeStep::Trunc(CalendarUnit::Month), &[year_zero]);
    let last_quarter = (on(1999, 12, 31, 23), on(1999, 10, 1, 0));
    assert_moves(TimeStep::Trunc(CalendarUnit::Quarter), &[last_quarter]);
}

#[test]
fn day_shifts_bins_dates_and_fields_reach_both_ends_and_floor_before_2000() {
    use CellValue::{Date as D, Null, Timestamp as T};
    let on = civil_timestamp;
    let late = on(1999, 12, 31, 23);
    let next_days = [
        (Timestamp::MIN, on(-4713, 11, 25, 0)),
        (late, on(2000, 1, 1, 23)),
        (on(294_246, 12, 31, 23), on(294_247, 1, 1, 23)),
    ];
    assert_moves(TimeStep::AddMicros(DAY), &next_days);
    let origin = on(2001, 2, 3, 7);
    let weeks =
        [(origin, origin), (on(2001, 2, 3, 6), on(2001, 1, 27, 7)), (on(2001, 2, 10, 6), origin)];
    let stride = NonZeroU64::new(7 * DAY.unsigned_abs()).expect("a week is longer than zero");
    assert_moves(TimeStep::Bin { stride, origin }, &weeks);

    let (lowest, highest) = (T(Timestamp::NEG_INFINITY), T(Timestamp::INFINITY));
    let days = [
        (T(late), D(civil_date(1999, 12, 31))),
        (lowest.clone(), D(Date::NEG_INFINITY)),
        (highest.clone(), D(Date::INFINITY)),
    ];
    assert_computes(TimeOp::ToDate, &days);
    for (field, number) in [(TimeField::Hour, "23"), (TimeField::DayOfWeek, "5")] {
        let known = [
            (T(late), numeric_cell(number)),
            (lowest.clone(), Null),
            (highest.clone(), Null),
            (Null, Null),
        ];
        assert_computes(TimeOp::Extract(field), &known);
    }
}

#[test]
fn grouping_by_a_computed_time_gives_one_row_per_bucket_and_none_for_empty_input() {
    let month_of = |step| {
        rename(project(scan("events", None), vec![(moved(step, ucol("seen_at")), "month")]), "m")
    };
    let cut = || month_of(TimeStep::Trunc(CalendarUnit::Month));
    let per_month = aggregate(cut(), vec![uref("month")], vec![agg_count_star("n")]);
    let unique_month = unique_law(&["month"], false);
    events("timestamp").proves(&per_month, &unique_month);
    let has_null_group = not_null_law("month");
    let cx = events("timestamp").violates(&per_month, &has_null_group, &render_sql(&per_month));
    assert!(column_cells(&cx.output, "month").contains(&CellValue::Null), "{cx:?}");

    let distinct_times =
        events("timestamp not null").with(vec![unique_axiom("events", &["seen_at"], false)]);
    distinct_times.proves(&month_of(TimeStep::AddMicros(DAY)), &unique_month);
    for merges_times in [cut(), month_of(TimeStep::AddMonths(1))] {
        let cx = distinct_times.violates(&merges_times, &unique_month, &render_sql(&merges_times));
        let seen: BTreeSet<CellValue> = input_cells(&cx, "events", "seen_at").into_iter().collect();
        assert_eq!(seen.len(), input_table(&cx, "events").rows.len(), "{cx:?}");
    }

    let sixties = and(
        gte(ucol("seen_at"), timestamp_lit(civil_timestamp(1960, 1, 1, 0))),
        lt(ucol("seen_at"), timestamp_lit(civil_timestamp(1970, 1, 1, 0))),
    );
    let quarter = moved(TimeStep::Trunc(CalendarUnit::Quarter), ucol("seen_at"));
    let old_quarters = project(scan_where("events", sixties), vec![(quarter, "month")]);
    let cx = distinct_times.violates(&old_quarters, &unique_month, &render_sql(&old_quarters));
    assert!(cx.output.rows.len() >= 2, "{cx:?}");

    let on_empty =
        |expected| Call::new(LawName::new("on_empty")).with("expected", Value::Keyword(expected));
    events("timestamp").proves(&per_month, &on_empty("no_rows"));
    let latest = vec![agg_item(AggOp::of(AggFunc::Max, uref("month")), "latest")];
    let latest = aggregate(cut(), Vec::new(), latest);
    let cx = events("timestamp").violates(&latest, &on_empty("no_rows"), &render_sql(&latest));
    assert_eq!(cx.output.rows, [row([CellValue::Null])]);
}

#[test]
fn only_rows_that_reach_a_computed_time_must_keep_it_in_range() {
    let last = || scan_where("events", eq(ucol("seen_at"), timestamp_lit(Timestamp::MAX)));
    let (events_table, unique_id) = (events("timestamp"), unique_law(&["id"], false));
    assert!(events_table.find_violation(&last(), &unique_id).is_some());
    let past_the_end =
        project(last(), vec![(ucol("id"), "id"), (next_day(ucol("seen_at")), "next")]);
    events_table.proves(&past_the_end, &unique_id);

    let early = |alias: &str| {
        let until = timestamp_lit(civil_timestamp(2100, 1, 1, 0));
        filter(scan("events", Some(alias)), lt(qcol(alias, "seen_at"), until))
    };
    let next = || next_day(qcol("a", "seen_at"));
    let (direction, nulls) = (SortDirection::Desc, NullPlacement::Last);
    let keys = vec![OrderKey { expr: next(), direction, nulls }];
    let limit = OrderedLimit { id: LimitId(0), partition: Vec::new(), count: 1, keys };
    let newest = RelationalExpression::Limit { input: Box::new(early("a")), limit };
    let shifted = project(early("a"), vec![(qcol("a", "id"), "id"), (next(), "next")]);
    let moved_on = filter(early("a"), gt(next(), qcol("a", "seen_at")));
    let on = eq(next(), qcol("b", "seen_at"));
    let unmatched = join(JoinKind::Anti, early("a"), early("b"), on);
    let start = |year| civil_timestamp(year, 1, 1, 0);
    let db = seen_at(&[Timestamp::MAX, start(2026), start(2027)]);
    let keeps_every_id = preserves_sum_law("events", "id", "id");
    let cases =
        [(newest, vec![3]), (shifted, vec![2, 3]), (moved_on, vec![2, 3]), (unmatched, vec![2, 3])];
    for (plan, ids) in cases {
        let cx = violation_on(&db, &plan, &keeps_every_id);
        let mut kept = column_cells(&cx.output, "id");
        kept.sort();
        assert_eq!(kept, ids.into_iter().map(CellValue::Int).collect::<Vec<_>>(), "{plan}");
    }
}

#[test]
fn a_case_keeps_a_computed_time_in_range_only_on_rows_that_reach_it() {
    let at_max = || eq(ucol("seen_at"), timestamp_lit(Timestamp::MAX));
    let (next, none) = (|| next_day(ucol("seen_at")), || typed_null_lit(SqlType::Timestamp));
    let later = || gt(next(), ucol("seen_at"));
    let cases = [
        (case_when([(at_max(), next())], none()), true),
        (case_when([(later(), none())], none()), true),
        (case_when([(at_max(), none())], next()), false),
        (case_when([(is_null(ucol("id")), next())], none()), false),
        (case_when([(at_max(), none()), (later(), none())], none()), false),
    ];
    let (events_table, unique_id) = (events("timestamp"), unique_law(&["id"], false));
    for (value, reached) in cases {
        let items = vec![(ucol("id"), "id"), (value, "next")];
        let plan = project(scan_where("events", at_max()), items);
        if reached {
            events_table.proves(&plan, &unique_id);
        } else {
            assert!(events_table.find_violation(&plan, &unique_id).is_some(), "{plan}");
        }
    }
}
