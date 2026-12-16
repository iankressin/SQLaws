use std::collections::BTreeMap;

use sqlws_ir::{
    Catalog, CellValue, JoinKind, RelationalExpression, SchemaName, TableInstance, TableName,
    TableSchema,
};
use sqlws_laws::{Value, as_axiom};

use crate::fuzz::sql_render::render_sql;
use crate::oracle::{DuckDbSession, assert_bag_eq, execute_in_duckdb};
use crate::support::assert::{law_smt2, verifier};
use crate::support::dsl::{
    agg_sum, aggregate, and, catalog, cell, columns, distinct, eq, fk_axiom, is_not_null, is_null,
    join, neq, not_null_law, preserves_sum_law, project, q3col, q3ref, row, table_rows, text_cell,
    unique_law,
};

fn qtable(schema: &str, name: &str, ddl: &str) -> (TableName, TableSchema) {
    (TableName::qualified(schema, name), TableSchema { columns: columns(ddl) })
}

fn qscan(table: &TableName) -> RelationalExpression {
    RelationalExpression::Scan { table: table.clone(), alias: None }
}

fn ids(id: i128) -> TableInstance {
    table_rows(&["id"], vec![row([CellValue::Int(id)])])
}

fn cross_schema_orders_catalog() -> (TableName, TableName, Catalog) {
    let s1 = TableName::qualified("s1", "orders");
    let s2 = TableName::qualified("s2", "orders");
    let cat = catalog(vec![
        qtable("s1", "orders", "id int not null, tag text"),
        qtable("s2", "orders", "id int not null, note text not null"),
    ]);
    (s1, s2, cat)
}

fn cross_schema_orders_join_plan(
    s1: &TableName,
    s2: &TableName,
    kind: JoinKind,
) -> RelationalExpression {
    let joined = join(kind, qscan(s1), qscan(s2), eq(q3col(s1, "id"), q3col(s2, "id")));
    let items =
        vec![(q3col(s1, "id"), "order_id"), (q3col(s1, "tag"), "tag"), (q3col(s2, "note"), "note")];
    project(joined, items)
}

#[test]
fn cross_schema_unaliased_inner_and_left_join_verify_and_replay() {
    let (s1, s2, cat) = cross_schema_orders_catalog();
    let orders = verifier(cat, 3);
    let not_null_note = not_null_law("note");
    let unique_order = unique_law(&["order_id"], false);

    let inner_plan = cross_schema_orders_join_plan(&s1, &s2, JoinKind::Inner);
    orders.proves(&inner_plan, &not_null_note);
    let inner_cx = orders.violates(&inner_plan, &unique_order, &render_sql(&inner_plan));
    assert!(inner_cx.output.rows.len() >= 2);

    let left_plan = cross_schema_orders_join_plan(&s1, &s2, JoinKind::Left);
    let left_sql = render_sql(&left_plan);
    let left_cx = orders.violates(&left_plan, &not_null_note, &left_sql);
    assert_eq!(left_cx.inputs[&s1].rows.len(), 1);
    assert!(
        (0..left_cx.output.rows.len())
            .any(|idx| cell(&left_cx.output, idx, "note") == &CellValue::Null)
    );

    let dup_cx = orders.violates(&left_plan, &unique_order, &left_sql);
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
    let unmatched_left = row([CellValue::Int(2), text_cell("unmatched")]);
    let populated = BTreeMap::from([
        (s1, table_rows(&["id", "tag"], vec![dup_left.clone(), dup_left, unmatched_left])),
        (s2, table_rows(&["id", "note"], vec![row([CellValue::Int(1), text_cell("paid")])])),
    ]);
    let matched_row = row([CellValue::Int(1), CellValue::Null, text_cell("paid")]);
    let unmatched_row = row([CellValue::Int(2), text_cell("unmatched"), CellValue::Null]);

    let inner_actual =
        execute_in_duckdb(&inner_sql, &cat, &populated).expect("inner cross-schema join");
    assert_bag_eq(
        &table_rows(out_cols, vec![matched_row.clone(), matched_row.clone()]),
        &inner_actual,
    )
    .expect("inner join keeps duplicate bag rows and drops unmatched left row");

    let left_actual =
        execute_in_duckdb(&left_sql, &cat, &populated).expect("left cross-schema join");
    let padded = vec![matched_row.clone(), matched_row, unmatched_row];
    assert_bag_eq(&table_rows(out_cols, padded), &left_actual)
        .expect("left join preserves duplicate rows and NULL-pads unmatched row");
}

