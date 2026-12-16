use std::collections::BTreeMap;

use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, CivilDate, CivilTime, ColumnName, ColumnRef,
    Date, JoinKind, Literal, RelationalExpression, Row, ScalarExpression, SqlType, TableInstance,
    TableName, TableSchema, Timestamp, UnaryOp, validate_plan,
};

use super::sql_render::render_sql;
use super::temporal_pool::{date_pool, timestamp_pool};
use crate::oracle::{DuckDbSession, assert_bag_eq, execute_in_duckdb};
use crate::support::dsl::{
    agg_item, bin, catalog, inputs, int_lit, not_null_col, null_col, numeric_cell, numeric_col,
    numeric_lit, numeric_typmod_col, proj_item, qcol, qref, rename, row, scan, table_rows,
    table_schema, ucol, unary, uref,
};

fn assert_rendered_sql_matches_bag(
    cat: &Catalog,
    plan: &RelationalExpression,
    input_tables: &BTreeMap<TableName, TableInstance>,
    expected: &TableInstance,
) {
    validate_plan(cat, plan).expect("unit-test IR plan must be valid");
    let sql = render_sql(plan);
    let actual = execute_in_duckdb(&sql, cat, input_tables)
        .unwrap_or_else(|err| panic!("DuckDB failed for rendered SQL `{sql}`: {err:?}"));
    assert_bag_eq(expected, &actual).unwrap_or_else(|err| {
        panic!(
            "rendered SQL bag mismatch:\nsql: {sql}\nexpected: {expected:#?}\nactual: {actual:#?}\nerror: {err:?}"
        )
    });
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let batch_outputs = session
        .execute_batch(&sql, cat, std::slice::from_ref(input_tables))
        .unwrap_or_else(|err| panic!("pooled DuckDB failed for rendered SQL `{sql}`: {err:?}"));
    let batch_actual = batch_outputs.first().expect("batch execution must return one output");
    assert_bag_eq(&actual, batch_actual).unwrap_or_else(|err| {
        panic!(
            "pooled DuckDB diverged from oracle::execute_in_duckdb:\nsql: {sql}\noracle: {actual:#?}\npooled: {batch_actual:#?}\nerror: {err:?}"
        )
    });
}

#[test]
fn renders_literals_escaping_and_operators() {
    let cat = catalog(vec![table_schema(
        "a\"b",
        vec![
            null_col("f", SqlType::Bool),
            null_col("x", SqlType::Int),
            null_col("y", SqlType::Int),
        ],
    )]);
    let plan = RelationalExpression::Project {
        input: Box::new(scan("a\"b", Some("t\"1"))),
        items: vec![
            proj_item(ScalarExpression::Literal(Literal::Null), "n"),
            proj_item(int_lit(-7), "i"),
            proj_item(ScalarExpression::Literal(Literal::Bool(true)), "bt"),
            proj_item(ScalarExpression::Literal(Literal::Bool(false)), "bf"),
            proj_item(ScalarExpression::Literal(Literal::Text(String::from("it's"))), "s"),
            proj_item(unary(UnaryOp::Not, qcol("t\"1", "f")), "un"),
            proj_item(unary(UnaryOp::Neg, qcol("t\"1", "x")), "ug"),
            proj_item(unary(UnaryOp::IsNull, qcol("t\"1", "x")), "in"),
            proj_item(unary(UnaryOp::IsNotNull, qcol("t\"1", "x")), "inn"),
            proj_item(bin(BinaryOp::Add, qcol("t\"1", "x"), qcol("t\"1", "y")), "sum_xy"),
        ],
    };
    validate_plan(&cat, &plan).expect("plan must validate");
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT NULL AS "n", -7 AS "i", TRUE AS "bt", FALSE AS "bf", 'it''s' AS "s", "#,
            r#"(NOT ("t""1"."f")) AS "un", (- ("t""1"."x")) AS "ug", "#,
            r#"(("t""1"."x") IS NULL) AS "in", (("t""1"."x") IS NOT NULL) AS "inn", "#,
            r#"(("t""1"."x") + ("t""1"."y")) AS "sum_xy" FROM "public"."a""b" AS "t""1""#,
        )
    );
}

#[test]
fn renders_distinct_flat_project_stacked_filters_and_nested_joins() {
    let cat = catalog(vec![
        table_schema("a", vec![not_null_col("id", SqlType::Int), null_col("x", SqlType::Int)]),
        table_schema(
            "b",
            vec![not_null_col("id", SqlType::Int), not_null_col("a_id", SqlType::Int)],
        ),
        table_schema("c", vec![not_null_col("b_id", SqlType::Int)]),
    ]);
    let inner_join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("a", None)),
        right: Box::new(scan("b", None)),
        on: bin(BinaryOp::Eq, qcol("a", "id"), qcol("b", "a_id")),
    };
    let outer_join = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(inner_join),
        right: Box::new(scan("c", Some("c1"))),
        on: bin(BinaryOp::Neq, qcol("b", "id"), qcol("c1", "b_id")),
    };
    let filter1 = RelationalExpression::Filter {
        input: Box::new(outer_join),
        predicate: bin(BinaryOp::Gt, qcol("a", "x"), int_lit(0)),
    };
    let filter2 = RelationalExpression::Filter {
        input: Box::new(filter1),
        predicate: bin(BinaryOp::Lte, qcol("a", "x"), int_lit(10)),
    };
    let plan = RelationalExpression::Distinct {
        input: Box::new(RelationalExpression::Project {
            input: Box::new(filter2),
            items: vec![proj_item(qcol("a", "id"), "id")],
        }),
    };
    validate_plan(&cat, &plan).expect("plan must validate");
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT DISTINCT "a"."id" AS "id" FROM "#,
            r#"("public"."a" INNER JOIN "public"."b" ON ((("a"."id") = ("b"."a_id")))) "#,
            r#"LEFT JOIN "public"."c" AS "c1" ON ((("b"."id") != ("c1"."b_id"))) "#,
            r#"WHERE (((("a"."x") > (0))) AND ((("a"."x") <= (10))))"#,
        )
    );
}

