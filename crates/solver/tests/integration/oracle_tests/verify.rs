use std::collections::BTreeMap;

use sqlws_ir::{AggFunc, AggOp, CellValue, Counterexample, RelationalExpression, SqlType};

use super::{
    LEFT_JOIN_SQL, fan_out_inputs, left_join_plan, oracle_spec, orders_left_join_payments,
    orders_only_catalog, orders_payments_axioms, orders_payments_catalog, orders_preserves_sum_law,
    select,
};
use crate::oracle::{
    OracleError, assert_bag_eq, check_schema_and_axioms, execute_in_duckdb, verify_counterexample,
};
use crate::support::dsl::{
    agg_item, catalog, inputs, not_null_col, not_null_law, null_col, proj_item, qcol, row, scan,
    table_rows, table_schema, ucol, unique_axiom, unique_law, uref,
};

const SUM_SQL: &str = "SELECT SUM(amount) AS total FROM orders";

fn sum_plan() -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total")],
    }
}

#[test]
fn valid_unique_counterexample_from_left_join_fan_out_passes() {
    let law = unique_law(&["order_id"], false);
    let verification_spec =
        oracle_spec(orders_payments_catalog(), orders_payments_axioms(), vec![law.clone()]);
    let output = table_rows(
        &["order_id", "payment_id"],
        vec![
            row([CellValue::Int(1), CellValue::Int(10)]),
            row([CellValue::Int(1), CellValue::Int(20)]),
        ],
    );
    let cx = Counterexample { inputs: fan_out_inputs(), output };

    assert_eq!(
        verify_counterexample(LEFT_JOIN_SQL, &left_join_plan(), &verification_spec, &law, &cx),
        Ok(()),
    );
}

#[test]
fn false_unique_counterexample_is_rejected() {
    let law = unique_law(&["order_id"], false);
    let verification_spec =
        oracle_spec(orders_payments_catalog(), orders_payments_axioms(), vec![law.clone()]);
    let input_tables = inputs([
        (
            "orders",
            table_rows(
                &["id", "amount"],
                vec![
                    row([CellValue::Int(1), CellValue::Int(100)]),
                    row([CellValue::Int(2), CellValue::Int(200)]),
                ],
            ),
        ),
        (
            "payments",
            table_rows(&["id", "order_id"], vec![row([CellValue::Int(10), CellValue::Int(1)])]),
        ),
    ]);
    let output = table_rows(
        &["order_id", "payment_id"],
        vec![
            row([CellValue::Int(1), CellValue::Int(10)]),
            row([CellValue::Int(2), CellValue::Null]),
        ],
    );
    let cx = Counterexample { inputs: input_tables, output };

    assert_eq!(
        verify_counterexample(LEFT_JOIN_SQL, &left_join_plan(), &verification_spec, &law, &cx),
        Err(OracleError::LawNotViolated { law: Box::new(law) }),
    );
}

#[test]
fn unique_single_null_key_respects_nulls_distinct_flag() {
    let items_catalog = catalog(vec![table_schema("items", vec![null_col("k", SqlType::Int)])]);
    let rows = table_rows(&["k"], vec![row([CellValue::Null]), row([CellValue::Null])]);
    let cx = Counterexample { inputs: inputs([("items", rows.clone())]), output: rows };
    let sql = "SELECT k FROM items";
    let plan = select("items", &["k"]);

    // SQL UNIQUE NULLS NOT DISTINCT treats two NULL keys as duplicates; NULLS DISTINCT does not.
    let nulls_equal_law = unique_law(&["k"], false);
    let nulls_equal_spec =
        oracle_spec(items_catalog.clone(), vec![], vec![nulls_equal_law.clone()]);
    assert_eq!(verify_counterexample(sql, &plan, &nulls_equal_spec, &nulls_equal_law, &cx), Ok(()));

    let nulls_distinct_law = unique_law(&["k"], true);
    let nulls_distinct_spec = oracle_spec(items_catalog, vec![], vec![nulls_distinct_law.clone()]);
    assert_eq!(
        verify_counterexample(sql, &plan, &nulls_distinct_spec, &nulls_distinct_law, &cx),
        Err(OracleError::LawNotViolated { law: Box::new(nulls_distinct_law) }),
    );
}

