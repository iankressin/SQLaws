use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, JoinKind, Literal, RelationalExpression,
    ScalarExpression, SqlType, TableName,
};

use crate::oracle::{assert_bag_eq, execute_in_duckdb};
use crate::support::assert::{
    assert_proven, assert_smt2_snapshot, expect_violated_oracle_ok, law_smt2,
};
use crate::support::dsl::{
    agg_item, bin, catalog, cell, fk_axiom, inputs, int_lit, not_null_axiom, not_null_col,
    not_null_law, null_col, preserves_sum_law, proj_item, qcol, qref, row, scan, spec, table_rows,
    table_schema, ucol, unique_axiom, unique_law, uref,
};

const LEFT_JOIN_ORDERS_AMOUNT_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, o.amount AS total_amount ",
    "FROM orders o ",
    "LEFT JOIN payments p ON o.order_id = p.order_id",
);

const INNER_JOIN_ORDERS_CUSTOMERS_AMOUNT_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, o.amount AS total_amount ",
    "FROM orders o ",
    "INNER JOIN customers c ON o.customer_id = c.customer_id",
);

const DISTINCT_AMOUNT_SQL: &str = "SELECT DISTINCT amount AS total_amount FROM orders";

const UNGROUPED_SUM_COUNT_SQL: &str = "SELECT SUM(amount) AS total, COUNT(*) AS cnt FROM orders";

const UNGROUPED_COUNT_DIVERGENCE_SQL: &str = concat!(
    "SELECT NULL AS diff_marker, agg.all_rows AS all_rows, agg.non_null_rows AS non_null_rows ",
    "FROM (SELECT COUNT(*) AS all_rows, COUNT(note) AS non_null_rows FROM orders) AS agg ",
    "WHERE agg.all_rows - agg.non_null_rows > 0",
);

const GROUPED_COUNT_DIVERGENCE_SQL: &str = concat!(
    "SELECT customer_id, COUNT(*) AS all_rows, COUNT(note) AS non_null_rows, NULL AS diff_marker ",
    "FROM orders ",
    "GROUP BY customer_id ",
    "HAVING COUNT(*) > COUNT(note)",
);

const GROUP_BY_NULLABLE_KEY_SUM_SQL: &str =
    "SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY customer_id";

const CHAINED_LEFT_JOIN_GROUP_BY_SUM_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, SUM(o.amount) AS total_amount ",
    "FROM orders o ",
    "LEFT JOIN payments p ON o.order_id = p.order_id ",
    "GROUP BY o.order_id",
);

fn orders_payments_amount_catalog() -> Catalog {
    catalog(vec![
        table_schema(
            "orders",
            vec![not_null_col("order_id", SqlType::Int), not_null_col("amount", SqlType::Int)],
        ),
        table_schema(
            "payments",
            vec![not_null_col("payment_id", SqlType::Int), not_null_col("order_id", SqlType::Int)],
        ),
    ])
}

fn left_join_orders_payments_amount_plan() -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("payments", Some("p"))),
        on: bin(BinaryOp::Eq, qcol("o", "order_id"), qcol("p", "order_id")),
    };
    RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(qcol("o", "order_id"), "order_id"),
            proj_item(qcol("o", "amount"), "total_amount"),
        ],
    }
}

fn orders_customers_amount_catalog(customer_id_nullable: bool) -> Catalog {
    let customer_id_col = if customer_id_nullable {
        null_col("customer_id", SqlType::Int)
    } else {
        not_null_col("customer_id", SqlType::Int)
    };
    catalog(vec![
        table_schema(
            "orders",
            vec![
                not_null_col("order_id", SqlType::Int),
                customer_id_col,
                not_null_col("amount", SqlType::Int),
            ],
        ),
        table_schema("customers", vec![not_null_col("customer_id", SqlType::Int)]),
    ])
}

fn inner_join_orders_customers_amount_plan() -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("customers", Some("c"))),
        on: bin(BinaryOp::Eq, qcol("o", "customer_id"), qcol("c", "customer_id")),
    };
    RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(qcol("o", "order_id"), "order_id"),
            proj_item(qcol("o", "amount"), "total_amount"),
        ],
    }
}

fn orders_amount_catalog() -> Catalog {
    catalog(vec![table_schema(
        "orders",
        vec![not_null_col("order_id", SqlType::Int), not_null_col("amount", SqlType::Int)],
    )])
}

