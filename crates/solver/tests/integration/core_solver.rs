use crate::support::prelude::*;

fn orders_payments(max_bound: usize) -> Verifier {
    let catalog = tables(&[
        ("orders", "order_id int not null"),
        ("payments", "payment_id int not null, order_id int not null"),
    ]);
    verifier(catalog, max_bound)
}

fn order_id_key(table: &str) -> Call {
    unique_axiom(table, &["order_id"], false)
}

fn orders_join(kind: JoinKind, paid: RelationalExpression, alias: &str) -> RelationalExpression {
    let on = eq(qcol("o", "order_id"), qcol(alias, "order_id"));
    let joined = join(kind, scan("orders", Some("o")), paid, on);
    let order_id = (qcol("o", "order_id"), "order_id");
    project(joined, vec![order_id, (qcol(alias, "payment_id"), "payment_id")])
}

#[test]
fn left_join_fans_out_until_payments_are_unique_null_pads_and_dumps_a_rename_free_smt2_snapshot() {
    let left = orders_join(JoinKind::Left, scan("payments", Some("p")), "p");
    let left_sql = "SELECT o.order_id AS order_id, \
        p.payment_id AS payment_id FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id";
    let unique_order = unique_law(&["order_id"], false);
    let keyed = orders_payments(3).with(vec![order_id_key("orders")]);
    let cx = keyed.violates(&left, &unique_order, left_sql);
    let order_ids = input_cells(&cx, "orders", "order_id");
    let paid_ids = input_cells(&cx, "payments", "order_id");
    assert!((1..=2).contains(&order_ids.len()));
    assert_eq!(paid_ids.len(), 2);
    assert!(paid_ids[0] == paid_ids[1] && order_ids.contains(&paid_ids[0]), "{cx:?}");
    keyed.with(vec![order_id_key("orders"), order_id_key("payments")]).proves(&left, &unique_order);
    let not_null_payment = not_null_law("payment_id");
    let cx = keyed.violates(&left, &not_null_payment, left_sql);
    assert_eq!(input_table(&cx, "orders").rows.len(), 1);
    assert!(input_table(&cx, "payments").rows.is_empty());
    assert_eq!(column_cells(&cx.output, "payment_id"), [CellValue::Null]);
    let inner = orders_join(JoinKind::Inner, scan("payments", Some("p")), "p");
    keyed.proves(&inner, &not_null_payment);
    let inner_sql = "SELECT o.order_id AS order_id, \
        p.payment_id AS payment_id FROM orders o INNER JOIN payments p ON o.order_id = p.order_id";
    keyed.violates(&inner, &unique_order, inner_sql);

    let bound_two = orders_payments(2).with(vec![order_id_key("orders")]);
    let snapshot = "core_solver__left_join_unique_bound2";
    let smt2 = bound_two.assert_smt2_snapshot(&left, &unique_order, snapshot);
    let renamed = bound_two.smt2(&rename(left.clone(), "renamed"), &unique_order);
    assert_eq!(renamed, Ok(smt2), "a rename adds no SMT constraints");
}

#[test]
fn full_join_pads_both_sides_and_drops_no_unmatched_row() {
    let full = orders_join(JoinKind::Full, scan("payments", Some("p")), "p");
    let sql = "SELECT o.order_id AS order_id, \
        p.payment_id AS payment_id FROM orders o FULL JOIN payments p ON o.order_id = p.order_id";
    let keyed = orders_payments(3).with(vec![order_id_key("orders"), order_id_key("payments")]);
    for (padded, unmatched) in [("order_id", "payments"), ("payment_id", "orders")] {
        let cx = keyed.violates(&full, &not_null_law(padded), sql);
        assert!(!input_table(&cx, unmatched).rows.is_empty(), "{cx:?}");
        assert!(column_cells(&cx.output, padded).contains(&CellValue::Null), "{cx:?}");
    }
    let fk = fk_axiom("payments", "order_id", "orders", "order_id");
    let linked = keyed.with(vec![order_id_key("orders"), order_id_key("payments"), fk.clone()]);
    linked.proves(&full, &not_null_law("order_id"));
    linked.proves(&full, &unique_law(&["order_id"], false));
    linked.violates(&full, &not_null_law("payment_id"), sql);
    let unkeyed = orders_payments(3).with(vec![order_id_key("orders"), fk]);
    let cx = unkeyed.violates(&full, &unique_law(&["order_id"], false), sql);
    assert_eq!(input_table(&cx, "payments").rows.len(), 2);

    let count_law = |law: &str, table: &str| {
        Call::new(LawName::new(law))
            .with("input_table", Value::table(table))
            .with("input_schema", Value::Schema(SchemaName::public()))
    };
    for table in ["orders", "payments"] {
        keyed.proves(&full, &count_law("at_least_once", table));
    }
    linked.proves(&full, &count_law("preserves_count", "orders"));
    keyed.violates(&full, &count_law("preserves_count", "orders"), sql);
}

