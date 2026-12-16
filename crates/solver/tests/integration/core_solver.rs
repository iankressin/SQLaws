use sqlws_ir::{
    BinaryOp, Catalog, CellValue, ColumnName, IrError, JoinKind, Outcome, RelationalExpression,
    TableName, TableSchema, VerificationBound, VerificationSpec,
};
use sqlws_laws::Call;
use sqlws_solver::{SolverError, dump_smt2};

use crate::support::assert::{Verifier, assert_smt2_snapshot, law_smt2, verifier};
use crate::support::case::verified;
use crate::support::dsl::{
    agg_sum, aggregate, bin, bound, cell, columns, distinct, eq, fk_axiom, gt, input_table,
    int_lit, is_null, join, not_null_axiom, not_null_law, null_lit, preserves_sum_law, project,
    project_columns, qcol, rename, scan, scan_where, tables, text_cell, text_lit, ucol,
    unique_axiom, unique_law, uref,
};

const LEFT_JOIN_ORDERS_PAYMENTS_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, p.payment_id AS payment_id ",
    "FROM orders o ",
    "LEFT JOIN payments p ON o.order_id = p.order_id",
);

const INNER_JOIN_ORDERS_PAYMENTS_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, p.payment_id AS payment_id ",
    "FROM orders o ",
    "INNER JOIN payments p ON o.order_id = p.order_id",
);

const LEFT_JOIN_ORDERS_CUSTOMERS_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, c.name AS name ",
    "FROM orders o ",
    "LEFT JOIN customers c ON o.customer_id = c.customer_id",
);

const SELF_JOIN_ORDERS_SQL: &str = concat!(
    "SELECT o1.order_id AS order_id, o2.order_id AS parent_order_id ",
    "FROM orders o1 ",
    "LEFT JOIN orders o2 ON o1.parent_id = o2.order_id",
);

fn orders_payments_catalog() -> Catalog {
    tables(&[
        ("orders", "order_id int not null"),
        ("payments", "payment_id int not null, order_id int not null"),
    ])
}

fn orders_payments(max_bound: usize) -> Verifier {
    verifier(orders_payments_catalog(), max_bound)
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
    project(
        joined,
        vec![(qcol("o", "order_id"), "order_id"), (qcol("p", "payment_id"), "payment_id")],
    )
}

fn orders_customers(customer_id_type: &str) -> Verifier {
    let order_columns = format!("order_id int not null, customer_id {customer_id_type}");
    let customer_columns = "customer_id int not null, name text not null";
    verifier(tables(&[("orders", &order_columns), ("customers", customer_columns)]), 3)
}