#[test]
fn renders_project_over_grouped_aggregate() {
    let cat = catalog(vec![table_schema(
        "orders",
        vec![not_null_col("cust", SqlType::Int), null_col("amt", SqlType::Int)],
    )]);
    let grouped_agg = RelationalExpression::Aggregate {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("orders", None)),
            predicate: bin(BinaryOp::Gte, qcol("orders", "amt"), int_lit(0)),
        }),
        group_by: vec![qref("orders", "cust")],
        aggregates: vec![
            agg_item(AggOp::count_star(), "cnt"),
            agg_item(AggOp::of(AggFunc::Count, qref("orders", "amt")), "nn"),
            agg_item(AggOp::of(AggFunc::Sum, qref("orders", "amt")), "total"),
        ],
    };
    let grouped_plan = RelationalExpression::Project {
        input: Box::new(grouped_agg),
        items: vec![
            proj_item(qcol("orders", "cust"), "customer"),
            proj_item(bin(BinaryOp::Sub, ucol("total"), int_lit(1)), "adj"),
        ],
    };
    validate_plan(&cat, &grouped_plan).expect("grouped plan must validate");
    assert_eq!(
        render_sql(&grouped_plan),
        concat!(
            r#"SELECT "cust" AS "customer", (("total") - (1)) AS "adj" FROM ("#,
            r#"SELECT "orders"."cust" AS "cust", COUNT(*) AS "cnt", "#,
            r#"COUNT("orders"."amt") AS "nn", SUM("orders"."amt") AS "total" "#,
            r#"FROM "public"."orders" WHERE (("orders"."amt") >= (0)) GROUP BY "orders"."cust""#,
            r#") AS "__sub0""#,
        )
    );
}

#[test]
fn renders_project_over_global_aggregate() {
    let cat = catalog(vec![table_schema("orders", vec![null_col("amt", SqlType::Int)])]);
    let global_plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Aggregate {
            input: Box::new(scan("orders", None)),
            group_by: Vec::new(),
            aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, qref("orders", "amt")), "total")],
        }),
        items: vec![proj_item(ucol("total"), "total")],
    };
    validate_plan(&cat, &global_plan).expect("global plan must validate");
    assert_eq!(
        render_sql(&global_plan),
        concat!(
            r#"SELECT "total" AS "total" FROM ("#,
            r#"SELECT SUM("orders"."amt") AS "total" FROM "public"."orders""#,
            r#") AS "__sub0""#,
        )
    );
}

#[test]
fn renders_non_canonical_nesting_via_subquery_alias() {
    let cat = catalog(vec![table_schema("t", vec![not_null_col("x", SqlType::Int)])]);
    let inner_proj = RelationalExpression::Project {
        input: Box::new(scan("t", None)),
        items: vec![proj_item(qcol("t", "x"), "x")],
    };
    let outer_proj = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(inner_proj),
            predicate: bin(
                BinaryOp::Or,
                bin(BinaryOp::Lt, ucol("x"), int_lit(0)),
                bin(
                    BinaryOp::And,
                    bin(BinaryOp::Gt, ucol("x"), int_lit(10)),
                    ScalarExpression::Literal(Literal::Bool(true)),
                ),
            ),
        }),
        items: vec![proj_item(ucol("x"), "y")],
    };
    validate_plan(&cat, &outer_proj).expect("nested plan must validate");
    assert_eq!(
        render_sql(&outer_proj),
        concat!(
            r#"SELECT "x" AS "y" FROM (SELECT "t"."x" AS "x" FROM "public"."t") AS "__sub0" "#,
            r#"WHERE (((("x") < (0))) OR ((((("x") > (10))) AND (TRUE))))"#,
        )
    );
}

#[test]
fn renders_distinct_aliases_for_multiple_subquery_join_operands() {
    let cat = catalog(vec![
        table_schema("t0", vec![not_null_col("x", SqlType::Int)]),
        table_schema("t1", vec![not_null_col("y", SqlType::Int)]),
    ]);
    let left_sub = RelationalExpression::Project {
        input: Box::new(scan("t0", None)),
        items: vec![proj_item(ucol("x"), "lx")],
    };
    let right_sub = RelationalExpression::Project {
        input: Box::new(scan("t1", None)),
        items: vec![proj_item(ucol("y"), "ry")],
    };
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(left_sub),
            right: Box::new(right_sub),
            on: bin(BinaryOp::Eq, ucol("lx"), ucol("ry")),
        }),
        items: vec![proj_item(ucol("lx"), "lx"), proj_item(ucol("ry"), "ry")],
    };
    validate_plan(&cat, &plan).expect("join of subqueries must validate");
    let sql = render_sql(&plan);
    assert!(sql.contains(r#"AS "__sub0""#), "expected __sub0 in `{sql}`");
    assert!(sql.contains(r#"AS "__sub1""#), "expected __sub1 in `{sql}`");
    let input_tables = inputs([
        ("t0", table_rows(&["x"], vec![row([CellValue::Int(1)]), row([CellValue::Int(2)])])),
        ("t1", table_rows(&["y"], vec![row([CellValue::Int(2)]), row([CellValue::Int(3)])])),
    ]);
    let expected = table_rows(&["lx", "ry"], vec![row([CellValue::Int(2), CellValue::Int(2)])]);
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

#[test]
fn render_sql_handles_compound_and_empty_aggregates() {
    let cat = catalog(vec![table_schema(
        "t0",
        vec![null_col("group_col", SqlType::Int), null_col("x", SqlType::Int)],
    )]);

    let grouped_plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Aggregate {
            input: Box::new(scan("t0", None)),
            group_by: vec![uref("group_col")],
            aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("x")), "sum_x")],
        }),
        items: vec![
            proj_item(ucol("group_col"), "group_col"),
            proj_item(bin(BinaryOp::Add, ucol("sum_x"), int_lit(1)), "sum_plus_one"),
            proj_item(bin(BinaryOp::Add, ucol("sum_x"), ucol("group_col")), "sum_plus_group"),
        ],
    };
    let grouped_inputs = inputs([(
        "t0",
        table_rows(
            &["group_col", "x"],
            vec![
                row([CellValue::Int(10), CellValue::Int(5)]),
                row([CellValue::Int(10), CellValue::Int(7)]),
                row([CellValue::Int(20), CellValue::Null]),
                row([CellValue::Null, CellValue::Int(3)]),
            ],
        ),
    )]);
    let grouped_expected = table_rows(
        &["group_col", "sum_plus_one", "sum_plus_group"],
        vec![
            row([CellValue::Int(10), CellValue::Int(13), CellValue::Int(22)]),
            row([CellValue::Int(20), CellValue::Null, CellValue::Null]),
            row([CellValue::Null, CellValue::Int(4), CellValue::Null]),
        ],
    );
    assert_rendered_sql_matches_bag(&cat, &grouped_plan, &grouped_inputs, &grouped_expected);

    let ungrouped_plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Aggregate {
            input: Box::new(scan("t0", None)),
            group_by: Vec::new(),
            aggregates: vec![
                agg_item(AggOp::of(AggFunc::Sum, uref("x")), "sum_x"),
                agg_item(AggOp::count_star(), "row_count"),
            ],
        }),
        items: vec![
            proj_item(bin(BinaryOp::Add, ucol("sum_x"), int_lit(1)), "sum_plus_one"),
            proj_item(ucol("row_count"), "row_count"),
        ],
    };
    let empty_inputs = inputs([("t0", table_rows(&["group_col", "x"], Vec::new()))]);
    let ungrouped_expected =
        table_rows(&["sum_plus_one", "row_count"], vec![row([CellValue::Null, CellValue::Int(0)])]);
    assert_rendered_sql_matches_bag(&cat, &ungrouped_plan, &empty_inputs, &ungrouped_expected);
}

