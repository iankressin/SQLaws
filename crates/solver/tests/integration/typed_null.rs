use sqlws_ir::{
    CellValue, CivilDate, Counterexample, Date, RelationalExpression, Row, ScalarExpression,
    SqlType, TableName, UnaryOp, validate_plan,
};

use crate::support::assert::{Verifier, verifier};
use crate::support::dsl::{
    agg_count, agg_count_star, agg_sum, aggregate, and, date_lit, distinct, eq, gt, gte, int_lit,
    is_not_null, is_null, lt, neq, not_null_law, notes_where, or, project, row, scan, scan_where,
    tables, typed_null_lit, ucol, unary, unique_law, uref,
};

fn ids(max_bound: usize) -> Verifier {
    verifier(tables(&[("t", "id int not null")]), max_bound)
}

fn events() -> Verifier {
    verifier(tables(&[("events", "id int not null, day date, note int")]), 3)
}

fn project_t(items: Vec<(ScalarExpression, &str)>) -> RelationalExpression {
    project(scan("t", None), items)
}

fn input_row_count(cx: &Counterexample) -> usize {
    cx.inputs.get(&TableName::public("t")).map_or(0, |table| table.rows.len())
}

fn all_null(rows: &[Row]) -> bool {
    rows.iter().all(|row| row.cells.iter().all(CellValue::is_null))
}

#[test]
fn projected_date_null_violates_not_null_with_a_date_typed_column() {
    let plan = project_t(vec![(typed_null_lit(SqlType::Date), "d")]);
    let catalog = tables(&[("t", "id int not null")]);
    let output = validate_plan(&catalog, &plan).expect("NULL::date projection validates");
    let column = output.columns.first().expect("one output column");
    assert_eq!((column.ty.sql, column.nullable), (SqlType::Date, true));

    let sql = r#"SELECT CAST(NULL AS DATE) AS "d" FROM "t""#;
    let cx = ids(2).violates(&plan, &not_null_law("d"), sql);
    let names: Vec<_> = output.columns.iter().map(|c| c.name.clone()).collect();
    assert_eq!(cx.output.columns, names);
    assert!(!cx.output.rows.is_empty(), "a violation needs an output row: {cx:?}");
    assert!(all_null(&cx.output.rows), "every projected cell is NULL: {cx:?}");
    assert!(
        cx.output.rows.iter().flat_map(|row| &row.cells).all(|c| c.matches_type(SqlType::Date))
    );
}

#[test]
fn typed_null_rows_are_duplicates_until_distinct_collapses_them() {
    let projected = project_t(vec![(typed_null_lit(SqlType::TimestampTz), "at")]);
    let nulls_equal = unique_law(&["at"], false);
    let sql = r#"SELECT CAST(NULL AS TIMESTAMPTZ) AS "at" FROM "t""#;
    let cx = ids(3).violates(&projected, &nulls_equal, sql);
    assert!(cx.output.rows.len() >= 2, "bag semantics keep duplicate NULL rows: {cx:?}");
    assert!(all_null(&cx.output.rows));
    ids(3).proves(&projected, &unique_law(&["at"], true));

    let collapsed = distinct(projected);
    ids(3).proves(&collapsed, &nulls_equal);
    let sql = r#"SELECT DISTINCT CAST(NULL AS TIMESTAMPTZ) AS "at" FROM "t""#;
    let cx = ids(3).violates(&collapsed, &not_null_law("at"), sql);
    assert_eq!(cx.output.rows, vec![row([CellValue::Null])], "{cx:?}");
}