#[test]
fn foreign_key_proves_left_join_right_column_not_null_unless_the_child_may_be_null() {
    let orders_customers = |customer_id_type: &str| {
        let order_columns = format!("order_id int not null, customer_id {customer_id_type}");
        let customer_columns = "customer_id int not null, name text not null";
        verifier(tables(&[("orders", &order_columns), ("customers", customer_columns)]), 3)
    };
    let on = eq(qcol("o", "customer_id"), qcol("c", "customer_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), scan("customers", Some("c")), on);
    let plan =
        project(joined, vec![(qcol("o", "order_id"), "order_id"), (qcol("c", "name"), "name")]);
    let law = not_null_law("name");
    let fk = fk_axiom("orders", "customer_id", "customers", "customer_id");
    orders_customers("int not null").with(vec![fk.clone()]).proves(&plan, &law);
    let sql = "SELECT o.order_id AS order_id, c.name AS name \
        FROM orders o LEFT JOIN customers c ON o.customer_id = c.customer_id";
    let nullable_child = orders_customers("int");
    nullable_child.with(vec![fk.clone()]).violates(&plan, &law, sql);
    nullable_child.with(vec![fk, not_null_axiom("orders", "customer_id")]).proves(&plan, &law);
}

#[test]
fn filters_drop_null_comparisons_unlike_is_null_and_emit_the_exact_text_literal() {
    let orders = verifier(tables(&[("orders", "id int not null, status text")]), 3);
    let status_filter = |op| {
        let cancelled = bin(op, ucol("status"), text_lit("cancelled"));
        project_columns(scan_where("orders", cancelled), &["id", "status"])
    };
    let unique_id = unique_law(&["id"], false);
    let neq_plan = status_filter(BinaryOp::Neq);
    orders.proves(&neq_plan, &not_null_law("status"));
    let sql = "SELECT id, status FROM orders WHERE status != 'cancelled'";
    let cx = orders.violates(&neq_plan, &unique_id, sql);
    for status in column_cells(&cx.output, "status") {
        assert!(status != CellValue::Null && status != text_cell("cancelled"), "{status:?}");
    }
    let sql = "SELECT id, status FROM orders WHERE status = 'cancelled'";
    let eq_cx = orders.violates(&status_filter(BinaryOp::Eq), &unique_id, sql);
    assert!(column_cells(&eq_cx.output, "status").iter().all(|s| *s == text_cell("cancelled")));

    let orders = verifier(tables(&[("orders", "id int, amount int")]), 3);
    let law = not_null_law("id");
    let ids_where = |predicate| project_columns(scan_where("orders", predicate), &["id"]);
    orders.proves(&ids_where(eq(ucol("amount"), null_lit())), &law);
    let sql = "SELECT id FROM orders WHERE amount IS NULL";
    orders.violates(&ids_where(is_null(ucol("amount"))), &law, sql);
}

#[test]
fn self_joins_resolve_qualified_columns_and_one_renamed_subplan_under_two_aliases() {
    let orders = verifier(tables(&[("orders", "order_id int not null, parent_id int")]), 3);
    let keyed = orders.with(vec![order_id_key("orders")]);
    let unique_order = unique_law(&["order_id"], false);
    let not_null_parent = not_null_law("parent_order_id");
    let on = eq(qcol("o1", "parent_id"), qcol("o2", "order_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o1")), scan("orders", Some("o2")), on);
    let items =
        vec![(qcol("o1", "order_id"), "order_id"), (qcol("o2", "order_id"), "parent_order_id")];
    let plan = project(joined, items);
    let sql = "SELECT o1.order_id AS order_id, o2.order_id AS parent_order_id \
        FROM orders o1 LEFT JOIN orders o2 ON o1.parent_id = o2.order_id";
    let cx = keyed.violates(&plan, &not_null_parent, sql);
    assert_eq!(input_table(&cx, "orders").rows.len(), 1);
    orders.violates(&plan, &unique_order, sql);

    let kept = scan_where("orders", gt(ucol("order_id"), int_lit(0)));
    let on = eq(qcol("k1", "parent_id"), qcol("k2", "order_id"));
    let joined = join(JoinKind::Left, rename(kept.clone(), "k1"), rename(kept, "k2"), on);
    let items =
        vec![(qcol("k1", "order_id"), "order_id"), (qcol("k2", "order_id"), "parent_order_id")];
    let plan = project(joined, items);
    let sql = "WITH kept AS (SELECT * FROM orders WHERE order_id > 0) \
        SELECT k1.order_id AS order_id, k2.order_id AS parent_order_id \
        FROM kept k1 LEFT JOIN kept k2 ON k1.parent_id = k2.order_id";
    keyed.proves(&plan, &unique_order);
    keyed.violates(&plan, &not_null_parent, sql);
}

#[test]
fn distinct_breaks_unique_id_and_preserves_sum_proves_beside_not_null() {
    let orders = verifier(tables(&[("orders", "id int not null, amount int not null")]), 2);
    let unique_id = unique_law(&["id"], false);
    let projected = project_columns(scan("orders", None), &["id", "amount"]);
    let sql = "SELECT DISTINCT id, amount FROM orders";
    orders.violates(&distinct(projected.clone()), &unique_id, sql);
    let preserves_sum = preserves_sum_law("orders", "amount", "amount");
    let mut mixed_spec = orders.spec(&not_null_law("id"));
    mixed_spec.laws.push(preserves_sum.clone());
    let mixed = verified_in_domain(&projected, &mixed_spec, InputDomain::POSTGRES);
    assert_eq!(mixed.len(), 2);
    let proven =
        mixed.iter().all(|(_, result)| violation_up_to(result.outcome.clone(), 2).is_none());
    assert!(proven, "{mixed:?}");
    assert_eq!(mixed[1].0, preserves_sum);
}

fn assert_two_equal_rows(ddl: &str, columns: &[&str], plan: &RelationalExpression, sql: &str) {
    let items = verifier(tables(&[("items", ddl)]), 3);
    let cx = items.violates(plan, &unique_law(columns, false), sql);
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cx.output.rows[0], cx.output.rows[1]);
}

