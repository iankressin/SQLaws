mod db;
mod eval;
mod numeric;
mod replay;
mod temporal;

use crate::support::prelude::*;

const ORDERS: &str = "id int not null, amount int not null";
const PAYMENTS: &str = "id int not null, order_id int not null";
const SUM_SQL: &str = "SELECT SUM(amount) AS total FROM orders";
const LEFT_JOIN_SQL: &str = concat!(
    "SELECT o.id AS order_id, p.id AS payment_id ",
    "FROM orders o LEFT JOIN payments p ON p.order_id = o.id",
);

fn text_in_int_column(table: &str, column: &str, text: &str) -> OracleError {
    let (table, column) = (TableName::public(table), ColumnName::new(column));
    OracleError::CellTypeMismatch { table, column, expected: SqlType::Int, actual: text_cell(text) }
}

fn orders(data: &str) -> Db {
    db(&[("orders", ORDERS, data)])
}

fn orders_and_payments(orders: &str, payments: &str) -> Db {
    db(&[("orders", ORDERS, orders), ("payments", PAYMENTS, payments)])
}

fn fan_out() -> Db {
    orders_and_payments("1 100", "10 1; 20 1")
}

fn oracle_spec(catalog: Catalog, axioms: Vec<Call>, laws: Vec<Call>) -> CallSpec {
    spec(catalog, axioms, laws, 4)
}

fn sum_plan() -> RelationalExpression {
    aggregate(scan("orders", None), vec![], vec![agg_sum(uref("amount"), "total")])
}