#[test]
fn group_by_a_typed_null_column_forms_one_group_whose_sum_is_null() {
    let null_g_and_id = project_t(vec![(typed_null_lit(SqlType::Int), "g"), (ucol("id"), "id")]);
    let counts =
        vec![agg_count_star("n"), agg_sum(uref("g"), "total"), agg_count(uref("g"), "non_null")];
    let plan = aggregate(null_g_and_id, vec![uref("g")], counts);
    ids(3).proves(&plan, &unique_law(&["g"], false));

    let sql = concat!(
        r#"SELECT "g", COUNT(*) AS "n", CAST(SUM("g") AS HUGEINT) AS "total", "#,
        r#"COUNT("g") AS "non_null" FROM (SELECT CAST(NULL AS HUGEINT) AS "g", "id" FROM "t") "#,
        r#"GROUP BY "g""#,
    );
    let cx = ids(3).violates(&plan, &not_null_law("total"), sql);
    let rows = i128::try_from(input_row_count(&cx)).expect("small bound");
    let expected = [CellValue::Null, CellValue::Int(rows), CellValue::Null, CellValue::Int(0)];
    assert_eq!(cx.output.rows, vec![row(expected)], "{cx:?}");
}

fn ungrouped_sum_of_null_g(input: RelationalExpression) -> RelationalExpression {
    let null_g = project(input, vec![(typed_null_lit(SqlType::Int), "g")]);
    aggregate(null_g, Vec::new(), vec![agg_sum(uref("g"), "total"), agg_count_star("n")])
}

#[test]
fn ungrouped_sum_of_a_typed_null_column_is_null_for_empty_and_duplicate_inputs() {
    let law = not_null_law("total");
    let sql = |where_sql: &str| {
        format!(
            r#"SELECT CAST(SUM("g") AS HUGEINT) AS "total", COUNT(*) AS "n" FROM (SELECT CAST(NULL AS HUGEINT) AS "g" FROM "t"{where_sql})"#
        )
    };

    let every_row = ungrouped_sum_of_null_g(scan("t", None));
    let cx = ids(2).violates(&every_row, &law, &sql(""));
    let rows = i128::try_from(input_row_count(&cx)).expect("small bound");
    assert_eq!(cx.output.rows, vec![row([CellValue::Null, CellValue::Int(rows)])]);

    let no_row = ungrouped_sum_of_null_g(scan_where("t", typed_null_lit(SqlType::Bool)));
    let cx = ids(2).violates(&no_row, &law, &sql(" WHERE CAST(NULL AS BOOLEAN)"));
    assert_eq!(cx.output.rows, vec![row([CellValue::Null, CellValue::Int(0)])]);
}

fn day_lit() -> ScalarExpression {
    date_lit(Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date"))
}

#[test]
fn filters_on_typed_null_comparisons_drop_every_row() {
    let law = not_null_law("note");
    let null_bool = || typed_null_lit(SqlType::Bool);
    for predicate in [
        lt(ucol("day"), typed_null_lit(SqlType::Date)),
        eq(typed_null_lit(SqlType::Date), ucol("day")),
        gte(typed_null_lit(SqlType::Date), day_lit()),
        neq(ucol("id"), typed_null_lit(SqlType::Int)),
        null_bool(),
        unary(UnaryOp::Not, null_bool()),
        and(null_bool(), gt(ucol("id"), int_lit(0))),
        or(null_bool(), is_null(ucol("id"))),
        is_not_null(typed_null_lit(SqlType::Date)),
    ] {
        events().proves(&notes_where(predicate), &law);
    }
}

#[test]
fn filters_that_keep_rows_despite_typed_nulls_reproduce_in_duckdb() {
    let law = not_null_law("note");
    let null_bool = || typed_null_lit(SqlType::Bool);
    let cases = [
        (is_null(typed_null_lit(SqlType::Date)), "CAST(NULL AS DATE) IS NULL"),
        (or(null_bool(), is_not_null(ucol("id"))), r#"CAST(NULL AS BOOLEAN) OR "id" IS NOT NULL"#),
        (
            unary(UnaryOp::Not, and(null_bool(), is_null(ucol("day")))),
            r#"NOT (CAST(NULL AS BOOLEAN) AND "day" IS NULL)"#,
        ),
    ];
    for (predicate, where_sql) in cases {
        let sql = format!(r#"SELECT "note" FROM "events" WHERE {where_sql}"#);
        let cx = events().violates(&notes_where(predicate), &law, &sql);
        assert!(cx.output.rows.iter().any(|row| row.cells == [CellValue::Null]), "{cx:?}");
    }
}
