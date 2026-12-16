use std::collections::BTreeMap;

use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, ColumnDef, ColumnName, ColumnRef, JoinKind,
    RelationalExpression, ScalarExpression, SchemaName, SqlType, TableName, TableSchema, UnaryOp,
};
use sqlws_laws::{Value, as_axiom};

use crate::fuzz::sql_render::render_sql;
use crate::oracle::{DuckDbSession, assert_bag_eq, execute_in_duckdb};
use crate::support::assert::{assert_proven, expect_violated_oracle_ok, law_smt2};
use crate::support::dsl::{
    agg_item, bin, catalog, cell, fk_axiom, not_null_col, not_null_law, null_col,
    preserves_sum_law, proj_item, row, spec, table_rows, unary, unique_law,
};

fn qtable(schema: &str, name: &str, columns: Vec<ColumnDef>) -> (TableName, TableSchema) {
    (TableName::qualified(schema, name), TableSchema { columns })
}

fn qscan(table: &TableName) -> RelationalExpression {
    RelationalExpression::Scan { table: table.clone(), alias: None }
}

fn q3ref(table: &TableName, column: &str) -> ColumnRef {
    ColumnRef::qualified(table.clone(), ColumnName::new(column))
}

fn q3col(table: &TableName, column: &str) -> ScalarExpression {
    ScalarExpression::Column(q3ref(table, column))
}

fn cross_schema_orders_catalog() -> (TableName, TableName, Catalog) {
    let s1 = TableName::qualified("s1", "orders");
    let s2 = TableName::qualified("s2", "orders");
    let cat = catalog(vec![
        qtable(
            "s1",
            "orders",
            vec![not_null_col("id", SqlType::Int), null_col("tag", SqlType::Text)],
        ),
        qtable(
            "s2",
            "orders",
            vec![not_null_col("id", SqlType::Int), not_null_col("note", SqlType::Text)],
        ),
    ]);
    (s1, s2, cat)
}

fn cross_schema_orders_join_plan(
    s1: &TableName,
    s2: &TableName,
    kind: JoinKind,
) -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind,
        left: Box::new(qscan(s1)),
        right: Box::new(qscan(s2)),
        on: bin(BinaryOp::Eq, q3col(s1, "id"), q3col(s2, "id")),
    };
    RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(q3col(s1, "id"), "order_id"),
            proj_item(q3col(s1, "tag"), "tag"),
            proj_item(q3col(s2, "note"), "note"),
        ],
    }
}

#[test]
fn cross_schema_unaliased_inner_and_left_join_verify_and_replay() {
    let (s1, s2, cat) = cross_schema_orders_catalog();

    let inner_plan = cross_schema_orders_join_plan(&s1, &s2, JoinKind::Inner);
    let inner_sql = render_sql(&inner_plan);
    let not_null_note = not_null_law("note");
    assert_proven(
        &inner_plan,
        &spec(cat.clone(), Vec::new(), vec![not_null_note.clone()], 3),
        &not_null_note,
        3,
    );

    let unique_order = unique_law(&["order_id"], false);
    let inner_unique_spec = spec(cat.clone(), Vec::new(), vec![unique_order.clone()], 3);
    let inner_cx =
        expect_violated_oracle_ok(&inner_plan, &inner_unique_spec, &unique_order, &inner_sql);
    assert!(inner_cx.output.rows.len() >= 2);

    let left_plan = cross_schema_orders_join_plan(&s1, &s2, JoinKind::Left);
    let left_sql = render_sql(&left_plan);
    let left_not_null_spec = spec(cat.clone(), Vec::new(), vec![not_null_note.clone()], 3);
    let left_cx =
        expect_violated_oracle_ok(&left_plan, &left_not_null_spec, &not_null_note, &left_sql);
    assert_eq!(left_cx.inputs[&s1].rows.len(), 1);
    assert!(
        (0..left_cx.output.rows.len())
            .any(|idx| cell(&left_cx.output, idx, "note") == &CellValue::Null)
    );

    let left_unique_spec = spec(cat, Vec::new(), vec![unique_order.clone()], 3);
    let dup_cx = expect_violated_oracle_ok(&left_plan, &left_unique_spec, &unique_order, &left_sql);
    assert!(dup_cx.output.rows.len() >= 2);
}