#[test]
fn duplicate_rows_survive_renames_and_composite_unique_nulls_distinct_false_vs_true() {
    let all = ["id", "active", "tag"];
    let ddl = "id int not null, active bool not null, tag text not null";
    let sql = "SELECT id, active, tag FROM items";
    assert_two_equal_rows(ddl, &all, &project_columns(scan("items", None), &all), sql);
    let recent = rename(scan("items", None), "recent");
    let sql = "WITH recent AS (SELECT * FROM items) SELECT * FROM recent";
    assert_two_equal_rows("id int not null, tag text", &["id", "tag"], &recent, sql);

    let pairs_key = unique_axiom("pairs", &["a", "b"], true);
    let pairs = verifier(tables(&[("pairs", "a int, b int not null")]), 3).with(vec![pairs_key]);
    let plan = project_columns(scan("pairs", None), &["a", "b"]);
    let cx = pairs.violates(&plan, &unique_law(&["a", "b"], false), "SELECT a, b FROM pairs");
    assert_eq!(column_cells(&cx.output, "a"), [CellValue::Null, CellValue::Null]);
    assert_eq!(cell(&cx.output, 0, "b"), cell(&cx.output, 1, "b"));
    pairs.proves(&plan, &unique_law(&["a", "b"], true));
}

#[test]
fn renamed_subplans_pad_left_joins_keep_unique_keys_and_sum_to_null_on_empty_input() {
    let paid = rename(project_columns(scan("payments", None), &["order_id", "payment_id"]), "paid");
    let plan = orders_join(JoinKind::Left, paid, "paid");
    let sql = "WITH paid AS (SELECT order_id, payment_id FROM payments) \
        SELECT o.order_id AS order_id, paid.payment_id AS payment_id \
        FROM orders o LEFT JOIN paid ON o.order_id = paid.order_id";
    let cx = orders_payments(2).violates(&plan, &not_null_law("payment_id"), sql);
    assert!(column_cells(&cx.output, "payment_id").contains(&CellValue::Null));
    let keyed = orders_payments(3).with(vec![order_id_key("orders"), order_id_key("payments")]);
    keyed.proves(&plan, &unique_law(&["order_id"], false));

    let totals =
        aggregate(scan("orders", None), Vec::new(), vec![agg_sum(uref("amount"), "total")]);
    let plan = project(rename(totals, "t"), vec![(qcol("t", "total"), "total")]);
    let sql = "WITH t AS (SELECT SUM(amount) AS total FROM orders) SELECT t.total AS total FROM t";
    let columns = "order_id int not null, customer_id int, amount int not null";
    let orders = verifier(tables(&[("orders", columns)]), 2);
    let cx = orders.violates(&plan, &not_null_law("total"), sql);
    assert!(input_table(&cx, "orders").rows.is_empty());
    assert_eq!(cell(&cx.output, 0, "total"), &CellValue::Null);
    orders.proves(&plan, &preserves_sum_law("orders", "amount", "total"));
}

