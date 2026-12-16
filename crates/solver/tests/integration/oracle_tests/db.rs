use std::collections::BTreeMap;

use sqlws_ir::{CellValue, ColumnName, Counterexample, SqlType, TableName};

use super::{
    Inputs, LEFT_JOIN_SQL, NULL, SUM_SQL, fan_out_inputs, int, oracle_spec, orders,
    orders_and_payments, orders_only_catalog, orders_payments_catalog, select, tbl, text,
};
use crate::oracle::{
    DuckDbSession, OracleError, assert_bag_eq, execute_in_duckdb, verify_counterexample,
};
use crate::support::dsl::{catalog, inputs, not_null_col, null_col, table_schema, unique_law};

fn assert_batch_matches_oracle(
    session: &mut DuckDbSession,
    sql: &str,
    catalog: &sqlws_ir::Catalog,
    datasets: &[Inputs],
) {
    let actuals =
        session.execute_batch(sql, catalog, datasets).expect("session batch must succeed");
    assert_eq!(actuals.len(), datasets.len());
    for (dataset, actual) in datasets.iter().zip(actuals.iter()) {
        let expected = execute_in_duckdb(sql, catalog, dataset).expect("oracle must succeed");
        assert_eq!(assert_bag_eq(&expected, actual), Ok(()));
    }
}

#[test]
fn execute_in_duckdb_returns_the_rows_of_the_query() {
    let (first, second) = (i128::from(i64::MAX / 2) + 10, i128::from(i64::MAX / 2) + 20);
    assert!(first + second > i128::from(i64::MAX));
    let ordered_left_join = format!("{LEFT_JOIN_SQL} ORDER BY p.id ASC");
    let fan_out = tbl(["order_id", "payment_id"], [[int(1), int(10)], [int(1), int(20)]]);
    let cases = [
        (ordered_left_join.as_str(), orders_payments_catalog(), fan_out_inputs(), fan_out),
        (
            "SELECT amount AS total FROM orders",
            orders_only_catalog(),
            orders([]),
            tbl(["total"], []),
        ),
        // SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
        (SUM_SQL, orders_only_catalog(), orders([]), tbl(["total"], [[NULL]])),
        (
            SUM_SQL,
            orders_only_catalog(),
            orders([[int(1), int(first)], [int(2), int(second)]]),
            tbl(["total"], [[int(first + second)]]),
        ),
    ];
    for (sql, catalog, dataset, expected) in cases {
        assert_eq!(execute_in_duckdb(sql, &catalog, &dataset), Ok(expected), "{sql}");
    }
}

