use sqlws_ir::CellValue::{Int, Null};

use super::sql_render::render_sql;
use super::temporal_pool::{civil_step_pool, date_pool, timestamp_pool, total_field_pool};
use crate::support::prelude::*;

#[test]
fn renders_literals_operators_and_quoted_names_in_duckdb_syntax() {
    let col = |name| qcol("t\"1", name);
    let bc_date = civil_date(0, 12, 31);
    let half_second = CivilTime { hour: 12, minute: 0, second: 0, microsecond: 500_000 };
    let instant = Timestamp::from_civil(CivilDate::new(2026, 11, 1), half_second).expect("valid");
    let plan = project(
        scan("a\"b", Some("t\"1")),
        vec![
            (null_lit(), "n"),
            (int_lit(-7), "i"),
            (bool_lit(true), "bt"),
            (bool_lit(false), "bf"),
            (text_lit("it's"), "s"),
            (date_lit(bc_date), "d"),
            (timestamp_lit(Timestamp::INFINITY), "ts"),
            (timestamptz_lit(instant), "tz"),
            (numeric_lit("12.5"), "a"),
            (numeric_lit("-0.001"), "b"),
            (numeric_lit("7"), "c"),
            (typed_null_lit(SqlType::Numeric), "tn"),
            (unary(UnaryOp::Not, col("f")), "un"),
            (unary(UnaryOp::Neg, col("x")), "ug"),
            (is_null(col("x")), "in"),
            (is_not_null(col("x")), "inn"),
            (add(col("x"), col("y")), "sum_xy"),
            (mul(col("x"), add(col("y"), int_lit(-2))), "product"),
        ],
    );
    let expected = concat!(
        r#"SELECT NULL AS "n", -7 AS "i", TRUE AS "bt", FALSE AS "bf", 'it''s' AS "s", "#,
        r#"DATE '0001-12-31 (BC)' AS "d", TIMESTAMP 'infinity' AS "ts", "#,
        r#"TIMESTAMPTZ '2026-11-01 12:00:00.500000+00' AS "tz", "#,
        r#"CAST('12.5' AS DECIMAL(38, 1)) AS "a", CAST('-0.001' AS DECIMAL(38, 3)) AS "b", "#,
        r#"CAST('7' AS DECIMAL(38, 0)) AS "c", CAST(NULL AS DECIMAL(38, 6)) AS "tn", "#,
        r#"NOT "t""1"."f" AS "un", -"t""1"."x" AS "ug", "t""1"."x" IS NULL AS "in", "#,
        r#""t""1"."x" IS NOT NULL AS "inn", "t""1"."x" + "t""1"."y" AS "sum_xy", "#,
        r#""t""1"."x" * ("t""1"."y" + -2) AS "product" "#,
        r#"FROM "public"."a""b" AS "t""1""#,
    );
    db(&[("a\"b", "f bool, x int, y int", "")]).assert_renders(&plan, expected);
}

#[test]
fn coalesce_renders_as_a_function_and_preserves_duplicates_and_empty_sums() {
    let db = db(&[("t", "nickname text, x int", "NULL 2; NULL 2; 'Ada' NULL")]);
    let nickname =
        ScalarExpression::binary(BinaryOp::Coalesce, ucol("nickname"), text_lit("unknown"));
    let names = project(scan("t", None), vec![(nickname, "name")]);
    db.assert_renders(
        &names,
        r#"SELECT COALESCE("nickname", 'unknown') AS "name" FROM "public"."t""#,
    );
    db.assert_replays(&names, "name", "'unknown'; 'unknown'; 'Ada'");
    db.emptied().assert_replays(&names, "name", "");

    let sum = aggregate(scan("t", None), vec![], vec![agg_sum(uref("x"), "total")]);
    let total = ScalarExpression::binary(BinaryOp::Coalesce, ucol("total"), int_lit(0));
    let totals = project(sum, vec![(total, "total")]);
    db.assert_replays(&totals, "total", "4");
    db.emptied().assert_replays(&totals, "total", "0");
}