#[test]
fn cross_schema_join_duckdb_handles_empty_nulls_duplicates_and_left_padding() {
    let (s1, s2, cat) = cross_schema_orders_catalog();
    let inner_sql = render_sql(&cross_schema_orders_join_plan(&s1, &s2, JoinKind::Inner));
    let left_sql = render_sql(&cross_schema_orders_join_plan(&s1, &s2, JoinKind::Left));
    let out_cols = &["order_id", "tag", "note"];

    let empty = BTreeMap::from([
        (s1.clone(), table_rows(&["id", "tag"], Vec::new())),
        (s2.clone(), table_rows(&["id", "note"], Vec::new())),
    ]);
    for sql in [&inner_sql, &left_sql] {
        let actual = execute_in_duckdb(sql, &cat, &empty).expect("empty cross-schema join");
        assert_bag_eq(&table_rows(out_cols, Vec::new()), &actual).expect("empty output");
    }

    let dup_left = row([CellValue::Int(1), CellValue::Null]);
    let populated = BTreeMap::from([
        (
            s1,
            table_rows(
                &["id", "tag"],
                vec![
                    dup_left.clone(),
                    dup_left,
                    row([CellValue::Int(2), CellValue::Text(String::from("unmatched"))]),
                ],
            ),
        ),
        (
            s2,
            table_rows(
                &["id", "note"],
                vec![row([CellValue::Int(1), CellValue::Text(String::from("paid"))])],
            ),
        ),
    ]);
    let matched_row =
        row([CellValue::Int(1), CellValue::Null, CellValue::Text(String::from("paid"))]);
    let unmatched_row =
        row([CellValue::Int(2), CellValue::Text(String::from("unmatched")), CellValue::Null]);

    let inner_actual =
        execute_in_duckdb(&inner_sql, &cat, &populated).expect("inner cross-schema join");
    assert_bag_eq(
        &table_rows(out_cols, vec![matched_row.clone(), matched_row.clone()]),
        &inner_actual,
    )
    .expect("inner join keeps duplicate bag rows and drops unmatched left row");

    let left_actual =
        execute_in_duckdb(&left_sql, &cat, &populated).expect("left cross-schema join");
    assert_bag_eq(
        &table_rows(out_cols, vec![matched_row.clone(), matched_row, unmatched_row]),
        &left_actual,
    )
    .expect("left join preserves duplicate rows and NULL-pads unmatched row");
}

fn cross_schema_fk_catalog(child_nullable: bool) -> (TableName, TableName, Catalog) {
    let invoices = TableName::qualified("billing", "invoices");
    let orders = TableName::public("orders");
    let order_id_col = if child_nullable {
        null_col("order_id", SqlType::Int)
    } else {
        not_null_col("order_id", SqlType::Int)
    };
    let cat = catalog(vec![
        qtable("billing", "invoices", vec![not_null_col("invoice_id", SqlType::Int), order_id_col]),
        qtable(
            "public",
            "orders",
            vec![not_null_col("order_id", SqlType::Int), not_null_col("customer", SqlType::Text)],
        ),
    ]);
    (invoices, orders, cat)
}

fn invoices_orders_left_join_plan(
    invoices: &TableName,
    orders: &TableName,
) -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(qscan(invoices)),
        right: Box::new(qscan(orders)),
        on: bin(BinaryOp::Eq, q3col(invoices, "order_id"), q3col(orders, "order_id")),
    };
    RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(q3col(invoices, "invoice_id"), "invoice_id"),
            proj_item(q3col(orders, "customer"), "customer"),
        ],
    }
}

#[test]
fn cross_schema_foreign_key_proves_when_non_null_and_allows_null_child() {
    let (invoices, orders, nullable_cat) = cross_schema_fk_catalog(true);
    let (_, _, non_null_cat) = cross_schema_fk_catalog(false);
    let plan = invoices_orders_left_join_plan(&invoices, &orders);
    let sql = render_sql(&plan);
    let fk = as_axiom(&fk_axiom("invoices", "order_id", "orders", "order_id"), &invoices)
        .expect("foreign_key must have an axiom subject");
    let law = not_null_law("customer");

    assert_proven(&plan, &spec(non_null_cat, vec![fk.clone()], vec![law.clone()], 3), &law, 3);

    // SQL foreign keys are vacuously satisfied when the child column is NULL.
    let nullable_spec = spec(nullable_cat.clone(), vec![fk.clone()], vec![law.clone()], 3);
    let cx = expect_violated_oracle_ok(&plan, &nullable_spec, &law, &sql);
    assert_eq!(cell(&cx.inputs[&invoices], 0, "order_id"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 0, "customer"), &CellValue::Null);

    let not_null_child = as_axiom(&not_null_law("order_id"), &invoices)
        .expect("not_null must have an axiom subject");
    assert_proven(
        &plan,
        &spec(nullable_cat, vec![fk, not_null_child], vec![law.clone()], 3),
        &law,
        3,
    );
}