fn orders_nullable_note_catalog() -> Catalog {
    catalog(vec![table_schema(
        "orders",
        vec![
            not_null_col("order_id", SqlType::Int),
            null_col("customer_id", SqlType::Int),
            null_col("note", SqlType::Text),
        ],
    )])
}

fn orders_nullable_key_and_amount_catalog() -> Catalog {
    catalog(vec![table_schema(
        "orders",
        vec![
            not_null_col("order_id", SqlType::Int),
            null_col("customer_id", SqlType::Int),
            null_col("amount", SqlType::Int),
        ],
    )])
}

fn group_by_nullable_key_sum_plan() -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![uref("customer_id")],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total")],
    }
}

fn ungrouped_count_aggregate_plan() -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: Vec::new(),
        aggregates: vec![
            agg_item(AggOp::count_star(), "all_rows"),
            agg_item(AggOp::of(AggFunc::Count, uref("note")), "non_null_rows"),
        ],
    }
}

fn ungrouped_count_divergence_plan() -> RelationalExpression {
    let diff = bin(BinaryOp::Sub, ucol("all_rows"), ucol("non_null_rows"));
    let filtered = RelationalExpression::Filter {
        input: Box::new(ungrouped_count_aggregate_plan()),
        predicate: bin(BinaryOp::Gt, diff, int_lit(0)),
    };
    RelationalExpression::Project {
        input: Box::new(filtered),
        items: vec![
            proj_item(ScalarExpression::Literal(Literal::Null), "diff_marker"),
            proj_item(ucol("all_rows"), "all_rows"),
            proj_item(ucol("non_null_rows"), "non_null_rows"),
        ],
    }
}

fn grouped_count_divergence_plan() -> RelationalExpression {
    let grouped = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![uref("customer_id")],
        aggregates: vec![
            agg_item(AggOp::count_star(), "all_rows"),
            agg_item(AggOp::of(AggFunc::Count, uref("note")), "non_null_rows"),
        ],
    };
    let filtered = RelationalExpression::Filter {
        input: Box::new(grouped),
        predicate: bin(BinaryOp::Gt, ucol("all_rows"), ucol("non_null_rows")),
    };
    RelationalExpression::Project {
        input: Box::new(filtered),
        items: vec![
            proj_item(ucol("customer_id"), "customer_id"),
            proj_item(ucol("all_rows"), "all_rows"),
            proj_item(ucol("non_null_rows"), "non_null_rows"),
            proj_item(ScalarExpression::Literal(Literal::Null), "diff_marker"),
        ],
    }
}

fn assert_nonzero_int(cell: &CellValue) {
    match cell {
        CellValue::Int(value) => assert_ne!(*value, 0),
        CellValue::Null
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Numeric(_)
        | CellValue::Opaque(_) => {
            panic!("expected non-zero Int cell, got {cell:?}")
        }
    }
}

fn assert_count_divergence(orders_cat: &Catalog, plan: &RelationalExpression, sql: &str) {
    let law = not_null_law("diff_marker");
    let nullable_spec = spec(orders_cat.clone(), Vec::new(), vec![law.clone()], 3);
    let cx = expect_violated_oracle_ok(plan, &nullable_spec, &law, sql);
    let orders = &cx.inputs[&TableName::public("orders")];
    assert_eq!(orders.rows.len(), 1);
    assert_eq!(cell(orders, 0, "note"), &CellValue::Null);
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cell(&cx.output, 0, "all_rows"), &CellValue::Int(1));
    assert_eq!(cell(&cx.output, 0, "non_null_rows"), &CellValue::Int(0));

    let constrained_spec =
        spec(orders_cat.clone(), vec![not_null_axiom("orders", "note")], vec![law.clone()], 3);
    assert_proven(plan, &constrained_spec, &law, 3);
}

#[test]
fn left_join_fan_out_breaks_preserves_sum() {
    let plan = left_join_orders_payments_amount_plan();
    let law = preserves_sum_law("orders", "amount", "total_amount");
    let test_spec = spec(
        orders_payments_amount_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![law.clone()],
        3,
    );

    let cx = expect_violated_oracle_ok(&plan, &test_spec, &law, LEFT_JOIN_ORDERS_AMOUNT_SQL);
    let orders_rows = &cx.inputs[&TableName::public("orders")].rows;
    let payments_rows = &cx.inputs[&TableName::public("payments")].rows;
    assert!((1..=2).contains(&orders_rows.len()));
    assert_eq!(payments_rows.len(), 2);
}

