use super::*;
use crate::oracle::{OracleError, assert_bag_eq, check_schema_and_axioms, execute_in_duckdb};

fn nullable_int_column(table: &str, column: &str, cells: &[CellValue]) -> (Catalog, Inputs) {
    let rows = cells.iter().map(|cell| row([cell.clone()])).collect();
    (tables(&[(table, &format!("{column} int"))]), inputs([(table, table_rows(&[column], rows))]))
}

#[test]
fn input_checks_judge_axioms_over_nullable_columns() {
    let not_null_k = not_null_axiom("items", "k");
    let nulls_equal = unique_axiom("t", &["a"], false);
    let nulls_distinct = unique_axiom("t", &["a"], true);
    let violated =
        |axiom: &Call| Err(OracleError::AxiomViolated { axiom: Box::new(axiom.clone()) });
    let cases = [
        (nullable_int_column("items", "k", &[int(7)]), &not_null_k, Ok(())),
        (nullable_int_column("items", "k", &[NULL]), &not_null_k, violated(&not_null_k)),
        (nullable_int_column("t", "a", &[int(1), int(1)]), &nulls_equal, violated(&nulls_equal)),
        // SQL UNIQUE NULLS DISTINCT lets any number of rows hold NULL in the key.
        (nullable_int_column("t", "a", &[NULL, NULL]), &nulls_distinct, Ok(())),
        (nullable_int_column("t", "a", &[]), &nulls_equal, Ok(())),
        (nullable_int_column("t", "a", &[]), &nulls_distinct, Ok(())),
    ];
    for ((catalog, dataset), axiom, expected) in cases {
        let spec = oracle_spec(catalog, vec![axiom.clone()], vec![]);
        let result = check_schema_and_axioms(&spec, &dataset);
        assert_eq!(result, expected, "{axiom:?} over {dataset:?}");
    }
}

#[test]
fn input_checks_and_duckdb_reject_misshapen_tables() {
    let orders_catalog = orders_only_catalog();
    let spec = oracle_spec(orders_catalog.clone(), vec![], vec![]);
    let orders_table = TableName::public("orders");
    let names = |names: [&str; 2]| names.map(ColumnName::new).to_vec();
    let (expected, actual) = (names(["id", "amount"]), names(["amount", "id"]));
    let reordered = OracleError::ColumnMismatch { table: orders_table.clone(), expected, actual };
    let row_shape = OracleError::RowShapeMismatch { table: orders_table, row_index: 0 };
    let orders_rows = |rows: Vec<Row>| inputs([("orders", table_rows(&["id", "amount"], rows))]);
    let cases = [
        (inputs([("orders", tbl(["amount", "id"], []))]), reordered),
        (orders_rows(vec![row([int(1)])]), row_shape.clone()),
        (orders_rows(vec![row([int(1), int(2), int(3)])]), row_shape),
    ];
    for (dataset, expected) in cases {
        let checked = check_schema_and_axioms(&spec, &dataset);
        assert_eq!(checked, Err(expected.clone()), "{dataset:?}");
        let executed = execute_in_duckdb("SELECT id FROM orders", &orders_catalog, &dataset);
        assert_eq!(executed, Err(expected), "{dataset:?}");
    }
}

#[test]
fn bag_equality_ignores_row_order_but_not_multiplicities_or_columns() {
    let forward = tbl(["order_id", "payment_id"], [[int(1), int(10)], [int(1), int(20)]]);
    let reversed = tbl(["order_id", "payment_id"], [[int(1), int(20)], [int(1), int(10)]]);
    let keys = |values: [i128; 3]| tbl(["k"], values.map(|value| [int(value)]));
    let rows_differ = |expected: TableInstance, actual: TableInstance| {
        let differ =
            OracleError::OutputBagMismatch { expected: expected.clone(), actual: actual.clone() };
        (expected, actual, Err(differ))
    };
    let renamed = vec![ColumnName::new("order_id")];
    let columns_differ = OracleError::OutputColumnsMismatch {
        expected: renamed,
        actual: vec![ColumnName::new("id")],
    };
    let cases = [
        // SQL tables use bag (multiset) semantics: duplicate rows are preserved without DISTINCT.
        rows_differ(tbl(["amount"], [[int(50)]]), tbl(["amount"], [[int(50)], [int(50)]])),
        rows_differ(keys([1, 1, 2]), keys([1, 2, 2])),
        (reversed, forward, Ok(())),
        (tbl(["order_id"], [[int(1)]]), tbl(["id"], [[int(1)]]), Err(columns_differ)),
    ];
    for (expected, actual, result) in cases {
        assert_eq!(assert_bag_eq(&expected, &actual), result, "{expected:?} against {actual:?}");
    }
}

#[test]
fn laws_hold_over_empty_and_all_null_orders() {
    let spec = oracle_spec(orders_only_catalog(), vec![], vec![]);
    let renaming = project(scan("orders", None), vec![(ucol("amount"), "total")]);
    let sum_law = || preserves_sum_law("orders", "amount", "total");
    let null_amount = || orders([[int(1), NULL]]);
    let no_total = || tbl(["total"], []);
    let cases = [
        (renaming, sum_law(), orders([]), no_total()),
        // SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
        (sum_plan(), sum_law(), orders([]), tbl(["total"], [[NULL]])),
        (sum_plan(), not_null_law("total"), null_amount(), no_total()),
        (sum_plan(), unique_law(&["total"], false), null_amount(), no_total()),
        (sum_plan(), sum_law(), null_amount(), no_total()),
    ];
    for (plan, law, dataset, output) in cases {
        let verdict = spec.law_holds(&plan, &law, &dataset, &output);
        assert_eq!(verdict, Ok(true), "{law:?} over {dataset:?} giving {output:?}");
    }
}