fn orders_customers_left_join_plan() -> RelationalExpression {
    let on = eq(qcol("o", "customer_id"), qcol("c", "customer_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), scan("customers", Some("c")), on);
    project(joined, vec![(qcol("o", "order_id"), "order_id"), (qcol("c", "name"), "name")])
}

fn status_filter_plan(op: BinaryOp) -> RelationalExpression {
    let cancelled = bin(op, ucol("status"), text_lit("cancelled"));
    project_columns(scan_where("orders", cancelled), &["id", "status"])
}

fn self_join_orders_catalog() -> Catalog {
    tables(&[("orders", "order_id int not null, parent_id int")])
}

fn id_amount_orders() -> Verifier {
    verifier(tables(&[("orders", "id int not null, amount int not null")]), 2)
}

#[test]
fn left_join_fan_out_breaks_unique_order_id_until_payments_are_unique() {
    let plan = orders_payments_join_plan(JoinKind::Left);
    let law = unique_law(&["order_id"], false);
    let cx = orders_payments(3).with(vec![orders_key()]).violates(
        &plan,
        &law,
        LEFT_JOIN_ORDERS_PAYMENTS_SQL,
    );
    let orders = input_table(&cx, "orders");
    let payments = input_table(&cx, "payments");
    assert!(!orders.rows.is_empty() && orders.rows.len() <= 2);
    assert_eq!(payments.rows.len(), 2);
    let shared_order_id = cell(payments, 0, "order_id");
    assert_eq!(shared_order_id, cell(payments, 1, "order_id"));
    assert!((0..orders.rows.len()).any(|idx| cell(orders, idx, "order_id") == shared_order_id));

    orders_payments(3).with(vec![orders_key(), payments_key()]).proves(&plan, &law);
}

#[test]
fn left_join_pads_unmatched_payments_with_null_while_inner_join_keeps_them_but_fans_out() {
    let keyed = orders_payments(3).with(vec![orders_key()]);
    let not_null_payment = not_null_law("payment_id");
    let left = orders_payments_join_plan(JoinKind::Left);
    let cx = keyed.violates(&left, &not_null_payment, LEFT_JOIN_ORDERS_PAYMENTS_SQL);
    assert_eq!(input_table(&cx, "orders").rows.len(), 1);
    assert!(input_table(&cx, "payments").rows.is_empty());
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cell(&cx.output, 0, "payment_id"), &CellValue::Null);

    let inner = orders_payments_join_plan(JoinKind::Inner);
    keyed.proves(&inner, &not_null_payment);
    keyed.violates(&inner, &unique_law(&["order_id"], false), INNER_JOIN_ORDERS_PAYMENTS_SQL);
}

#[test]
fn foreign_key_proves_left_join_right_column_not_null_unless_the_child_may_be_null() {
    let plan = orders_customers_left_join_plan();
    let law = not_null_law("name");
    let fk = fk_axiom("orders", "customer_id", "customers", "customer_id");
    orders_customers("int not null").with(vec![fk.clone()]).proves(&plan, &law);

    let nullable_child = orders_customers("int").with(vec![fk.clone()]);
    nullable_child.violates(&plan, &law, LEFT_JOIN_ORDERS_CUSTOMERS_SQL);
    let constrained =
        orders_customers("int").with(vec![fk, not_null_axiom("orders", "customer_id")]);
    constrained.proves(&plan, &law);
}

#[test]
fn text_literal_filters_drop_nulls_and_emit_the_exact_domain_literal() {
    let orders = verifier(tables(&[("orders", "id int not null, status text")]), 3);
    let unique_id = unique_law(&["id"], false);
    let neq_plan = status_filter_plan(BinaryOp::Neq);
    orders.proves(&neq_plan, &not_null_law("status"));
    let sql = "SELECT id, status FROM orders WHERE status != 'cancelled'";
    let cx = orders.violates(&neq_plan, &unique_id, sql);
    for row_idx in 0..cx.output.rows.len() {
        let status = cell(&cx.output, row_idx, "status");
        assert_ne!(status, &CellValue::Null);
        assert_ne!(status, &text_cell("cancelled"));
    }

    let sql = "SELECT id, status FROM orders WHERE status = 'cancelled'";
    let eq_cx = orders.violates(&status_filter_plan(BinaryOp::Eq), &unique_id, sql);
    for row_idx in 0..eq_cx.output.rows.len() {
        assert_eq!(cell(&eq_cx.output, row_idx, "status"), &text_cell("cancelled"));
    }
}

#[test]
fn where_amount_equals_null_versus_is_null() {
    let orders = verifier(tables(&[("orders", "id int, amount int")]), 3);
    let law = not_null_law("id");
    let eq_null_plan =
        project_columns(scan_where("orders", eq(ucol("amount"), null_lit())), &["id"]);
    orders.proves(&eq_null_plan, &law);

    let is_null_plan = project_columns(scan_where("orders", is_null(ucol("amount"))), &["id"]);
    orders.violates(&is_null_plan, &law, "SELECT id FROM orders WHERE amount IS NULL");
}

#[test]
fn composite_unique_nulls_distinct_false_vs_true() {
    let pairs_key = unique_axiom("pairs", &["a", "b"], true);
    let pairs = verifier(tables(&[("pairs", "a int, b int not null")]), 3).with(vec![pairs_key]);
    let plan = project_columns(scan("pairs", None), &["a", "b"]);

    let cx = pairs.violates(&plan, &unique_law(&["a", "b"], false), "SELECT a, b FROM pairs");
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cell(&cx.output, 0, "a"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 1, "a"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 0, "b"), cell(&cx.output, 1, "b"));

    pairs.proves(&plan, &unique_law(&["a", "b"], true));
}