#[test]
fn case_renders_and_takes_the_first_true_branch_in_duckdb() {
    let db = db(&[("t", "x int, note text", "3 'a'; 3 'a'; 1 NULL; 0 'c'; NULL 'd'")]);
    let size = case_when(
        [(gt(ucol("x"), int_lit(2)), text_lit("big")), (gt(ucol("x"), int_lit(0)), ucol("note"))],
        text_lit("none"),
    );
    let nested = case_when([(is_null(size.clone()), int_lit(-1))], null_lit());
    let plan = project(scan("t", None), vec![(size, "size"), (nested, "nested")]);
    let expected = concat!(
        r#"SELECT CASE WHEN "x" > 2 THEN 'big' WHEN "x" > 0 THEN "note" ELSE 'none' END AS "#,
        r#""size", CASE WHEN (CASE WHEN "x" > 2 THEN 'big' WHEN "x" > 0 THEN "note" ELSE 'none' "#,
        r#"END) IS NULL THEN -1 ELSE NULL END AS "nested" FROM "public"."t""#,
    );
    db.assert_renders(&plan, expected);
    let rows = "'big' NULL; 'big' NULL; NULL -1; 'none' NULL; 'none' NULL";
    db.assert_replays(&plan, "size nested", rows);
    db.emptied().assert_replays(&plan, "size nested", "");
}