#[test]
fn render_sql_handles_self_join_aliases_and_distinct_nulls() {
    let cat = catalog(vec![table_schema(
        "t0",
        vec![not_null_col("id", SqlType::Int), null_col("parent_id", SqlType::Int)],
    )]);
    let input_tables = inputs([(
        "t0",
        table_rows(
            &["id", "parent_id"],
            vec![
                row([CellValue::Int(1), CellValue::Null]),
                row([CellValue::Int(2), CellValue::Int(1)]),
                row([CellValue::Int(3), CellValue::Null]),
                row([CellValue::Int(4), CellValue::Int(1)]),
                row([CellValue::Int(5), CellValue::Int(99)]),
            ],
        ),
    )]);
    let self_join_plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(scan("t0", Some("a"))),
            right: Box::new(scan("t0", Some("b"))),
            on: bin(BinaryOp::Eq, qcol("a", "parent_id"), qcol("b", "id")),
        }),
        items: vec![proj_item(qcol("a", "id"), "a_id"), proj_item(qcol("b", "id"), "b_id")],
    };
    let self_join_expected = table_rows(
        &["a_id", "b_id"],
        vec![
            row([CellValue::Int(1), CellValue::Null]),
            row([CellValue::Int(2), CellValue::Int(1)]),
            row([CellValue::Int(3), CellValue::Null]),
            row([CellValue::Int(4), CellValue::Int(1)]),
            row([CellValue::Int(5), CellValue::Null]),
        ],
    );
    assert_rendered_sql_matches_bag(&cat, &self_join_plan, &input_tables, &self_join_expected);

    let distinct_plan = RelationalExpression::Distinct {
        input: Box::new(RelationalExpression::Project {
            input: Box::new(scan("t0", None)),
            items: vec![proj_item(ucol("parent_id"), "parent_id")],
        }),
    };
    let distinct_expected = table_rows(
        &["parent_id"],
        vec![row([CellValue::Null]), row([CellValue::Int(1)]), row([CellValue::Int(99)])],
    );
    assert_rendered_sql_matches_bag(&cat, &distinct_plan, &input_tables, &distinct_expected);
}

#[test]
fn render_sql_preserves_filtered_join_operand_aliases() {
    let cat = catalog(vec![
        table_schema("t0", vec![not_null_col("id", SqlType::Int)]),
        table_schema(
            "t1",
            vec![not_null_col("id", SqlType::Int), not_null_col("left_id", SqlType::Int)],
        ),
    ]);
    let input_tables = inputs([
        ("t0", table_rows(&["id"], vec![row([CellValue::Int(1)]), row([CellValue::Int(2)])])),
        (
            "t1",
            table_rows(
                &["id", "left_id"],
                vec![
                    row([CellValue::Int(10), CellValue::Int(2)]),
                    row([CellValue::Int(11), CellValue::Int(1)]),
                ],
            ),
        ),
    ]);
    let joined = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("t0", Some("a"))),
            predicate: bin(BinaryOp::Gt, qcol("a", "id"), int_lit(1)),
        }),
        right: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("t1", Some("b"))),
            predicate: bin(BinaryOp::Gt, qcol("b", "id"), int_lit(0)),
        }),
        on: bin(BinaryOp::Eq, qcol("a", "id"), qcol("b", "left_id")),
    };
    let plan = RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![proj_item(qcol("a", "id"), "a_id"), proj_item(qcol("b", "id"), "b_id")],
    };
    let expected =
        table_rows(&["a_id", "b_id"], vec![row([CellValue::Int(2), CellValue::Int(10)])]);
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