#[test]
fn returns_row_finds_any_row_an_input_within_the_bound_can_give() {
    let catalog = tables(&[
        ("customers", "customer_id int not null, name text"),
        ("orders", "order_id int not null, customer_id int, quantity int not null"),
    ]);
    let keyed = |max_bound| {
        let customer = unique_axiom("customers", &["customer_id"], false);
        verifier(catalog.clone(), max_bound).with(vec![customer, order_id_key("orders")])
    };
    let without_orders = |kind| {
        let same = eq(qcol("o", "customer_id"), qcol("c", "customer_id"));
        let joined = join(kind, scan("customers", Some("c")), scan("orders", Some("o")), same);
        let kept = filter(joined, is_null(qcol("o", "order_id")));
        project(kept, vec![(qcol("c", "customer_id"), "customer_id")])
    };
    let units = agg_sum(uref("quantity"), "units");
    let total = aggregate(scan("orders", None), Vec::new(), vec![units]);
    let nulls = project_columns(scan_where("customers", is_null(ucol("name"))), &["name"]);
    let copies = union_all(nulls.clone(), nulls.clone());
    let renamed_twin = {
        let same = eq(qcol("a", "customer_id"), qcol("b", "customer_id"));
        let on = and(same, neq(qcol("a", "name"), qcol("b", "name")));
        let left = scan("customers", Some("a"));
        let joined = join(JoinKind::Inner, left, scan("customers", Some("b")), on);
        project(joined, vec![(qcol("a", "customer_id"), "customer_id")])
    };
    let counts = vec![agg_count_star("n")];
    let counted = aggregate(scan("orders", None), vec![uref("customer_id")], counts);
    let often = project_columns(filter(counted, gt(ucol("n"), int_lit(3))), &["customer_id"]);
    let cases = [
        ("an inner join on a key that is never NULL", 3, without_orders(JoinKind::Inner), false),
        ("a left join", 3, without_orders(JoinKind::Left), true),
        ("a global sum over empty input", 1, total, true),
        ("rows of only NULLs", 1, nulls, true),
        ("every row twice", 1, copies, true),
        ("two customers with one unique id", 3, renamed_twin.clone(), false),
        ("more than 3 orders within 3 rows", 3, often.clone(), false),
        ("more than 3 orders within 4 rows", 4, often, true),
    ];
    for (case, max_bound, plan, expected) in cases {
        assert_eq!(keyed(max_bound).returns_row(&plan), Ok(expected), "{case}");
    }
    let unkeyed = verifier(catalog.clone(), 3);
    assert_eq!(unkeyed.returns_row(&renamed_twin), Ok(true), "without the unique axiom");
}

#[test]
fn returns_row_gives_up_on_a_filter_that_is_much_harder_than_the_law() {
    let hard = verifier(tables(&[("t", "id int not null, a int, b int, c int")]), 3);
    let cube = |column: &str| mul(mul(ucol(column), ucol(column)), ucol(column));
    let positive = |column: &str| gt(ucol(column), int_lit(0));
    let fermat = eq(add(cube("a"), cube("b")), cube("c"));
    let predicate = and(fermat, and(positive("a"), and(positive("b"), positive("c"))));
    let plan = project_columns(scan_where("t", predicate), &["id"]);
    hard.proves(&plan, &not_null_law("id"));
    let found = hard.returns_row(&plan);
    assert!(matches!(found, Err(SolverError::SolverUnknown { .. })), "{found:?}");
}
