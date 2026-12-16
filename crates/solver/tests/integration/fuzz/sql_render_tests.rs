use std::collections::BTreeMap;

use sqlws_ir::CellValue::{Bool, Int, Null};
use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, BinaryOp, Catalog, CellValue, CivilDate, CivilTime,
    ColumnDef, ColumnRef, Date, JoinKind, LimitId, Literal, NullPlacement, OrderKey, OrderedLimit,
    ProjectionItem, RelationalExpression, Row, ScalarExpression, SortDirection, SqlType,
    TableInstance, TableName, TableSchema, Timestamp, UnaryOp, validate_plan,
};

use super::sql_render::render_sql;
use super::temporal_pool::{date_pool, timestamp_pool};
use crate::oracle::{DuckDbSession, assert_bag_eq, execute_in_duckdb};
use crate::support::dsl::{
    agg_item, bin, catalog, inputs, int_lit, not_null_col, null_col, numeric_cell, numeric_col,
    numeric_lit, numeric_typmod_col, proj_item, q3col, q3ref, qcol, qref, rename, row, scan,
    table_rows, table_schema, typed_null_lit, ucol, unary, uref,
};

type Tables = BTreeMap<TableName, TableInstance>;

fn project(input: RelationalExpression, items: Vec<ProjectionItem>) -> RelationalExpression {
    RelationalExpression::Project { input: Box::new(input), items }
}

fn filter(input: RelationalExpression, predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(input), predicate }
}

