use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, ColumnName, IrError, JoinKind, Literal, Outcome,
    RelationalExpression, ScalarExpression, SqlType, TableName, TableSchema, UnaryOp,
    VerificationBound, VerificationSpec,
};
use sqlws_solver::{SolverError, dump_smt2};

use crate::support::assert::{
    assert_proven, assert_smt2_snapshot, expect_violated_oracle_ok, law_smt2,
};
use crate::support::case::verified;
use crate::support::dsl::{
    agg_item, bin, bound, catalog, cell, fk_axiom, int_lit, not_null_axiom, not_null_col,
    not_null_law, null_col, preserves_sum_law, proj_item, qcol, rename, scan, spec, table_schema,
    ucol, unary, unique_axiom, unique_law, uref,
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
    catalog(vec![
        table_schema("orders", vec![not_null_col("order_id", SqlType::Int)]),
        table_schema(
            "payments",
            vec![not_null_col("payment_id", SqlType::Int), not_null_col("order_id", SqlType::Int)],
        ),
    ])
}

fn orders_payments_join_plan(kind: JoinKind) -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("payments", Some("p"))),
        on: bin(BinaryOp::Eq, qcol("o", "order_id"), qcol("p", "order_id")),
    };
    RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(qcol("o", "order_id"), "order_id"),
            proj_item(qcol("p", "payment_id"), "payment_id"),
        ],
    }
}

fn orders_customers_catalog(customer_id_nullable: bool) -> Catalog {
    let customer_id_col = if customer_id_nullable {
        null_col("customer_id", SqlType::Int)
    } else {
        not_null_col("customer_id", SqlType::Int)
    };
    catalog(vec![
        table_schema("orders", vec![not_null_col("order_id", SqlType::Int), customer_id_col]),
        table_schema(
            "customers",
            vec![not_null_col("customer_id", SqlType::Int), not_null_col("name", SqlType::Text)],
        ),
    ])
}

fn orders_customers_left_join_plan() -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("customers", Some("c"))),
        on: bin(BinaryOp::Eq, qcol("o", "customer_id"), qcol("c", "customer_id")),
    };
    RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(qcol("o", "order_id"), "order_id"),
            proj_item(qcol("c", "name"), "name"),
        ],
    }
}

fn status_orders_catalog() -> Catalog {
    catalog(vec![table_schema(
        "orders",
        vec![not_null_col("id", SqlType::Int), null_col("status", SqlType::Text)],
    )])
}

fn status_filter_plan(op: BinaryOp) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("orders", None)),
            predicate: bin(
                op,
                ucol("status"),
                ScalarExpression::Literal(Literal::Text(String::from("cancelled"))),
            ),
        }),
        items: vec![proj_item(ucol("id"), "id"), proj_item(ucol("status"), "status")],
    }
}

#[test]
fn left_join_fan_out_breaks_unique_order_id() {
    let plan = orders_payments_join_plan(JoinKind::Left);
    let law = unique_law(&["order_id"], false);
    let test_spec = spec(
        orders_payments_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![law.clone()],
        3,
    );

    let cx = expect_violated_oracle_ok(&plan, &test_spec, &law, LEFT_JOIN_ORDERS_PAYMENTS_SQL);
    let orders = &cx.inputs[&TableName::public("orders")];
    let payments = &cx.inputs[&TableName::public("payments")];
    assert!(!orders.rows.is_empty() && orders.rows.len() <= 2);
    assert_eq!(payments.rows.len(), 2);
    let shared_order_id = cell(payments, 0, "order_id");
    assert_eq!(shared_order_id, cell(payments, 1, "order_id"));
    assert!((0..orders.rows.len()).any(|idx| cell(orders, idx, "order_id") == shared_order_id));
}

#[test]
fn left_join_with_right_unique_axiom_proves_unique_order_id() {
    let plan = orders_payments_join_plan(JoinKind::Left);
    let law = unique_law(&["order_id"], false);
    let test_spec = spec(
        orders_payments_catalog(),
        vec![
            unique_axiom("orders", &["order_id"], false),
            unique_axiom("payments", &["order_id"], false),
        ],
        vec![law.clone()],
        3,
    );

    assert_proven(&plan, &test_spec, &law, 3);
}