#[test]
fn render_sql_skips_scan_aliases_when_allocating_subquery_aliases() {
    let cat = catalog(vec![
        table_schema("t0", vec![not_null_col("x", SqlType::Int)]),
        table_schema("t1", vec![not_null_col("y", SqlType::Int)]),
    ]);
    let right_sub = RelationalExpression::Project {
        input: Box::new(scan("t1", None)),
        items: vec![proj_item(qcol("t1", "y"), "ry")],
    };
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(scan("t0", Some("__sub0"))),
            right: Box::new(right_sub),
            on: bin(BinaryOp::Eq, qcol("__sub0", "x"), ucol("ry")),
        }),
        items: vec![proj_item(qcol("__sub0", "x"), "lx"), proj_item(ucol("ry"), "ry")],
    };
    validate_plan(&cat, &plan).expect("join with __sub0 scan alias must validate");
    let sql = render_sql(&plan);
    assert!(sql.contains(r#""public"."t0" AS "__sub0""#), "expected scan alias __sub0 in `{sql}`");
    assert!(sql.contains(r#"AS "__sub1""#), "expected generated subquery alias __sub1 in `{sql}`");
    assert_eq!(sql.matches(r#"AS "__sub0""#).count(), 1, "expected __sub0 only once in `{sql}`");
    let input_tables = inputs([
        ("t0", table_rows(&["x"], vec![row([CellValue::Int(1)]), row([CellValue::Int(2)])])),
        ("t1", table_rows(&["y"], vec![row([CellValue::Int(2)]), row([CellValue::Int(3)])])),
    ]);
    let expected = table_rows(&["lx", "ry"], vec![row([CellValue::Int(2), CellValue::Int(2)])]);
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

const RENAME_ORDER_COLUMNS: [&str; 3] = ["id", "customer_id", "amount"];

fn rename_orders_customers_catalog() -> Catalog {
    catalog(vec![
        table_schema(
            "orders",
            vec![
                not_null_col("id", SqlType::Int),
                null_col("customer_id", SqlType::Int),
                null_col("amount", SqlType::Int),
            ],
        ),
        table_schema("customers", vec![not_null_col("id", SqlType::Int)]),
    ])
}

fn rename_orders_customers_inputs() -> BTreeMap<TableName, TableInstance> {
    let duplicate_order = row([CellValue::Int(1), CellValue::Int(10), CellValue::Int(5)]);
    let orders = vec![
        duplicate_order.clone(),
        duplicate_order,
        row([CellValue::Int(2), CellValue::Null, CellValue::Null]),
        row([CellValue::Int(3), CellValue::Int(20), CellValue::Int(7)]),
    ];
    let customers =
        vec![row([CellValue::Int(10)]), row([CellValue::Int(20)]), row([CellValue::Int(30)])];
    inputs([
        ("orders", table_rows(&RENAME_ORDER_COLUMNS, orders)),
        ("customers", table_rows(&["id"], customers)),
    ])
}

#[test]
fn render_sql_left_joins_renamed_aggregate_with_null_padding() {
    let totals = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![qref("orders", "customer_id")],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, qref("orders", "amount")), "total")],
    };
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(scan("customers", Some("c"))),
            right: Box::new(rename(totals, "t")),
            on: bin(BinaryOp::Eq, qcol("c", "id"), qcol("t", "customer_id")),
        }),
        items: vec![proj_item(qcol("c", "id"), "id"), proj_item(qcol("t", "total"), "total")],
    };
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT "c"."id" AS "id", "t"."total" AS "total" FROM "public"."customers" AS "c" "#,
            r#"LEFT JOIN (SELECT "orders"."customer_id" AS "customer_id", "#,
            r#"SUM("orders"."amount") AS "total" FROM "public"."orders" "#,
            r#"GROUP BY "orders"."customer_id") AS "t" ON ((("c"."id") = ("t"."customer_id")))"#,
        )
    );
    let expected = table_rows(
        &["id", "total"],
        vec![
            row([CellValue::Int(10), CellValue::Int(10)]),
            row([CellValue::Int(20), CellValue::Int(7)]),
            row([CellValue::Int(30), CellValue::Null]),
        ],
    );
    let (cat, input_tables) = (rename_orders_customers_catalog(), rename_orders_customers_inputs());
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

fn temporal_literal_cases() -> Vec<(Literal, CellValue)> {
    let dates = date_pool().into_iter().map(|date| (Literal::Date(date), CellValue::Date(date)));
    let timestamps = timestamp_pool()
        .into_iter()
        .map(|timestamp| (Literal::Timestamp(timestamp), CellValue::Timestamp(timestamp)));
    let instants = timestamp_pool()
        .into_iter()
        .map(|timestamp| (Literal::TimestampTz(timestamp), CellValue::TimestampTz(timestamp)));
    dates.chain(timestamps).chain(instants).collect()
}

#[test]
fn renders_temporal_literals_in_duckdb_syntax() {
    let bc_date = Date::from_civil(CivilDate::new(0, 12, 31)).expect("valid date");
    let half_second = CivilTime { hour: 12, minute: 0, second: 0, microsecond: 500_000 };
    let instant = Timestamp::from_civil(CivilDate::new(2026, 11, 1), half_second).expect("valid");
    let plan = RelationalExpression::Project {
        input: Box::new(scan("t", None)),
        items: vec![
            proj_item(ScalarExpression::Literal(Literal::Date(bc_date)), "d"),
            proj_item(ScalarExpression::Literal(Literal::Timestamp(Timestamp::INFINITY)), "ts"),
            proj_item(ScalarExpression::Literal(Literal::TimestampTz(instant)), "tz"),
        ],
    };
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT DATE '0001-12-31 (BC)' AS "d", TIMESTAMP 'infinity' AS "ts", "#,
            r#"TIMESTAMPTZ '2026-11-01 12:00:00.500000+00' AS "tz" FROM "public"."t""#,
        )
    );
}

#[test]
fn duckdb_parses_every_rendered_temporal_pool_literal_to_the_same_value() {
    let cat = catalog(vec![table_schema("t", vec![not_null_col("x", SqlType::Int)])]);
    let cases = temporal_literal_cases();
    let aliases: Vec<String> = (0..cases.len()).map(|idx| format!("v{idx}")).collect();
    let items = cases
        .iter()
        .zip(&aliases)
        .map(|((literal, _), alias)| proj_item(ScalarExpression::Literal(literal.clone()), alias))
        .collect();
    let plan = RelationalExpression::Project { input: Box::new(scan("t", None)), items };
    let one_row = inputs([("t", table_rows(&["x"], vec![row([CellValue::Int(1)])]))]);
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let cells = cases.into_iter().map(|(_, cell)| cell).collect();
    let expected = table_rows(&alias_refs, vec![Row { cells }]);
    assert_rendered_sql_matches_bag(&cat, &plan, &one_row, &expected);
}

