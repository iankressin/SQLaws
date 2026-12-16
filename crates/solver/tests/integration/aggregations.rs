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

fn order_amounts() -> Verifier {
    verifier(tables(&[("orders", "order_id int not null, amount int not null")]), 3)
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
    let cx = orders_with_nullable_note().violates(plan, &law, sql);
    assert_eq!(input_cells(&cx, "orders", "note"), [CellValue::Null]);
    assert_eq!(column_cells(&cx.output, "all_rows"), [CellValue::Int(1)]);
    assert_eq!(column_cells(&cx.output, "non_null_rows"), [CellValue::Int(0)]);
    orders_with_nullable_note().with(vec![not_null_axiom("orders", "note")]).proves(plan, &law);
}

fn amount_sum() -> Call {
    preserves_sum_law("orders", "amount", "total_amount")
}

#[test]
fn left_join_fan_out_breaks_preserves_sum_until_payments_are_unique_even_when_grouped() {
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
}

#[test]
fn inner_join_preserves_sum_only_with_a_not_null_foreign_key_onto_a_unique_parent() {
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
fn distinct_breaks_preserves_sum_but_proves_unique_including_nulls() {
    let amounts = distinct(project(scan("orders", None), vec![(ucol("amount"), "total_amount")]));
    let sql = "SELECT DISTINCT amount AS total_amount FROM orders";
    let cx = order_amounts().violates(&amounts, &amount_sum(), sql);
    assert_eq!(input_table(&cx, "orders").rows.len(), 2);
    assert_eq!(cx.output.rows.len(), 1);
    let order_customers =
        verifier(tables(&[("orders", "order_id int not null, customer_id int")]), 3);
    let customers = distinct(project_columns(scan("orders", None), &["customer_id"]));
    order_customers.proves(&customers, &unique_law(&["customer_id"], false));
}

#[test]
fn ungrouped_sum_on_empty_table_fails_not_null_while_preserving_sum() {
    let totals = vec![agg_sum(uref("amount"), "total"), agg_count_star("cnt")];
    let plan = aggregate(scan("orders", None), Vec::new(), totals);
    let order_amounts = order_amounts();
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
    let col = |name| (ucol(name), name);
    let diff = bin(BinaryOp::Sub, ucol("all_rows"), ucol("non_null_rows"));
    let diverging = filter(ungrouped, gt(diff, int_lit(0)));
    let items = vec![(null_lit(), "diff_marker"), col("all_rows"), col("non_null_rows")];
    let sql = "SELECT NULL AS diff_marker, agg.all_rows AS all_rows, \
        agg.non_null_rows AS non_null_rows \
        FROM (SELECT COUNT(*) AS all_rows, COUNT(note) AS non_null_rows FROM orders) AS agg \
        WHERE agg.all_rows - agg.non_null_rows > 0";
    assert_count_divergence(&project(diverging, items), sql);
    let diverging = gt(ucol("all_rows"), ucol("non_null_rows"));
    let grouped = filter(count_aggregate(vec![uref("customer_id")]), diverging);
    let items = vec![
        col("customer_id"),
        col("all_rows"),
        col("non_null_rows"),
        (null_lit(), "diff_marker"),
    ];
    let sql = "SELECT customer_id, COUNT(*) AS all_rows, COUNT(note) AS non_null_rows, \
        NULL AS diff_marker FROM orders GROUP BY customer_id HAVING COUNT(*) > COUNT(note)";
    assert_count_divergence(&project(grouped, items), sql);
}

#[test]
fn group_by_nullable_key_preserves_null_group_and_sum_in_a_deterministic_smt2_snapshot() {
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

#[test]
fn group_by_qualified_shared_bare_name_proves_laws_and_collapses_duplicate_and_null_keys() {
    let order_columns = "id int not null, customer_id int, amount int not null";
    let catalog = tables(&[("orders", order_columns), ("customers", "id int not null")]);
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
    let keyed = verifier(catalog.clone(), 3).with(vec![customers_key]);
    keyed.proves(&plan, &unique_law(&["order_id", "customer_id"], false));
    keyed.proves(&plan, &amount_sum());
    let cx = keyed.violates(&plan, &not_null_law("customer_id"), sql);
    assert!(column_cells(&cx.output, "customer_id").contains(&CellValue::Null));

    let output_cols = &["order_id", "customer_id", "row_count", "total_amount"];
    let run = |orders: Vec<Row>, customers: Vec<Row>| {
        let data = inputs([
            ("orders", table_rows(&["id", "customer_id", "amount"], orders)),
            ("customers", table_rows(&["id"], customers)),
        ]);
        execute_in_duckdb(sql, &catalog, &data)
            .expect("DuckDB must execute the grouped shared-bare-name query")
    };
    assert_bag_eq(&table_rows(output_cols, Vec::new()), &run(Vec::new(), Vec::new()))
        .expect("empty input must produce empty grouped output");
    let (int, null) = (CellValue::Int, CellValue::Null);
    let duplicated = row([int(1), int(10), int(25)]);
    let orders = vec![
        duplicated.clone(),
        duplicated,
        row([int(2), null.clone(), int(7)]),
        row([int(2), int(99), int(3)]),
    ];
    let groups =
        vec![row([int(1), int(10), int(2), int(50)]), row([int(2), null, int(2), int(10)])];
    assert_bag_eq(&table_rows(output_cols, groups), &run(orders, vec![row([int(10)])]))
        .expect("duplicate matched and unmatched NULL-key rows must collapse into single groups");
}