#[test]
fn left_join_unmatched_right_column_breaks_not_null() {
    let plan = orders_payments_join_plan(JoinKind::Left);
    let law = not_null_law("payment_id");
    let test_spec = spec(
        orders_payments_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![law.clone()],
        3,
    );

    let cx = expect_violated_oracle_ok(&plan, &test_spec, &law, LEFT_JOIN_ORDERS_PAYMENTS_SQL);
    assert_eq!(cx.inputs[&TableName::public("orders")].rows.len(), 1);
    assert!(cx.inputs[&TableName::public("payments")].rows.is_empty());
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cell(&cx.output, 0, "payment_id"), &CellValue::Null);
}

#[test]
fn foreign_key_and_not_null_prove_left_join_right_column_not_null() {
    let plan = orders_customers_left_join_plan();
    let law = not_null_law("name");
    let test_spec = spec(
        orders_customers_catalog(false),
        vec![fk_axiom("orders", "customer_id", "customers", "customer_id")],
        vec![law.clone()],
        3,
    );

    assert_proven(&plan, &test_spec, &law, 3);
}

#[test]
fn foreign_key_allows_null_child_unless_not_null_axiom_present() {
    let plan = orders_customers_left_join_plan();
    let law = not_null_law("name");
    let fk = fk_axiom("orders", "customer_id", "customers", "customer_id");
    let nullable_spec =
        spec(orders_customers_catalog(true), vec![fk.clone()], vec![law.clone()], 3);
    expect_violated_oracle_ok(&plan, &nullable_spec, &law, LEFT_JOIN_ORDERS_CUSTOMERS_SQL);

    let constrained_spec = spec(
        orders_customers_catalog(true),
        vec![fk, not_null_axiom("orders", "customer_id")],
        vec![law.clone()],
        3,
    );
    assert_proven(&plan, &constrained_spec, &law, 3);
}

#[test]
fn where_neq_text_literal_filters_nulls_and_uses_text_domain() {
    let orders_cat = status_orders_catalog();
    let neq_plan = status_filter_plan(BinaryOp::Neq);

    let not_null_status = not_null_law("status");
    assert_proven(
        &neq_plan,
        &spec(orders_cat.clone(), Vec::new(), vec![not_null_status.clone()], 3),
        &not_null_status,
        3,
    );

    let unique_id = unique_law(&["id"], false);
    let spec_unique = spec(orders_cat, Vec::new(), vec![unique_id.clone()], 3);
    let cx = expect_violated_oracle_ok(
        &neq_plan,
        &spec_unique,
        &unique_id,
        "SELECT id, status FROM orders WHERE status != 'cancelled'",
    );
    for row_idx in 0..cx.output.rows.len() {
        let status = cell(&cx.output, row_idx, "status");
        assert_ne!(status, &CellValue::Null);
        assert_ne!(status, &CellValue::Text(String::from("cancelled")));
    }
}

#[test]
fn where_eq_text_literal_emits_exact_domain_literal() {
    let eq_plan = status_filter_plan(BinaryOp::Eq);
    let unique_id = unique_law(&["id"], false);
    let eq_spec = spec(status_orders_catalog(), Vec::new(), vec![unique_id.clone()], 3);
    let eq_cx = expect_violated_oracle_ok(
        &eq_plan,
        &eq_spec,
        &unique_id,
        "SELECT id, status FROM orders WHERE status = 'cancelled'",
    );
    for row_idx in 0..eq_cx.output.rows.len() {
        assert_eq!(
            cell(&eq_cx.output, row_idx, "status"),
            &CellValue::Text(String::from("cancelled"))
        );
    }
}

#[test]
fn where_amount_equals_null_versus_is_null() {
    let orders_cat = catalog(vec![table_schema(
        "orders",
        vec![null_col("id", SqlType::Int), null_col("amount", SqlType::Int)],
    )]);
    let eq_null_plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("orders", None)),
            predicate: bin(BinaryOp::Eq, ucol("amount"), ScalarExpression::Literal(Literal::Null)),
        }),
        items: vec![proj_item(ucol("id"), "id")],
    };
    let law = not_null_law("id");
    assert_proven(
        &eq_null_plan,
        &spec(orders_cat.clone(), Vec::new(), vec![law.clone()], 3),
        &law,
        3,
    );

    let is_null_plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("orders", None)),
            predicate: unary(UnaryOp::IsNull, ucol("amount")),
        }),
        items: vec![proj_item(ucol("id"), "id")],
    };
    let spec_is_null = spec(orders_cat, Vec::new(), vec![law.clone()], 3);
    expect_violated_oracle_ok(
        &is_null_plan,
        &spec_is_null,
        &law,
        "SELECT id FROM orders WHERE amount IS NULL",
    );
}