#[test]
fn rounding_casts_render_and_replay_with_ties_nulls_duplicates_and_no_rows() {
    let db = db(&[("t", "x numeric(4,2)", "2.5; -2.5; 2.25; -2.25; 3.0; NULL; NULL")]);
    let tenths = NumericTypmod::new(38, 1).expect("a valid typmod");
    let items = vec![
        (unary(UnaryOp::CastToInt, ucol("x")), "whole"),
        (unary(UnaryOp::CastToNumeric(tenths), ucol("x")), "tenths"),
    ];
    let plan = project(scan("t", None), items);
    let casts = r#"CAST("x" AS HUGEINT) AS "whole", CAST("x" AS numeric(38,1)) AS "tenths""#;
    db.assert_renders(&plan, &format!(r#"SELECT {casts} FROM "public"."t""#));
    let rounded = "3 2.5; -3 -2.5; 2 2.3; -2 -2.3; 3 3.0; NULL NULL; NULL NULL";
    db.assert_replays(&plan, "whole tenths", rounded);
    db.emptied().assert_replays(&plan, "whole tenths", "");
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
        r#"SELECT DISTINCT "a"."id" AS "id" FROM ("public"."a" INNER JOIN "public"."b" ON "#,
        r#"("a"."id" = "b"."a_id")) LEFT JOIN "public"."c" AS "c1" ON ("b"."id" != "#,
        r#""c1"."b_id") WHERE (("a"."x" > 0) AND ("a"."x" <= 10))"#,
    );
    db.assert_renders(&distinct(project(filtered, vec![(qcol("a", "id"), "id")])), expected);
}

#[test]
fn renders_project_over_grouped_and_global_aggregates() {
    let db = db(&[("orders", "cust int not null, amt int", "")]);
    let amt = || qref("orders", "amt");
    let grouped_agg = aggregate(
        filter(scan("orders", None), gte(qcol("orders", "amt"), int_lit(0))),
        vec![qref("orders", "cust")],
        vec![agg_count_star("cnt"), agg_count(amt(), "nn"), agg_sum(amt(), "total")],
    );
    let items = vec![(qcol("orders", "cust"), "customer"), (sub(ucol("total"), int_lit(1)), "adj")];
    let grouped_sql = concat!(
        r#"SELECT "cust" AS "customer", "total" - 1 AS "adj" FROM (SELECT "orders"."cust" AS "#,
        r#""cust", COUNT(*) AS "cnt", COUNT("orders"."amt") AS "nn", SUM("orders"."amt") AS "#,
        r#""total" FROM "public"."orders" WHERE "orders"."amt" >= 0 GROUP BY "orders"."cust") "#,
        r#"AS "__sub0""#,
    );
    db.assert_renders(&project(grouped_agg, items), grouped_sql);

    let global_agg = aggregate(scan("orders", None), vec![], vec![agg_sum(amt(), "total")]);
    let global_sql = concat!(
        r#"SELECT "total" AS "total" FROM ("#,
        r#"SELECT SUM("orders"."amt") AS "total" FROM "public"."orders""#,
        r#") AS "__sub0""#,
    );
    db.assert_renders(&project(global_agg, vec![(ucol("total"), "total")]), global_sql);
}

#[test]
fn renders_non_canonical_nesting_via_subquery_alias() {
    let inner_proj = project(scan("t", None), vec![(qcol("t", "x"), "x")]);
    let above_ten = and(gt(ucol("x"), int_lit(10)), bool_lit(true));
    let predicate = or(lt(ucol("x"), int_lit(0)), above_ten);
    let outer_proj = project(filter(inner_proj, predicate), vec![(ucol("x"), "y")]);
    let expected = concat!(
        r#"SELECT "x" AS "y" FROM (SELECT "t"."x" AS "x" FROM "public"."t") AS "__sub0" WHERE "#,
        r#"("x" < 0) OR (("x" > 10) AND TRUE)"#,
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
    let sql = render_sql(&plan);
    assert!(sql.contains(r#"AS "__sub0""#), "expected __sub0 in `{sql}`");
    assert!(sql.contains(r#"AS "__sub1""#), "expected __sub1 in `{sql}`");
    db.assert_replays(&plan, "lx ry", "2 2");

    let right_sub = project(scan("t1", None), vec![(qcol("t1", "y"), "ry")]);
    let on = eq(qcol("__sub0", "x"), ucol("ry"));
    let joined = join(JoinKind::Inner, scan("t0", Some("__sub0")), right_sub, on);
    let plan = project(joined, vec![(qcol("__sub0", "x"), "lx"), (ucol("ry"), "ry")]);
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
    let plan = project(self_join, vec![(qcol("a", "id"), "a_id"), (qcol("b", "id"), "b_id")]);
    db.assert_replays(&plan, "a_id b_id", "1 NULL; 2 1; 3 NULL; 4 1; 5 NULL");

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
    let orders_rows = "1 10 5; 1 10 5; 2 NULL NULL; 3 20 7";
    let orders = ("orders", "id int not null, customer_id int, amount int", orders_rows);
    let db = db(&[orders, ("customers", "id int not null", "10; 20; 30")]);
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
        r#"LEFT JOIN (SELECT "orders"."customer_id" AS "customer_id", SUM("orders"."amount") "#,
        r#"AS "total" FROM "public"."orders" GROUP BY "orders"."customer_id") AS "t" ON "#,
        r#"("c"."id" = "t"."customer_id")"#,
    );
    db.assert_renders(&plan, expected);
    db.assert_replays(&plan, "id total", "10 10; 20 7; 30 NULL");
}

#[test]
fn render_sql_full_joins_keep_unmatched_rows_of_both_sides() {
    let db = db(&[
        ("t0", "k int, x int not null", "1 10; 1 11; 2 12; NULL 13"),
        ("t1", "k int, y int not null", "1 20; 1 21; 3 22; NULL 23"),
    ]);
    let full = |on| {
        let joined = join(JoinKind::Full, scan("t0", Some("a")), scan("t1", Some("b")), on);
        project(joined, vec![(qcol("a", "x"), "x"), (qcol("b", "y"), "y")])
    };
    let plan = full(eq(qcol("a", "k"), qcol("b", "k")));
    let expected = concat!(
        r#"SELECT "a"."x" AS "x", "b"."y" AS "y" FROM "public"."t0" AS "a" "#,
        r#"FULL JOIN "public"."t1" AS "b" ON ("a"."k" = "b"."k")"#,
    );
    db.assert_renders(&plan, expected);
    let unmatched = "12 NULL; 13 NULL; NULL 22; NULL 23";
    db.assert_replays(&plan, "x y", &format!("10 20; 10 21; 11 20; 11 21; {unmatched}"));
    let disjoint = "10 NULL; 11 NULL; 12 NULL; 13 NULL; NULL 20; NULL 21; NULL 22; NULL 23";
    db.assert_replays(&full(bool_lit(false)), "x y", disjoint);
    db.emptied().assert_replays(&plan, "x y", "");
}

#[test]
fn duckdb_parses_every_rendered_temporal_pool_literal_to_the_same_value() {
    let stamps = timestamp_pool();
    let dates = date_pool().into_iter().map(|at| (Literal::Date(at), CellValue::Date(at)));
    let timestamps = stamps.iter().map(|&at| (Literal::Timestamp(at), CellValue::Timestamp(at)));
    let instants = stamps.iter().map(|&at| (Literal::TimestampTz(at), CellValue::TimestampTz(at)));
    let (literals, cells): (Vec<_>, Vec<_>) = dates.chain(timestamps).chain(instants).unzip();
    let aliases: Vec<String> = (0..literals.len()).map(|idx| format!("v{idx}")).collect();
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let items = literals.into_iter().map(ScalarExpression::Literal).zip(alias_refs.iter().copied());
    let plan = project(scan("t", None), items.collect());
    let expected = table_rows(&alias_refs, vec![Row { cells }]);
    db(&[("t", "x int not null", "1")]).assert_replays_to(&plan, &expected);
}

#[test]
fn duckdb_evaluates_every_drawn_time_function_as_the_ir_defines_it() {
    let steps = civil_step_pool().into_iter().map(TimeOp::Map);
    let fields = total_field_pool().into_iter().map(TimeOp::Extract);
    let ops: Vec<TimeOp> =
        steps.chain(fields).chain([TimeOp::ToDate, TimeOp::ToTimestampTz]).collect();
    let aliases: Vec<String> = (0..ops.len()).map(|idx| format!("v{idx}")).collect();
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let computed = ops.iter().map(|op| unary(UnaryOp::Time(op.clone()), ucol("x")));
    let items = computed.zip(alias_refs.iter().copied()).collect();
    let plan = project(scan("t", None), items);
    let inside_the_steps = [civil_timestamp(2024, 2, 29, 23), civil_timestamp(2099, 12, 31, 23)];
    let stamps = timestamp_pool().into_iter().chain(inside_the_steps).map(CellValue::Timestamp);
    let inputs: Vec<CellValue> = stamps.chain([Null]).collect();
    let results = inputs.iter().map(|input| {
        let cells = ops.iter().map(|op| op.apply(input).expect("a drawn step stays in range"));
        Row { cells: cells.collect() }
    });
    let expected = table_rows(&alias_refs, results.collect());
    let catalog = tables(&[("t", "x timestamp")]);
    let rows = inputs.iter().map(|input| row([input.clone()])).collect();
    let db = Db { catalog, tables: [(table_name("t"), table_rows(&["x"], rows))].into() };
    db.assert_replays_to(&plan, &expected);
}

#[test]
fn duckdb_types_every_rendered_typed_null_like_a_column_of_that_type() {
    let ddl =
        "c0 int, c1 bool, c2 text, c3 date, c4 timestamp, c5 timestamptz, c6 numeric, c7 opaque";
    let db = db(&[("t", ddl, &["NULL"; 8].join(" "))]);
    let defs = columns(ddl);
    let null_names: Vec<String> = defs.iter().map(|def| format!("n{}", def.name)).collect();
    let items = defs.iter().zip(&null_names).flat_map(|(def, null_name)| {
        let name = def.name.as_str();
        [(ucol(name), name), (typed_null_lit(def.ty.sql), null_name.as_str())]
    });
    let plan = project(scan("t", None), items.collect());
    validate_plan(&db.catalog, &plan).expect("typed NULL projection must validate");
    let rendered = render_sql(&plan);
    assert!(rendered.contains(r#"CAST(NULL AS TIMESTAMPTZ) AS "nc5""#), "{rendered}");
    assert!(rendered.contains(r#"CAST(NULL AS VARCHAR) AS "nc7""#), "{rendered}");

    let typeofs = defs
        .iter()
        .map(|def| format!(r#"typeof("{0}") AS "{0}", typeof("n{0}") AS "n{0}""#, def.name))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {typeofs} FROM ({rendered})");
    let actual =
        db.execute(&sql).unwrap_or_else(|err| panic!("DuckDB failed for `{sql}`: {err:?}"));
    let [types] = actual.rows.as_slice() else { panic!("one row expected: {actual:?}") };
    for (ty, pair) in defs.iter().map(|def| def.ty.sql).zip(types.cells.chunks(2)) {
        let [column_type, null_type] = pair else { panic!("typeof pairs: {types:?}") };
        assert_eq!(column_type, null_type, "{ty}: a typed NULL must have its column's DuckDB type");
        assert!(matches!(column_type, CellValue::Text(_)), "{ty}: {column_type:?}");
    }
}

#[test]
fn rendered_typed_nulls_follow_three_valued_logic_in_duckdb() {
    let plan = project(
        scan("t", None),
        vec![
            (lt(ucol("d"), typed_null_lit(SqlType::Date)), "d_lt"),
            (eq(typed_null_lit(SqlType::Int), ucol("x")), "x_eq"),
            (and(typed_null_lit(SqlType::Bool), bool_lit(false)), "and_f"),
            (or(typed_null_lit(SqlType::Bool), bool_lit(true)), "or_t"),
            (unary(UnaryOp::Not, typed_null_lit(SqlType::Bool)), "not_n"),
            (is_null(typed_null_lit(SqlType::Timestamp)), "is_n"),
            (add(typed_null_lit(SqlType::Int), ucol("x")), "plus"),
            (typed_null_lit(SqlType::Text), "s"),
        ],
    );
    let date = CellValue::Date(civil_date(2026, 11, 1));
    let input_rows = vec![row([Int(1), date.clone()]), row([Int(1), date]), row([Int(2), Null])];
    let catalog = tables(&[("t", "x int not null, d date")]);
    let db = Db { catalog, tables: inputs([("t", table_rows(&["x", "d"], input_rows))]) };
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
    let (s1, s2) = (table_name("s1.orders"), table_name("s2.orders"));
    let on = eq(q3col(&s1, "id"), q3col(&s2, "id"));
    let joined = join(JoinKind::Left, scan_table(&s1), scan_table(&s2), on);
    let plan = project(joined, vec![(q3col(&s1, "id"), "order_id"), (q3col(&s2, "note"), "note")]);
    let expected = concat!(
        r#"SELECT "s1"."orders"."id" AS "order_id", "s2"."orders"."note" AS "note" FROM "#,
        r#""s1"."orders" LEFT JOIN "s2"."orders" ON ("s1"."orders"."id" = "s2"."orders"."id")"#,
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
    let (s1, s2) = (table_name("s1.orders"), table_name("s2.orders"));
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
        r#"SELECT "__sub0"."id" AS "order_id", "__sub0"."amt" AS "amt", "__sub1"."note" AS "#,
        r#""note" FROM (SELECT * FROM "s1"."orders" WHERE "s1"."orders"."id" > 0) AS "__sub0" "#,
        r#"LEFT JOIN (SELECT * FROM "s2"."orders" WHERE "s2"."orders"."note" IS NOT NULL) AS "#,
        r#""__sub1" ON ("__sub0"."id" = "__sub1"."id") WHERE "__sub0"."id" < 10"#,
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
    let [s1, s2, s3] = ["s1.orders", "s2.orders", "s3.items"].map(table_name);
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
    // SQL: SUM over zero non-NULL rows returns NULL for numeric and int columns alike.
    db.emptied().assert_replays(&sums_plan, "sum_n sum_u sum_i", "NULL NULL NULL");
}

#[test]
fn renders_ordered_limit_with_hidden_qualified_key_and_explicit_nulls() {
    let (direction, nulls) = (SortDirection::Desc, NullPlacement::First);
    let key = OrderKey { expr: qcol("a", "k"), direction, nulls };
    let top = |partition, count| {
        let limit = OrderedLimit { id: LimitId(1), partition, count, keys: vec![key.clone()] };
        let limited = RelationalExpression::Limit { input: Box::new(scan("t", Some("a"))), limit };
        project(limited, vec![(qcol("a", "x"), "x")])
    };
    db(&[("t", "x int not null, k int", "1 9; 2 NULL")]).assert_replays(&top(vec![], 1), "x", "2");

    let teams = db(&[(
        "t",
        "g int, x int not null, k int",
        "NULL 1 9; NULL 2 NULL; NULL 3 8; 1 4 5; 1 5 6; 1 6 4; 2 7 1",
    )]);
    for (count, expected) in [(0, ""), (1, "2; 5; 7"), (2, "1; 2; 4; 5; 7"), (9, "1;2;3;4;5;6;7")] {
        teams.assert_replays(&top(vec![qcol("a", "g")], count), "x", expected);
    }
    teams.emptied().assert_replays(&top(vec![qcol("a", "g")], 1), "x", "");
}

#[test]
fn renders_a_cutoff_per_group_without_sort_keys() {
    let limit = OrderedLimit { id: LimitId(1), partition: vec![ucol("x")], count: 1, keys: vec![] };
    let plan = RelationalExpression::Limit { input: Box::new(scan("t", None)), limit };
    db(&[("t", "x int", "1; 1; NULL; NULL; 2")]).assert_replays(&plan, "x", "1; NULL; 2");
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
fn renders_unions_as_whole_queries_and_as_named_subqueries() {
    let db = db(&[("a", "x int, k int", "1 5; 1 5; NULL 6"), ("b", "y int", "1; NULL; 3")]);
    let branches = || {
        union_all(
            project_columns(scan("a", None), &["x"]),
            project_columns(scan("b", None), &["y"]),
        )
    };
    let sql =
        r#"(SELECT "x" AS "x" FROM "public"."a") UNION ALL (SELECT "y" AS "y" FROM "public"."b")"#;
    db.assert_renders(&branches(), sql);
    db.assert_replays(&branches(), "x", "1; 1; NULL; 1; NULL; 3");
    db.emptied().assert_replays(&branches(), "x", "");
    db.assert_renders(
        &distinct(branches()),
        &format!(r#"SELECT DISTINCT * FROM ({sql}) AS "__sub0""#),
    );
    db.assert_replays(&distinct(branches()), "x", "1; NULL; 3");

    let counted = aggregate(branches(), vec![uref("x")], vec![agg_count_star("n")]);
    db.assert_replays(&counted, "x n", "1 3; NULL 2; 3 1");
    let key =
        OrderKey { expr: ucol("x"), direction: SortDirection::Desc, nulls: NullPlacement::Last };
    let limit = OrderedLimit { id: LimitId(0), partition: Vec::new(), count: 2, keys: vec![key] };
    let top = RelationalExpression::Limit { input: Box::new(branches()), limit };
    db.assert_replays(&top, "x", "3; 1");
    db.assert_replays(&union_all(top, branches()), "x", "3; 1; 1; 1; NULL; 1; NULL; 3");
    let on = eq(qcol("u", "x"), qcol("b", "y"));
    let filtered = filter(rename(branches(), "u"), is_not_null(qcol("u", "x")));
    let joined = join(JoinKind::Inner, filtered, scan("b", None), on);
    db.assert_replays(&project(joined, vec![(qcol("u", "x"), "x")]), "x", "1; 1; 1; 3");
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