#[test]
fn preserves_sum_on_non_public_schema_table_proves_and_violates_with_oracle() {
    let orders = TableName::qualified("analytics", "orders");
    let cat = catalog(vec![qtable(
        "analytics",
        "orders",
        vec![null_col("region", SqlType::Text), null_col("amount", SqlType::Int)],
    )]);
    let law = preserves_sum_law("orders", "amount", "total")
        .with("input_schema", Value::Schema(orders.schema().clone()));

    let grouped_plan = RelationalExpression::Aggregate {
        input: Box::new(qscan(&orders)),
        group_by: vec![q3ref(&orders, "region")],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, q3ref(&orders, "amount")), "total")],
    };
    assert_proven(&grouped_plan, &spec(cat.clone(), Vec::new(), vec![law.clone()], 3), &law, 3);

    let distinct_plan = RelationalExpression::Distinct {
        input: Box::new(RelationalExpression::Project {
            input: Box::new(qscan(&orders)),
            items: vec![proj_item(q3col(&orders, "amount"), "total")],
        }),
    };
    let sql = render_sql(&distinct_plan);
    let cx = expect_violated_oracle_ok(
        &distinct_plan,
        &spec(cat, Vec::new(), vec![law.clone()], 3),
        &law,
        &sql,
    );
    assert_eq!(cx.inputs[&orders].rows.len(), 2);
    assert_eq!(cx.output.rows.len(), 1);
}

#[test]
fn pathological_dotted_schema_and_table_names_keep_z3_symbols_independent() {
    let left_table = TableName::qualified("a.b", "c");
    let right_table = TableName::qualified("a", "b.c");
    let cat = catalog(vec![
        qtable("a.b", "c", vec![null_col("v", SqlType::Int)]),
        qtable("a", "b.c", vec![not_null_col("v", SqlType::Int)]),
    ]);
    let joined = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(qscan(&left_table)),
        right: Box::new(qscan(&right_table)),
        on: bin(BinaryOp::Neq, q3col(&left_table, "v"), q3col(&right_table, "v")),
    };
    let plan = RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(q3col(&left_table, "v"), "left_v"),
            proj_item(q3col(&right_table, "v"), "right_v"),
        ],
    };
    let law = unique_law(&["left_v"], false);
    let test_spec = spec(cat.clone(), Vec::new(), vec![law.clone()], 2);
    let smt2 = law_smt2(&plan, &test_spec, &law, 2).expect("dump_smt2 must succeed");
    assert!(smt2.contains("t0_a.\"b.c\""), "expected indexed t0 symbol in:\n{smt2}");
    assert!(smt2.contains("t1_\"a.b\".c"), "expected indexed t1 symbol in:\n{smt2}");

    let not_null_left = not_null_law("left_v");
    let left_only = RelationalExpression::Project {
        input: Box::new(qscan(&left_table)),
        items: vec![proj_item(q3col(&left_table, "v"), "left_v")],
    };
    let left_spec = spec(cat.clone(), Vec::new(), vec![not_null_left.clone()], 1);
    let cx =
        expect_violated_oracle_ok(&left_only, &left_spec, &not_null_left, &render_sql(&left_only));
    assert_eq!(cell(&cx.output, 0, "left_v"), &CellValue::Null);

    let sql = render_sql(&plan);
    let neq_spec = spec(cat, Vec::new(), vec![unique_law(&["left_v"], false)], 2);
    let neq_cx = expect_violated_oracle_ok(&plan, &neq_spec, &law, &sql);
    for row_idx in 0..neq_cx.output.rows.len() {
        assert_ne!(
            cell(&neq_cx.output, row_idx, "left_v"),
            cell(&neq_cx.output, row_idx, "right_v")
        );
    }
}

#[test]
fn pathological_delimiter_names_in_table_and_column_keep_z3_symbols_independent() {
    let table_x = TableName::public("x");
    let table_delim = TableName::public("x__r0__c0_y");
    let cat = catalog(vec![
        qtable("public", "x", vec![null_col("y__r0__c0_z", SqlType::Int)]),
        qtable("public", "x__r0__c0_y", vec![not_null_col("z", SqlType::Int)]),
    ]);
    let joined = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(qscan(&table_x)),
        right: Box::new(qscan(&table_delim)),
        on: bin(
            BinaryOp::And,
            unary(UnaryOp::IsNull, q3col(&table_x, "y__r0__c0_z")),
            unary(UnaryOp::IsNotNull, q3col(&table_delim, "z")),
        ),
    };
    let plan = RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(q3col(&table_x, "y__r0__c0_z"), "from_x"),
            proj_item(q3col(&table_delim, "z"), "from_delim"),
        ],
    };
    let law = not_null_law("from_x");
    let test_spec = spec(cat, Vec::new(), vec![law.clone()], 1);
    let cx = expect_violated_oracle_ok(&plan, &test_spec, &law, &render_sql(&plan));
    assert_eq!(cell(&cx.output, 0, "from_x"), &CellValue::Null);
    assert!(!cell(&cx.output, 0, "from_delim").is_null());
}

