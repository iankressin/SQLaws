use crate::support::prelude::*;

const LEFT_JOIN_ORDERS_PAYMENTS_SQL: &str = "SELECT o.order_id AS order_id, \
    p.payment_id AS payment_id FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id";

const INNER_JOIN_ORDERS_PAYMENTS_SQL: &str = "SELECT o.order_id AS order_id, \
    p.payment_id AS payment_id FROM orders o INNER JOIN payments p ON o.order_id = p.order_id";

fn orders_payments(max_bound: usize) -> Verifier {
    let catalog = tables(&[
        ("orders", "order_id int not null"),
        ("payments", "payment_id int not null, order_id int not null"),
    ]);
    verifier(catalog, max_bound)
}

fn orders_key() -> Call {
    unique_axiom("orders", &["order_id"], false)
}

fn payments_key() -> Call {
    unique_axiom("payments", &["order_id"], false)
}

fn orders_payments_join_plan(kind: JoinKind) -> RelationalExpression {
    let on = eq(qcol("o", "order_id"), qcol("p", "order_id"));
    let joined = join(kind, scan("orders", Some("o")), scan("payments", Some("p")), on);
    let items = vec![(qcol("o", "order_id"), "order_id"), (qcol("p", "payment_id"), "payment_id")];
    project(joined, items)
}

