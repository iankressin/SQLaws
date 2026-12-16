use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, CivilDate, Counterexample, Date,
    RelationalExpression, Row, ScalarExpression, SqlType, TableName, UnaryOp, validate_plan,
};

use crate::support::assert::{assert_proven, expect_violated_oracle_ok};
use crate::support::dsl::{
    agg_item, bin, catalog, date_lit, int_lit, not_null_col, not_null_law, null_col, proj_item,
    scan, spec, table_schema, typed_null_lit, ucol, unary, unique_law, uref,
};

fn ids_catalog() -> Catalog {
    catalog(vec![table_schema("t", vec![not_null_col("id", SqlType::Int)])])
}

fn project_t(items: Vec<(ScalarExpression, &str)>) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(scan("t", None)),
        items: items.into_iter().map(|(expr, alias)| proj_item(expr, alias)).collect(),
    }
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
    let output = validate_plan(&ids_catalog(), &plan).expect("NULL::date projection validates");
    let column = output.columns.first().expect("one output column");
    assert_eq!((column.ty.sql, column.nullable), (SqlType::Date, true));

    let law = not_null_law("d");
    let verification = spec(ids_catalog(), Vec::new(), vec![law.clone()], 2);
    let cx = expect_violated_oracle_ok(
        &plan,
        &verification,
        &law,
        r#"SELECT CAST(NULL AS DATE) AS "d" FROM "t""#,
    );
    assert_eq!(
        cx.output.columns,
        output.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    );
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
    let cx = expect_violated_oracle_ok(
        &projected,
        &spec(ids_catalog(), Vec::new(), vec![nulls_equal.clone()], 3),
        &nulls_equal,
        sql,
    );
    assert!(cx.output.rows.len() >= 2, "bag semantics keep duplicate NULL rows: {cx:?}");
    assert!(all_null(&cx.output.rows));

    let nulls_distinct = unique_law(&["at"], true);
    let distinct_spec = spec(ids_catalog(), Vec::new(), vec![nulls_distinct.clone()], 3);
    assert_proven(&projected, &distinct_spec, &nulls_distinct, 3);

    let distinct = RelationalExpression::Distinct { input: Box::new(projected) };
    assert_proven(
        &distinct,
        &spec(ids_catalog(), Vec::new(), vec![nulls_equal.clone()], 3),
        &nulls_equal,
        3,
    );
    let law = not_null_law("at");
    let cx = expect_violated_oracle_ok(
        &distinct,
        &spec(ids_catalog(), Vec::new(), vec![law.clone()], 3),
        &law,
        r#"SELECT DISTINCT CAST(NULL AS TIMESTAMPTZ) AS "at" FROM "t""#,
    );
    assert_eq!(cx.output.rows, vec![Row { cells: vec![CellValue::Null] }], "{cx:?}");
}

fn grouped_by_typed_null() -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(project_t(vec![(typed_null_lit(SqlType::Int), "g"), (ucol("id"), "id")])),
        group_by: vec![uref("g")],
        aggregates: vec![
            agg_item(AggOp::count_star(), "n"),
            agg_item(AggOp::of(AggFunc::Sum, uref("g")), "total"),
            agg_item(AggOp::of(AggFunc::Count, uref("g")), "non_null"),
        ],
    }
}

#[test]
fn group_by_a_typed_null_column_forms_one_group_whose_sum_is_null() {
    let plan = grouped_by_typed_null();
    let nulls_equal = unique_law(&["g"], false);
    let verification = spec(ids_catalog(), Vec::new(), vec![nulls_equal.clone()], 3);
    assert_proven(&plan, &verification, &nulls_equal, 3);

    let law = not_null_law("total");
    let sql = concat!(
        r#"SELECT "g", COUNT(*) AS "n", CAST(SUM("g") AS HUGEINT) AS "total", "#,
        r#"COUNT("g") AS "non_null" FROM (SELECT CAST(NULL AS HUGEINT) AS "g", "id" FROM "t") "#,
        r#"GROUP BY "g""#,
    );
    let cx = expect_violated_oracle_ok(
        &plan,
        &spec(ids_catalog(), Vec::new(), vec![law.clone()], 3),
        &law,
        sql,
    );
    let rows = i128::try_from(input_row_count(&cx)).expect("small bound");
    let expected = [CellValue::Null, CellValue::Int(rows), CellValue::Null, CellValue::Int(0)];
    assert_eq!(cx.output.rows, vec![Row { cells: expected.to_vec() }], "{cx:?}");
}