#[test]
fn duckdb_session_set_search_path_resolves_unqualified_tables_in_order() {
    let billing_orders = TableName::qualified("billing", "orders");
    let public_orders = TableName::public("orders");
    let public_customers = TableName::public("customers");
    let cat = catalog(vec![
        qtable("billing", "orders", vec![not_null_col("id", SqlType::Int)]),
        qtable("public", "orders", vec![not_null_col("id", SqlType::Int)]),
        qtable("public", "customers", vec![not_null_col("id", SqlType::Int)]),
    ]);
    let data = BTreeMap::from([
        (billing_orders, table_rows(&["id"], vec![row([CellValue::Int(101)])])),
        (public_orders, table_rows(&["id"], vec![row([CellValue::Int(202)])])),
        (public_customers, table_rows(&["id"], vec![row([CellValue::Int(303)])])),
    ]);

    let mut session = DuckDbSession::open().expect("session must open");
    let default_orders =
        session.execute_one("SELECT id FROM orders", &cat, &data).expect("default public.orders");
    assert_eq!(default_orders, table_rows(&["id"], vec![row([CellValue::Int(202)])]));

    session
        .set_search_path(&[SchemaName::new("billing"), SchemaName::public()])
        .expect("set search_path to billing, public");

    let billing_first =
        session.execute_one("SELECT id FROM orders", &cat, &data).expect("billing.orders first");
    assert_eq!(billing_first, table_rows(&["id"], vec![row([CellValue::Int(101)])]));

    let explicit_public = session
        .execute_one("SELECT id FROM public.orders", &cat, &data)
        .expect("explicit public.orders");
    assert_eq!(explicit_public, table_rows(&["id"], vec![row([CellValue::Int(202)])]));

    let fallback_public = session
        .execute_one("SELECT id FROM customers", &cat, &data)
        .expect("fallback to public.customers");
    assert_eq!(fallback_public, table_rows(&["id"], vec![row([CellValue::Int(303)])]));
}

fn special_search_path_fixture() -> (Catalog, BTreeMap<TableName, sqlws_ir::TableInstance>) {
    let entries = [
        ("a,b", "orders", 1),
        ("o'reilly", "orders", 2),
        ("a\"b", "orders", 3),
        ("o'reilly", "quote_only", 20),
        ("a\"b", "dquote_only", 30),
        ("public", "orders", 4),
    ];
    let cat = catalog(
        entries
            .iter()
            .map(|&(schema, table, _)| {
                qtable(schema, table, vec![not_null_col("id", SqlType::Int)])
            })
            .collect(),
    );
    let data = entries
        .into_iter()
        .map(|(schema, table, id)| {
            (
                TableName::qualified(schema, table),
                table_rows(&["id"], vec![row([CellValue::Int(id)])]),
            )
        })
        .collect();
    (cat, data)
}

#[test]
fn duckdb_session_set_search_path_handles_empty_and_special_schema_names() {
    let (cat, data) = special_search_path_fixture();
    let mut session = DuckDbSession::open().expect("session must open");

    session.set_search_path(&[]).expect("empty search_path must succeed");
    assert!(
        session.execute_one("SELECT id FROM orders", &cat, &data).is_err(),
        "empty search_path must not resolve unqualified public.orders"
    );
    let explicit = session
        .execute_one("SELECT id FROM public.orders", &cat, &data)
        .expect("qualified table lookup must still work with empty search_path");
    assert_eq!(explicit, table_rows(&["id"], vec![row([CellValue::Int(4)])]));

    for (schema, expected_id) in [("a,b", 1), ("o'reilly", 2), ("a\"b", 3)] {
        session
            .set_search_path(&[SchemaName::new(schema), SchemaName::public()])
            .unwrap_or_else(|err| panic!("set_search_path({schema:?}) failed: {err:?}"));
        let actual = session
            .execute_one("SELECT id FROM orders", &cat, &data)
            .unwrap_or_else(|err| panic!("query with search_path={schema:?} failed: {err:?}"));
        assert_eq!(actual, table_rows(&["id"], vec![row([CellValue::Int(expected_id)])]));
    }

    session
        .set_search_path(&[
            SchemaName::new("a,b"),
            SchemaName::new("o'reilly"),
            SchemaName::new("a\"b"),
        ])
        .expect("combined special schemas search_path must succeed");
    for (table, expected_id) in [("orders", 1), ("quote_only", 20), ("dquote_only", 30)] {
        let sql = format!("SELECT id FROM {table}");
        let actual = session
            .execute_one(&sql, &cat, &data)
            .unwrap_or_else(|err| panic!("{sql} failed: {err:?}"));
        assert_eq!(actual, table_rows(&["id"], vec![row([CellValue::Int(expected_id)])]));
    }
}
