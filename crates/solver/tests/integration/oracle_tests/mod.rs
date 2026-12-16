mod db;
mod eval;
mod numeric;
mod replay;
mod temporal;

use crate::support::prelude::*;

const NULL: CellValue = CellValue::Null;
const ORDERS: &str = "id int not null, amount int not null";
const SUM_SQL: &str = "SELECT SUM(amount) AS total FROM orders";
const LEFT_JOIN_SQL: &str = concat!(
    "SELECT o.id AS order_id, p.id AS payment_id ",
    "FROM orders o LEFT JOIN payments p ON p.order_id = o.id",
);

const fn int(value: i128) -> CellValue {
    CellValue::Int(value)
}

fn text_in_int_column(table: &str, column: &str, text: &str) -> OracleError {
    let (table, column) = (TableName::public(table), ColumnName::new(column));
    OracleError::CellTypeMismatch { table, column, expected: SqlType::Int, actual: text_cell(text) }
}

fn axiom_violated(axiom: &Call) -> OracleError {
    OracleError::AxiomViolated { axiom: Box::new(axiom.clone()) }
}

fn order_id_renamed_to_id() -> OracleError {
    let (expected, actual) = (vec![ColumnName::new("order_id")], vec![ColumnName::new("id")]);
    OracleError::OutputColumnsMismatch { expected, actual }
}

fn tbl<const C: usize, const R: usize>(
    columns: [&str; C],
    rows: [[CellValue; C]; R],
) -> TableInstance {
    table_rows(&columns, rows.into_iter().map(row).collect())
}

type Pairs<const N: usize> = [[CellValue; 2]; N];

fn orders<const R: usize>(rows: Pairs<R>) -> Dataset {
    inputs([("orders", tbl(["id", "amount"], rows))])
}

fn orders_and_payments<const O: usize, const P: usize>(
    orders: Pairs<O>,
    payments: Pairs<P>,
) -> Dataset {
    inputs([
        ("orders", tbl(["id", "amount"], orders)),
        ("payments", tbl(["id", "order_id"], payments)),
    ])
}

fn fan_out_inputs() -> Dataset {
    orders_and_payments([[int(1), int(100)]], [[int(10), int(1)], [int(20), int(1)]])
}

fn select(table: &str, columns: &[&str]) -> RelationalExpression {
    project_columns(scan(table, None), columns)
}

fn sum_plan() -> RelationalExpression {
    aggregate(scan("orders", None), vec![], vec![agg_sum(uref("amount"), "total")])
}

fn orders_only_catalog() -> Catalog {
    tables(&[("orders", ORDERS)])
}

fn orders_payments_catalog() -> Catalog {
    tables(&[("orders", ORDERS), ("payments", "id int not null, order_id int not null")])
}
