use crate::support::prelude::*;

fn amounts_by_order(joined: RelationalExpression) -> RelationalExpression {
    let items = vec![(qcol("o", "order_id"), "order_id"), (qcol("o", "amount"), "total_amount")];
    project(joined, items)
}

fn orders_customers(customer_id_type: &str) -> Verifier {
    let order_columns =
        format!("order_id int not null, customer_id {customer_id_type}, amount int not null");
    verifier(tables(&[("orders", &order_columns), ("customers", "customer_id int not null")]), 3)
}

fn orders_with_nullable_note() -> Verifier {
    verifier(tables(&[("orders", "order_id int not null, customer_id int, note text")]), 3)
}

fn count_aggregate(group_by: Vec<ColumnRef>) -> RelationalExpression {
    let counts = vec![agg_count_star("all_rows"), agg_count(uref("note"), "non_null_rows")];
    aggregate(scan("orders", None), group_by, counts)
}

fn assert_count_divergence(plan: &RelationalExpression, sql: &str) {
    let law = not_null_law("diff_marker");
    let orders = orders_with_nullable_note();
    let cx = orders.violates(plan, &law, sql);
    assert_eq!(input_cells(&cx, "orders", "note"), [CellValue::Null]);
    assert_eq!(column_cells(&cx.output, "all_rows"), [CellValue::Int(1)]);
    assert_eq!(column_cells(&cx.output, "non_null_rows"), [CellValue::Int(0)]);
    orders.with(vec![not_null_axiom("orders", "note")]).proves(plan, &law);
}

fn amount_sum() -> Call {
    preserves_sum_law("orders", "amount", "total_amount")
}

fn customer_data() -> Db {
    db(&[
        ("customers", "customer_id int not null", "1; 2; 3"),
        ("orders", "order_id int not null, customer_id int not null", "10 1; 11 1; 12 2"),
        (
            "order_items",
            "order_id int not null, line_number int not null, quantity int not null",
            "10 1 4; 10 2 4; 11 1 3",
        ),
        (
            "payments",
            "payment_id int not null, order_id int not null, amount int not null",
            "1 10 5; 2 11 5; 3 12 7",
        ),
    ])
}

fn customer_verifier() -> Verifier {
    verifier(customer_data().catalog, 3).with(vec![
        unique_axiom("customers", &["customer_id"], false),
        unique_axiom("orders", &["order_id"], false),
        unique_axiom("order_items", &["order_id", "line_number"], false),
        unique_axiom("payments", &["payment_id"], false),
        fk_axiom("orders", "customer_id", "customers", "customer_id"),
        fk_axiom("order_items", "order_id", "orders", "order_id"),
        fk_axiom("payments", "order_id", "orders", "order_id"),
    ])
}

fn customer_report(paid_by: Vec<ColumnRef>) -> RelationalExpression {
    let totals = |table, alias, measure, total, keys| {
        let on = eq(qcol("o", "order_id"), qcol(alias, "order_id"));
        let source = scan(table, Some(alias));
        let joined = join(JoinKind::Inner, source, scan("orders", Some("o")), on);
        let grouped = aggregate(joined, keys, vec![agg_sum(qref(alias, measure), total)]);
        project(grouped, vec![(qcol("o", "customer_id"), "customer_id"), (ucol(total), total)])
    };
    let customer = vec![qref("o", "customer_id")];
    let units = totals("order_items", "i", "quantity", "units_ordered", customer);
    let paid = totals("payments", "p", "amount", "total_paid", paid_by);
    let attach = |left, right, alias| {
        let on = eq(qcol(alias, "customer_id"), qcol("c", "customer_id"));
        join(JoinKind::Left, left, rename(right, alias), on)
    };
    let joined = attach(attach(scan("customers", Some("c")), units, "u"), paid, "pd");
    let total = |alias, name| (bin(BinaryOp::Coalesce, qcol(alias, name), int_lit(0)), name);
    project(
        joined,
        vec![
            (qcol("c", "customer_id"), "customer_id"),
            total("u", "units_ordered"),
            total("pd", "total_paid"),
        ],
    )
}

