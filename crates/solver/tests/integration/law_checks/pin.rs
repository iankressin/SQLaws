use std::collections::BTreeMap;

use sqlws_ir::{
    AggOp, BinaryOp, Catalog, CellValue, Claim, ClaimLabel, ColumnName, ColumnRef, LawName,
    Literal, Message, Piece, Probe, RelationalExpression, Row, ScalarExpression, TableInstance,
    TableName, UnaryOp, VerificationBound,
};

use crate::support::dsl::{agg_item, bin, bound, int_lit, ucol, unary};

pub(crate) fn pin_dataset(
    catalog: &Catalog,
    dataset: &BTreeMap<TableName, TableInstance>,
) -> Vec<Claim> {
    catalog.tables.keys().map(|table| pin_table(table, dataset.get(table))).collect()
}

pub(crate) fn largest_table(dataset: &BTreeMap<TableName, TableInstance>) -> VerificationBound {
    let largest = dataset.values().map(|instance| instance.rows.len()).max().unwrap_or(1);
    bound(largest.max(1))
}

fn pin_table(table: &TableName, instance: Option<&TableInstance>) -> Claim {
    let filled = instance.filter(|instance| !instance.rows.is_empty());
    let probes = filled.map_or_else(
        || vec![probe(table, table_scan(table))],
        |instance| pinned_rows(table, instance),
    );
    claim("pinned", format!("pinned({table})"), Some(table.clone()), probes)
}

pub(super) fn claim(law: &str, text: String, on: Option<TableName>, probes: Vec<Probe>) -> Claim {
    let label = ClaimLabel { law: LawName::new(law), text, part_of: None, on };
    Claim { label, probes }
}

fn pinned_rows(table: &TableName, instance: &TableInstance) -> Vec<Probe> {
    let copies = multiplicities(&instance.rows);
    let known = disjunction(copies.keys().map(|row| matches(&instance.columns, row)));
    let stray = filter(table_scan(table), unary(UnaryOp::Not, known));
    let miscounted = copies.iter().map(|(row, count)| {
        probe(table, miscounted(table, matches(&instance.columns, row), *count))
    });
    std::iter::once(probe(table, stray)).chain(miscounted).collect()
}

fn multiplicities(rows: &[Row]) -> BTreeMap<&Row, usize> {
    let mut copies = BTreeMap::new();
    for row in rows {
        *copies.entry(row).or_insert(0) += 1;
    }
    copies
}

// SQL COUNT(*) over zero rows returns one row holding 0, so a missing row also breaks the count.
fn miscounted(
    table: &TableName,
    matching: ScalarExpression,
    copies: usize,
) -> RelationalExpression {
    let counted = count_rows(filter(table_scan(table), matching));
    let copies = i64::try_from(copies).expect("a row count fits in i64");
    filter(counted, bin(BinaryOp::Neq, ucol("n"), int_lit(copies)))
}

fn matches(columns: &[ColumnName], row: &Row) -> ScalarExpression {
    conjunction(columns.iter().zip(&row.cells).map(|(column, cell)| cell_matches(column, cell)))
}

// SQL `c = v` is UNKNOWN when `c` is NULL: a NULL cell matches through `c IS NULL`, and a value
// matches through `c IS NOT NULL AND c = v`, so each match is TRUE or FALSE, never UNKNOWN.
fn cell_matches(column: &ColumnName, cell: &CellValue) -> ScalarExpression {
    let value = ScalarExpression::Column(ColumnRef::unqualified(column.clone()));
    let Some(literal) = literal(cell) else {
        return unary(UnaryOp::IsNull, value);
    };
    let equal = bin(BinaryOp::Eq, value.clone(), ScalarExpression::Literal(literal));
    bin(BinaryOp::And, unary(UnaryOp::IsNotNull, value), equal)
}

fn literal(cell: &CellValue) -> Option<Literal> {
    match cell {
        CellValue::Null => None,
        CellValue::Int(value) => {
            Some(Literal::Int(i64::try_from(*value).expect("a pinned int fits in i64")))
        }
        CellValue::Bool(value) => Some(Literal::Bool(*value)),
        CellValue::Text(value) => Some(Literal::Text(value.clone())),
        CellValue::Date(value) => Some(Literal::Date(*value)),
        CellValue::Timestamp(value) => Some(Literal::Timestamp(*value)),
        CellValue::TimestampTz(value) => Some(Literal::TimestampTz(*value)),
        CellValue::Numeric(value) => Some(Literal::Numeric(value.clone())),
        CellValue::Opaque(value) => panic!("the opaque cell `{value}` has no literal to pin"),
    }
}

fn conjunction(parts: impl IntoIterator<Item = ScalarExpression>) -> ScalarExpression {
    parts
        .into_iter()
        .reduce(|left, right| bin(BinaryOp::And, left, right))
        .unwrap_or(ScalarExpression::Literal(Literal::Bool(true)))
}

fn disjunction(parts: impl IntoIterator<Item = ScalarExpression>) -> ScalarExpression {
    parts
        .into_iter()
        .reduce(|left, right| bin(BinaryOp::Or, left, right))
        .unwrap_or(ScalarExpression::Literal(Literal::Bool(false)))
}

pub(super) fn count_rows(input: RelationalExpression) -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(input),
        group_by: Vec::new(),
        aggregates: vec![agg_item(AggOp::count_star(), "n")],
    }
}

pub(super) fn table_scan(table: &TableName) -> RelationalExpression {
    RelationalExpression::Scan { table: table.clone(), alias: None }
}

fn filter(input: RelationalExpression, predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(input), predicate }
}

fn probe(table: &TableName, rows: RelationalExpression) -> Probe {
    let says = Message(vec![Piece::Text(format!("{table} differs from the pinned rows"))]);
    Probe { rows, says }
}