#[test]
fn cross_schema_foreign_key_proves_when_non_null_and_allows_null_child() {
    let invoices = TableName::qualified("billing", "invoices");
    let orders = TableName::public("orders");
    let invoices_and_orders = |child_order_id_type: &str| {
        let cat = catalog(vec![
            qtable(
                "billing",
                "invoices",
                &format!("invoice_id int not null, order_id {child_order_id_type}"),
            ),
            qtable("public", "orders", "order_id int not null, customer text not null"),
        ]);
        verifier(cat, 3)
    };
    let on = eq(q3col(&invoices, "order_id"), q3col(&orders, "order_id"));
    let joined = join(JoinKind::Left, qscan(&invoices), qscan(&orders), on);
    let items = vec![
        (q3col(&invoices, "invoice_id"), "invoice_id"),
        (q3col(&orders, "customer"), "customer"),
    ];
    let plan = project(joined, items);
    let fk = as_axiom(&fk_axiom("invoices", "order_id", "orders", "order_id"), &invoices)
        .expect("foreign_key must have an axiom subject");
    let law = not_null_law("customer");

    invoices_and_orders("int not null").with(vec![fk.clone()]).proves(&plan, &law);

    // SQL foreign keys are vacuously satisfied when the child column is NULL.
    let cx =
        invoices_and_orders("int").with(vec![fk.clone()]).violates(&plan, &law, &render_sql(&plan));
    assert_eq!(cell(&cx.inputs[&invoices], 0, "order_id"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 0, "customer"), &CellValue::Null);

    let not_null_child = as_axiom(&not_null_law("order_id"), &invoices)
        .expect("not_null must have an axiom subject");
    invoices_and_orders("int").with(vec![fk, not_null_child]).proves(&plan, &law);
}

#[test]
fn preserves_sum_on_non_public_schema_table_proves_and_violates_with_oracle() {
    let orders = TableName::qualified("analytics", "orders");
    let analytics =
        verifier(catalog(vec![qtable("analytics", "orders", "region text, amount int")]), 3);
    let law = preserves_sum_law("orders", "amount", "total")
        .with("input_schema", Value::Schema(orders.schema().clone()));

    let totals = vec![agg_sum(q3ref(&orders, "amount"), "total")];
    let grouped_plan = aggregate(qscan(&orders), vec![q3ref(&orders, "region")], totals);
    analytics.proves(&grouped_plan, &law);

    let distinct_plan =
        distinct(project(qscan(&orders), vec![(q3col(&orders, "amount"), "total")]));
    let cx = analytics.violates(&distinct_plan, &law, &render_sql(&distinct_plan));
    assert_eq!(cx.inputs[&orders].rows.len(), 2);
    assert_eq!(cx.output.rows.len(), 1);
}

#[test]
fn pathological_dotted_schema_and_table_names_keep_z3_symbols_independent() {
    let left_table = TableName::qualified("a.b", "c");
    let right_table = TableName::qualified("a", "b.c");
    let cat = catalog(vec![qtable("a.b", "c", "v int"), qtable("a", "b.c", "v int not null")]);
    let on = neq(q3col(&left_table, "v"), q3col(&right_table, "v"));
    let joined = join(JoinKind::Inner, qscan(&left_table), qscan(&right_table), on);
    let items = vec![(q3col(&left_table, "v"), "left_v"), (q3col(&right_table, "v"), "right_v")];
    let plan = project(joined, items);
    let law = unique_law(&["left_v"], false);
    let test_spec = verifier(cat.clone(), 2).spec(&law);
    let smt2 = law_smt2(&plan, &test_spec, &law, 2).expect("dump_smt2 must succeed");
    assert!(smt2.contains("t0_a.\"b.c\""), "expected indexed t0 symbol in:\n{smt2}");
    assert!(smt2.contains("t1_\"a.b\".c"), "expected indexed t1 symbol in:\n{smt2}");

    let left_only = project(qscan(&left_table), vec![(q3col(&left_table, "v"), "left_v")]);
    let cx = verifier(cat.clone(), 1).violates(
        &left_only,
        &not_null_law("left_v"),
        &render_sql(&left_only),
    );
    assert_eq!(cell(&cx.output, 0, "left_v"), &CellValue::Null);

    let neq_cx = verifier(cat, 2).violates(&plan, &law, &render_sql(&plan));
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
        qtable("public", "x", "y__r0__c0_z int"),
        qtable("public", "x__r0__c0_y", "z int not null"),
    ]);
    let on = and(is_null(q3col(&table_x, "y__r0__c0_z")), is_not_null(q3col(&table_delim, "z")));
    let joined = join(JoinKind::Inner, qscan(&table_x), qscan(&table_delim), on);
    let items =
        vec![(q3col(&table_x, "y__r0__c0_z"), "from_x"), (q3col(&table_delim, "z"), "from_delim")];
    let plan = project(joined, items);
    let cx = verifier(cat, 1).violates(&plan, &not_null_law("from_x"), &render_sql(&plan));
    assert_eq!(cell(&cx.output, 0, "from_x"), &CellValue::Null);
    assert!(!cell(&cx.output, 0, "from_delim").is_null());
}