fn count_by_customer() -> Call {
    Call::new(LawName::new("preserves_count"))
        .with("input_table", Value::table("customers"))
        .with("input_schema", Value::Schema(SchemaName::public()))
        .with("by", Value::pairs(&[("customer_id", "customer_id")]))
}

#[test]
fn customer_totals_preserve_item_quantities_at_bound_three() {
    let plan = customer_report(vec![qref("o", "customer_id")]);
    let law = preserves_sum_law("order_items", "quantity", "units_ordered");
    customer_verifier().proves(&plan, &law);
}

#[test]
fn customer_totals_preserve_counts_by_customer_at_bound_three() {
    let plan = customer_report(vec![qref("o", "customer_id")]);
    customer_verifier().proves(&plan, &count_by_customer());
}

#[test]
fn customer_totals_count_repeated_amounts_and_coalesce_missing_groups() {
    let plan = customer_report(vec![qref("o", "customer_id")]);
    let mut data = customer_data();
    let expected = db(&[(
        "expected",
        "customer_id int, units_ordered int, total_paid int",
        "1 11 10; 2 0 7; 3 0 0",
    )]);
    data.catalog.tables.extend(expected.catalog.tables);
    data.tables.extend(expected.tables);
    let law = Call::new(LawName::new("same_as"))
        .with("reference", Value::Reference("expected.sql".to_owned()));
    for input in [data.emptied(), data] {
        input.assert_replays_to(&plan, &input.tables[&TableName::public("expected")]);
        let outcome = pinned_outcome(&input.catalog, &plan, &law, &input.tables, 3);
        assert_eq!(violation_up_to(outcome, 3), None);
    }
}

#[test]
fn grouping_by_payment_as_well_as_customer_can_duplicate_a_customer() {
    let plan = customer_report(vec![qref("o", "customer_id"), qref("p", "payment_id")]);
    let law = count_by_customer();
    let checked = customer_verifier();
    let (cx, witness) = violated(checked.outcome_in(&plan, &law, duckdb_input_domain()));
    assert_eq!(witness.probe, 0);
    let [id, CellValue::Int(1), CellValue::Int(2)] = witness.row.cells.as_slice() else {
        panic!("expected one input and two output rows for the same customer: {witness:?}");
    };
    let copies = |ids: Vec<CellValue>| ids.iter().filter(|value| *value == id).count();
    assert_eq!(copies(input_cells(&cx, "customers", "customer_id")), 1);
    assert_eq!(copies(column_cells(&cx.output, "customer_id")), 2);
    assert_eq!(
        verify_counterexample(&render_sql(&plan), &plan, &checked.spec(&law), &law, &cx),
        Ok(())
    );
}