const ALL_TYPES: [SqlType; 8] = [
    SqlType::Int,
    SqlType::Bool,
    SqlType::Text,
    SqlType::Date,
    SqlType::Timestamp,
    SqlType::TimestampTz,
    SqlType::Numeric,
    SqlType::Opaque,
];

fn typed_null(ty: SqlType) -> ScalarExpression {
    ScalarExpression::Literal(Literal::TypedNull(ty))
}

#[test]
fn duckdb_types_every_rendered_typed_null_like_a_column_of_that_type() {
    let columns: Vec<String> = (0..ALL_TYPES.len()).map(|idx| format!("c{idx}")).collect();
    let cat = catalog(vec![table_schema(
        "t",
        ALL_TYPES.iter().zip(&columns).map(|(&ty, name)| null_col(name, ty)).collect(),
    )]);
    let items = ALL_TYPES
        .iter()
        .zip(&columns)
        .flat_map(|(&ty, name)| {
            [proj_item(ucol(name), name), proj_item(typed_null(ty), &format!("n{name}"))]
        })
        .collect();
    let plan = RelationalExpression::Project { input: Box::new(scan("t", None)), items };
    validate_plan(&cat, &plan).expect("typed NULL projection must validate");
    let rendered = render_sql(&plan);
    assert!(rendered.contains(r#"CAST(NULL AS TIMESTAMPTZ) AS "nc5""#), "{rendered}");
    assert!(rendered.contains(r#"CAST(NULL AS DECIMAL(38, 6)) AS "nc6""#), "{rendered}");
    assert!(rendered.contains(r#"CAST(NULL AS VARCHAR) AS "nc7""#), "{rendered}");

    let typeofs = columns
        .iter()
        .map(|name| format!(r#"typeof("{name}") AS "{name}", typeof("n{name}") AS "n{name}""#))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {typeofs} FROM ({rendered})");
    let nulls = row(ALL_TYPES.map(|_| CellValue::Null));
    let one_row = inputs([(
        "t",
        table_rows(&columns.iter().map(String::as_str).collect::<Vec<_>>(), vec![nulls]),
    )]);
    let actual = execute_in_duckdb(&sql, &cat, &one_row)
        .unwrap_or_else(|err| panic!("DuckDB failed for `{sql}`: {err:?}"));
    let [types] = actual.rows.as_slice() else { panic!("one row expected: {actual:?}") };
    for (ty, pair) in ALL_TYPES.iter().zip(types.cells.chunks(2)) {
        let [column_type, null_type] = pair else { panic!("typeof pairs: {types:?}") };
        assert_eq!(column_type, null_type, "{ty}: a typed NULL must have its column's DuckDB type");
        assert!(matches!(column_type, CellValue::Text(_)), "{ty}: {column_type:?}");
    }
}

#[test]
fn rendered_typed_nulls_follow_three_valued_logic_in_duckdb() {
    let cat = catalog(vec![table_schema(
        "t",
        vec![not_null_col("x", SqlType::Int), null_col("d", SqlType::Date)],
    )]);
    let null_bool = || typed_null(SqlType::Bool);
    let plan = RelationalExpression::Project {
        input: Box::new(scan("t", None)),
        items: vec![
            proj_item(bin(BinaryOp::Lt, ucol("d"), typed_null(SqlType::Date)), "d_lt"),
            proj_item(bin(BinaryOp::Eq, typed_null(SqlType::Int), ucol("x")), "x_eq"),
            proj_item(
                bin(BinaryOp::And, null_bool(), ScalarExpression::Literal(Literal::Bool(false))),
                "and_f",
            ),
            proj_item(
                bin(BinaryOp::Or, null_bool(), ScalarExpression::Literal(Literal::Bool(true))),
                "or_t",
            ),
            proj_item(unary(UnaryOp::Not, null_bool()), "not_n"),
            proj_item(unary(UnaryOp::IsNull, typed_null(SqlType::Timestamp)), "is_n"),
            proj_item(bin(BinaryOp::Add, typed_null(SqlType::Int), ucol("x")), "plus"),
            proj_item(typed_null(SqlType::Text), "s"),
        ],
    };
    let date = Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date");
    let input_tables = inputs([(
        "t",
        table_rows(
            &["x", "d"],
            vec![
                row([CellValue::Int(1), CellValue::Date(date)]),
                row([CellValue::Int(1), CellValue::Date(date)]),
                row([CellValue::Int(2), CellValue::Null]),
            ],
        ),
    )]);
    let expected_row = row([
        CellValue::Null,
        CellValue::Null,
        CellValue::Bool(false),
        CellValue::Bool(true),
        CellValue::Null,
        CellValue::Bool(true),
        CellValue::Null,
        CellValue::Null,
    ]);
    let expected = table_rows(
        &["d_lt", "x_eq", "and_f", "or_t", "not_n", "is_n", "plus", "s"],
        vec![expected_row.clone(), expected_row.clone(), expected_row],
    );
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);

    let empty = inputs([("t", table_rows(&["x", "d"], Vec::new()))]);
    let no_rows =
        table_rows(&["d_lt", "x_eq", "and_f", "or_t", "not_n", "is_n", "plus", "s"], Vec::new());
    assert_rendered_sql_matches_bag(&cat, &plan, &empty, &no_rows);
}

#[test]
fn renders_three_part_column_refs_for_cross_schema_same_name_join() {
    let s1_orders = TableName::qualified("s1", "orders");
    let s2_orders = TableName::qualified("s2", "orders");
    let cat = catalog(vec![
        (s1_orders.clone(), TableSchema { columns: vec![not_null_col("id", SqlType::Int)] }),
        (
            s2_orders.clone(),
            TableSchema {
                columns: vec![not_null_col("id", SqlType::Int), null_col("note", SqlType::Text)],
            },
        ),
    ]);
    let s1_id =
        ScalarExpression::Column(ColumnRef::qualified(s1_orders.clone(), ColumnName::new("id")));
    let s2_id =
        ScalarExpression::Column(ColumnRef::qualified(s2_orders.clone(), ColumnName::new("id")));
    let s2_note =
        ScalarExpression::Column(ColumnRef::qualified(s2_orders.clone(), ColumnName::new("note")));
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(RelationalExpression::Scan { table: s1_orders.clone(), alias: None }),
            right: Box::new(RelationalExpression::Scan { table: s2_orders.clone(), alias: None }),
            on: bin(BinaryOp::Eq, s1_id.clone(), s2_id),
        }),
        items: vec![proj_item(s1_id, "order_id"), proj_item(s2_note, "note")],
    };
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT "s1"."orders"."id" AS "order_id", "s2"."orders"."note" AS "note" "#,
            r#"FROM "s1"."orders" LEFT JOIN "s2"."orders" "#,
            r#"ON ((("s1"."orders"."id") = ("s2"."orders"."id")))"#,
        )
    );
    let input_tables = BTreeMap::from([
        (s1_orders, table_rows(&["id"], vec![row([CellValue::Int(1)]), row([CellValue::Int(2)])])),
        (
            s2_orders,
            table_rows(
                &["id", "note"],
                vec![row([CellValue::Int(1), CellValue::Text(String::from("ok"))])],
            ),
        ),
    ]);
    let expected = table_rows(
        &["order_id", "note"],
        vec![
            row([CellValue::Int(1), CellValue::Text(String::from("ok"))]),
            row([CellValue::Int(2), CellValue::Null]),
        ],
    );
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

fn q3col(table: &TableName, col: &str) -> ScalarExpression {
    ScalarExpression::Column(ColumnRef::qualified(table.clone(), ColumnName::new(col)))
}

fn filtered_cross_schema_orders_fixture()
-> (TableName, TableName, Catalog, RelationalExpression, BTreeMap<TableName, TableInstance>) {
    let s1 = TableName::qualified("s1", "orders");
    let s2 = TableName::qualified("s2", "orders");
    let cat = catalog(vec![
        (
            s1.clone(),
            TableSchema {
                columns: vec![not_null_col("id", SqlType::Int), null_col("amt", SqlType::Int)],
            },
        ),
        (
            s2.clone(),
            TableSchema {
                columns: vec![not_null_col("id", SqlType::Int), null_col("note", SqlType::Text)],
            },
        ),
    ]);
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(RelationalExpression::Filter {
            input: Box::new(RelationalExpression::Scan { table: s1.clone(), alias: None }),
            predicate: bin(BinaryOp::Gt, q3col(&s1, "id"), int_lit(0)),
        }),
        right: Box::new(RelationalExpression::Filter {
            input: Box::new(RelationalExpression::Scan { table: s2.clone(), alias: None }),
            predicate: unary(UnaryOp::IsNotNull, q3col(&s2, "note")),
        }),
        on: bin(BinaryOp::Eq, q3col(&s1, "id"), q3col(&s2, "id")),
    };
    let dup = row([CellValue::Int(1), CellValue::Int(5)]);
    let input_tables = BTreeMap::from([
        (
            s1.clone(),
            table_rows(
                &["id", "amt"],
                vec![
                    row([CellValue::Int(0), CellValue::Int(1)]),
                    dup.clone(),
                    dup,
                    row([CellValue::Int(2), CellValue::Null]),
                    row([CellValue::Int(12), CellValue::Int(9)]),
                ],
            ),
        ),
        (
            s2.clone(),
            table_rows(
                &["id", "note"],
                vec![
                    row([CellValue::Int(1), CellValue::Text(String::from("paid"))]),
                    row([CellValue::Int(2), CellValue::Null]),
                ],
            ),
        ),
    ]);
    (s1, s2, cat, joined, input_tables)
}

#[test]
fn renders_and_replays_filtered_unaliased_cross_schema_same_name_join() {
    let (s1, s2, cat, joined, input_tables) = filtered_cross_schema_orders_fixture();
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(joined),
            predicate: bin(BinaryOp::Lt, q3col(&s1, "id"), int_lit(10)),
        }),
        items: vec![
            proj_item(q3col(&s1, "id"), "order_id"),
            proj_item(q3col(&s1, "amt"), "amt"),
            proj_item(q3col(&s2, "note"), "note"),
        ],
    };
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT "__sub0"."id" AS "order_id", "__sub0"."amt" AS "amt", "__sub1"."note" AS "note" "#,
            r#"FROM (SELECT * FROM "s1"."orders" WHERE (("s1"."orders"."id") > (0))) AS "__sub0" "#,
            r#"LEFT JOIN (SELECT * FROM "s2"."orders" WHERE (("s2"."orders"."note") IS NOT NULL)) AS "__sub1" "#,
            r#"ON ((("__sub0"."id") = ("__sub1"."id"))) "#,
            r#"WHERE (("__sub0"."id") < (10))"#,
        )
    );

    let matched =
        row([CellValue::Int(1), CellValue::Int(5), CellValue::Text(String::from("paid"))]);
    let expected = table_rows(
        &["order_id", "amt", "note"],
        vec![matched.clone(), matched, row([CellValue::Int(2), CellValue::Null, CellValue::Null])],
    );
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);

    let empty_tables = BTreeMap::from([
        (s1, table_rows(&["id", "amt"], Vec::new())),
        (s2, table_rows(&["id", "note"], Vec::new())),
    ]);
    assert_rendered_sql_matches_bag(
        &cat,
        &plan,
        &empty_tables,
        &table_rows(&["order_id", "amt", "note"], Vec::new()),
    );
}

