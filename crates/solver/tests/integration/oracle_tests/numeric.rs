use sqlws_ir::{Catalog, CellValue, Counterexample, Decimal, Numeric, Row, SqlType};

use super::{Inputs, NULL, int, oracle_spec, select, tbl, text};
use crate::oracle::{
    DuckDbSession, OracleError, OutputTypeHints, check_schema_and_axioms, execute_in_duckdb,
    verify_counterexample,
};
use crate::support::dsl::{
    catalog, inputs, not_null_col, null_col, numeric_cell, numeric_col, numeric_typmod_col, row,
    table_rows, table_schema, unique_law,
};

const SCALES_COLUMNS: [&str; 4] = ["one", "two", "whole", "free"];

fn scales_catalog() -> Catalog {
    catalog(vec![table_schema(
        "t",
        vec![
            numeric_typmod_col("one", true, 5, 1),
            numeric_typmod_col("two", true, 10, 2),
            numeric_typmod_col("whole", true, 5, 0),
            numeric_col("free", true),
        ],
    )])
}

fn scales_inputs(rows: Vec<Row>) -> Inputs {
    inputs([("t", table_rows(&SCALES_COLUMNS, rows))])
}

fn scales_row_with(index: usize, cell: CellValue) -> Row {
    let mut cells = vec![NULL; SCALES_COLUMNS.len()];
    cells[index] = cell;
    Row { cells }
}

#[test]
fn duckdb_keeps_mixed_scale_decimal_and_hugeint_arithmetic_in_exact_decimals() {
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let cases = [
        ("CAST(1 AS DECIMAL(38, 6)) + CAST(1 AS DECIMAL(38, 1))", "DECIMAL(38,6)"),
        ("CAST(1 AS DECIMAL(38, 6)) - CAST(1 AS DECIMAL(38, 12))", "DECIMAL(38,12)"),
        ("CAST(1 AS HUGEINT) + CAST(1 AS DECIMAL(38, 6))", "DECIMAL(38,6)"),
        ("CAST(1 AS HUGEINT) - CAST(1 AS DECIMAL(38, 0))", "DECIMAL(38,0)"),
        ("- CAST(1 AS DECIMAL(38, 2))", "DECIMAL(38,2)"),
        ("CAST(1 AS HUGEINT) < CAST(1 AS DECIMAL(38, 6))", "BOOLEAN"),
        ("sum(CAST(1 AS DECIMAL(38, 3)))", "DECIMAL(38,3)"),
        ("sum(CAST(1 AS DECIMAL(38, 0)))", "DECIMAL(38,0)"),
        ("sum(CAST(1 AS HUGEINT))", "HUGEINT"),
    ];
    for (expression, expected) in cases {
        let typed = session.query_current(&format!("SELECT typeof({expression}) AS ty"));
        assert_eq!(typed, Ok(tbl(["ty"], [[text(expected)]])), "typeof({expression})");
    }
    let exact = session.query_current(concat!(
        "SELECT CAST('999999999999.999999' AS DECIMAL(38, 6)) ",
        "+ CAST('0.000000000001' AS DECIMAL(38, 12)) + CAST(5 AS HUGEINT) AS total",
    ));
    assert_eq!(exact, Ok(tbl(["total"], [[numeric_cell("1000000000004.999999000001")]])));
}

#[test]
fn numeric_columns_use_full_width_decimals_and_round_trip_canonically() {
    let rows = [
        ["1", "1", "-7", "-0.000001"].map(numeric_cell),
        ["-0.5", "-12345678.99", "99999", "999999999999.999999"].map(numeric_cell),
        [NULL, NULL, NULL, NULL],
    ];
    let sql = concat!(
        "SELECT one, two, whole, free, one = two AS same, typeof(one) AS t1, ",
        "typeof(two) AS t2, typeof(whole) AS t0, typeof(free) AS tf FROM t",
    );
    let dataset = scales_inputs(rows.iter().cloned().map(row).collect());
    let actual = execute_in_duckdb(sql, &scales_catalog(), &dataset);
    let types = ["DECIMAL(38,1)", "DECIMAL(38,2)", "DECIMAL(38,0)", "DECIMAL(38,6)"].map(text);
    let expected_rows = rows
        .into_iter()
        .zip([CellValue::Bool(true), CellValue::Bool(false), NULL])
        .map(|(input, same)| input.into_iter().chain([same]).chain(types.clone()).collect())
        .map(|cells| Row { cells })
        .collect();
    let columns = ["one", "two", "whole", "free", "same", "t1", "t2", "t0", "tf"];
    assert_eq!(actual, Ok(table_rows(&columns, expected_rows)));
}