#[test]
fn joins_keep_sums_only_onto_unique_rows_and_inner_joins_only_behind_a_not_null_foreign_key() {
    let catalog = tables(&[
        ("orders", "order_id int not null, amount int not null"),
        ("payments", "payment_id int not null, order_id int not null"),
    ]);
    let orders_key = unique_axiom("orders", &["order_id"], false);
    let keyed = verifier(catalog, 3).with(vec![orders_key.clone()]);
    let on = eq(qcol("o", "order_id"), qcol("p", "order_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), scan("payments", Some("p")), on);
    let plan = amounts_by_order(joined.clone());
    let sql = "SELECT o.order_id AS order_id, o.amount AS total_amount \
        FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id";
    let cx = keyed.violates(&plan, &amount_sum(), sql);
    assert!((1..=2).contains(&input_table(&cx, "orders").rows.len()));
    assert_eq!(input_table(&cx, "payments").rows.len(), 2);
    let payments_key = unique_axiom("payments", &["order_id"], false);
    keyed.with(vec![orders_key, payments_key]).proves(&plan, &amount_sum());

    let totals = vec![agg_sum(qref("o", "amount"), "total_amount")];
    let plan = aggregate(joined, vec![qref("o", "order_id")], totals);
    let sql = "SELECT o.order_id AS order_id, SUM(o.amount) AS total_amount \
        FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id";
    let cx = keyed.violates(&plan, &amount_sum(), sql);
    assert_eq!(input_table(&cx, "payments").rows.len(), 2);

    let on = eq(qcol("o", "customer_id"), qcol("c", "customer_id"));
    let joined = join(JoinKind::Inner, scan("orders", Some("o")), scan("customers", Some("c")), on);
    let plan = amounts_by_order(joined);
    let customers_key = unique_axiom("customers", &["customer_id"], false);
    let unkeyed = orders_customers("int not null").with(vec![customers_key.clone()]);
    let sql = "SELECT o.order_id AS order_id, o.amount AS total_amount \
        FROM orders o INNER JOIN customers c ON o.customer_id = c.customer_id";
    let cx = unkeyed.violates(&plan, &amount_sum(), sql);
    let orders = input_table(&cx, "orders");
    assert_eq!(orders.rows.len(), 1);
    assert!(cx.output.rows.is_empty());
    assert!(matches!(cell(orders, 0, "amount"), CellValue::Int(amount) if *amount != 0));
    let axioms = vec![
        fk_axiom("orders", "customer_id", "customers", "customer_id"),
        not_null_axiom("orders", "customer_id"),
        customers_key,
    ];
    orders_customers("int").with(axioms).proves(&plan, &amount_sum());
}

#[test]
fn distinct_breaks_preserves_sum_and_proves_unique_while_an_empty_ungrouped_sum_is_null() {
    let order_amounts =
        verifier(tables(&[("orders", "order_id int not null, amount int not null")]), 3);
    let amounts = distinct(project(scan("orders", None), vec![(ucol("amount"), "total_amount")]));
    let sql = "SELECT DISTINCT amount AS total_amount FROM orders";
    let cx = order_amounts.violates(&amounts, &amount_sum(), sql);
    assert_eq!(input_table(&cx, "orders").rows.len(), 2);
    assert_eq!(cx.output.rows.len(), 1);
    let customers = distinct(project_columns(scan("orders", None), &["customer_id"]));
    let order_customers = tables(&[("orders", "order_id int not null, customer_id int")]);
    verifier(order_customers, 3).proves(&customers, &unique_law(&["customer_id"], false));

    let totals = vec![agg_sum(uref("amount"), "total"), agg_count_star("cnt")];
    let plan = aggregate(scan("orders", None), Vec::new(), totals);
    let sql = "SELECT SUM(amount) AS total, COUNT(*) AS cnt FROM orders";
    let cx = order_amounts.violates(&plan, &not_null_law("total"), sql);
    assert!(input_table(&cx, "orders").rows.is_empty());
    assert_eq!(cx.output.rows, [row([CellValue::Null, CellValue::Int(0)])]);
    order_amounts.proves(&plan, &not_null_law("cnt"));
    order_amounts.proves(&plan, &preserves_sum_law("orders", "amount", "total"));
}

#[test]
fn count_star_versus_count_nullable_column() {
    let ungrouped = count_aggregate(Vec::new());
    orders_with_nullable_note().proves(&ungrouped, &not_null_law("all_rows"));
    orders_with_nullable_note().proves(&ungrouped, &not_null_law("non_null_rows"));
    let unchanged = |name| (ucol(name), name);
    let diff = sub(ucol("all_rows"), ucol("non_null_rows"));
    let diverging = filter(ungrouped, gt(diff, int_lit(0)));
    let items =
        vec![(null_lit(), "diff_marker"), unchanged("all_rows"), unchanged("non_null_rows")];
    let sql = "SELECT NULL AS diff_marker, agg.all_rows AS all_rows, \
        agg.non_null_rows AS non_null_rows \
        FROM (SELECT COUNT(*) AS all_rows, COUNT(note) AS non_null_rows FROM orders) AS agg \
        WHERE agg.all_rows - agg.non_null_rows > 0";
    assert_count_divergence(&project(diverging, items), sql);
    let more_rows_than_notes = gt(ucol("all_rows"), ucol("non_null_rows"));
    let grouped = filter(count_aggregate(vec![uref("customer_id")]), more_rows_than_notes);
    let items = vec![
        unchanged("customer_id"),
        unchanged("all_rows"),
        unchanged("non_null_rows"),
        (null_lit(), "diff_marker"),
    ];
    let sql = "SELECT customer_id, COUNT(*) AS all_rows, COUNT(note) AS non_null_rows, \
        NULL AS diff_marker FROM orders GROUP BY customer_id HAVING COUNT(*) > COUNT(note)";
    assert_count_divergence(&project(grouped, items), sql);
}

#[test]
fn having_keeps_only_groups_whose_predicate_is_true() {
    let orders =
        || db(&[("orders", "customer_id int, quantity int", "10 5; 10 5; 20 NULL; NULL 0")]);
    let units = || ucol("units");
    let any_units = || gt(units(), int_lit(0));
    let no_units = || unary(UnaryOp::Not, any_units());
    let by_customer = || vec![uref("customer_id")];
    let global = Vec::new;
    let cases = [
        (by_customer(), any_units(), "SUM(quantity) > 0", "10 10 2", ""),
        (by_customer(), no_units(), "NOT (SUM(quantity) > 0)", "NULL 0 1", ""),
        (by_customer(), gt(ucol("n"), int_lit(1)), "COUNT(*) > 1", "10 10 2", ""),
        (by_customer(), is_null(ucol("customer_id")), "customer_id IS NULL", "NULL 0 1", ""),
        (global(), any_units(), "SUM(quantity) > 0", "10 4", ""),
        (global(), no_units(), "NOT (SUM(quantity) > 0)", "", ""),
        (global(), is_null(units()), "SUM(quantity) IS NULL", "", "NULL 0"),
        (global(), eq(ucol("n"), int_lit(0)), "COUNT(*) = 0", "", "NULL 0"),
    ];
    let same_as_expected = Call::new(LawName::new("same_as"))
        .with("reference", Value::Reference("expected.sql".to_owned()));
    for (keys, predicate, having, kept, kept_when_empty) in cases {
        let (list, clause, columns) = if keys.is_empty() {
            ("", "", "units int, n int")
        } else {
            ("customer_id, ", "GROUP BY customer_id", "customer_id int, units int, n int")
        };
        let sql = format!(
            "SELECT {list}SUM(quantity) AS units, COUNT(*) AS n FROM orders {clause} HAVING {having}"
        );
        let totals = vec![agg_sum(uref("quantity"), "units"), agg_count_star("n")];
        let plan = filter(aggregate(scan("orders", None), keys, totals), predicate);
        for (mut input, kept) in [(orders().emptied(), kept_when_empty), (orders(), kept)] {
            let expected = db(&[("expected", columns, kept)]);
            let kept = &expected.tables[&TableName::public("expected")];
            let replayed = input.execute(&sql).unwrap_or_else(|err| panic!("{sql}: {err:?}"));
            assert_bag_eq(kept, &replayed).unwrap_or_else(|err| panic!("{sql}: {err:?}"));
            input.assert_replays_to(&plan, kept);
            input.catalog.tables.extend(expected.catalog.tables.clone());
            input.tables.extend(expected.tables.clone());
            let outcome =
                pinned_outcome(&input.catalog, &plan, &same_as_expected, &input.tables, 4);
            assert_eq!(violation_up_to(outcome, 4), None, "{sql}");
        }
    }
}

#[test]
fn grouped_left_joins_equal_correlated_aggregates_for_null_keys_duplicates_and_empty_tables() {
    let sql = "SELECT o.order_id, \
        (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS n, \
        (SELECT COUNT(p.amount) FROM payments p WHERE p.order_id = o.order_id) AS paid, \
        (SELECT SUM(p.amount) FROM payments p WHERE p.order_id = o.order_id) AS total, \
        (SELECT MAX(p.amount) FROM payments p WHERE p.order_id = o.order_id) AS top FROM orders o";
    let aggregates = vec![
        agg_count_star("n"),
        agg_count(uref("amount"), "paid"),
        agg_sum(uref("amount"), "total"),
        agg_item(AggOp::of(AggFunc::Max, uref("amount")), "top"),
    ];
    let groups = aggregate(scan("payments", None), vec![uref("order_id")], aggregates);
    let on = eq(qcol("g", "order_id"), qcol("o", "order_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), rename(groups, "g"), on);
    let count = |name| (bin(BinaryOp::Coalesce, qcol("g", name), int_lit(0)), name);
    let items = vec![
        (qcol("o", "order_id"), "order_id"),
        count("n"),
        count("paid"),
        (qcol("g", "total"), "total"),
        (qcol("g", "top"), "top"),
    ];
    let plan = project(joined, items);
    let law = Call::new(LawName::new("same_as"))
        .with("reference", Value::Reference("expected.sql".to_owned()));
    for (orders, payments, expected) in [
        ("1; 1; NULL", "1 5; 1 5; NULL 9", "1 2 2 10 5; 1 2 2 10 5; NULL 0 0 NULL NULL"),
        ("1; 2; 3", "1 5; 2 NULL; 4 1", "1 1 1 5 5; 2 1 0 NULL NULL; 3 0 0 NULL NULL"),
        ("1; NULL", "", "1 0 0 NULL NULL; NULL 0 0 NULL NULL"),
        ("", "1 5; NULL 9", ""),
        ("", "", ""),
    ] {
        let columns = "order_id int, n int, paid int, total int, top int";
        let data = db(&[
            ("orders", "order_id int", orders),
            ("payments", "order_id int, amount int", payments),
            ("expected", columns, expected),
        ]);
        let expected = &data.tables[&TableName::public("expected")];
        let correlated = data.execute(sql).expect("DuckDB must execute the correlated query");
        assert_bag_eq(expected, &correlated).expect("the correlated query returns these rows");
        data.assert_replays_to(&plan, expected);
        let outcome = pinned_outcome(&data.catalog, &plan, &law, &data.tables, 3);
        assert_eq!(violation_up_to(outcome, 3), None);
    }
}

#[test]
fn group_by_nullable_and_qualified_shared_name_keys_collapse_null_keys_and_preserve_sums() {
    let order_columns = "id int not null, customer_id int, amount int not null";
    let data = db(&[
        ("orders", order_columns, "1 10 25; 1 10 25; 2 NULL 7; 2 99 3"),
        ("customers", "id int not null", "10"),
    ]);
    let on = eq(qcol("o", "customer_id"), qcol("c", "id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), scan("customers", Some("c")), on);
    let totals = vec![agg_count_star("row_count"), agg_sum(qref("o", "amount"), "total_amount")];
    let aggregated = aggregate(joined, vec![qref("o", "id"), qref("c", "id")], totals);
    let ids = vec![(qcol("o", "id"), "order_id"), (qcol("c", "id"), "customer_id")];
    let totals = [(ucol("row_count"), "row_count"), (ucol("total_amount"), "total_amount")];
    let plan = project(aggregated, ids.into_iter().chain(totals).collect());
    let sql = "SELECT o.id AS order_id, c.id AS customer_id, \
        COUNT(*) AS row_count, SUM(o.amount) AS total_amount \
        FROM orders o LEFT JOIN customers c ON o.customer_id = c.id GROUP BY o.id, c.id";
    let customers_key = unique_axiom("customers", &["id"], false);
    let keyed = verifier(data.catalog.clone(), 3).with(vec![customers_key]);
    keyed.proves(&plan, &unique_law(&["order_id", "customer_id"], false));
    keyed.proves(&plan, &amount_sum());
    let cx = keyed.violates(&plan, &not_null_law("customer_id"), sql);
    assert!(column_cells(&cx.output, "customer_id").contains(&CellValue::Null));

    let output_cols = "order_id customer_id row_count total_amount";
    for (data, groups) in [(data.emptied(), ""), (data, "1 10 2 50; 2 NULL 2 10")] {
        let grouped = execute_in_duckdb(sql, &data.catalog, &data.tables)
            .expect("DuckDB must execute the grouped shared-bare-name query");
        assert_bag_eq(&rows(output_cols, groups), &grouped).expect("equal keys form one group");
    }

    let catalog = tables(&[("orders", "order_id int not null, customer_id int, amount int")]);
    let total = vec![agg_sum(uref("amount"), "total")];
    let plan = aggregate(scan("orders", None), vec![uref("customer_id")], total);
    let sum = preserves_sum_law("orders", "amount", "total");
    let nullable_amounts = verifier(catalog.clone(), 3);
    nullable_amounts.proves(&plan, &unique_law(&["customer_id"], false));
    nullable_amounts.proves(&plan, &sum);
    let sql = "SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY customer_id";
    nullable_amounts.violates(&plan, &not_null_law("total"), sql);
    let snapshot = "aggregations__grouped_sum_preserves_sum_bound2";
    verifier(catalog, 2).assert_smt2_snapshot(&plan, &sum, snapshot);
}

fn filtered_totals(group_by: Vec<ColumnRef>) -> RelationalExpression {
    let large = || gt(ucol("quantity"), int_lit(1));
    let items = vec![
        (add(ucol("customer_id"), int_lit(1)), "customer"),
        (or(large(), null_lit()), "counted"),
        (add(ucol("quantity"), ucol("returned")), "moved"),
        (bin(BinaryOp::When, large(), ucol("quantity")), "filtered"),
        (ucol("quantity"), "quantity"),
    ];
    let aggregates = vec![
        agg_count(uref("counted"), "large"),
        agg_sum(uref("moved"), "moved"),
        agg_sum(uref("filtered"), "total"),
        agg_item(AggOp::of(AggFunc::Min, uref("filtered")), "low"),
        agg_item(AggOp::of(AggFunc::Max, uref("filtered")), "high"),
        agg_item(AggOp::distinct(AggFunc::Count, uref("filtered")), "kinds"),
        agg_sum(uref("quantity"), "every"),
        agg_count_star("n"),
    ];
    aggregate(project(scan("orders", None), items), group_by, aggregates)
}

#[test]
fn filtered_aggregates_keep_groups_without_a_match_and_skip_null_arguments() {
    let orders = "customer_id int, quantity int, returned int";
    let totals = "large int, moved int, total int, low int, high int, kinds int, every int, n int";
    let grouped = format!("customer int, {totals}");
    let law = Call::new(LawName::new("same_as"))
        .with("reference", Value::Reference("expected.sql".to_owned()));
    for (group_by, columns, data, expected) in [
        (
            vec![uref("customer")],
            grouped.as_str(),
            "1 5 NULL; 1 5 2; 2 1 4; 2 NULL 1; NULL 3 0",
            "2 2 7 10 5 5 1 10 2; 3 0 5 NULL NULL NULL 0 1 2; NULL 1 3 3 3 3 1 3 1",
        ),
        (vec![uref("customer")], grouped.as_str(), "", ""),
        (vec![], totals, "", "0 NULL NULL NULL NULL 0 NULL 0"),
        (vec![], totals, "1 NULL NULL; 1 1 1", "0 2 NULL NULL NULL 0 1 2"),
    ] {
        let input = db(&[("orders", orders, data), ("expected", columns, expected)]);
        let plan = filtered_totals(group_by);
        input.assert_replays_to(&plan, &input.tables[&TableName::public("expected")]);
        let outcome = pinned_outcome(&input.catalog, &plan, &law, &input.tables, 5);
        assert_eq!(violation_up_to(outcome, 5), None, "{data}");
    }
}
