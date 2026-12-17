use crate::support::prelude::*;

fn s1_join_s2(s1: &TableName, s2: &TableName, kind: JoinKind) -> RelationalExpression {
    let joined = join(kind, scan_table(s1), scan_table(s2), eq(q3col(s1, "id"), q3col(s2, "id")));
    let items =
        vec![(q3col(s1, "id"), "order_id"), (q3col(s1, "tag"), "tag"), (q3col(s2, "note"), "note")];
    project(joined, items)
}

#[test]
fn cross_schema_unaliased_joins_verify_replay_and_keep_duplicates_and_null_padding_in_duckdb() {
    let (s1, s2) = (table_name("s1.orders"), table_name("s2.orders"));
    let data = db(&[
        ("s1.orders", "id int not null, tag text", "1 NULL; 1 NULL; 2 'unmatched'"),
        ("s2.orders", "id int not null, note text not null", "1 'paid'"),
    ]);
    let orders = verifier(data.catalog.clone(), 3);
    let not_null_note = not_null_law("note");
    let unique_order = unique_law(&["order_id"], false);
    let inner_plan = s1_join_s2(&s1, &s2, JoinKind::Inner);
    orders.proves(&inner_plan, &not_null_note);
    let inner_cx = orders.violates(&inner_plan, &unique_order, &render_sql(&inner_plan));
    assert!(inner_cx.output.rows.len() >= 2);
    let left_plan = s1_join_s2(&s1, &s2, JoinKind::Left);
    let left_sql = render_sql(&left_plan);
    let left_cx = orders.violates(&left_plan, &not_null_note, &left_sql);
    assert_eq!(left_cx.inputs[&s1].rows.len(), 1);
    assert!(column_cells(&left_cx.output, "note").contains(&CellValue::Null));
    let dup_cx = orders.violates(&left_plan, &unique_order, &left_sql);
    assert!(dup_cx.output.rows.len() >= 2);

    let out_cols = "order_id tag note";
    for plan in [&inner_plan, &left_plan] {
        data.emptied().assert_replays(plan, out_cols, "");
    }
    data.assert_replays(&inner_plan, out_cols, "1 NULL 'paid'; 1 NULL 'paid'");
    data.assert_replays(&left_plan, out_cols, "1 NULL 'paid'; 1 NULL 'paid'; 2 'unmatched' NULL");
}

#[test]
fn cross_schema_foreign_key_proves_when_non_null_and_allows_null_child() {
    let invoices = table_name("billing.invoices");
    let orders = TableName::public("orders");
    let invoices_and_orders = |child_order_id_type: &str| {
        let invoice_columns = format!("invoice_id int not null, order_id {child_order_id_type}");
        let order_columns = "order_id int not null, customer text not null";
        verifier(tables(&[("billing.invoices", &invoice_columns), ("orders", order_columns)]), 3)
    };
    let on = eq(q3col(&invoices, "order_id"), q3col(&orders, "order_id"));
    let joined = join(JoinKind::Left, scan_table(&invoices), scan_table(&orders), on);
    let invoice_id = q3col(&invoices, "invoice_id");
    let plan =
        project(joined, vec![(invoice_id, "invoice_id"), (q3col(&orders, "customer"), "customer")]);
    let fk = axiom_on(&fk_axiom("invoices", "order_id", "orders", "order_id"), &invoices);
    let law = not_null_law("customer");
    invoices_and_orders("int not null").with(vec![fk.clone()]).proves(&plan, &law);
    // SQL: foreign keys are vacuously satisfied when the child column is NULL.
    let cx =
        invoices_and_orders("int").with(vec![fk.clone()]).violates(&plan, &law, &render_sql(&plan));
    assert_eq!(cell(&cx.inputs[&invoices], 0, "order_id"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 0, "customer"), &CellValue::Null);
    let not_null_child = axiom_on(&not_null_law("order_id"), &invoices);
    invoices_and_orders("int").with(vec![fk, not_null_child]).proves(&plan, &law);
}

#[test]
fn preserves_sum_on_non_public_schema_table_proves_and_violates_with_oracle() {
    let orders = table_name("analytics.orders");
    let analytics = verifier(tables(&[("analytics.orders", "region text, amount int")]), 3);
    let law = preserves_sum_law("orders", "amount", "total")
        .with("input_schema", Value::Schema(orders.schema().clone()));
    let totals = vec![agg_sum(q3ref(&orders, "amount"), "total")];
    let grouped_plan = aggregate(scan_table(&orders), vec![q3ref(&orders, "region")], totals);
    analytics.proves(&grouped_plan, &law);
    let distinct_plan =
        distinct(project(scan_table(&orders), vec![(q3col(&orders, "amount"), "total")]));
    let cx = analytics.violates(&distinct_plan, &law, &render_sql(&distinct_plan));
    assert_eq!(cx.inputs[&orders].rows.len(), 2);
    assert_eq!(cx.output.rows.len(), 1);
}