#[test]
fn renders_and_replays_grouped_filtered_unaliased_cross_schema_join() {
    let (s1, s2, cat, joined, input_tables) = filtered_cross_schema_orders_fixture();
    let grouped_plan = RelationalExpression::Aggregate {
        input: Box::new(joined),
        group_by: vec![ColumnRef::qualified(s1.clone(), ColumnName::new("id"))],
        aggregates: vec![
            agg_item(
                AggOp::of(AggFunc::Sum, ColumnRef::qualified(s1, ColumnName::new("amt"))),
                "total",
            ),
            agg_item(
                AggOp::of(AggFunc::Count, ColumnRef::qualified(s2, ColumnName::new("note"))),
                "notes",
            ),
        ],
    };
    let grouped_expected = table_rows(
        &["id", "total", "notes"],
        vec![
            row([CellValue::Int(1), CellValue::Int(10), CellValue::Int(2)]),
            row([CellValue::Int(2), CellValue::Null, CellValue::Int(0)]),
            row([CellValue::Int(12), CellValue::Int(9), CellValue::Int(0)]),
        ],
    );
    assert_rendered_sql_matches_bag(&cat, &grouped_plan, &input_tables, &grouped_expected);
}

#[test]
fn renders_and_replays_nested_filtered_unaliased_join_with_mixed_qualifiers() {
    let s1 = TableName::qualified("s1", "orders");
    let s2 = TableName::qualified("s2", "orders");
    let s3 = TableName::qualified("s3", "items");
    let cat = catalog(vec![
        (s1.clone(), TableSchema { columns: vec![not_null_col("id", SqlType::Int)] }),
        (s2.clone(), TableSchema { columns: vec![not_null_col("id", SqlType::Int)] }),
        (
            s3.clone(),
            TableSchema {
                columns: vec![
                    not_null_col("order_id", SqlType::Int),
                    not_null_col("sku", SqlType::Text),
                ],
            },
        ),
    ]);
    let inner_join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(RelationalExpression::Filter {
            input: Box::new(RelationalExpression::Scan { table: s1.clone(), alias: None }),
            predicate: bin(BinaryOp::Gte, q3col(&s1, "id"), int_lit(1)),
        }),
        right: Box::new(RelationalExpression::Scan { table: s2.clone(), alias: None }),
        on: bin(BinaryOp::Eq, q3col(&s1, "id"), q3col(&s2, "id")),
    };
    let outer_join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(inner_join),
        right: Box::new(RelationalExpression::Filter {
            input: Box::new(RelationalExpression::Scan { table: s3.clone(), alias: None }),
            predicate: bin(BinaryOp::Gt, qcol("items", "order_id"), int_lit(0)),
        }),
        on: bin(BinaryOp::Eq, q3col(&s1, "id"), qcol("items", "order_id")),
    };
    let plan = RelationalExpression::Project {
        input: Box::new(outer_join),
        items: vec![proj_item(q3col(&s1, "id"), "id"), proj_item(qcol("items", "sku"), "sku")],
    };
    let input_tables = BTreeMap::from([
        (s1, table_rows(&["id"], vec![row([CellValue::Int(1)]), row([CellValue::Int(2)])])),
        (s2, table_rows(&["id"], vec![row([CellValue::Int(1)])])),
        (
            s3,
            table_rows(
                &["order_id", "sku"],
                vec![
                    row([CellValue::Int(1), CellValue::Text(String::from("widget"))]),
                    row([CellValue::Int(2), CellValue::Text(String::from("skip"))]),
                ],
            ),
        ),
    ]);
    let expected = table_rows(
        &["id", "sku"],
        vec![row([CellValue::Int(1), CellValue::Text(String::from("widget"))])],
    );
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