#[test]
fn unique_composite_null_key_respects_nulls_distinct_flag() {
    let pairs_catalog = catalog(vec![table_schema(
        "pairs",
        vec![null_col("a", SqlType::Int), not_null_col("b", SqlType::Int)],
    )]);
    let rows = table_rows(
        &["a", "b"],
        vec![row([CellValue::Null, CellValue::Int(1)]), row([CellValue::Null, CellValue::Int(1)])],
    );
    let cx = Counterexample { inputs: inputs([("pairs", rows.clone())]), output: rows };
    let sql = "SELECT a, b FROM pairs";
    let plan = select("pairs", &["a", "b"]);

    // Under SQL NULLS DISTINCT, any NULL in a composite key makes that tuple distinct.
    let nulls_equal_law = unique_law(&["a", "b"], false);
    let nulls_equal_spec =
        oracle_spec(pairs_catalog.clone(), vec![], vec![nulls_equal_law.clone()]);
    assert_eq!(verify_counterexample(sql, &plan, &nulls_equal_spec, &nulls_equal_law, &cx), Ok(()));

    let nulls_distinct_law = unique_law(&["a", "b"], true);
    let nulls_distinct_spec = oracle_spec(pairs_catalog, vec![], vec![nulls_distinct_law.clone()]);
    assert_eq!(
        verify_counterexample(sql, &plan, &nulls_distinct_spec, &nulls_distinct_law, &cx),
        Err(OracleError::LawNotViolated { law: Box::new(nulls_distinct_law) }),
    );
}

#[test]
fn preserves_sum_catches_left_join_fan_out() {
    let sql = concat!(
        "SELECT o.id AS order_id, o.amount AS total ",
        "FROM orders o ",
        "LEFT JOIN payments p ON p.order_id = o.id",
    );
    let law = orders_preserves_sum_law();
    let verification_spec =
        oracle_spec(orders_payments_catalog(), orders_payments_axioms(), vec![law.clone()]);
    let output = table_rows(
        &["order_id", "total"],
        vec![
            row([CellValue::Int(1), CellValue::Int(100)]),
            row([CellValue::Int(1), CellValue::Int(100)]),
        ],
    );
    let cx = Counterexample { inputs: fan_out_inputs(), output };
    let plan = orders_left_join_payments(vec![
        proj_item(qcol("o", "id"), "order_id"),
        proj_item(qcol("o", "amount"), "total"),
    ]);

    assert_eq!(verify_counterexample(sql, &plan, &verification_spec, &law, &cx), Ok(()));
}

#[test]
fn preserves_sum_and_not_null_on_empty_orders_table() {
    let empty_catalog = orders_only_catalog();
    let input_tables = inputs([("orders", table_rows(&["id", "amount"], vec![]))]);
    let sum_law = orders_preserves_sum_law();

    let sum_spec = oracle_spec(empty_catalog.clone(), vec![], vec![sum_law.clone()]);

    let scan_sql = "SELECT amount AS total FROM orders";
    let scan_plan = RelationalExpression::Project {
        input: Box::new(scan("orders", None)),
        items: vec![proj_item(ucol("amount"), "total")],
    };
    let empty_output = table_rows(&["total"], vec![]);
    let scan_actual = execute_in_duckdb(scan_sql, &empty_catalog, &input_tables);
    assert_eq!(scan_actual, Ok(empty_output.clone()));
    assert_eq!(sum_spec.law_holds(&scan_plan, &sum_law, &input_tables, &empty_output), Ok(true));

    // SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
    let null_output = table_rows(&["total"], vec![row([CellValue::Null])]);
    let sum_actual = execute_in_duckdb(SUM_SQL, &empty_catalog, &input_tables);
    assert_eq!(sum_actual, Ok(null_output.clone()));
    assert_eq!(sum_spec.law_holds(&sum_plan(), &sum_law, &input_tables, &null_output), Ok(true));

    let not_null_total = not_null_law("total");
    let not_null_spec = oracle_spec(empty_catalog, vec![], vec![not_null_total.clone()]);
    let cx = Counterexample { inputs: input_tables, output: null_output };
    assert_eq!(
        verify_counterexample(SUM_SQL, &sum_plan(), &not_null_spec, &not_null_total, &cx),
        Ok(()),
    );
}

#[test]
fn left_join_unmatched_right_column_violates_not_null() {
    let law = not_null_law("payment_id");
    let verification_spec =
        oracle_spec(orders_payments_catalog(), orders_payments_axioms(), vec![law.clone()]);
    let input_tables = inputs([
        (
            "orders",
            table_rows(&["id", "amount"], vec![row([CellValue::Int(1), CellValue::Int(100)])]),
        ),
        ("payments", table_rows(&["id", "order_id"], vec![])),
    ]);
    // LEFT JOIN emits one row with NULL-padded right columns when no right-hand row satisfies ON.
    let output =
        table_rows(&["order_id", "payment_id"], vec![row([CellValue::Int(1), CellValue::Null])]);
    let cx = Counterexample { inputs: input_tables, output };

    assert_eq!(
        verify_counterexample(LEFT_JOIN_SQL, &left_join_plan(), &verification_spec, &law, &cx),
        Ok(()),
    );
}