#[test]
fn composite_unique_nulls_distinct_false_vs_true() {
    let pairs_cat = catalog(vec![table_schema(
        "pairs",
        vec![null_col("a", SqlType::Int), not_null_col("b", SqlType::Int)],
    )]);
    let plan = RelationalExpression::Project {
        input: Box::new(scan("pairs", None)),
        items: vec![proj_item(ucol("a"), "a"), proj_item(ucol("b"), "b")],
    };
    let distinct_axiom = unique_axiom("pairs", &["a", "b"], true);

    let law_not_distinct = unique_law(&["a", "b"], false);
    let spec_not_distinct =
        spec(pairs_cat.clone(), vec![distinct_axiom.clone()], vec![law_not_distinct.clone()], 3);
    let cx = expect_violated_oracle_ok(
        &plan,
        &spec_not_distinct,
        &law_not_distinct,
        "SELECT a, b FROM pairs",
    );
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cell(&cx.output, 0, "a"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 1, "a"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 0, "b"), cell(&cx.output, 1, "b"));

    let law_distinct = unique_law(&["a", "b"], true);
    assert_proven(
        &plan,
        &spec(pairs_cat, vec![distinct_axiom], vec![law_distinct.clone()], 3),
        &law_distinct,
        3,
    );
}

#[test]
fn self_join_resolves_qualified_columns_without_collision() {
    let orders_cat = catalog(vec![table_schema(
        "orders",
        vec![not_null_col("order_id", SqlType::Int), null_col("parent_id", SqlType::Int)],
    )]);
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(scan("orders", Some("o1"))),
            right: Box::new(scan("orders", Some("o2"))),
            on: bin(BinaryOp::Eq, qcol("o1", "parent_id"), qcol("o2", "order_id")),
        }),
        items: vec![
            proj_item(qcol("o1", "order_id"), "order_id"),
            proj_item(qcol("o2", "order_id"), "parent_order_id"),
        ],
    };
    let law_not_null = not_null_law("parent_order_id");
    let spec_not_null = spec(
        orders_cat.clone(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![law_not_null.clone()],
        3,
    );
    let cx = expect_violated_oracle_ok(&plan, &spec_not_null, &law_not_null, SELF_JOIN_ORDERS_SQL);
    assert_eq!(cx.inputs[&TableName::public("orders")].rows.len(), 1);

    let law_unique = unique_law(&["order_id"], false);
    let spec_no_unique = spec(orders_cat, Vec::new(), vec![law_unique.clone()], 3);
    expect_violated_oracle_ok(&plan, &spec_no_unique, &law_unique, SELF_JOIN_ORDERS_SQL);
}

#[test]
fn distinct_and_aggregate_verify_unique_id() {
    let orders_cat = catalog(vec![table_schema(
        "orders",
        vec![not_null_col("id", SqlType::Int), not_null_col("amount", SqlType::Int)],
    )]);
    let base_project = RelationalExpression::Project {
        input: Box::new(scan("orders", None)),
        items: vec![proj_item(ucol("id"), "id"), proj_item(ucol("amount"), "amount")],
    };
    let unique_id = unique_law(&["id"], false);

    let distinct_plan = RelationalExpression::Distinct { input: Box::new(base_project) };
    let distinct_spec = spec(orders_cat.clone(), Vec::new(), vec![unique_id.clone()], 2);
    expect_violated_oracle_ok(
        &distinct_plan,
        &distinct_spec,
        &unique_id,
        "SELECT DISTINCT id, amount FROM orders",
    );

    let agg_plan = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![uref("id")],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total")],
    };
    assert_proven(
        &agg_plan,
        &spec(orders_cat, Vec::new(), vec![unique_id.clone()], 2),
        &unique_id,
        2,
    );
}