#[test]
fn renders_numeric_literals_and_typed_nulls_with_explicit_decimal_scales() {
    let plan = RelationalExpression::Project {
        input: Box::new(scan("t", None)),
        items: vec![
            proj_item(numeric_lit("12.5"), "a"),
            proj_item(numeric_lit("-0.001"), "b"),
            proj_item(numeric_lit("7"), "c"),
            proj_item(typed_null(SqlType::Numeric), "d"),
        ],
    };
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT CAST('12.5' AS DECIMAL(38, 1)) AS "a", CAST('-0.001' AS DECIMAL(38, 3)) AS "b", "#,
            r#"CAST('7' AS DECIMAL(38, 0)) AS "c", CAST(NULL AS DECIMAL(38, 6)) AS "d" FROM "public"."t""#,
        )
    );
}

fn mixed_numeric_catalog() -> Catalog {
    catalog(vec![table_schema(
        "t",
        vec![
            null_col("i", SqlType::Int),
            numeric_typmod_col("n", true, 10, 2),
            numeric_col("u", true),
        ],
    )])
}

fn mixed_numeric_inputs() -> BTreeMap<TableName, TableInstance> {
    inputs([(
        "t",
        table_rows(
            &["i", "n", "u"],
            vec![
                row([CellValue::Int(2), numeric_cell("1.5"), numeric_cell("-0.000001")]),
                row([CellValue::Int(2), numeric_cell("1.5"), numeric_cell("-0.000001")]),
                row([CellValue::Null, numeric_cell("-12345678.99"), CellValue::Null]),
                row([CellValue::Int(-3), CellValue::Null, numeric_cell("999999999999.999999")]),
            ],
        ),
    )])
}