#[test]
fn scale_zero_decimals_decode_as_int_only_where_int_is_expected() {
    let cat = scales_catalog();
    let one_row = scales_inputs(vec![scales_row_with(2, numeric_cell("42"))]);
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let sql = "SELECT whole FROM t";
    let numeric = session.execute_one(sql, &cat, &one_row);
    assert_eq!(numeric, Ok(tbl(["whole"], [[numeric_cell("42")]])));
    let int_hint = OutputTypeHints::from_instance(&tbl(["whole"], [[int(42)]]));
    let hinted = session.execute_one_with_hints(sql, &cat, &one_row, &int_hint);
    assert_eq!(hinted, Ok(tbl(["whole"], [[int(42)]])));
}

#[test]
fn non_finite_and_over_scaled_numerics_have_no_duckdb_representation() {
    let over_scaled = Numeric::Finite(Decimal::from_plain_str("0.0000001").expect("decimal"));
    for value in [Numeric::NaN, Numeric::Infinity, Numeric::NegInfinity, over_scaled] {
        let cell = CellValue::Numeric(value);
        let dataset = scales_inputs(vec![scales_row_with(3, cell.clone())]);
        let result = execute_in_duckdb("SELECT * FROM t", &scales_catalog(), &dataset);
        assert_eq!(result, Err(OracleError::UnrepresentableInDuckDb { value: cell }));
    }
}

#[test]
fn cells_outside_their_numeric_typmod_are_rejected() {
    let spec = oracle_spec(scales_catalog(), Vec::new(), Vec::new());
    for (column_index, text) in [(1, "1.234"), (1, "100000000"), (0, "0.05"), (2, "100000")] {
        let dataset = scales_inputs(vec![scales_row_with(column_index, numeric_cell(text))]);
        let result = check_schema_and_axioms(&spec, &dataset);
        assert!(
            matches!(result, Err(OracleError::NumericTypmodViolated { row_index: 0, .. })),
            "{text} in column #{column_index}: {result:?}"
        );
    }
    let stored = ["-9999.9", "99999999.99", "-99999", "0.000001"].map(numeric_cell);
    assert_eq!(check_schema_and_axioms(&spec, &scales_inputs(vec![row(stored)])), Ok(()));
}

#[test]
fn duckdb_sum_over_numeric_ignores_nulls_and_is_null_without_values() {
    let cat = catalog(vec![table_schema(
        "orders",
        vec![
            not_null_col("id", SqlType::Int),
            null_col("qty", SqlType::Int),
            numeric_typmod_col("amount", true, 12, 2),
        ],
    )]);
    let amounts = |rows: Vec<[CellValue; 3]>| {
        inputs([(
            "orders",
            table_rows(&["id", "qty", "amount"], rows.into_iter().map(row).collect()),
        )])
    };
    let sql = "SELECT SUM(amount) AS total, SUM(qty) AS qty_total FROM orders";
    let with_nulls = amounts(vec![
        [int(1), int(2), numeric_cell("10.25")],
        [int(2), NULL, numeric_cell("10.25")],
        [int(3), int(-5), NULL],
        [int(4), NULL, numeric_cell("-0.5")],
    ]);
    let summed = execute_in_duckdb(sql, &cat, &with_nulls);
    assert_eq!(summed, Ok(tbl(["total", "qty_total"], [[numeric_cell("20"), int(-3)]])));

    // SQL SUM over zero non-NULL rows returns NULL, for an empty table and an all-NULL column.
    let null_totals = tbl(["total", "qty_total"], [[NULL, NULL]]);
    for dataset in [amounts(Vec::new()), amounts(vec![[int(1), NULL, NULL]])] {
        assert_eq!(execute_in_duckdb(sql, &cat, &dataset), Ok(null_totals.clone()));
    }
}

#[test]
fn counterexample_with_scale_zero_numeric_output_replays() {
    let law = unique_law(&["whole"], false);
    let spec = oracle_spec(scales_catalog(), Vec::new(), vec![law.clone()]);
    let duplicate = scales_row_with(2, numeric_cell("3"));
    let cx = Counterexample {
        inputs: scales_inputs(vec![duplicate.clone(), duplicate]),
        output: tbl(["whole"], [[numeric_cell("3")], [numeric_cell("3")]]),
    };
    let plan = select("t", &["whole"]);
    assert_eq!(verify_counterexample("SELECT whole FROM t", &plan, &spec, &law, &cx), Ok(()));
}