#[test]
fn left_join_with_right_unique_proves_preserves_sum() {
    let plan = left_join_orders_payments_amount_plan();
    let law = preserves_sum_law("orders", "amount", "total_amount");
    let test_spec = spec(
        orders_payments_amount_catalog(),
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
fn inner_join_without_foreign_key_breaks_preserves_sum() {
    let plan = inner_join_orders_customers_amount_plan();
    let law = preserves_sum_law("orders", "amount", "total_amount");
    let test_spec = spec(
        orders_customers_amount_catalog(false),
        vec![unique_axiom("customers", &["customer_id"], false)],
        vec![law.clone()],
        3,
    );

    let cx =
        expect_violated_oracle_ok(&plan, &test_spec, &law, INNER_JOIN_ORDERS_CUSTOMERS_AMOUNT_SQL);
    let orders = &cx.inputs[&TableName::public("orders")];
    assert_eq!(orders.rows.len(), 1);
    assert!(cx.output.rows.is_empty());
    assert_nonzero_int(cell(orders, 0, "amount"));
}

#[test]
fn inner_join_with_foreign_key_not_null_and_unique_proves_preserves_sum() {
    let plan = inner_join_orders_customers_amount_plan();
    let law = preserves_sum_law("orders", "amount", "total_amount");
    let test_spec = spec(
        orders_customers_amount_catalog(true),
        vec![
            fk_axiom("orders", "customer_id", "customers", "customer_id"),
            not_null_axiom("orders", "customer_id"),
            unique_axiom("customers", &["customer_id"], false),
        ],
        vec![law.clone()],
        3,
    );

    assert_proven(&plan, &test_spec, &law, 3);
}

#[test]
fn distinct_breaks_preserves_sum() {
    let plan = RelationalExpression::Distinct {
        input: Box::new(RelationalExpression::Project {
            input: Box::new(scan("orders", None)),
            items: vec![proj_item(ucol("amount"), "total_amount")],
        }),
    };
    let law = preserves_sum_law("orders", "amount", "total_amount");
    let test_spec = spec(orders_amount_catalog(), Vec::new(), vec![law.clone()], 3);

    let cx = expect_violated_oracle_ok(&plan, &test_spec, &law, DISTINCT_AMOUNT_SQL);
    assert_eq!(cx.inputs[&TableName::public("orders")].rows.len(), 2);
    assert_eq!(cx.output.rows.len(), 1);
}

#[test]
fn distinct_proves_unique_including_nulls() {
    let orders_cat = catalog(vec![table_schema(
        "orders",
        vec![not_null_col("order_id", SqlType::Int), null_col("customer_id", SqlType::Int)],
    )]);
    let plan = RelationalExpression::Distinct {
        input: Box::new(RelationalExpression::Project {
            input: Box::new(scan("orders", None)),
            items: vec![proj_item(ucol("customer_id"), "customer_id")],
        }),
    };
    let law = unique_law(&["customer_id"], false);
    let test_spec = spec(orders_cat, Vec::new(), vec![law.clone()], 3);

    assert_proven(&plan, &test_spec, &law, 3);
}

#[test]
fn ungrouped_sum_on_empty_table_fails_not_null_while_preserving_sum() {
    let orders_cat = orders_amount_catalog();
    let plan = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: Vec::new(),
        aggregates: vec![
            agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total"),
            agg_item(AggOp::count_star(), "cnt"),
        ],
    };

    let not_null_total = not_null_law("total");
    let spec_total = spec(orders_cat.clone(), Vec::new(), vec![not_null_total.clone()], 3);
    let cx =
        expect_violated_oracle_ok(&plan, &spec_total, &not_null_total, UNGROUPED_SUM_COUNT_SQL);
    assert!(cx.inputs[&TableName::public("orders")].rows.is_empty());
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cell(&cx.output, 0, "total"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 0, "cnt"), &CellValue::Int(0));

    let not_null_cnt = not_null_law("cnt");
    assert_proven(
        &plan,
        &spec(orders_cat.clone(), Vec::new(), vec![not_null_cnt.clone()], 3),
        &not_null_cnt,
        3,
    );

    let preserves = preserves_sum_law("orders", "amount", "total");
    assert_proven(&plan, &spec(orders_cat, Vec::new(), vec![preserves.clone()], 3), &preserves, 3);
}