#[test]
fn preserves_sum_and_not_null_prove_together_on_projection() {
    let orders_cat = catalog(vec![table_schema(
        "orders",
        vec![not_null_col("id", SqlType::Int), not_null_col("amount", SqlType::Int)],
    )]);
    let base_project = RelationalExpression::Project {
        input: Box::new(scan("orders", None)),
        items: vec![proj_item(ucol("id"), "id"), proj_item(ucol("amount"), "amount")],
    };
    let preserves_sum = preserves_sum_law("orders", "amount", "amount");
    let mixed_spec =
        spec(orders_cat, Vec::new(), vec![not_null_law("id"), preserves_sum.clone()], 2);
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
fn inner_join_preserves_not_null_and_fans_out_without_right_unique() {
    let plan = orders_payments_join_plan(JoinKind::Inner);
    let not_null_payment = not_null_law("payment_id");
    assert_proven(
        &plan,
        &spec(
            orders_payments_catalog(),
            vec![unique_axiom("orders", &["order_id"], false)],
            vec![not_null_payment.clone()],
            3,
        ),
        &not_null_payment,
        3,
    );

    let unique_order = unique_law(&["order_id"], false);
    let spec_unique = spec(
        orders_payments_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![unique_order.clone()],
        3,
    );
    expect_violated_oracle_ok(&plan, &spec_unique, &unique_order, INNER_JOIN_ORDERS_PAYMENTS_SQL);
}

#[test]
fn bag_semantics_duplicate_rows_with_bool_and_text_break_unique() {
    let items_cat = catalog(vec![table_schema(
        "items",
        vec![
            not_null_col("id", SqlType::Int),
            not_null_col("active", SqlType::Bool),
            not_null_col("tag", SqlType::Text),
        ],
    )]);
    let plan = RelationalExpression::Project {
        input: Box::new(scan("items", None)),
        items: vec![
            proj_item(ucol("id"), "id"),
            proj_item(ucol("active"), "active"),
            proj_item(ucol("tag"), "tag"),
        ],
    };
    let law = unique_law(&["id", "active", "tag"], false);
    let test_spec = spec(items_cat, Vec::new(), vec![law.clone()], 3);

    let cx =
        expect_violated_oracle_ok(&plan, &test_spec, &law, "SELECT id, active, tag FROM items");
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cx.output.rows[0], cx.output.rows[1]);
}

#[test]
fn dump_smt2_rejects_invalid_ir_inputs_and_zero_bound_is_unrepresentable() {
    assert_eq!(VerificationBound::new(0), None);

    let plan = orders_payments_join_plan(JoinKind::Left);
    let valid_spec = spec(
        orders_payments_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![unique_law(&["order_id"], false)],
        2,
    )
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
    dup_catalog.tables.insert(
        TableName::public("extra"),
        TableSchema {
            columns: vec![not_null_col("x", SqlType::Int), not_null_col("x", SqlType::Int)],
        },
    );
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
    let test_spec = spec(
        orders_payments_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![law.clone()],
        2,
    );

    let first = law_smt2(&plan, &test_spec, &law, 2).expect("dump_smt2 must succeed");
    let second = law_smt2(&plan, &test_spec, &law, 2).expect("second dump_smt2 must succeed");
    assert_eq!(first, second);
    assert_smt2_snapshot("core_solver__left_join_unique_bound2", &first);
}

fn orders_customer_amount_catalog() -> Catalog {
    catalog(vec![table_schema(
        "orders",
        vec![
            not_null_col("order_id", SqlType::Int),
            null_col("customer_id", SqlType::Int),
            not_null_col("amount", SqlType::Int),
        ],
    )])
}

#[test]
fn rename_keeps_duplicate_rows_and_adds_no_smt_constraints() {
    let items_cat = catalog(vec![table_schema(
        "items",
        vec![not_null_col("id", SqlType::Int), null_col("tag", SqlType::Text)],
    )]);
    let plan = rename(scan("items", None), "recent");
    let law = unique_law(&["id", "tag"], false);
    let test_spec = spec(items_cat, Vec::new(), vec![law.clone()], 3);
    let sql = "WITH recent AS (SELECT * FROM items) SELECT * FROM recent";
    let cx = expect_violated_oracle_ok(&plan, &test_spec, &law, sql);
    assert_eq!(cx.output.rows.len(), 2);
    assert_eq!(cx.output.rows[0], cx.output.rows[1]);

    let join_plan = orders_payments_join_plan(JoinKind::Left);
    let join_law = unique_law(&["order_id"], false);
    let join_spec = spec(
        orders_payments_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![join_law.clone()],
        2,
    );
    assert_eq!(
        law_smt2(&rename(join_plan.clone(), "renamed"), &join_spec, &join_law, 2),
        law_smt2(&join_plan, &join_spec, &join_law, 2),
    );
}