#[test]
fn duckdb_evaluates_rendered_mixed_int_numeric_arithmetic_exactly() {
    let plan = RelationalExpression::Project {
        input: Box::new(scan("t", None)),
        items: vec![
            proj_item(bin(BinaryOp::Add, ucol("i"), ucol("n")), "i_plus_n"),
            proj_item(bin(BinaryOp::Sub, ucol("u"), ucol("i")), "u_minus_i"),
            proj_item(bin(BinaryOp::Add, ucol("n"), ucol("u")), "n_plus_u"),
            proj_item(
                unary(UnaryOp::Neg, bin(BinaryOp::Sub, ucol("n"), numeric_lit("0.25"))),
                "neg",
            ),
            proj_item(bin(BinaryOp::Eq, ucol("n"), numeric_lit("1.50")), "n_eq"),
            proj_item(bin(BinaryOp::Lt, ucol("i"), ucol("n")), "i_lt_n"),
        ],
    };
    let expected_duplicate = row([
        numeric_cell("3.5"),
        numeric_cell("-2.000001"),
        numeric_cell("1.499999"),
        numeric_cell("-1.25"),
        CellValue::Bool(true),
        CellValue::Bool(false),
    ]);
    let expected = table_rows(
        &["i_plus_n", "u_minus_i", "n_plus_u", "neg", "n_eq", "i_lt_n"],
        vec![
            expected_duplicate.clone(),
            expected_duplicate,
            row([
                CellValue::Null,
                CellValue::Null,
                CellValue::Null,
                numeric_cell("12345679.24"),
                CellValue::Bool(false),
                CellValue::Null,
            ]),
            row([
                CellValue::Null,
                numeric_cell("1000000000002.999999"),
                CellValue::Null,
                CellValue::Null,
                CellValue::Null,
                CellValue::Null,
            ]),
        ],
    );
    assert_rendered_sql_matches_bag(
        &mixed_numeric_catalog(),
        &plan,
        &mixed_numeric_inputs(),
        &expected,
    );
}

#[test]
fn duckdb_sums_rendered_numeric_columns_exactly_and_null_over_no_values() {
    let plan = RelationalExpression::Aggregate {
        input: Box::new(scan("t", None)),
        group_by: Vec::new(),
        aggregates: vec![
            agg_item(AggOp::of(AggFunc::Sum, uref("n")), "sum_n"),
            agg_item(AggOp::of(AggFunc::Sum, uref("u")), "sum_u"),
            agg_item(AggOp::of(AggFunc::Sum, uref("i")), "sum_i"),
        ],
    };
    let cat = mixed_numeric_catalog();
    let totals = table_rows(
        &["sum_n", "sum_u", "sum_i"],
        vec![row([
            numeric_cell("-12345675.99"),
            numeric_cell("999999999999.999997"),
            CellValue::Int(1),
        ])],
    );
    assert_rendered_sql_matches_bag(&cat, &plan, &mixed_numeric_inputs(), &totals);

    let empty = inputs([("t", table_rows(&["i", "n", "u"], Vec::new()))]);
    // SQL SUM over zero non-NULL rows returns NULL for numeric and int columns alike.
    let all_null = table_rows(
        &["sum_n", "sum_u", "sum_i"],
        vec![row([CellValue::Null, CellValue::Null, CellValue::Null])],
    );
    assert_rendered_sql_matches_bag(&cat, &plan, &empty, &all_null);
}

#[test]
fn renders_ordered_limit_with_hidden_qualified_key_and_explicit_nulls() {
    use sqlws_ir::{LimitId, NullPlacement, OrderKey, OrderedLimit, SortDirection};

    let cat = catalog(vec![table_schema(
        "t",
        vec![not_null_col("x", SqlType::Int), null_col("k", SqlType::Int)],
    )]);
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Limit {
            input: Box::new(scan("t", Some("a"))),
            limit: OrderedLimit {
                id: LimitId(1),
                count: 1,
                keys: vec![OrderKey {
                    expr: qcol("a", "k"),
                    direction: SortDirection::Desc,
                    nulls: NullPlacement::First,
                }],
            },
        }),
        items: vec![proj_item(qcol("a", "x"), "x")],
    };
    let data = inputs([(
        "t",
        table_rows(
            &["x", "k"],
            vec![
                row([CellValue::Int(1), CellValue::Int(9)]),
                row([CellValue::Int(2), CellValue::Null]),
            ],
        ),
    )]);
    let expected = table_rows(&["x"], vec![row([CellValue::Int(2)])]);
    assert_rendered_sql_matches_bag(&cat, &plan, &data, &expected);
}

#[test]
fn renders_count_distinct_without_changing_other_aggregates() {
    let cat = catalog(vec![table_schema("t", vec![null_col("v", SqlType::Int)])]);
    let plan = RelationalExpression::Aggregate {
        input: Box::new(scan("t", None)),
        group_by: vec![],
        aggregates: vec![
            agg_item(AggOp::distinct(AggFunc::Count, uref("v")), "n"),
            agg_item(AggOp::of(AggFunc::Count, uref("v")), "all_n"),
            agg_item(AggOp::of(AggFunc::Sum, uref("v")), "total"),
        ],
    };
    let data = inputs([(
        "t",
        table_rows(
            &["v"],
            vec![row([CellValue::Int(5)]), row([CellValue::Int(5)]), row([CellValue::Null])],
        ),
    )]);
    let expected = table_rows(
        &["n", "all_n", "total"],
        vec![row([CellValue::Int(1), CellValue::Int(2), CellValue::Int(10)])],
    );
    assert_rendered_sql_matches_bag(&cat, &plan, &data, &expected);
}

#[test]
fn semijoin_and_anti_join_preserve_left_duplicates_in_duckdb() {
    let cat = catalog(vec![
        table_schema("orders", vec![null_col("id", SqlType::Int)]),
        table_schema("payments", vec![null_col("id", SqlType::Int)]),
    ]);
    let one = row([CellValue::Int(1)]);
    let null = row([CellValue::Null]);
    let left = table_rows(&["id"], vec![one.clone(), one.clone(), null.clone()]);
    let right = left.clone();
    let db = inputs([("orders", left.clone()), ("payments", right)]);
    let empty = table_rows(&["id"], vec![]);
    let without = inputs([("orders", left.clone()), ("payments", empty.clone())]);
    for (kind, expected, absent) in
        [(JoinKind::Semi, vec![one.clone(), one], empty), (JoinKind::Anti, vec![null], left)]
    {
        let plan = RelationalExpression::Join {
            kind,
            left: Box::new(scan("orders", Some("o"))),
            right: Box::new(scan("payments", Some("p"))),
            on: bin(BinaryOp::Eq, qcol("o", "id"), qcol("p", "id")),
        };
        assert_rendered_sql_matches_bag(&cat, &plan, &db, &table_rows(&["id"], expected));
        assert_rendered_sql_matches_bag(&cat, &plan, &without, &absent);
    }
}