#[test]
fn pathological_dotted_and_delimiter_names_keep_z3_symbols_independent() {
    let left_table = TableName::qualified("a.b", "c");
    let right_table = TableName::qualified("a", "b.c");
    let schema = |ddl| TableSchema { columns: columns(ddl) };
    let cat = catalog(vec![
        (left_table.clone(), schema("v int")),
        (right_table.clone(), schema("v int not null")),
    ]);
    let on = neq(q3col(&left_table, "v"), q3col(&right_table, "v"));
    let joined = join(JoinKind::Inner, scan_table(&left_table), scan_table(&right_table), on);
    let items = vec![(q3col(&left_table, "v"), "left_v"), (q3col(&right_table, "v"), "right_v")];
    let plan = project(joined, items);
    let law = unique_law(&["left_v"], false);
    let smt2 = verifier(cat.clone(), 2).smt2(&plan, &law).expect("dump_smt2 must succeed");
    assert!(smt2.contains("t0_a.\"b.c\""), "expected indexed t0 symbol in:\n{smt2}");
    assert!(smt2.contains("t1_\"a.b\".c"), "expected indexed t1 symbol in:\n{smt2}");
    let left_only = project(scan_table(&left_table), vec![(q3col(&left_table, "v"), "left_v")]);
    let left_sql = render_sql(&left_only);
    let cx = verifier(cat.clone(), 1).violates(&left_only, &not_null_law("left_v"), &left_sql);
    assert_eq!(cell(&cx.output, 0, "left_v"), &CellValue::Null);
    let neq_cx = verifier(cat, 2).violates(&plan, &law, &render_sql(&plan));
    let right = column_cells(&neq_cx.output, "right_v");
    assert!(column_cells(&neq_cx.output, "left_v").iter().zip(&right).all(|(l, r)| l != r));

    let table_x = TableName::public("x");
    let table_delim = TableName::public("x__r0__c0_y");
    let cat = tables(&[("x", "y__r0__c0_z int"), ("x__r0__c0_y", "z int not null")]);
    let on = and(is_null(q3col(&table_x, "y__r0__c0_z")), is_not_null(q3col(&table_delim, "z")));
    let joined = join(JoinKind::Inner, scan_table(&table_x), scan_table(&table_delim), on);
    let items =
        vec![(q3col(&table_x, "y__r0__c0_z"), "from_x"), (q3col(&table_delim, "z"), "from_delim")];
    let plan = project(joined, items);
    let cx = verifier(cat, 1).violates(&plan, &not_null_law("from_x"), &render_sql(&plan));
    assert_eq!(cell(&cx.output, 0, "from_x"), &CellValue::Null);
    assert!(!cell(&cx.output, 0, "from_delim").is_null());
}

#[test]
fn duckdb_session_set_search_path_resolves_tables_in_order_with_empty_and_special_schemas() {
    let id = "id int not null";
    let data =
        db(&[("billing.orders", id, "101"), ("orders", id, "202"), ("customers", id, "303")]);
    let mut session = DuckDbSession::open().expect("session must open");
    assert_selects_id(&mut session, &data, "SELECT id FROM orders", "202");
    session
        .set_search_path(&[SchemaName::new("billing"), SchemaName::public()])
        .expect("set search_path to billing, public");
    assert_selects_id(&mut session, &data, "SELECT id FROM orders", "101");
    assert_selects_id(&mut session, &data, "SELECT id FROM public.orders", "202");
    assert_selects_id(&mut session, &data, "SELECT id FROM customers", "303");

    let data = db(&[
        ("a,b.orders", id, "1"),
        ("o'reilly.orders", id, "2"),
        ("a\"b.orders", id, "3"),
        ("o'reilly.quote_only", id, "20"),
        ("a\"b.dquote_only", id, "30"),
        ("orders", id, "4"),
    ]);
    let mut session = DuckDbSession::open().expect("session must open");
    session.set_search_path(&[]).expect("empty search_path must succeed");
    assert!(
        session.execute_one("SELECT id FROM orders", &data.catalog, &data.tables).is_err(),
        "empty search_path must not resolve unqualified public.orders"
    );
    assert_selects_id(&mut session, &data, "SELECT id FROM public.orders", "4");
    for (schema, expected_id) in [("a,b", "1"), ("o'reilly", "2"), ("a\"b", "3")] {
        session
            .set_search_path(&[SchemaName::new(schema), SchemaName::public()])
            .unwrap_or_else(|err| panic!("set_search_path({schema:?}) failed: {err:?}"));
        assert_selects_id(&mut session, &data, "SELECT id FROM orders", expected_id);
    }
    let special = [SchemaName::new("a,b"), SchemaName::new("o'reilly"), SchemaName::new("a\"b")];
    session.set_search_path(&special).expect("combined special schemas search_path must succeed");
    for (table, expected_id) in [("orders", "1"), ("quote_only", "20"), ("dquote_only", "30")] {
        assert_selects_id(&mut session, &data, &format!("SELECT id FROM {table}"), expected_id);
    }
}

fn assert_selects_id(session: &mut DuckDbSession, data: &Db, sql: &str, id: &str) {
    let selected = session
        .execute_one(sql, &data.catalog, &data.tables)
        .unwrap_or_else(|err| panic!("`{sql}` failed: {err:?}"));
    assert_eq!(selected, rows("id", id), "{sql}");
}