#[test]
fn left_join_fans_out_until_payments_are_unique_and_null_pads_while_inner_join_only_fans_out() {
    let left = orders_payments_join_plan(JoinKind::Left);
    let unique_order = unique_law(&["order_id"], false);
    let keyed = orders_payments(3).with(vec![orders_key()]);
    let cx = keyed.violates(&left, &unique_order, LEFT_JOIN_ORDERS_PAYMENTS_SQL);
    let order_ids = input_cells(&cx, "orders", "order_id");
    let paid_ids = input_cells(&cx, "payments", "order_id");
    assert!((1..=2).contains(&order_ids.len()));
    assert_eq!(paid_ids.len(), 2);
    assert!(paid_ids[0] == paid_ids[1] && order_ids.contains(&paid_ids[0]), "{cx:?}");
    orders_payments(3).with(vec![orders_key(), payments_key()]).proves(&left, &unique_order);
    let not_null_payment = not_null_law("payment_id");
    let cx = keyed.violates(&left, &not_null_payment, LEFT_JOIN_ORDERS_PAYMENTS_SQL);
    assert_eq!(input_table(&cx, "orders").rows.len(), 1);
    assert!(input_table(&cx, "payments").rows.is_empty());
    assert_eq!(column_cells(&cx.output, "payment_id"), [CellValue::Null]);
    let inner = orders_payments_join_plan(JoinKind::Inner);
    keyed.proves(&inner, &not_null_payment);
    keyed.violates(&inner, &unique_order, INNER_JOIN_ORDERS_PAYMENTS_SQL);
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
fn text_literal_filters_drop_nulls_and_emit_the_exact_domain_literal() {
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
}

#[test]
fn where_amount_equals_null_versus_is_null() {
    let orders = verifier(tables(&[("orders", "id int, amount int")]), 3);
    let law = not_null_law("id");
    let ids_where = |predicate| project_columns(scan_where("orders", predicate), &["id"]);
    orders.proves(&ids_where(eq(ucol("amount"), null_lit())), &law);
    let sql = "SELECT id FROM orders WHERE amount IS NULL";
    orders.violates(&ids_where(is_null(ucol("amount"))), &law, sql);
}

#[test]
fn composite_unique_nulls_distinct_false_vs_true() {
    let pairs_key = unique_axiom("pairs", &["a", "b"], true);
    let pairs = verifier(tables(&[("pairs", "a int, b int not null")]), 3).with(vec![pairs_key]);
    let plan = project_columns(scan("pairs", None), &["a", "b"]);
    let cx = pairs.violates(&plan, &unique_law(&["a", "b"], false), "SELECT a, b FROM pairs");
    assert_eq!(column_cells(&cx.output, "a"), [CellValue::Null, CellValue::Null]);
    assert_eq!(cell(&cx.output, 0, "b"), cell(&cx.output, 1, "b"));
    pairs.proves(&plan, &unique_law(&["a", "b"], true));
}

#[test]
fn self_joins_resolve_qualified_columns_and_one_renamed_subplan_under_two_aliases() {
    let orders = verifier(tables(&[("orders", "order_id int not null, parent_id int")]), 3);
    let keyed = orders.with(vec![orders_key()]);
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
fn distinct_and_aggregate_verify_unique_id_and_preserves_sum_proves_beside_not_null() {
    let orders = verifier(tables(&[("orders", "id int not null, amount int not null")]), 2);
    let unique_id = unique_law(&["id"], false);
    let projected = project_columns(scan("orders", None), &["id", "amount"]);
    let sql = "SELECT DISTINCT id, amount FROM orders";
    orders.violates(&distinct(projected.clone()), &unique_id, sql);
    let agg_plan =
        aggregate(scan("orders", None), vec![uref("id")], vec![agg_sum(uref("amount"), "total")]);
    orders.proves(&agg_plan, &unique_id);
    let preserves_sum = preserves_sum_law("orders", "amount", "amount");
    let mut mixed_spec = orders.spec(&not_null_law("id"));
    mixed_spec.laws.push(preserves_sum.clone());
    let mixed = verified(&projected, &mixed_spec);
    assert_eq!(mixed.len(), 2);
    assert!(mixed.iter().all(|(_, result)| is_proven_up_to(&result.outcome, 2)), "{mixed:?}");
    assert_eq!(mixed[1].0, preserves_sum);
}

fn assert_two_equal_rows(ddl: &str, columns: &[&str], plan: &RelationalExpression, sql: &str) {
    let items = verifier(tables(&[("items", ddl)]), 3);
    let cx = items.violates(plan, &unique_law(columns, false), sql);
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cx.output.rows[0], cx.output.rows[1]);
}

#[test]
fn bag_semantics_keep_duplicate_bool_and_text_rows_even_through_a_rename() {
    let all = ["id", "active", "tag"];
    let ddl = "id int not null, active bool not null, tag text not null";
    let sql = "SELECT id, active, tag FROM items";
    assert_two_equal_rows(ddl, &all, &project_columns(scan("items", None), &all), sql);
    let recent = rename(scan("items", None), "recent");
    let sql = "WITH recent AS (SELECT * FROM items) SELECT * FROM recent";
    assert_two_equal_rows("id int not null, tag text", &["id", "tag"], &recent, sql);
}

#[test]
fn dump_smt2_is_deterministic_ignores_a_rename_matches_snapshot_and_rejects_invalid_ir() {
    let plan = orders_payments_join_plan(JoinKind::Left);
    let law = unique_law(&["order_id"], false);
    let keyed = orders_payments(2).with(vec![orders_key()]);
    let smt2 = keyed.assert_smt2_snapshot(&plan, &law, "core_solver__left_join_unique_bound2");
    let renamed = keyed.smt2(&rename(plan.clone(), "renamed"), &law);
    assert_eq!(renamed, Ok(smt2), "a rename adds no SMT constraints");

    assert_eq!(VerificationBound::new(0), None);
    let valid_spec =
        keyed.spec(&law).bind(&plan).expect("the valid law must bind at the valid plan").spec;
    let valid_claim = &valid_spec.laws[0];
    let bad_plan = scan("nonexistent", None);
    assert_eq!(
        dump_smt2(&bad_plan, &valid_spec, valid_claim, bound(2)),
        Err(SolverError::Ir(IrError::UnknownTable(TableName::public("nonexistent").qualifier()))),
    );
    let mut dup_catalog = valid_spec.catalog.clone();
    dup_catalog.tables.extend(tables(&[("extra", "x int not null, x int not null")]).tables);
    let dup_col_spec = VerificationSpec {
        catalog: dup_catalog,
        axioms: Vec::new(),
        laws: Vec::new(),
        max_bound: bound(2),
    };
    assert_eq!(
        dump_smt2(&plan, &dup_col_spec, valid_claim, bound(2)),
        Err(SolverError::Ir(IrError::DuplicateColumnName(ColumnName::new("x")))),
    );
}

#[test]
fn renamed_subplans_pad_left_joins_keep_unique_keys_and_sum_to_null_on_empty_input() {
    let paid = rename(project_columns(scan("payments", None), &["order_id", "payment_id"]), "paid");
    let on = eq(qcol("o", "order_id"), qcol("paid", "order_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), paid, on);
    let items =
        vec![(qcol("o", "order_id"), "order_id"), (qcol("paid", "payment_id"), "payment_id")];
    let plan = project(joined, items);
    let sql = "WITH paid AS (SELECT order_id, payment_id FROM payments) \
        SELECT o.order_id AS order_id, paid.payment_id AS payment_id \
        FROM orders o LEFT JOIN paid ON o.order_id = paid.order_id";
    let cx = orders_payments(2).violates(&plan, &not_null_law("payment_id"), sql);
    assert!(column_cells(&cx.output, "payment_id").contains(&CellValue::Null));
    let keyed = orders_payments(3).with(vec![orders_key(), payments_key()]);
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