#[test]
fn count_star_versus_count_nullable_column() {
    let orders_cat = orders_nullable_note_catalog();
    let raw_plan = ungrouped_count_aggregate_plan();
    let not_null_all = not_null_law("all_rows");
    let not_null_col_count = not_null_law("non_null_rows");

    assert_proven(
        &raw_plan,
        &spec(orders_cat.clone(), Vec::new(), vec![not_null_all.clone()], 3),
        &not_null_all,
        3,
    );
    assert_proven(
        &raw_plan,
        &spec(orders_cat.clone(), Vec::new(), vec![not_null_col_count.clone()], 3),
        &not_null_col_count,
        3,
    );

    assert_count_divergence(
        &orders_cat,
        &ungrouped_count_divergence_plan(),
        UNGROUPED_COUNT_DIVERGENCE_SQL,
    );
    assert_count_divergence(
        &orders_cat,
        &grouped_count_divergence_plan(),
        GROUPED_COUNT_DIVERGENCE_SQL,
    );
}

#[test]
fn group_by_nullable_key_preserves_null_group_and_sum() {
    let orders_cat = orders_nullable_key_and_amount_catalog();
    let plan = group_by_nullable_key_sum_plan();

    let unique_key = unique_law(&["customer_id"], false);
    assert_proven(
        &plan,
        &spec(orders_cat.clone(), Vec::new(), vec![unique_key.clone()], 3),
        &unique_key,
        3,
    );

    let preserves = preserves_sum_law("orders", "amount", "total");
    assert_proven(
        &plan,
        &spec(orders_cat.clone(), Vec::new(), vec![preserves.clone()], 3),
        &preserves,
        3,
    );

    let not_null_total = not_null_law("total");
    let spec_not_null = spec(orders_cat, Vec::new(), vec![not_null_total.clone()], 3);
    expect_violated_oracle_ok(
        &plan,
        &spec_not_null,
        &not_null_total,
        GROUP_BY_NULLABLE_KEY_SUM_SQL,
    );
}

#[test]
fn chained_left_join_group_by_sum_catches_double_counting() {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("payments", Some("p"))),
        on: bin(BinaryOp::Eq, qcol("o", "order_id"), qcol("p", "order_id")),
    };
    let plan = RelationalExpression::Aggregate {
        input: Box::new(joined),
        group_by: vec![qref("o", "order_id")],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, qref("o", "amount")), "total_amount")],
    };
    let law = preserves_sum_law("orders", "amount", "total_amount");
    let test_spec = spec(
        orders_payments_amount_catalog(),
        vec![unique_axiom("orders", &["order_id"], false)],
        vec![law.clone()],
        3,
    );

    let cx = expect_violated_oracle_ok(&plan, &test_spec, &law, CHAINED_LEFT_JOIN_GROUP_BY_SUM_SQL);
    assert_eq!(cx.inputs[&TableName::public("payments")].rows.len(), 2);
}

const GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL: &str = concat!(
    "SELECT o.id AS order_id, c.id AS customer_id, ",
    "COUNT(*) AS row_count, SUM(o.amount) AS total_amount ",
    "FROM orders o ",
    "LEFT JOIN customers c ON o.customer_id = c.id ",
    "GROUP BY o.id, c.id",
);

fn shared_id_orders_customers_catalog() -> Catalog {
    catalog(vec![
        table_schema(
            "orders",
            vec![
                not_null_col("id", SqlType::Int),
                null_col("customer_id", SqlType::Int),
                not_null_col("amount", SqlType::Int),
            ],
        ),
        table_schema("customers", vec![not_null_col("id", SqlType::Int)]),
    ])
}

fn group_by_qualified_shared_bare_name_plan() -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("customers", Some("c"))),
        on: bin(BinaryOp::Eq, qcol("o", "customer_id"), qcol("c", "id")),
    };
    let aggregated = RelationalExpression::Aggregate {
        input: Box::new(joined),
        group_by: vec![qref("o", "id"), qref("c", "id")],
        aggregates: vec![
            agg_item(AggOp::count_star(), "row_count"),
            agg_item(AggOp::of(AggFunc::Sum, qref("o", "amount")), "total_amount"),
        ],
    };
    RelationalExpression::Project {
        input: Box::new(aggregated),
        items: vec![
            proj_item(qcol("o", "id"), "order_id"),
            proj_item(qcol("c", "id"), "customer_id"),
            proj_item(ucol("row_count"), "row_count"),
            proj_item(ucol("total_amount"), "total_amount"),
        ],
    }
}