fn join(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
    on: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

fn aggregate(
    input: RelationalExpression,
    group_by: Vec<ColumnRef>,
    aggregates: Vec<AggregateExpression>,
) -> RelationalExpression {
    RelationalExpression::Aggregate { input: Box::new(input), group_by, aggregates }
}

fn distinct(input: RelationalExpression) -> RelationalExpression {
    RelationalExpression::Distinct { input: Box::new(input) }
}

fn scan_table(table: &TableName) -> RelationalExpression {
    RelationalExpression::Scan { table: table.clone(), alias: None }
}

fn table_of(table: &TableName, columns: Vec<ColumnDef>) -> (TableName, TableSchema) {
    (table.clone(), TableSchema { columns })
}

fn int_col(name: &str) -> ColumnDef {
    not_null_col(name, SqlType::Int)
}

fn nullable_int_col(name: &str) -> ColumnDef {
    null_col(name, SqlType::Int)
}

fn lit(literal: Literal) -> ScalarExpression {
    ScalarExpression::Literal(literal)
}

fn sum(column: ColumnRef) -> AggOp {
    AggOp::of(AggFunc::Sum, column)
}

fn count(column: ColumnRef) -> AggOp {
    AggOp::of(AggFunc::Count, column)
}

fn cell(token: &str) -> CellValue {
    match token {
        "NULL" => Null,
        "true" => Bool(true),
        "false" => Bool(false),
        _ if token.starts_with('\'') => CellValue::Text(token.trim_matches('\'').to_owned()),
        _ if token.contains('.') => numeric_cell(token),
        _ => Int(token.parse().unwrap_or_else(|err| panic!("bad integer cell `{token}`: {err}"))),
    }
}

/// Builds a table from space-separated column names and `;`-separated rows of space-separated
/// cells: `NULL`, `true`, `false`, `'text'`, a NUMERIC with a decimal point, or an INT.
fn rows(columns: &str, data: &str) -> TableInstance {
    let names: Vec<&str> = columns.split_whitespace().collect();
    let rows = data
        .split(';')
        .filter(|line| !line.trim().is_empty())
        .map(|line| Row { cells: line.split_whitespace().map(cell).collect() })
        .collect();
    table_rows(&names, rows)
}

fn assert_renders(cat: &Catalog, plan: &RelationalExpression, expected: &str) {
    validate_plan(cat, plan).expect("unit-test IR plan must be valid");
    assert_eq!(render_sql(plan), expected);
}

fn assert_rendered_sql_matches_bag(
    cat: &Catalog,
    plan: &RelationalExpression,
    input_tables: &Tables,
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
    let columns = vec![null_col("f", SqlType::Bool), nullable_int_col("x"), nullable_int_col("y")];
    let cat = catalog(vec![table_schema("a\"b", columns)]);
    let col = |name| qcol("t\"1", name);
    let plan = project(
        scan("a\"b", Some("t\"1")),
        vec![
            proj_item(lit(Literal::Null), "n"),
            proj_item(int_lit(-7), "i"),
            proj_item(lit(Literal::Bool(true)), "bt"),
            proj_item(lit(Literal::Bool(false)), "bf"),
            proj_item(lit(Literal::Text(String::from("it's"))), "s"),
            proj_item(unary(UnaryOp::Not, col("f")), "un"),
            proj_item(unary(UnaryOp::Neg, col("x")), "ug"),
            proj_item(unary(UnaryOp::IsNull, col("x")), "in"),
            proj_item(unary(UnaryOp::IsNotNull, col("x")), "inn"),
            proj_item(bin(BinaryOp::Add, col("x"), col("y")), "sum_xy"),
        ],
    );
    let expected = concat!(
        r#"SELECT NULL AS "n", -7 AS "i", TRUE AS "bt", FALSE AS "bf", 'it''s' AS "s", "#,
        r#"(NOT ("t""1"."f")) AS "un", (- ("t""1"."x")) AS "ug", "#,
        r#"(("t""1"."x") IS NULL) AS "in", (("t""1"."x") IS NOT NULL) AS "inn", "#,
        r#"(("t""1"."x") + ("t""1"."y")) AS "sum_xy" FROM "public"."a""b" AS "t""1""#,
    );
    assert_renders(&cat, &plan, expected);
}

#[test]
fn renders_distinct_flat_project_stacked_filters_and_nested_joins() {
    let cat = catalog(vec![
        table_schema("a", vec![int_col("id"), nullable_int_col("x")]),
        table_schema("b", vec![int_col("id"), int_col("a_id")]),
        table_schema("c", vec![int_col("b_id")]),
    ]);
    let a_to_b = bin(BinaryOp::Eq, qcol("a", "id"), qcol("b", "a_id"));
    let inner_join = join(JoinKind::Inner, scan("a", None), scan("b", None), a_to_b);
    let b_to_c = bin(BinaryOp::Neq, qcol("b", "id"), qcol("c1", "b_id"));
    let outer_join = join(JoinKind::Left, inner_join, scan("c", Some("c1")), b_to_c);
    let filter1 = filter(outer_join, bin(BinaryOp::Gt, qcol("a", "x"), int_lit(0)));
    let filter2 = filter(filter1, bin(BinaryOp::Lte, qcol("a", "x"), int_lit(10)));
    let plan = distinct(project(filter2, vec![proj_item(qcol("a", "id"), "id")]));
    let expected = concat!(
        r#"SELECT DISTINCT "a"."id" AS "id" FROM "#,
        r#"("public"."a" INNER JOIN "public"."b" ON ((("a"."id") = ("b"."a_id")))) "#,
        r#"LEFT JOIN "public"."c" AS "c1" ON ((("b"."id") != ("c1"."b_id"))) "#,
        r#"WHERE (((("a"."x") > (0))) AND ((("a"."x") <= (10))))"#,
    );
    assert_renders(&cat, &plan, expected);
}

#[test]
fn renders_project_over_grouped_and_global_aggregates() {
    let cat = catalog(vec![table_schema("orders", vec![int_col("cust"), nullable_int_col("amt")])]);
    let amt = || qref("orders", "amt");
    let grouped_agg = aggregate(
        filter(scan("orders", None), bin(BinaryOp::Gte, qcol("orders", "amt"), int_lit(0))),
        vec![qref("orders", "cust")],
        vec![
            agg_item(AggOp::count_star(), "cnt"),
            agg_item(count(amt()), "nn"),
            agg_item(sum(amt()), "total"),
        ],
    );
    let adjusted = bin(BinaryOp::Sub, ucol("total"), int_lit(1));
    let items = vec![proj_item(qcol("orders", "cust"), "customer"), proj_item(adjusted, "adj")];
    let grouped_sql = concat!(
        r#"SELECT "cust" AS "customer", (("total") - (1)) AS "adj" FROM ("#,
        r#"SELECT "orders"."cust" AS "cust", COUNT(*) AS "cnt", "#,
        r#"COUNT("orders"."amt") AS "nn", SUM("orders"."amt") AS "total" "#,
        r#"FROM "public"."orders" WHERE (("orders"."amt") >= (0)) GROUP BY "orders"."cust""#,
        r#") AS "__sub0""#,
    );
    assert_renders(&cat, &project(grouped_agg, items), grouped_sql);

    let global_cat = catalog(vec![table_schema("orders", vec![nullable_int_col("amt")])]);
    let global_agg = aggregate(scan("orders", None), vec![], vec![agg_item(sum(amt()), "total")]);
    let global_plan = project(global_agg, vec![proj_item(ucol("total"), "total")]);
    let global_sql = concat!(
        r#"SELECT "total" AS "total" FROM ("#,
        r#"SELECT SUM("orders"."amt") AS "total" FROM "public"."orders""#,
        r#") AS "__sub0""#,
    );
    assert_renders(&global_cat, &global_plan, global_sql);
}

#[test]
fn renders_non_canonical_nesting_via_subquery_alias() {
    let cat = catalog(vec![table_schema("t", vec![int_col("x")])]);
    let inner_proj = project(scan("t", None), vec![proj_item(qcol("t", "x"), "x")]);
    let above_ten = bin(BinaryOp::Gt, ucol("x"), int_lit(10));
    let predicate = bin(
        BinaryOp::Or,
        bin(BinaryOp::Lt, ucol("x"), int_lit(0)),
        bin(BinaryOp::And, above_ten, lit(Literal::Bool(true))),
    );
    let outer_proj = project(filter(inner_proj, predicate), vec![proj_item(ucol("x"), "y")]);
    let expected = concat!(
        r#"SELECT "x" AS "y" FROM (SELECT "t"."x" AS "x" FROM "public"."t") AS "__sub0" "#,
        r#"WHERE (((("x") < (0))) OR ((((("x") > (10))) AND (TRUE))))"#,
    );
    assert_renders(&cat, &outer_proj, expected);
}

#[test]
fn subquery_join_operands_get_distinct_aliases_that_skip_scan_aliases() {
    let cat = catalog(vec![
        table_schema("t0", vec![int_col("x")]),
        table_schema("t1", vec![int_col("y")]),
    ]);
    let input_tables = inputs([("t0", rows("x", "1; 2")), ("t1", rows("y", "2; 3"))]);
    let expected = rows("lx ry", "2 2");
    let left_sub = project(scan("t0", None), vec![proj_item(ucol("x"), "lx")]);
    let right_sub = project(scan("t1", None), vec![proj_item(ucol("y"), "ry")]);
    let on = bin(BinaryOp::Eq, ucol("lx"), ucol("ry"));
    let joined = join(JoinKind::Inner, left_sub, right_sub, on);
    let plan = project(joined, vec![proj_item(ucol("lx"), "lx"), proj_item(ucol("ry"), "ry")]);
    validate_plan(&cat, &plan).expect("join of subqueries must validate");
    let sql = render_sql(&plan);
    assert!(sql.contains(r#"AS "__sub0""#), "expected __sub0 in `{sql}`");
    assert!(sql.contains(r#"AS "__sub1""#), "expected __sub1 in `{sql}`");
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);

    let right_sub = project(scan("t1", None), vec![proj_item(qcol("t1", "y"), "ry")]);
    let on = bin(BinaryOp::Eq, qcol("__sub0", "x"), ucol("ry"));
    let joined = join(JoinKind::Inner, scan("t0", Some("__sub0")), right_sub, on);
    let items = vec![proj_item(qcol("__sub0", "x"), "lx"), proj_item(ucol("ry"), "ry")];
    let plan = project(joined, items);
    validate_plan(&cat, &plan).expect("join with __sub0 scan alias must validate");
    let sql = render_sql(&plan);
    assert!(sql.contains(r#""public"."t0" AS "__sub0""#), "expected scan alias __sub0 in `{sql}`");
    assert!(sql.contains(r#"AS "__sub1""#), "expected generated subquery alias __sub1 in `{sql}`");
    assert_eq!(sql.matches(r#"AS "__sub0""#).count(), 1, "expected __sub0 only once in `{sql}`");
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

#[test]
fn render_sql_handles_compound_and_empty_aggregates() {
    let columns = vec![nullable_int_col("group_col"), nullable_int_col("x")];
    let cat = catalog(vec![table_schema("t0", columns)]);
    let sum_x = || agg_item(sum(uref("x")), "sum_x");
    let plus_one = || proj_item(bin(BinaryOp::Add, ucol("sum_x"), int_lit(1)), "sum_plus_one");
    let grouped_plan = project(
        aggregate(scan("t0", None), vec![uref("group_col")], vec![sum_x()]),
        vec![
            proj_item(ucol("group_col"), "group_col"),
            plus_one(),
            proj_item(bin(BinaryOp::Add, ucol("sum_x"), ucol("group_col")), "sum_plus_group"),
        ],
    );
    let grouped_inputs = inputs([("t0", rows("group_col x", "10 5; 10 7; 20 NULL; NULL 3"))]);
    let grouped_expected =
        rows("group_col sum_plus_one sum_plus_group", "10 13 22; 20 NULL NULL; NULL 4 NULL");
    assert_rendered_sql_matches_bag(&cat, &grouped_plan, &grouped_inputs, &grouped_expected);

    let row_count = agg_item(AggOp::count_star(), "row_count");
    let ungrouped_plan = project(
        aggregate(scan("t0", None), Vec::new(), vec![sum_x(), row_count]),
        vec![plus_one(), proj_item(ucol("row_count"), "row_count")],
    );
    let empty_inputs = inputs([("t0", rows("group_col x", ""))]);
    let ungrouped_expected = rows("sum_plus_one row_count", "NULL 0");
    assert_rendered_sql_matches_bag(&cat, &ungrouped_plan, &empty_inputs, &ungrouped_expected);
}

#[test]
fn render_sql_handles_self_join_aliases_and_distinct_nulls() {
    let cat = catalog(vec![table_schema("t0", vec![int_col("id"), nullable_int_col("parent_id")])]);
    let input_tables = inputs([("t0", rows("id parent_id", "1 NULL; 2 1; 3 NULL; 4 1; 5 99"))]);
    let on = bin(BinaryOp::Eq, qcol("a", "parent_id"), qcol("b", "id"));
    let self_join_plan = project(
        join(JoinKind::Left, scan("t0", Some("a")), scan("t0", Some("b")), on),
        vec![proj_item(qcol("a", "id"), "a_id"), proj_item(qcol("b", "id"), "b_id")],
    );
    let self_join_expected = rows("a_id b_id", "1 NULL; 2 1; 3 NULL; 4 1; 5 NULL");
    assert_rendered_sql_matches_bag(&cat, &self_join_plan, &input_tables, &self_join_expected);

    let parent_ids = project(scan("t0", None), vec![proj_item(ucol("parent_id"), "parent_id")]);
    let distinct_expected = rows("parent_id", "NULL; 1; 99");
    assert_rendered_sql_matches_bag(&cat, &distinct(parent_ids), &input_tables, &distinct_expected);
}

#[test]
fn render_sql_preserves_filtered_join_operand_aliases() {
    let cat = catalog(vec![
        table_schema("t0", vec![int_col("id")]),
        table_schema("t1", vec![int_col("id"), int_col("left_id")]),
    ]);
    let input_tables =
        inputs([("t0", rows("id", "1; 2")), ("t1", rows("id left_id", "10 2; 11 1"))]);
    let joined = join(
        JoinKind::Inner,
        filter(scan("t0", Some("a")), bin(BinaryOp::Gt, qcol("a", "id"), int_lit(1))),
        filter(scan("t1", Some("b")), bin(BinaryOp::Gt, qcol("b", "id"), int_lit(0))),
        bin(BinaryOp::Eq, qcol("a", "id"), qcol("b", "left_id")),
    );
    let items = vec![proj_item(qcol("a", "id"), "a_id"), proj_item(qcol("b", "id"), "b_id")];
    let plan = project(joined, items);
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &rows("a_id b_id", "2 10"));
}

#[test]
fn render_sql_left_joins_renamed_aggregate_with_null_padding() {
    let order_columns =
        vec![int_col("id"), nullable_int_col("customer_id"), nullable_int_col("amount")];
    let cat = catalog(vec![
        table_schema("orders", order_columns),
        table_schema("customers", vec![int_col("id")]),
    ]);
    let input_tables = inputs([
        ("orders", rows("id customer_id amount", "1 10 5; 1 10 5; 2 NULL NULL; 3 20 7")),
        ("customers", rows("id", "10; 20; 30")),
    ]);
    let totals = aggregate(
        scan("orders", None),
        vec![qref("orders", "customer_id")],
        vec![agg_item(sum(qref("orders", "amount")), "total")],
    );
    let on = bin(BinaryOp::Eq, qcol("c", "id"), qcol("t", "customer_id"));
    let plan = project(
        join(JoinKind::Left, scan("customers", Some("c")), rename(totals, "t"), on),
        vec![proj_item(qcol("c", "id"), "id"), proj_item(qcol("t", "total"), "total")],
    );
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT "c"."id" AS "id", "t"."total" AS "total" FROM "public"."customers" AS "c" "#,
            r#"LEFT JOIN (SELECT "orders"."customer_id" AS "customer_id", "#,
            r#"SUM("orders"."amount") AS "total" FROM "public"."orders" "#,
            r#"GROUP BY "orders"."customer_id") AS "t" ON ((("c"."id") = ("t"."customer_id")))"#,
        )
    );
    let expected = rows("id total", "10 10; 20 7; 30 NULL");
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

#[test]
fn renders_temporal_and_numeric_literals_in_duckdb_syntax() {
    let bc_date = Date::from_civil(CivilDate::new(0, 12, 31)).expect("valid date");
    let half_second = CivilTime { hour: 12, minute: 0, second: 0, microsecond: 500_000 };
    let instant = Timestamp::from_civil(CivilDate::new(2026, 11, 1), half_second).expect("valid");
    let temporal = project(
        scan("t", None),
        vec![
            proj_item(lit(Literal::Date(bc_date)), "d"),
            proj_item(lit(Literal::Timestamp(Timestamp::INFINITY)), "ts"),
            proj_item(lit(Literal::TimestampTz(instant)), "tz"),
        ],
    );
    assert_eq!(
        render_sql(&temporal),
        concat!(
            r#"SELECT DATE '0001-12-31 (BC)' AS "d", TIMESTAMP 'infinity' AS "ts", "#,
            r#"TIMESTAMPTZ '2026-11-01 12:00:00.500000+00' AS "tz" FROM "public"."t""#,
        )
    );

    let numeric = project(
        scan("t", None),
        vec![
            proj_item(numeric_lit("12.5"), "a"),
            proj_item(numeric_lit("-0.001"), "b"),
            proj_item(numeric_lit("7"), "c"),
            proj_item(typed_null_lit(SqlType::Numeric), "d"),
        ],
    );
    assert_eq!(
        render_sql(&numeric),
        concat!(
            r#"SELECT CAST('12.5' AS DECIMAL(38, 1)) AS "a", CAST('-0.001' AS DECIMAL(38, 3)) AS "b", "#,
            r#"CAST('7' AS DECIMAL(38, 0)) AS "c", CAST(NULL AS DECIMAL(38, 6)) AS "d" FROM "public"."t""#,
        )
    );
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
fn duckdb_parses_every_rendered_temporal_pool_literal_to_the_same_value() {
    let cat = catalog(vec![table_schema("t", vec![int_col("x")])]);
    let cases = temporal_literal_cases();
    let aliases: Vec<String> = (0..cases.len()).map(|idx| format!("v{idx}")).collect();
    let items = cases
        .iter()
        .zip(&aliases)
        .map(|((literal, _), alias)| proj_item(lit(literal.clone()), alias))
        .collect();
    let plan = project(scan("t", None), items);
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let cells = cases.into_iter().map(|(_, cell)| cell).collect();
    let expected = table_rows(&alias_refs, vec![Row { cells }]);
    assert_rendered_sql_matches_bag(&cat, &plan, &inputs([("t", rows("x", "1"))]), &expected);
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
            [proj_item(ucol(name), name), proj_item(typed_null_lit(ty), &format!("n{name}"))]
        })
        .collect();
    let plan = project(scan("t", None), items);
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
    let nulls = vec!["NULL"; ALL_TYPES.len()].join(" ");
    let one_row = inputs([("t", rows(&columns.join(" "), &nulls))]);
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
    let cat = catalog(vec![table_schema("t", vec![int_col("x"), null_col("d", SqlType::Date)])]);
    let null_bool = || typed_null_lit(SqlType::Bool);
    let plan = project(
        scan("t", None),
        vec![
            proj_item(bin(BinaryOp::Lt, ucol("d"), typed_null_lit(SqlType::Date)), "d_lt"),
            proj_item(bin(BinaryOp::Eq, typed_null_lit(SqlType::Int), ucol("x")), "x_eq"),
            proj_item(bin(BinaryOp::And, null_bool(), lit(Literal::Bool(false))), "and_f"),
            proj_item(bin(BinaryOp::Or, null_bool(), lit(Literal::Bool(true))), "or_t"),
            proj_item(unary(UnaryOp::Not, null_bool()), "not_n"),
            proj_item(unary(UnaryOp::IsNull, typed_null_lit(SqlType::Timestamp)), "is_n"),
            proj_item(bin(BinaryOp::Add, typed_null_lit(SqlType::Int), ucol("x")), "plus"),
            proj_item(typed_null_lit(SqlType::Text), "s"),
        ],
    );
    let date = CellValue::Date(Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date"));
    let input_rows = vec![row([Int(1), date.clone()]), row([Int(1), date]), row([Int(2), Null])];
    let input_tables = inputs([("t", table_rows(&["x", "d"], input_rows))]);
    let outputs = "d_lt x_eq and_f or_t not_n is_n plus s";
    let expected_row = "NULL NULL false true NULL true NULL NULL";
    let expected = rows(outputs, &[expected_row; 3].join(";"));
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
    let empty = inputs([("t", rows("x d", ""))]);
    assert_rendered_sql_matches_bag(&cat, &plan, &empty, &rows(outputs, ""));
}

#[test]
fn renders_three_part_column_refs_for_cross_schema_same_name_join() {
    let (s1, s2) = (TableName::qualified("s1", "orders"), TableName::qualified("s2", "orders"));
    let cat = catalog(vec![
        table_of(&s1, vec![int_col("id")]),
        table_of(&s2, vec![int_col("id"), null_col("note", SqlType::Text)]),
    ]);
    let on = bin(BinaryOp::Eq, q3col(&s1, "id"), q3col(&s2, "id"));
    let plan = project(
        join(JoinKind::Left, scan_table(&s1), scan_table(&s2), on),
        vec![proj_item(q3col(&s1, "id"), "order_id"), proj_item(q3col(&s2, "note"), "note")],
    );
    assert_eq!(
        render_sql(&plan),
        concat!(
            r#"SELECT "s1"."orders"."id" AS "order_id", "s2"."orders"."note" AS "note" "#,
            r#"FROM "s1"."orders" LEFT JOIN "s2"."orders" "#,
            r#"ON ((("s1"."orders"."id") = ("s2"."orders"."id")))"#,
        )
    );
    let input_tables = BTreeMap::from([(s1, rows("id", "1; 2")), (s2, rows("id note", "1 'ok'"))]);
    let expected = rows("order_id note", "1 'ok'; 2 NULL");
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
}

#[test]
fn renders_and_replays_filtered_unaliased_cross_schema_same_name_joins() {
    let (s1, s2) = (TableName::qualified("s1", "orders"), TableName::qualified("s2", "orders"));
    let cat = catalog(vec![
        table_of(&s1, vec![int_col("id"), nullable_int_col("amt")]),
        table_of(&s2, vec![int_col("id"), null_col("note", SqlType::Text)]),
    ]);
    let joined = join(
        JoinKind::Left,
        filter(scan_table(&s1), bin(BinaryOp::Gt, q3col(&s1, "id"), int_lit(0))),
        filter(scan_table(&s2), unary(UnaryOp::IsNotNull, q3col(&s2, "note"))),
        bin(BinaryOp::Eq, q3col(&s1, "id"), q3col(&s2, "id")),
    );
    let input_tables = BTreeMap::from([
        (s1.clone(), rows("id amt", "0 1; 1 5; 1 5; 2 NULL; 12 9")),
        (s2.clone(), rows("id note", "1 'paid'; 2 NULL")),
    ]);
    let plan = project(
        filter(joined.clone(), bin(BinaryOp::Lt, q3col(&s1, "id"), int_lit(10))),
        vec![
            proj_item(q3col(&s1, "id"), "order_id"),
            proj_item(q3col(&s1, "amt"), "amt"),
            proj_item(q3col(&s2, "note"), "note"),
        ],
    );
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
    let expected = rows("order_id amt note", "1 5 'paid'; 1 5 'paid'; 2 NULL NULL");
    assert_rendered_sql_matches_bag(&cat, &plan, &input_tables, &expected);
    let empty_tables =
        BTreeMap::from([(s1.clone(), rows("id amt", "")), (s2.clone(), rows("id note", ""))]);
    let no_rows = rows("order_id amt note", "");
    assert_rendered_sql_matches_bag(&cat, &plan, &empty_tables, &no_rows);

    let aggregates = vec![
        agg_item(sum(q3ref(&s1, "amt")), "total"),
        agg_item(count(q3ref(&s2, "note")), "notes"),
    ];
    let grouped_plan = aggregate(joined, vec![q3ref(&s1, "id")], aggregates);
    let grouped_expected = rows("id total notes", "1 10 2; 2 NULL 0; 12 9 0");
    assert_rendered_sql_matches_bag(&cat, &grouped_plan, &input_tables, &grouped_expected);
}

#[test]
fn renders_and_replays_nested_filtered_unaliased_join_with_mixed_qualifiers() {
    let s1 = TableName::qualified("s1", "orders");
    let s2 = TableName::qualified("s2", "orders");
    let s3 = TableName::qualified("s3", "items");
    let cat = catalog(vec![
        table_of(&s1, vec![int_col("id")]),
        table_of(&s2, vec![int_col("id")]),
        table_of(&s3, vec![int_col("order_id"), not_null_col("sku", SqlType::Text)]),
    ]);
    let inner_join = join(
        JoinKind::Inner,
        filter(scan_table(&s1), bin(BinaryOp::Gte, q3col(&s1, "id"), int_lit(1))),
        scan_table(&s2),
        bin(BinaryOp::Eq, q3col(&s1, "id"), q3col(&s2, "id")),
    );
    let outer_join = join(
        JoinKind::Inner,
        inner_join,
        filter(scan_table(&s3), bin(BinaryOp::Gt, qcol("items", "order_id"), int_lit(0))),
        bin(BinaryOp::Eq, q3col(&s1, "id"), qcol("items", "order_id")),
    );
    let items = vec![proj_item(q3col(&s1, "id"), "id"), proj_item(qcol("items", "sku"), "sku")];
    let input_tables = BTreeMap::from([
        (s1, rows("id", "1; 2")),
        (s2, rows("id", "1")),
        (s3, rows("order_id sku", "1 'widget'; 2 'skip'")),
    ]);
    let expected = rows("id sku", "1 'widget'");
    assert_rendered_sql_matches_bag(&cat, &project(outer_join, items), &input_tables, &expected);
}

#[test]
fn duckdb_evaluates_rendered_mixed_int_numeric_arithmetic_and_sums_exactly() {
    let columns =
        vec![nullable_int_col("i"), numeric_typmod_col("n", true, 10, 2), numeric_col("u", true)];
    let cat = catalog(vec![table_schema("t", columns)]);
    let data = inputs([(
        "t",
        rows(
            "i n u",
            "2 1.5 -0.000001; 2 1.5 -0.000001; NULL -12345678.99 NULL; -3 NULL 999999999999.999999",
        ),
    )]);
    let n_minus_quarter = bin(BinaryOp::Sub, ucol("n"), numeric_lit("0.25"));
    let arithmetic = project(
        scan("t", None),
        vec![
            proj_item(bin(BinaryOp::Add, ucol("i"), ucol("n")), "i_plus_n"),
            proj_item(bin(BinaryOp::Sub, ucol("u"), ucol("i")), "u_minus_i"),
            proj_item(bin(BinaryOp::Add, ucol("n"), ucol("u")), "n_plus_u"),
            proj_item(unary(UnaryOp::Neg, n_minus_quarter), "neg"),
            proj_item(bin(BinaryOp::Eq, ucol("n"), numeric_lit("1.50")), "n_eq"),
            proj_item(bin(BinaryOp::Lt, ucol("i"), ucol("n")), "i_lt_n"),
        ],
    );
    let arithmetic_expected = rows(
        "i_plus_n u_minus_i n_plus_u neg n_eq i_lt_n",
        concat!(
            "3.5 -2.000001 1.499999 -1.25 true false; 3.5 -2.000001 1.499999 -1.25 true false; ",
            "NULL NULL NULL 12345679.24 false NULL; NULL 1000000000002.999999 NULL NULL NULL NULL",
        ),
    );
    assert_rendered_sql_matches_bag(&cat, &arithmetic, &data, &arithmetic_expected);

    let sums = ["n", "u", "i"].map(|column| agg_item(sum(uref(column)), &format!("sum_{column}")));
    let sums_plan = aggregate(scan("t", None), Vec::new(), sums.into());
    let totals = rows("sum_n sum_u sum_i", "-12345675.99 999999999999.999997 1");
    assert_rendered_sql_matches_bag(&cat, &sums_plan, &data, &totals);
    let empty = inputs([("t", rows("i n u", ""))]);
    // SQL SUM over zero non-NULL rows returns NULL for numeric and int columns alike.
    let all_null = rows("sum_n sum_u sum_i", "NULL NULL NULL");
    assert_rendered_sql_matches_bag(&cat, &sums_plan, &empty, &all_null);
}

#[test]
fn renders_ordered_limit_with_hidden_qualified_key_and_explicit_nulls() {
    let cat = catalog(vec![table_schema("t", vec![int_col("x"), nullable_int_col("k")])]);
    let (direction, nulls) = (SortDirection::Desc, NullPlacement::First);
    let key = OrderKey { expr: qcol("a", "k"), direction, nulls };
    let limit = OrderedLimit { id: LimitId(1), count: 1, keys: vec![key] };
    let limited = RelationalExpression::Limit { input: Box::new(scan("t", Some("a"))), limit };
    let plan = project(limited, vec![proj_item(qcol("a", "x"), "x")]);
    let data = inputs([("t", rows("x k", "1 9; 2 NULL"))]);
    assert_rendered_sql_matches_bag(&cat, &plan, &data, &rows("x", "2"));
}

#[test]
fn renders_count_distinct_without_changing_other_aggregates() {
    let cat = catalog(vec![table_schema("t", vec![nullable_int_col("v")])]);
    let aggregates = vec![
        agg_item(AggOp::distinct(AggFunc::Count, uref("v")), "n"),
        agg_item(count(uref("v")), "all_n"),
        agg_item(sum(uref("v")), "total"),
    ];
    let plan = aggregate(scan("t", None), vec![], aggregates);
    let data = inputs([("t", rows("v", "5; 5; NULL"))]);
    assert_rendered_sql_matches_bag(&cat, &plan, &data, &rows("n all_n total", "1 2 10"));
}

#[test]
fn semijoin_and_anti_join_preserve_left_duplicates_in_duckdb() {
    let cat = catalog(vec![
        table_schema("orders", vec![nullable_int_col("id")]),
        table_schema("payments", vec![nullable_int_col("id")]),
    ]);
    let left = rows("id", "1; 1; NULL");
    let db = inputs([("orders", left.clone()), ("payments", left.clone())]);
    let without = inputs([("orders", left.clone()), ("payments", rows("id", ""))]);
    for (kind, expected, absent) in
        [(JoinKind::Semi, "1; 1", rows("id", "")), (JoinKind::Anti, "NULL", left)]
    {
        let on = bin(BinaryOp::Eq, qcol("o", "id"), qcol("p", "id"));
        let plan = join(kind, scan("orders", Some("o")), scan("payments", Some("p")), on);
        assert_rendered_sql_matches_bag(&cat, &plan, &db, &rows("id", expected));
        assert_rendered_sql_matches_bag(&cat, &plan, &without, &absent);
    }
}