#[test]
fn quoted_identifiers_with_embedded_quotes_and_spaces_round_trip() {
    let table_name = r#"order "items" table"#;
    let columns = [r#"item "id""#, "unit price", r#"is "active""#, "note text"];
    let quoted_catalog = catalog(vec![table_schema(
        table_name,
        vec![
            not_null_col(columns[0], SqlType::Int),
            not_null_col(columns[1], SqlType::Int),
            not_null_col(columns[2], SqlType::Bool),
            null_col(columns[3], SqlType::Text),
        ],
    )]);
    let rows = tbl(
        columns,
        [
            [int(1), int(50), CellValue::Bool(true), text("paid")],
            [int(1), int(75), CellValue::Bool(false), NULL],
        ],
    );
    let input_tables = inputs([(table_name, rows.clone())]);
    let sql = concat!(
        r#"SELECT "item ""id""", "unit price", "is ""active""", "note text" "#,
        r#"FROM "order ""items"" table" "#,
        r#"ORDER BY "unit price" ASC"#,
    );
    assert_eq!(execute_in_duckdb(sql, &quoted_catalog, &input_tables), Ok(rows.clone()));

    let law = unique_law(&[columns[0]], false);
    let verification_spec = oracle_spec(quoted_catalog, vec![], vec![law.clone()]);
    let cx = Counterexample { inputs: input_tables, output: rows };
    let plan = select(table_name, &columns);
    assert_eq!(verify_counterexample(sql, &plan, &verification_spec, &law, &cx), Ok(()));
}

#[test]
fn execute_in_duckdb_rejects_type_coercion_duplicate_columns_and_unsupported_values() {
    let orders_catalog = orders_only_catalog();
    assert_eq!(
        execute_in_duckdb(
            "SELECT amount FROM orders",
            &orders_catalog,
            &orders([[int(1), text("123")]])
        ),
        Err(OracleError::CellTypeMismatch {
            table: TableName::public("orders"),
            column: ColumnName::new("amount"),
            expected: SqlType::Int,
            actual: text("123"),
        }),
    );
    for (sql, unsupported_value) in [
        ("SELECT 1 AS a, 2 AS a", false),
        ("SELECT FROM", false),
        ("SELECT CAST(1.5 AS DOUBLE) AS price", true),
    ] {
        let result = execute_in_duckdb(sql, &orders_catalog, &BTreeMap::new());
        let rejected = if unsupported_value {
            matches!(result, Err(OracleError::UnsupportedDuckDbValue(_)))
        } else {
            matches!(result, Err(OracleError::DuckDb(_)))
        };
        assert!(rejected, "{sql}: {result:?}");
    }
}

#[test]
fn duckdb_session_matches_oracle_across_batches_errors_and_catalog_changes() {
    let mut session = DuckDbSession::open().expect("session must open");
    let cat = orders_payments_catalog();
    let (o1, o2) = ([int(1), int(10)], [int(2), int(20)]);
    let (p1, p2) = ([int(10), int(1)], [int(20), int(2)]);
    let empty = orders_and_payments([], []);
    let high = orders_and_payments([o2], [p2]);
    let low_no_pay = orders_and_payments([o1.clone()], []);
    let low_with_pay = orders_and_payments([o1.clone()], [p1]);

    let batch = [empty.clone(), high, low_no_pay.clone(), low_with_pay];
    assert_batch_matches_oracle(&mut session, LEFT_JOIN_SQL, &cat, &batch);
    assert_batch_matches_oracle(&mut session, LEFT_JOIN_SQL, &cat, &[empty.clone(), low_no_pay]);

    let bad = orders([o1.clone(), [int(3), text("bad")]]);
    assert!(matches!(
        session.execute_batch(LEFT_JOIN_SQL, &cat, &[bad]),
        Err(OracleError::CellTypeMismatch { .. })
    ));
    assert_batch_matches_oracle(&mut session, LEFT_JOIN_SQL, &cat, &[empty]);

    let smaller = orders_only_catalog();
    let orders_sql = "SELECT id, amount FROM orders";
    assert_batch_matches_oracle(&mut session, orders_sql, &smaller, &[orders([o1]), orders([])]);
}

#[test]
fn duckdb_session_failed_second_row_preserves_previously_loaded_rows() {
    let mut session = DuckDbSession::open().expect("session must open");
    let cat = orders_payments_catalog();
    let sql = "SELECT id, amount FROM orders ORDER BY id ASC";
    let payments_sql = "SELECT id, order_id FROM payments ORDER BY id ASC";

    let initial_orders = tbl(["id", "amount"], [[int(1), int(10)], [int(2), int(20)]]);
    let initial_payments = tbl(["id", "order_id"], [[int(100), int(1)]]);
    let initial =
        inputs([("orders", initial_orders.clone()), ("payments", initial_payments.clone())]);
    assert_eq!(session.execute_one(sql, &cat, &initial), Ok(initial_orders.clone()));

    let invalid_second_table_row =
        orders_and_payments([[int(9), int(90)]], [[int(200), int(9)], [int(201), text("bad_fk")]]);
    assert_eq!(
        session.execute_one(sql, &cat, &invalid_second_table_row),
        Err(OracleError::CellTypeMismatch {
            table: TableName::public("payments"),
            column: ColumnName::new("order_id"),
            expected: SqlType::Int,
            actual: text("bad_fk"),
        }),
    );
    assert_eq!(session.query_current(sql), Ok(initial_orders));
    assert_eq!(session.query_current(payments_sql), Ok(initial_payments));

    let recovered = orders_and_payments([[int(3), int(30)]], []);
    let recovered_orders = tbl(["id", "amount"], [[int(3), int(30)]]);
    assert_eq!(session.execute_one(sql, &cat, &recovered), Ok(recovered_orders));
    assert_eq!(session.query_current(payments_sql), Ok(tbl(["id", "order_id"], [])));
}
