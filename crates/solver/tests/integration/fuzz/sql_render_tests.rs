use std::collections::BTreeMap;

use sqlws_ir::CellValue::{Bool, Int, Null};

use super::sql_render::render_sql;
use super::temporal_pool::{date_pool, timestamp_pool};
use crate::oracle::{DuckDbSession, assert_bag_eq, execute_in_duckdb};
use crate::support::prelude::*;

fn scan_table(table: &TableName) -> RelationalExpression {
    RelationalExpression::Scan { table: table.clone(), alias: None }
}

fn lit(literal: Literal) -> ScalarExpression {
    ScalarExpression::Literal(literal)
}

fn sub(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    bin(BinaryOp::Sub, left, right)
}

fn cell(token: &str) -> CellValue {
    match token {
        "NULL" => Null,
        "true" => Bool(true),
        "false" => Bool(false),
        _ if token.starts_with('\'') => text_cell(token.trim_matches('\'')),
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

struct Db {
    catalog: Catalog,
    tables: BTreeMap<TableName, TableInstance>,
}

/// Tables as `(name, columns as in [`columns`], rows as in [`rows`])`, where `schema.table` names
/// a table outside `public`.
fn db(specs: &[(&str, &str, &str)]) -> Db {
    let mut catalog = Catalog { tables: BTreeMap::new() };
    let mut tables = BTreeMap::new();
    for &(name, ddl, data) in specs {
        let table = name.split_once('.').map_or_else(
            || TableName::public(name),
            |(schema, table)| TableName::qualified(schema, table),
        );
        let columns = columns(ddl);
        let names: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
        tables.insert(table.clone(), rows(&names.join(" "), data));
        catalog.tables.insert(table, TableSchema { columns });
    }
    Db { catalog, tables }
}

impl Db {
    fn emptied(&self) -> Self {
        let empty = |table: &TableInstance| TableInstance { rows: Vec::new(), ..table.clone() };
        let tables = self.tables.iter().map(|(name, table)| (name.clone(), empty(table))).collect();
        Self { catalog: self.catalog.clone(), tables }
    }

    fn assert_renders(&self, plan: &RelationalExpression, expected: &str) {
        validate_plan(&self.catalog, plan).expect("unit-test IR plan must be valid");
        assert_eq!(render_sql(plan), expected);
    }

    fn assert_replays(&self, plan: &RelationalExpression, columns: &str, data: &str) {
        self.assert_replays_to(plan, &rows(columns, data));
    }

    fn assert_replays_to(&self, plan: &RelationalExpression, expected: &TableInstance) {
        validate_plan(&self.catalog, plan).expect("unit-test IR plan must be valid");
        let sql = render_sql(plan);
        let actual = execute_in_duckdb(&sql, &self.catalog, &self.tables)
            .unwrap_or_else(|err| panic!("DuckDB failed for rendered SQL `{sql}`: {err:?}"));
        assert_bag_eq(expected, &actual).unwrap_or_else(|err| {
            panic!(
                "rendered SQL bag mismatch:\nsql: {sql}\nexpected: {expected:#?}\nactual: {actual:#?}\nerror: {err:?}"
            )
        });
        let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
        let batch_outputs = session
            .execute_batch(&sql, &self.catalog, std::slice::from_ref(&self.tables))
            .unwrap_or_else(|err| panic!("pooled DuckDB failed for rendered SQL `{sql}`: {err:?}"));
        let batch_actual = batch_outputs.first().expect("batch execution must return one output");
        assert_bag_eq(&actual, batch_actual).unwrap_or_else(|err| {
            panic!(
                "pooled DuckDB diverged from oracle::execute_in_duckdb:\nsql: {sql}\noracle: {actual:#?}\npooled: {batch_actual:#?}\nerror: {err:?}"
            )
        });
    }
}

#[test]
fn renders_literals_escaping_and_operators() {
    let col = |name| qcol("t\"1", name);
    let plan = project(
        scan("a\"b", Some("t\"1")),
        vec![
            (null_lit(), "n"),
            (int_lit(-7), "i"),
            (lit(Literal::Bool(true)), "bt"),
            (lit(Literal::Bool(false)), "bf"),
            (text_lit("it's"), "s"),
            (unary(UnaryOp::Not, col("f")), "un"),
            (unary(UnaryOp::Neg, col("x")), "ug"),
            (is_null(col("x")), "in"),
            (is_not_null(col("x")), "inn"),
            (add(col("x"), col("y")), "sum_xy"),
        ],
    );
    let expected = concat!(
        r#"SELECT NULL AS "n", -7 AS "i", TRUE AS "bt", FALSE AS "bf", 'it''s' AS "s", "#,
        r#"(NOT ("t""1"."f")) AS "un", (- ("t""1"."x")) AS "ug", "#,
        r#"(("t""1"."x") IS NULL) AS "in", (("t""1"."x") IS NOT NULL) AS "inn", "#,
        r#"(("t""1"."x") + ("t""1"."y")) AS "sum_xy" FROM "public"."a""b" AS "t""1""#,
    );
    db(&[("a\"b", "f bool, x int, y int", "")]).assert_renders(&plan, expected);
}

#[test]
fn renders_distinct_flat_project_stacked_filters_and_nested_joins() {
    let db = db(&[
        ("a", "id int not null, x int", ""),
        ("b", "id int not null, a_id int not null", ""),
        ("c", "b_id int not null", ""),
    ]);
    let a_to_b = eq(qcol("a", "id"), qcol("b", "a_id"));
    let inner_join = join(JoinKind::Inner, scan("a", None), scan("b", None), a_to_b);
    let b_to_c = neq(qcol("b", "id"), qcol("c1", "b_id"));
    let outer_join = join(JoinKind::Left, inner_join, scan("c", Some("c1")), b_to_c);
    let positive = filter(outer_join, gt(qcol("a", "x"), int_lit(0)));
    let filtered = filter(positive, lte(qcol("a", "x"), int_lit(10)));
    let expected = concat!(
        r#"SELECT DISTINCT "a"."id" AS "id" FROM "#,
        r#"("public"."a" INNER JOIN "public"."b" ON ((("a"."id") = ("b"."a_id")))) "#,
        r#"LEFT JOIN "public"."c" AS "c1" ON ((("b"."id") != ("c1"."b_id"))) "#,
        r#"WHERE (((("a"."x") > (0))) AND ((("a"."x") <= (10))))"#,
    );
    db.assert_renders(&distinct(project(filtered, vec![(qcol("a", "id"), "id")])), expected);
}

#[test]
fn renders_project_over_grouped_and_global_aggregates() {
    let amt = || qref("orders", "amt");
    let grouped_agg = aggregate(
        filter(scan("orders", None), gte(qcol("orders", "amt"), int_lit(0))),
        vec![qref("orders", "cust")],
        vec![agg_count_star("cnt"), agg_count(amt(), "nn"), agg_sum(amt(), "total")],
    );
    let items = vec![(qcol("orders", "cust"), "customer"), (sub(ucol("total"), int_lit(1)), "adj")];
    let grouped_sql = concat!(
        r#"SELECT "cust" AS "customer", (("total") - (1)) AS "adj" FROM ("#,
        r#"SELECT "orders"."cust" AS "cust", COUNT(*) AS "cnt", "#,
        r#"COUNT("orders"."amt") AS "nn", SUM("orders"."amt") AS "total" "#,
        r#"FROM "public"."orders" WHERE (("orders"."amt") >= (0)) GROUP BY "orders"."cust""#,
        r#") AS "__sub0""#,
    );
    let grouped_db = db(&[("orders", "cust int not null, amt int", "")]);
    grouped_db.assert_renders(&project(grouped_agg, items), grouped_sql);

    let global_agg = aggregate(scan("orders", None), vec![], vec![agg_sum(amt(), "total")]);
    let global_sql = concat!(
        r#"SELECT "total" AS "total" FROM ("#,
        r#"SELECT SUM("orders"."amt") AS "total" FROM "public"."orders""#,
        r#") AS "__sub0""#,
    );
    let global_plan = project(global_agg, vec![(ucol("total"), "total")]);
    db(&[("orders", "amt int", "")]).assert_renders(&global_plan, global_sql);
}

#[test]
fn renders_non_canonical_nesting_via_subquery_alias() {
    let inner_proj = project(scan("t", None), vec![(qcol("t", "x"), "x")]);
    let above_ten = and(gt(ucol("x"), int_lit(10)), lit(Literal::Bool(true)));
    let predicate = or(lt(ucol("x"), int_lit(0)), above_ten);
    let outer_proj = project(filter(inner_proj, predicate), vec![(ucol("x"), "y")]);
    let expected = concat!(
        r#"SELECT "x" AS "y" FROM (SELECT "t"."x" AS "x" FROM "public"."t") AS "__sub0" "#,
        r#"WHERE (((("x") < (0))) OR ((((("x") > (10))) AND (TRUE))))"#,
    );
    db(&[("t", "x int not null", "")]).assert_renders(&outer_proj, expected);
}

#[test]
fn subquery_join_operands_get_distinct_aliases_that_skip_scan_aliases() {
    let db = db(&[("t0", "x int not null", "1; 2"), ("t1", "y int not null", "2; 3")]);
    let left_sub = project(scan("t0", None), vec![(ucol("x"), "lx")]);
    let right_sub = project(scan("t1", None), vec![(ucol("y"), "ry")]);
    let joined = join(JoinKind::Inner, left_sub, right_sub, eq(ucol("lx"), ucol("ry")));
    let plan = project(joined, vec![(ucol("lx"), "lx"), (ucol("ry"), "ry")]);
    validate_plan(&db.catalog, &plan).expect("join of subqueries must validate");
    let sql = render_sql(&plan);
    assert!(sql.contains(r#"AS "__sub0""#), "expected __sub0 in `{sql}`");
    assert!(sql.contains(r#"AS "__sub1""#), "expected __sub1 in `{sql}`");
    db.assert_replays(&plan, "lx ry", "2 2");

    let right_sub = project(scan("t1", None), vec![(qcol("t1", "y"), "ry")]);
    let on = eq(qcol("__sub0", "x"), ucol("ry"));
    let joined = join(JoinKind::Inner, scan("t0", Some("__sub0")), right_sub, on);
    let plan = project(joined, vec![(qcol("__sub0", "x"), "lx"), (ucol("ry"), "ry")]);
    validate_plan(&db.catalog, &plan).expect("join with __sub0 scan alias must validate");
    let sql = render_sql(&plan);
    assert!(sql.contains(r#""public"."t0" AS "__sub0""#), "expected scan alias __sub0 in `{sql}`");
    assert!(sql.contains(r#"AS "__sub1""#), "expected generated subquery alias __sub1 in `{sql}`");
    assert_eq!(sql.matches(r#"AS "__sub0""#).count(), 1, "expected __sub0 only once in `{sql}`");
    db.assert_replays(&plan, "lx ry", "2 2");
}

#[test]
fn render_sql_handles_compound_and_empty_aggregates() {
    let db = db(&[("t0", "group_col int, x int", "10 5; 10 7; 20 NULL; NULL 3")]);
    let sum_x = || agg_sum(uref("x"), "sum_x");
    let plus_one = || (add(ucol("sum_x"), int_lit(1)), "sum_plus_one");
    let grouped_plan = project(
        aggregate(scan("t0", None), vec![uref("group_col")], vec![sum_x()]),
        vec![
            (ucol("group_col"), "group_col"),
            plus_one(),
            (add(ucol("sum_x"), ucol("group_col")), "sum_plus_group"),
        ],
    );
    let grouped_columns = "group_col sum_plus_one sum_plus_group";
    db.assert_replays(&grouped_plan, grouped_columns, "10 13 22; 20 NULL NULL; NULL 4 NULL");

    let ungrouped_plan = project(
        aggregate(scan("t0", None), Vec::new(), vec![sum_x(), agg_count_star("row_count")]),
        vec![plus_one(), (ucol("row_count"), "row_count")],
    );
    db.emptied().assert_replays(&ungrouped_plan, "sum_plus_one row_count", "NULL 0");
}

#[test]
fn render_sql_handles_self_join_aliases_and_distinct_nulls() {
    let db = db(&[("t0", "id int not null, parent_id int", "1 NULL; 2 1; 3 NULL; 4 1; 5 99")]);
    let on = eq(qcol("a", "parent_id"), qcol("b", "id"));
    let self_join = join(JoinKind::Left, scan("t0", Some("a")), scan("t0", Some("b")), on);
    let self_join_plan =
        project(self_join, vec![(qcol("a", "id"), "a_id"), (qcol("b", "id"), "b_id")]);
    db.assert_replays(&self_join_plan, "a_id b_id", "1 NULL; 2 1; 3 NULL; 4 1; 5 NULL");

    let parent_ids = project(scan("t0", None), vec![(ucol("parent_id"), "parent_id")]);
    db.assert_replays(&distinct(parent_ids), "parent_id", "NULL; 1; 99");
}

#[test]
fn render_sql_preserves_filtered_join_operand_aliases() {
    let db = db(&[
        ("t0", "id int not null", "1; 2"),
        ("t1", "id int not null, left_id int not null", "10 2; 11 1"),
    ]);
    let joined = join(
        JoinKind::Inner,
        filter(scan("t0", Some("a")), gt(qcol("a", "id"), int_lit(1))),
        filter(scan("t1", Some("b")), gt(qcol("b", "id"), int_lit(0))),
        eq(qcol("a", "id"), qcol("b", "left_id")),
    );
    let plan = project(joined, vec![(qcol("a", "id"), "a_id"), (qcol("b", "id"), "b_id")]);
    db.assert_replays(&plan, "a_id b_id", "2 10");
}

#[test]
fn render_sql_left_joins_renamed_aggregate_with_null_padding() {
    let db = db(&[
        (
            "orders",
            "id int not null, customer_id int, amount int",
            "1 10 5; 1 10 5; 2 NULL NULL; 3 20 7",
        ),
        ("customers", "id int not null", "10; 20; 30"),
    ]);
    let totals = aggregate(
        scan("orders", None),
        vec![qref("orders", "customer_id")],
        vec![agg_sum(qref("orders", "amount"), "total")],
    );
    let on = eq(qcol("c", "id"), qcol("t", "customer_id"));
    let joined = join(JoinKind::Left, scan("customers", Some("c")), rename(totals, "t"), on);
    let plan = project(joined, vec![(qcol("c", "id"), "id"), (qcol("t", "total"), "total")]);
    let expected = concat!(
        r#"SELECT "c"."id" AS "id", "t"."total" AS "total" FROM "public"."customers" AS "c" "#,
        r#"LEFT JOIN (SELECT "orders"."customer_id" AS "customer_id", "#,
        r#"SUM("orders"."amount") AS "total" FROM "public"."orders" "#,
        r#"GROUP BY "orders"."customer_id") AS "t" ON ((("c"."id") = ("t"."customer_id")))"#,
    );
    db.assert_renders(&plan, expected);
    db.assert_replays(&plan, "id total", "10 10; 20 7; 30 NULL");
}

#[test]
fn renders_temporal_and_numeric_literals_in_duckdb_syntax() {
    let bc_date = Date::from_civil(CivilDate::new(0, 12, 31)).expect("valid date");
    let half_second = CivilTime { hour: 12, minute: 0, second: 0, microsecond: 500_000 };
    let instant = Timestamp::from_civil(CivilDate::new(2026, 11, 1), half_second).expect("valid");
    let temporal = project(
        scan("t", None),
        vec![
            (date_lit(bc_date), "d"),
            (timestamp_lit(Timestamp::INFINITY), "ts"),
            (timestamptz_lit(instant), "tz"),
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
            (numeric_lit("12.5"), "a"),
            (numeric_lit("-0.001"), "b"),
            (numeric_lit("7"), "c"),
            (typed_null_lit(SqlType::Numeric), "d"),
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

#[test]
fn duckdb_parses_every_rendered_temporal_pool_literal_to_the_same_value() {
    let dates = date_pool().into_iter().map(|at| (Literal::Date(at), CellValue::Date(at)));
    let timestamps =
        timestamp_pool().into_iter().map(|at| (Literal::Timestamp(at), CellValue::Timestamp(at)));
    let instants = timestamp_pool()
        .into_iter()
        .map(|at| (Literal::TimestampTz(at), CellValue::TimestampTz(at)));
    let (literals, cells): (Vec<_>, Vec<_>) = dates.chain(timestamps).chain(instants).unzip();
    let aliases: Vec<String> = (0..literals.len()).map(|idx| format!("v{idx}")).collect();
    let items = literals.into_iter().map(lit).zip(aliases.iter().map(String::as_str));
    let plan = project(scan("t", None), items.collect());
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let expected = table_rows(&alias_refs, vec![Row { cells }]);
    db(&[("t", "x int not null", "1")]).assert_replays_to(&plan, &expected);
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
    let column_defs = ALL_TYPES.iter().zip(&columns).map(|(&ty, name)| null_col(name, ty));
    let cat = table_catalog("t", column_defs.collect());
    let null_columns: Vec<String> = columns.iter().map(|name| format!("n{name}")).collect();
    let items = ALL_TYPES
        .iter()
        .zip(columns.iter().zip(&null_columns))
        .flat_map(|(&ty, (name, null_name))| {
            [(ucol(name), name.as_str()), (typed_null_lit(ty), null_name.as_str())]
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
    let null_of = typed_null_lit;
    let plan = project(
        scan("t", None),
        vec![
            (lt(ucol("d"), null_of(SqlType::Date)), "d_lt"),
            (eq(null_of(SqlType::Int), ucol("x")), "x_eq"),
            (and(null_of(SqlType::Bool), lit(Literal::Bool(false))), "and_f"),
            (or(null_of(SqlType::Bool), lit(Literal::Bool(true))), "or_t"),
            (unary(UnaryOp::Not, null_of(SqlType::Bool)), "not_n"),
            (is_null(null_of(SqlType::Timestamp)), "is_n"),
            (add(null_of(SqlType::Int), ucol("x")), "plus"),
            (null_of(SqlType::Text), "s"),
        ],
    );
    let date = CellValue::Date(Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date"));
    let input_rows = vec![row([Int(1), date.clone()]), row([Int(1), date]), row([Int(2), Null])];
    let mut db = db(&[("t", "x int not null, d date", "")]);
    db.tables = inputs([("t", table_rows(&["x", "d"], input_rows))]);
    let outputs = "d_lt x_eq and_f or_t not_n is_n plus s";
    let expected_row = "NULL NULL false true NULL true NULL NULL";
    db.assert_replays(&plan, outputs, &[expected_row; 3].join(";"));
    db.emptied().assert_replays(&plan, outputs, "");
}

#[test]
fn renders_three_part_column_refs_for_cross_schema_same_name_join() {
    let db = db(&[
        ("s1.orders", "id int not null", "1; 2"),
        ("s2.orders", "id int not null, note text", "1 'ok'"),
    ]);
    let (s1, s2) = (TableName::qualified("s1", "orders"), TableName::qualified("s2", "orders"));
    let on = eq(q3col(&s1, "id"), q3col(&s2, "id"));
    let joined = join(JoinKind::Left, scan_table(&s1), scan_table(&s2), on);
    let plan = project(joined, vec![(q3col(&s1, "id"), "order_id"), (q3col(&s2, "note"), "note")]);
    let expected = concat!(
        r#"SELECT "s1"."orders"."id" AS "order_id", "s2"."orders"."note" AS "note" "#,
        r#"FROM "s1"."orders" LEFT JOIN "s2"."orders" "#,
        r#"ON ((("s1"."orders"."id") = ("s2"."orders"."id")))"#,
    );
    db.assert_renders(&plan, expected);
    db.assert_replays(&plan, "order_id note", "1 'ok'; 2 NULL");
}

#[test]
fn renders_and_replays_filtered_unaliased_cross_schema_same_name_joins() {
    let db = db(&[
        ("s1.orders", "id int not null, amt int", "0 1; 1 5; 1 5; 2 NULL; 12 9"),
        ("s2.orders", "id int not null, note text", "1 'paid'; 2 NULL"),
    ]);
    let (s1, s2) = (TableName::qualified("s1", "orders"), TableName::qualified("s2", "orders"));
    let joined = join(
        JoinKind::Left,
        filter(scan_table(&s1), gt(q3col(&s1, "id"), int_lit(0))),
        filter(scan_table(&s2), is_not_null(q3col(&s2, "note"))),
        eq(q3col(&s1, "id"), q3col(&s2, "id")),
    );
    let items = vec![
        (q3col(&s1, "id"), "order_id"),
        (q3col(&s1, "amt"), "amt"),
        (q3col(&s2, "note"), "note"),
    ];
    let plan = project(filter(joined.clone(), lt(q3col(&s1, "id"), int_lit(10))), items);
    let expected = concat!(
        r#"SELECT "__sub0"."id" AS "order_id", "__sub0"."amt" AS "amt", "__sub1"."note" AS "note" "#,
        r#"FROM (SELECT * FROM "s1"."orders" WHERE (("s1"."orders"."id") > (0))) AS "__sub0" "#,
        r#"LEFT JOIN (SELECT * FROM "s2"."orders" WHERE (("s2"."orders"."note") IS NOT NULL)) AS "__sub1" "#,
        r#"ON ((("__sub0"."id") = ("__sub1"."id"))) "#,
        r#"WHERE (("__sub0"."id") < (10))"#,
    );
    db.assert_renders(&plan, expected);
    db.assert_replays(&plan, "order_id amt note", "1 5 'paid'; 1 5 'paid'; 2 NULL NULL");
    db.emptied().assert_replays(&plan, "order_id amt note", "");

    let aggregates =
        vec![agg_sum(q3ref(&s1, "amt"), "total"), agg_count(q3ref(&s2, "note"), "notes")];
    let grouped_plan = aggregate(joined, vec![q3ref(&s1, "id")], aggregates);
    db.assert_replays(&grouped_plan, "id total notes", "1 10 2; 2 NULL 0; 12 9 0");
}

#[test]
fn renders_and_replays_nested_filtered_unaliased_join_with_mixed_qualifiers() {
    let db = db(&[
        ("s1.orders", "id int not null", "1; 2"),
        ("s2.orders", "id int not null", "1"),
        ("s3.items", "order_id int not null, sku text not null", "1 'widget'; 2 'skip'"),
    ]);
    let [s1, s2, s3] = [("s1", "orders"), ("s2", "orders"), ("s3", "items")]
        .map(|(schema, table)| TableName::qualified(schema, table));
    let inner_join = join(
        JoinKind::Inner,
        filter(scan_table(&s1), gte(q3col(&s1, "id"), int_lit(1))),
        scan_table(&s2),
        eq(q3col(&s1, "id"), q3col(&s2, "id")),
    );
    let outer_join = join(
        JoinKind::Inner,
        inner_join,
        filter(scan_table(&s3), gt(qcol("items", "order_id"), int_lit(0))),
        eq(q3col(&s1, "id"), qcol("items", "order_id")),
    );
    let plan = project(outer_join, vec![(q3col(&s1, "id"), "id"), (qcol("items", "sku"), "sku")]);
    db.assert_replays(&plan, "id sku", "1 'widget'");
}

#[test]
fn duckdb_evaluates_rendered_mixed_int_numeric_arithmetic_and_sums_exactly() {
    let data =
        "2 1.5 -0.000001; 2 1.5 -0.000001; NULL -12345678.99 NULL; -3 NULL 999999999999.999999";
    let db = db(&[("t", "i int, n numeric(10,2), u numeric", data)]);
    let arithmetic = project(
        scan("t", None),
        vec![
            (add(ucol("i"), ucol("n")), "i_plus_n"),
            (sub(ucol("u"), ucol("i")), "u_minus_i"),
            (add(ucol("n"), ucol("u")), "n_plus_u"),
            (unary(UnaryOp::Neg, sub(ucol("n"), numeric_lit("0.25"))), "neg"),
            (eq(ucol("n"), numeric_lit("1.50")), "n_eq"),
            (lt(ucol("i"), ucol("n")), "i_lt_n"),
        ],
    );
    let expected = concat!(
        "3.5 -2.000001 1.499999 -1.25 true false; 3.5 -2.000001 1.499999 -1.25 true false; ",
        "NULL NULL NULL 12345679.24 false NULL; NULL 1000000000002.999999 NULL NULL NULL NULL",
    );
    db.assert_replays(&arithmetic, "i_plus_n u_minus_i n_plus_u neg n_eq i_lt_n", expected);

    let sums = ["n", "u", "i"].map(|column| agg_sum(uref(column), &format!("sum_{column}")));
    let sums_plan = aggregate(scan("t", None), Vec::new(), sums.into());
    db.assert_replays(&sums_plan, "sum_n sum_u sum_i", "-12345675.99 999999999999.999997 1");
    // SQL SUM over zero non-NULL rows returns NULL for numeric and int columns alike.
    db.emptied().assert_replays(&sums_plan, "sum_n sum_u sum_i", "NULL NULL NULL");
}

#[test]
fn renders_ordered_limit_with_hidden_qualified_key_and_explicit_nulls() {
    let (direction, nulls) = (SortDirection::Desc, NullPlacement::First);
    let key = OrderKey { expr: qcol("a", "k"), direction, nulls };
    let limit = OrderedLimit { id: LimitId(1), count: 1, keys: vec![key] };
    let limited = RelationalExpression::Limit { input: Box::new(scan("t", Some("a"))), limit };
    let plan = project(limited, vec![(qcol("a", "x"), "x")]);
    db(&[("t", "x int not null, k int", "1 9; 2 NULL")]).assert_replays(&plan, "x", "2");
}

#[test]
fn renders_count_distinct_without_changing_other_aggregates() {
    let aggregates = vec![
        agg_item(AggOp::distinct(AggFunc::Count, uref("v")), "n"),
        agg_count(uref("v"), "all_n"),
        agg_sum(uref("v"), "total"),
    ];
    let plan = aggregate(scan("t", None), vec![], aggregates);
    db(&[("t", "v int", "5; 5; NULL")]).assert_replays(&plan, "n all_n total", "1 2 10");
}

#[test]
fn semijoin_and_anti_join_preserve_left_duplicates_in_duckdb() {
    let paid = db(&[("orders", "id int", "1; 1; NULL"), ("payments", "id int", "1; 1; NULL")]);
    let unpaid = db(&[("orders", "id int", "1; 1; NULL"), ("payments", "id int", "")]);
    for (kind, matched, unmatched) in
        [(JoinKind::Semi, "1; 1", ""), (JoinKind::Anti, "NULL", "1; 1; NULL")]
    {
        let on = eq(qcol("o", "id"), qcol("p", "id"));
        let plan = join(kind, scan("orders", Some("o")), scan("payments", Some("p")), on);
        paid.assert_replays(&plan, "id", matched);
        unpaid.assert_replays(&plan, "id", unmatched);
    }
}