fn ungrouped_sum_of_null_g(input: RelationalExpression) -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(RelationalExpression::Project {
            input: Box::new(input),
            items: vec![proj_item(typed_null_lit(SqlType::Int), "g")],
        }),
        group_by: Vec::new(),
        aggregates: vec![
            agg_item(AggOp::of(AggFunc::Sum, uref("g")), "total"),
            agg_item(AggOp::count_star(), "n"),
        ],
    }
}

#[test]
fn ungrouped_sum_of_a_typed_null_column_is_null_for_empty_and_duplicate_inputs() {
    let law = not_null_law("total");
    let verification = spec(ids_catalog(), Vec::new(), vec![law.clone()], 2);
    let sql = |where_sql: &str| {
        format!(
            r#"SELECT CAST(SUM("g") AS HUGEINT) AS "total", COUNT(*) AS "n" FROM (SELECT CAST(NULL AS HUGEINT) AS "g" FROM "t"{where_sql})"#
        )
    };

    let every_row = ungrouped_sum_of_null_g(scan("t", None));
    let cx = expect_violated_oracle_ok(&every_row, &verification, &law, &sql(""));
    let rows = i128::try_from(input_row_count(&cx)).expect("small bound");
    assert_eq!(cx.output.rows, vec![Row { cells: vec![CellValue::Null, CellValue::Int(rows)] }]);

    let no_row = ungrouped_sum_of_null_g(RelationalExpression::Filter {
        input: Box::new(scan("t", None)),
        predicate: typed_null_lit(SqlType::Bool),
    });
    let where_null = sql(" WHERE CAST(NULL AS BOOLEAN)");
    let cx = expect_violated_oracle_ok(&no_row, &verification, &law, &where_null);
    assert_eq!(cx.output.rows, vec![Row { cells: vec![CellValue::Null, CellValue::Int(0)] }]);
}

fn events_catalog() -> Catalog {
    catalog(vec![table_schema(
        "events",
        vec![
            not_null_col("id", SqlType::Int),
            null_col("day", SqlType::Date),
            null_col("note", SqlType::Int),
        ],
    )])
}

fn notes_where(predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("events", None)),
            predicate,
        }),
        items: vec![proj_item(ucol("note"), "note")],
    }
}

fn day_lit() -> ScalarExpression {
    date_lit(Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date"))
}

#[test]
fn filters_on_typed_null_comparisons_drop_every_row() {
    let law = not_null_law("note");
    for predicate in [
        bin(BinaryOp::Lt, ucol("day"), typed_null_lit(SqlType::Date)),
        bin(BinaryOp::Eq, typed_null_lit(SqlType::Date), ucol("day")),
        bin(BinaryOp::Gte, typed_null_lit(SqlType::Date), day_lit()),
        bin(BinaryOp::Neq, ucol("id"), typed_null_lit(SqlType::Int)),
        typed_null_lit(SqlType::Bool),
        unary(UnaryOp::Not, typed_null_lit(SqlType::Bool)),
        bin(
            BinaryOp::And,
            typed_null_lit(SqlType::Bool),
            bin(BinaryOp::Gt, ucol("id"), int_lit(0)),
        ),
        bin(BinaryOp::Or, typed_null_lit(SqlType::Bool), unary(UnaryOp::IsNull, ucol("id"))),
        unary(UnaryOp::IsNotNull, typed_null_lit(SqlType::Date)),
    ] {
        let verification = spec(events_catalog(), Vec::new(), vec![law.clone()], 3);
        assert_proven(&notes_where(predicate), &verification, &law, 3);
    }
}

#[test]
fn filters_that_keep_rows_despite_typed_nulls_reproduce_in_duckdb() {
    let law = not_null_law("note");
    let cases = [
        (unary(UnaryOp::IsNull, typed_null_lit(SqlType::Date)), "CAST(NULL AS DATE) IS NULL"),
        (
            bin(BinaryOp::Or, typed_null_lit(SqlType::Bool), unary(UnaryOp::IsNotNull, ucol("id"))),
            r#"CAST(NULL AS BOOLEAN) OR "id" IS NOT NULL"#,
        ),
        (
            unary(UnaryOp::Not, bin(BinaryOp::And, typed_null_lit(SqlType::Bool), day_is_null())),
            r#"NOT (CAST(NULL AS BOOLEAN) AND "day" IS NULL)"#,
        ),
    ];
    for (predicate, where_sql) in cases {
        let sql = format!(r#"SELECT "note" FROM "events" WHERE {where_sql}"#);
        let verification = spec(events_catalog(), Vec::new(), vec![law.clone()], 3);
        let cx = expect_violated_oracle_ok(&notes_where(predicate), &verification, &law, &sql);
        assert!(cx.output.rows.iter().any(|row| row.cells == [CellValue::Null]), "{cx:?}");
    }
}

fn day_is_null() -> ScalarExpression {
    unary(UnaryOp::IsNull, ucol("day"))
}