#[test]
fn group_by_qualified_shared_bare_name_proves_laws_and_validates_null_key_counterexample() {
    let cat = shared_id_orders_customers_catalog();
    let plan = group_by_qualified_shared_bare_name_plan();
    let axioms = vec![unique_axiom("customers", &["id"], false)];

    let unique_keys = unique_law(&["order_id", "customer_id"], false);
    assert_proven(
        &plan,
        &spec(cat.clone(), axioms.clone(), vec![unique_keys.clone()], 3),
        &unique_keys,
        3,
    );

    let preserves_sum = preserves_sum_law("orders", "amount", "total_amount");
    assert_proven(
        &plan,
        &spec(cat.clone(), axioms.clone(), vec![preserves_sum.clone()], 3),
        &preserves_sum,
        3,
    );

    let not_null_customer = not_null_law("customer_id");
    let not_null_spec = spec(cat, axioms, vec![not_null_customer.clone()], 3);
    let cx = expect_violated_oracle_ok(
        &plan,
        &not_null_spec,
        &not_null_customer,
        GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL,
    );
    assert!(
        (0..cx.output.rows.len())
            .any(|idx| cell(&cx.output, idx, "customer_id") == &CellValue::Null)
    );
}

#[test]
fn group_by_qualified_shared_bare_name_duckdb_handles_empty_duplicates_and_null_keys() {
    let cat = shared_id_orders_customers_catalog();
    let output_cols = &["order_id", "customer_id", "row_count", "total_amount"];

    let empty_inputs = inputs([
        ("orders", table_rows(&["id", "customer_id", "amount"], Vec::new())),
        ("customers", table_rows(&["id"], Vec::new())),
    ]);
    let empty_actual =
        execute_in_duckdb(GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL, &cat, &empty_inputs)
            .expect("DuckDB must execute empty-input query");
    assert_bag_eq(&table_rows(output_cols, Vec::new()), &empty_actual)
        .expect("empty input must produce empty grouped output");

    let populated_inputs = inputs([
        (
            "orders",
            table_rows(
                &["id", "customer_id", "amount"],
                vec![
                    row([CellValue::Int(1), CellValue::Int(10), CellValue::Int(25)]),
                    row([CellValue::Int(1), CellValue::Int(10), CellValue::Int(25)]),
                    row([CellValue::Int(2), CellValue::Null, CellValue::Int(7)]),
                    row([CellValue::Int(2), CellValue::Int(99), CellValue::Int(3)]),
                ],
            ),
        ),
        ("customers", table_rows(&["id"], vec![row([CellValue::Int(10)])])),
    ]);
    let expected = table_rows(
        output_cols,
        vec![
            row([CellValue::Int(1), CellValue::Int(10), CellValue::Int(2), CellValue::Int(50)]),
            row([CellValue::Int(2), CellValue::Null, CellValue::Int(2), CellValue::Int(10)]),
        ],
    );
    let actual =
        execute_in_duckdb(GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL, &cat, &populated_inputs)
            .expect("DuckDB must execute grouped shared-bare-name query");
    assert_bag_eq(&expected, &actual)
        .expect("duplicate matched and unmatched NULL-key rows must collapse into single groups");
}

#[test]
fn dump_smt2_grouped_sum_preserves_sum_is_deterministic_and_matches_snapshot() {
    let plan = group_by_nullable_key_sum_plan();
    let law = preserves_sum_law("orders", "amount", "total");
    let test_spec =
        spec(orders_nullable_key_and_amount_catalog(), Vec::new(), vec![law.clone()], 2);

    let first = law_smt2(&plan, &test_spec, &law, 2).expect("dump_smt2 must succeed");
    let second = law_smt2(&plan, &test_spec, &law, 2).expect("second dump_smt2 must succeed");
    assert_eq!(first, second);
    assert_smt2_snapshot("aggregations__grouped_sum_preserves_sum_bound2", &first);
}