#[test]
fn self_join_resolves_qualified_columns_without_collision() {
    let on = eq(qcol("o1", "parent_id"), qcol("o2", "order_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o1")), scan("orders", Some("o2")), on);
    let items =
        vec![(qcol("o1", "order_id"), "order_id"), (qcol("o2", "order_id"), "parent_order_id")];
    let plan = project(joined, items);
    let orders = verifier(self_join_orders_catalog(), 3);
    let law_not_null = not_null_law("parent_order_id");
    let cx = orders.with(vec![orders_key()]).violates(&plan, &law_not_null, SELF_JOIN_ORDERS_SQL);
    assert_eq!(input_table(&cx, "orders").rows.len(), 1);

    orders.violates(&plan, &unique_law(&["order_id"], false), SELF_JOIN_ORDERS_SQL);
}

#[test]
fn distinct_and_aggregate_verify_unique_id() {
    let unique_id = unique_law(&["id"], false);
    let distinct_plan = distinct(project_columns(scan("orders", None), &["id", "amount"]));
    let sql = "SELECT DISTINCT id, amount FROM orders";
    id_amount_orders().violates(&distinct_plan, &unique_id, sql);

    let agg_plan =
        aggregate(scan("orders", None), vec![uref("id")], vec![agg_sum(uref("amount"), "total")]);
    id_amount_orders().proves(&agg_plan, &unique_id);
}

#[test]
fn preserves_sum_and_not_null_prove_together_on_projection() {
    let base_project = project_columns(scan("orders", None), &["id", "amount"]);
    let preserves_sum = preserves_sum_law("orders", "amount", "amount");
    let mut mixed_spec = id_amount_orders().spec(&not_null_law("id"));
    mixed_spec.laws.push(preserves_sum.clone());
    let mixed = verified(&base_project, &mixed_spec);
    assert_eq!(mixed.len(), 2);
    assert!(
        matches!(mixed[0].1.outcome, Outcome::Proven { bound: proven, .. } if proven == bound(2))
    );
    assert_eq!(mixed[1].0, preserves_sum);
    assert!(
        matches!(mixed[1].1.outcome, Outcome::Proven { bound: proven, .. } if proven == bound(2))
    );
}

#[test]
fn bag_semantics_duplicate_rows_with_bool_and_text_break_unique() {
    let items = tables(&[("items", "id int not null, active bool not null, tag text not null")]);
    let plan = project_columns(scan("items", None), &["id", "active", "tag"]);
    let law = unique_law(&["id", "active", "tag"], false);
    let sql = "SELECT id, active, tag FROM items";
    let cx = verifier(items, 3).violates(&plan, &law, sql);
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cx.output.rows[0], cx.output.rows[1]);
}

