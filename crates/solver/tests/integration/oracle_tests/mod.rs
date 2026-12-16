mod db;
mod eval;
mod numeric;
mod replay;
mod temporal;

use std::collections::BTreeMap;

use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, JoinKind, ProjectionItem, RelationalExpression,
    SqlType, TableInstance, TableName, TableSchema,
};
use sqlws_laws::Call;

use crate::support::case::CallSpec;
use crate::support::dsl::{
    agg_item, bin, catalog, fk_axiom, inputs, not_null_col, proj_item, qcol, row, scan, spec,
    table_rows, table_schema, ucol, unique_axiom, uref,
};

type Inputs = BTreeMap<TableName, TableInstance>;

const NULL: CellValue = CellValue::Null;
const SUM_SQL: &str = "SELECT SUM(amount) AS total FROM orders";
const LEFT_JOIN_SQL: &str = concat!(
    "SELECT o.id AS order_id, p.id AS payment_id ",
    "FROM orders o ",
    "LEFT JOIN payments p ON p.order_id = o.id",
);

const fn int(value: i128) -> CellValue {
    CellValue::Int(value)
}

fn text(value: &str) -> CellValue {
    CellValue::Text(value.to_owned())
}

fn tbl<const C: usize, const R: usize>(
    columns: [&str; C],
    rows: [[CellValue; C]; R],
) -> TableInstance {
    table_rows(&columns, rows.into_iter().map(row).collect())
}

fn orders<const R: usize>(rows: [[CellValue; 2]; R]) -> Inputs {
    inputs([("orders", tbl(["id", "amount"], rows))])
}

fn orders_and_payments<const O: usize, const P: usize>(
    orders: [[CellValue; 2]; O],
    payments: [[CellValue; 2]; P],
) -> Inputs {
    inputs([
        ("orders", tbl(["id", "amount"], orders)),
        ("payments", tbl(["id", "order_id"], payments)),
    ])
}

fn fan_out_inputs() -> Inputs {
    orders_and_payments([[int(1), int(100)]], [[int(10), int(1)], [int(20), int(1)]])
}

fn oracle_spec(catalog: Catalog, axioms: Vec<Call>, laws: Vec<Call>) -> CallSpec {
    spec(catalog, axioms, laws, 4)
}

fn select(table: &str, columns: &[&str]) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(scan(table, None)),
        items: columns.iter().map(|column| proj_item(ucol(column), column)).collect(),
    }
}

fn sum_plan() -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total")],
    }
}

fn orders_left_join_payments(items: Vec<ProjectionItem>) -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("payments", Some("p"))),
        on: bin(BinaryOp::Eq, qcol("p", "order_id"), qcol("o", "id")),
    };
    RelationalExpression::Project { input: Box::new(joined), items }
}

fn left_join_plan() -> RelationalExpression {
    orders_left_join_payments(vec![
        proj_item(qcol("o", "id"), "order_id"),
        proj_item(qcol("p", "id"), "payment_id"),
    ])
}

fn orders_schema() -> (TableName, TableSchema) {
    table_schema(
        "orders",
        vec![not_null_col("id", SqlType::Int), not_null_col("amount", SqlType::Int)],
    )
}

fn orders_only_catalog() -> Catalog {
    catalog(vec![orders_schema()])
}

fn orders_payments_catalog() -> Catalog {
    catalog(vec![
        orders_schema(),
        table_schema(
            "payments",
            vec![not_null_col("id", SqlType::Int), not_null_col("order_id", SqlType::Int)],
        ),
    ])
}

fn orders_payments_axioms() -> Vec<Call> {
    vec![
        unique_axiom("orders", &["id"], false),
        unique_axiom("payments", &["id"], false),
        fk_axiom("payments", "order_id", "orders", "id"),
    ]
}