#[test]
fn duckdb_session_set_search_path_resolves_unqualified_tables_in_order() {
    let cat = catalog(vec![
        qtable("billing", "orders", "id int not null"),
        qtable("public", "orders", "id int not null"),
        qtable("public", "customers", "id int not null"),
    ]);
    let data = BTreeMap::from([
        (TableName::qualified("billing", "orders"), ids(101)),
        (TableName::public("orders"), ids(202)),
        (TableName::public("customers"), ids(303)),
    ]);

    let mut session = DuckDbSession::open().expect("session must open");
    let default_orders =
        session.execute_one("SELECT id FROM orders", &cat, &data).expect("default public.orders");
    assert_eq!(default_orders, ids(202));

    session
        .set_search_path(&[SchemaName::new("billing"), SchemaName::public()])
        .expect("set search_path to billing, public");
    let billing_first =
        session.execute_one("SELECT id FROM orders", &cat, &data).expect("billing.orders first");
    assert_eq!(billing_first, ids(101));
    let explicit_public = session
        .execute_one("SELECT id FROM public.orders", &cat, &data)
        .expect("explicit public.orders");
    assert_eq!(explicit_public, ids(202));
    let fallback_public = session
        .execute_one("SELECT id FROM customers", &cat, &data)
        .expect("fallback to public.customers");
    assert_eq!(fallback_public, ids(303));
}

fn special_search_path_fixture() -> (Catalog, BTreeMap<TableName, TableInstance>) {
    let entries = [
        ("a,b", "orders", 1),
        ("o'reilly", "orders", 2),
        ("a\"b", "orders", 3),
        ("o'reilly", "quote_only", 20),
        ("a\"b", "dquote_only", 30),
        ("public", "orders", 4),
    ];
    let tables = entries.iter().map(|&(schema, table, _)| qtable(schema, table, "id int not null"));
    let data = entries
        .into_iter()
        .map(|(schema, table, id)| (TableName::qualified(schema, table), ids(id)));
    (catalog(tables.collect()), data.collect())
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
    assert_eq!(explicit, ids(4));

    for (schema, expected_id) in [("a,b", 1), ("o'reilly", 2), ("a\"b", 3)] {
        session
            .set_search_path(&[SchemaName::new(schema), SchemaName::public()])
            .unwrap_or_else(|err| panic!("set_search_path({schema:?}) failed: {err:?}"));
        let actual = session
            .execute_one("SELECT id FROM orders", &cat, &data)
            .unwrap_or_else(|err| panic!("query with search_path={schema:?} failed: {err:?}"));
        assert_eq!(actual, ids(expected_id));
    }

    let special = [SchemaName::new("a,b"), SchemaName::new("o'reilly"), SchemaName::new("a\"b")];
    session.set_search_path(&special).expect("combined special schemas search_path must succeed");
    for (table, expected_id) in [("orders", 1), ("quote_only", 20), ("dquote_only", 30)] {
        let sql = format!("SELECT id FROM {table}");
        let actual = session
            .execute_one(&sql, &cat, &data)
            .unwrap_or_else(|err| panic!("{sql} failed: {err:?}"));
        assert_eq!(actual, ids(expected_id));
    }
}