#[test]
fn dump_smt2_rejects_invalid_ir_inputs_and_zero_bound_is_unrepresentable() {
    assert_eq!(VerificationBound::new(0), None);

    let plan = orders_payments_join_plan(JoinKind::Left);
    let valid_spec = orders_payments(2)
        .with(vec![orders_key()])
        .spec(&unique_law(&["order_id"], false))
        .bind(&plan)
        .expect("the valid law must bind at the valid plan")
        .spec;
    let valid_claim = &valid_spec.laws[0];

    let bad_plan = scan("nonexistent", None);
    assert_eq!(
        dump_smt2(&bad_plan, &valid_spec, valid_claim, bound(2)),
        Err(SolverError::Ir(IrError::UnknownTable(TableName::public("nonexistent").qualifier()))),
    );

    let mut dup_catalog = orders_payments_catalog();
    let duplicate_x = columns("x int not null, x int not null");
    dup_catalog.tables.insert(TableName::public("extra"), TableSchema { columns: duplicate_x });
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
fn dump_smt2_left_join_unique_is_deterministic_and_matches_snapshot() {
    let plan = orders_payments_join_plan(JoinKind::Left);
    let law = unique_law(&["order_id"], false);
    let test_spec = orders_payments(2).with(vec![orders_key()]).spec(&law);

    let first = law_smt2(&plan, &test_spec, &law, 2).expect("dump_smt2 must succeed");
    let second = law_smt2(&plan, &test_spec, &law, 2).expect("second dump_smt2 must succeed");
    assert_eq!(first, second);
    assert_smt2_snapshot("core_solver__left_join_unique_bound2", &first);
}

#[test]
fn rename_keeps_duplicate_rows_and_adds_no_smt_constraints() {
    let items = tables(&[("items", "id int not null, tag text")]);
    let plan = rename(scan("items", None), "recent");
    let law = unique_law(&["id", "tag"], false);
    let sql = "WITH recent AS (SELECT * FROM items) SELECT * FROM recent";
    let cx = verifier(items, 3).violates(&plan, &law, sql);
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cx.output.rows[0], cx.output.rows[1]);

    let join_plan = orders_payments_join_plan(JoinKind::Left);
    let join_law = unique_law(&["order_id"], false);
    let join_spec = orders_payments(2).with(vec![orders_key()]).spec(&join_law);
    assert_eq!(
        law_smt2(&rename(join_plan.clone(), "renamed"), &join_spec, &join_law, 2),
        law_smt2(&join_plan, &join_spec, &join_law, 2),
    );
}

#[test]
fn left_join_onto_renamed_subplan_pads_nulls_and_keeps_unique_keys() {
    let paid = rename(project_columns(scan("payments", None), &["order_id", "payment_id"]), "paid");
    let on = eq(qcol("o", "order_id"), qcol("paid", "order_id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), paid, on);
    let items =
        vec![(qcol("o", "order_id"), "order_id"), (qcol("paid", "payment_id"), "payment_id")];
    let plan = project(joined, items);
    let sql = concat!(
        "WITH paid AS (SELECT order_id, payment_id FROM payments) ",
        "SELECT o.order_id AS order_id, paid.payment_id AS payment_id ",
        "FROM orders o LEFT JOIN paid ON o.order_id = paid.order_id",
    );
    let cx = orders_payments(2).violates(&plan, &not_null_law("payment_id"), sql);
    assert!((0..cx.output.rows.len()).any(|idx| cell(&cx.output, idx, "payment_id").is_null()));

    let keyed = orders_payments(3).with(vec![orders_key(), payments_key()]);
    keyed.proves(&plan, &unique_law(&["order_id"], false));
}

#[test]
fn self_join_of_one_renamed_subplan_under_two_aliases() {
    let kept = scan_where("orders", gt(ucol("order_id"), int_lit(0)));
    let on = eq(qcol("k1", "parent_id"), qcol("k2", "order_id"));
    let joined = join(JoinKind::Left, rename(kept.clone(), "k1"), rename(kept, "k2"), on);
    let items =
        vec![(qcol("k1", "order_id"), "order_id"), (qcol("k2", "order_id"), "parent_order_id")];
    let plan = project(joined, items);
    let sql = concat!(
        "WITH kept AS (SELECT * FROM orders WHERE order_id > 0) ",
        "SELECT k1.order_id AS order_id, k2.order_id AS parent_order_id ",
        "FROM kept k1 LEFT JOIN kept k2 ON k1.parent_id = k2.order_id",
    );
    let keyed = verifier(self_join_orders_catalog(), 3).with(vec![orders_key()]);
    keyed.proves(&plan, &unique_law(&["order_id"], false));
    keyed.violates(&plan, &not_null_law("parent_order_id"), sql);
}

#[test]
fn renamed_ungrouped_sum_is_null_on_empty_input_but_preserves_sum() {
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