#[test]
fn left_join_onto_renamed_subplan_pads_nulls_and_keeps_unique_keys() {
    let paid = RelationalExpression::Project {
        input: Box::new(scan("payments", None)),
        items: vec![
            proj_item(ucol("order_id"), "order_id"),
            proj_item(ucol("payment_id"), "payment_id"),
        ],
    };
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(scan("orders", Some("o"))),
            right: Box::new(rename(paid, "paid")),
            on: bin(BinaryOp::Eq, qcol("o", "order_id"), qcol("paid", "order_id")),
        }),
        items: vec![
            proj_item(qcol("o", "order_id"), "order_id"),
            proj_item(qcol("paid", "payment_id"), "payment_id"),
        ],
    };
    let sql = concat!(
        "WITH paid AS (SELECT order_id, payment_id FROM payments) ",
        "SELECT o.order_id AS order_id, paid.payment_id AS payment_id ",
        "FROM orders o LEFT JOIN paid ON o.order_id = paid.order_id",
    );
    let not_null = not_null_law("payment_id");
    let not_null_spec = spec(orders_payments_catalog(), Vec::new(), vec![not_null.clone()], 2);
    let cx = expect_violated_oracle_ok(&plan, &not_null_spec, &not_null, sql);
    assert!((0..cx.output.rows.len()).any(|idx| cell(&cx.output, idx, "payment_id").is_null()));

    let unique = unique_law(&["order_id"], false);
    let unique_spec = spec(
        orders_payments_catalog(),
        vec![
            unique_axiom("orders", &["order_id"], false),
            unique_axiom("payments", &["order_id"], false),
        ],
        vec![unique.clone()],
        3,
    );
    assert_proven(&plan, &unique_spec, &unique, 3);
}

#[test]
fn self_join_of_one_renamed_subplan_under_two_aliases() {
    let orders_cat = catalog(vec![table_schema(
        "orders",
        vec![not_null_col("order_id", SqlType::Int), null_col("parent_id", SqlType::Int)],
    )]);
    let kept = RelationalExpression::Filter {
        input: Box::new(scan("orders", None)),
        predicate: bin(BinaryOp::Gt, ucol("order_id"), int_lit(0)),
    };
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(rename(kept.clone(), "k1")),
            right: Box::new(rename(kept, "k2")),
            on: bin(BinaryOp::Eq, qcol("k1", "parent_id"), qcol("k2", "order_id")),
        }),
        items: vec![
            proj_item(qcol("k1", "order_id"), "order_id"),
            proj_item(qcol("k2", "order_id"), "parent_order_id"),
        ],
    };
    let sql = concat!(
        "WITH kept AS (SELECT * FROM orders WHERE order_id > 0) ",
        "SELECT k1.order_id AS order_id, k2.order_id AS parent_order_id ",
        "FROM kept k1 LEFT JOIN kept k2 ON k1.parent_id = k2.order_id",
    );
    let axioms = vec![unique_axiom("orders", &["order_id"], false)];

    let unique = unique_law(&["order_id"], false);
    let unique_spec = spec(orders_cat.clone(), axioms.clone(), vec![unique.clone()], 3);
    assert_proven(&plan, &unique_spec, &unique, 3);

    let not_null = not_null_law("parent_order_id");
    let not_null_spec = spec(orders_cat, axioms, vec![not_null.clone()], 3);
    expect_violated_oracle_ok(&plan, &not_null_spec, &not_null, sql);
}

#[test]
fn renamed_ungrouped_sum_is_null_on_empty_input_but_preserves_sum() {
    let totals = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: Vec::new(),
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total")],
    };
    let plan = RelationalExpression::Project {
        input: Box::new(rename(totals, "t")),
        items: vec![proj_item(qcol("t", "total"), "total")],
    };
    let sql = "WITH t AS (SELECT SUM(amount) AS total FROM orders) SELECT t.total AS total FROM t";

    let not_null = not_null_law("total");
    let not_null_spec =
        spec(orders_customer_amount_catalog(), Vec::new(), vec![not_null.clone()], 2);
    let cx = expect_violated_oracle_ok(&plan, &not_null_spec, &not_null, sql);
    assert!(cx.inputs[&TableName::public("orders")].rows.is_empty());
    assert_eq!(cell(&cx.output, 0, "total"), &CellValue::Null);

    let preserves = preserves_sum_law("orders", "amount", "total");
    let preserves_spec =
        spec(orders_customer_amount_catalog(), Vec::new(), vec![preserves.clone()], 2);
    assert_proven(&plan, &preserves_spec, &preserves, 2);
}