#[test]
fn omitted_catalog_tables_empty_outputs_and_bag_multiplicities_work() {
    let sum_law = orders_preserves_sum_law();
    let not_null_total = not_null_law("total");
    let unique_total = unique_law(&["total"], false);

    let omitted_spec = oracle_spec(orders_only_catalog(), vec![], vec![not_null_total.clone()]);
    let omitted_cx = Counterexample {
        inputs: BTreeMap::new(),
        output: table_rows(&["total"], vec![row([CellValue::Null])]),
    };
    assert_eq!(
        verify_counterexample(SUM_SQL, &sum_plan(), &omitted_spec, &not_null_total, &omitted_cx),
        Ok(()),
    );
    assert_eq!(
        verify_counterexample(SUM_SQL, &sum_plan(), &omitted_spec, &sum_law, &omitted_cx),
        Err(OracleError::LawNotViolated { law: Box::new(sum_law.clone()) }),
    );

    let empty_output = table_rows(&["total"], vec![]);
    let all_null_orders = inputs([(
        "orders",
        table_rows(&["id", "amount"], vec![row([CellValue::Int(1), CellValue::Null])]),
    )]);
    for law in [not_null_total, unique_total, sum_law] {
        assert_eq!(
            omitted_spec.law_holds(&sum_plan(), &law, &all_null_orders, &empty_output),
            Ok(true),
        );
    }

    let row_one = row([CellValue::Int(1)]);
    let row_two = row([CellValue::Int(2)]);
    let expected_bag = table_rows(&["k"], vec![row_one.clone(), row_one.clone(), row_two.clone()]);
    let actual_bag = table_rows(&["k"], vec![row_one, row_two.clone(), row_two]);
    assert_eq!(
        assert_bag_eq(&expected_bag, &actual_bag),
        Err(OracleError::OutputBagMismatch { expected: expected_bag, actual: actual_bag }),
    );
}

#[test]
fn oracle_rejects_a_counterexample_that_satisfies_the_law() {
    let t_catalog = catalog(vec![table_schema("t", vec![null_col("a", SqlType::Int)])]);
    let law = not_null_law("a");
    let verification_spec = oracle_spec(t_catalog, vec![], vec![law.clone()]);
    let rows = table_rows(&["a"], vec![row([CellValue::Int(1)]), row([CellValue::Int(1)])]);
    let cx = Counterexample { inputs: inputs([("t", rows.clone())]), output: rows };

    assert_eq!(
        verify_counterexample(
            "SELECT a FROM t",
            &select("t", &["a"]),
            &verification_spec,
            &law,
            &cx
        ),
        Err(OracleError::LawNotViolated { law: Box::new(law) }),
    );
}

#[test]
fn oracle_rejects_inputs_that_break_an_axiom() {
    let t_catalog = catalog(vec![table_schema("t", vec![null_col("a", SqlType::Int)])]);
    let nulls_equal = unique_axiom("t", &["a"], false);
    let nulls_distinct = unique_axiom("t", &["a"], true);
    let nulls_equal_spec = oracle_spec(t_catalog.clone(), vec![nulls_equal.clone()], vec![]);
    let nulls_distinct_spec = oracle_spec(t_catalog, vec![nulls_distinct], vec![]);
    let t_rows = |cells: Vec<CellValue>| {
        inputs([("t", table_rows(&["a"], cells.into_iter().map(|cell| row([cell])).collect()))])
    };

    assert_eq!(
        check_schema_and_axioms(&nulls_equal_spec, &t_rows(vec![CellValue::Int(1); 2])),
        Err(OracleError::AxiomViolated { axiom: Box::new(nulls_equal) }),
    );
    // SQL UNIQUE NULLS DISTINCT lets any number of rows hold NULL in the key.
    assert_eq!(
        check_schema_and_axioms(&nulls_distinct_spec, &t_rows(vec![CellValue::Null; 2])),
        Ok(()),
    );
    assert_eq!(check_schema_and_axioms(&nulls_equal_spec, &t_rows(vec![])), Ok(()));
    assert_eq!(check_schema_and_axioms(&nulls_distinct_spec, &t_rows(vec![])), Ok(()));
}
