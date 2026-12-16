use std::collections::BTreeMap;

use sqlws_ir::{
    AggOp, AggregateExpression, BinaryOp, Catalog, CellValue, ColumnDef, ColumnName, ColumnRef,
    ColumnType, Date, LawName, Literal, Numeric, NumericTypmod, ProjectionItem, RelationName,
    RelationalExpression, Row, ScalarExpression, SchemaName, SqlType, TableInstance, TableName,
    TableSchema, Timestamp, UnaryOp, VerificationBound,
};
use sqlws_laws::{Call, Value, as_axiom};

use crate::support::case::CallSpec;

pub(crate) fn not_null_col(name: &str, ty: SqlType) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable: false }
}

pub(crate) fn null_col(name: &str, ty: SqlType) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable: true }
}

pub(crate) fn numeric_col(name: &str, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: SqlType::Numeric.into(), nullable }
}

pub(crate) fn numeric_typmod_col(
    name: &str,
    nullable: bool,
    precision: u16,
    scale: i16,
) -> ColumnDef {
    let typmod = NumericTypmod::new(precision, scale).expect("test typmod must be valid");
    ColumnDef { ty: ColumnType::numeric(Some(typmod)), ..numeric_col(name, nullable) }
}

pub(crate) fn numeric(text: &str) -> Numeric {
    Numeric::parse_output(text).expect("test numeric must be canonical PostgreSQL output")
}

pub(crate) fn numeric_lit(text: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Numeric(numeric(text)))
}

pub(crate) fn numeric_cell(text: &str) -> CellValue {
    CellValue::Numeric(numeric(text))
}

pub(crate) fn opaque_cell(label: &str) -> CellValue {
    CellValue::Opaque(label.to_owned())
}

pub(crate) fn typed_null_lit(ty: SqlType) -> ScalarExpression {
    ScalarExpression::Literal(Literal::TypedNull(ty))
}

pub(crate) fn bound(value: usize) -> VerificationBound {
    VerificationBound::new(value).expect("test bound must be non-zero")
}

pub(crate) fn table_schema(name: &str, columns: Vec<ColumnDef>) -> (TableName, TableSchema) {
    (TableName::public(name), TableSchema { columns })
}

pub(crate) fn catalog(tables: Vec<(TableName, TableSchema)>) -> Catalog {
    Catalog { tables: tables.into_iter().collect() }
}

pub(crate) fn scan(table: &str, alias: Option<&str>) -> RelationalExpression {
    RelationalExpression::Scan {
        table: TableName::public(table),
        alias: alias.map(RelationName::new),
    }
}

pub(crate) fn rename(input: RelationalExpression, alias: &str) -> RelationalExpression {
    RelationalExpression::Rename { input: Box::new(input), alias: RelationName::new(alias) }
}

pub(crate) fn qref(table: &str, column: &str) -> ColumnRef {
    ColumnRef::qualified(RelationName::new(table), ColumnName::new(column))
}

pub(crate) fn uref(column: &str) -> ColumnRef {
    ColumnRef::unqualified(ColumnName::new(column))
}

pub(crate) fn q3ref(table: &TableName, column: &str) -> ColumnRef {
    ColumnRef::qualified(table.clone(), ColumnName::new(column))
}

pub(crate) fn q3col(table: &TableName, column: &str) -> ScalarExpression {
    ScalarExpression::Column(q3ref(table, column))
}

pub(crate) fn qcol(table: &str, column: &str) -> ScalarExpression {
    ScalarExpression::Column(qref(table, column))
}

pub(crate) fn ucol(column: &str) -> ScalarExpression {
    ScalarExpression::Column(uref(column))
}

pub(crate) fn int_lit(value: i64) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Int(value))
}

pub(crate) fn date_lit(value: Date) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Date(value))
}

pub(crate) fn timestamp_lit(value: Timestamp) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Timestamp(value))
}

pub(crate) fn timestamptz_lit(value: Timestamp) -> ScalarExpression {
    ScalarExpression::Literal(Literal::TimestampTz(value))
}

pub(crate) fn unary(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Unary { op, expr: Box::new(expr) }
}

pub(crate) fn bin(
    op: BinaryOp,
    left: ScalarExpression,
    right: ScalarExpression,
) -> ScalarExpression {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

pub(crate) fn proj_item(expr: ScalarExpression, alias: &str) -> ProjectionItem {
    ProjectionItem { expr, alias: ColumnName::new(alias) }
}

pub(crate) fn agg_item(op: AggOp, alias: &str) -> AggregateExpression {
    AggregateExpression { op, alias: ColumnName::new(alias) }
}

pub(crate) fn unique_axiom(table: &str, columns: &[&str], nulls_distinct: bool) -> Call {
    on_public_table(&unique_law(columns, nulls_distinct), table)
}

pub(crate) fn not_null_axiom(table: &str, column: &str) -> Call {
    on_public_table(&not_null_law(column), table)
}

pub(crate) fn finite_axiom(table: &str, column: &str) -> Call {
    on_public_table(&finite_law(column), table)
}

pub(crate) fn fk_axiom(
    child_table: &str,
    child_column: &str,
    parent_table: &str,
    parent_column: &str,
) -> Call {
    let call = Call::new(LawName::new("foreign_key"))
        .with("child_column", Value::column(child_column))
        .with("parent_table", Value::table(parent_table))
        .with("parent_schema", Value::Schema(SchemaName::public()))
        .with("parent_column", Value::column(parent_column));
    on_public_table(&call, child_table)
}

fn on_public_table(call: &Call, table: &str) -> Call {
    as_axiom(call, &TableName::public(table))
        .unwrap_or_else(|err| panic!("{call:?} must have an axiom subject: {err:?}"))
}

pub(crate) fn unique_law(columns: &[&str], nulls_distinct: bool) -> Call {
    let call = Call::new(LawName::new("unique")).with("columns", Value::columns(columns));
    if nulls_distinct { call.with("nulls_distinct", Value::Flag(true)) } else { call }
}

pub(crate) fn not_null_law(column: &str) -> Call {
    Call::new(LawName::new("not_null")).with("column", Value::column(column))
}

pub(crate) fn finite_law(column: &str) -> Call {
    Call::new(LawName::new("finite")).with("column", Value::column(column))
}

pub(crate) fn preserves_sum_law(
    input_table: &str,
    input_column: &str,
    output_column: &str,
) -> Call {
    Call::new(LawName::new("preserves_sum"))
        .with("input_table", Value::table(input_table))
        .with("input_schema", Value::Schema(SchemaName::public()))
        .with("input_column", Value::column(input_column))
        .with("output_column", Value::column(output_column))
}

pub(crate) fn spec(
    catalog: Catalog,
    axioms: Vec<Call>,
    laws: Vec<Call>,
    max_bound: usize,
) -> CallSpec {
    CallSpec { catalog, axioms, laws, max_bound: bound(max_bound) }
}

pub(crate) fn row<const N: usize>(cells: [CellValue; N]) -> Row {
    Row { cells: cells.into_iter().collect() }
}

pub(crate) fn table_rows(columns: &[&str], rows: Vec<Row>) -> TableInstance {
    TableInstance { columns: columns.iter().copied().map(ColumnName::new).collect(), rows }
}

pub(crate) fn inputs<const N: usize>(
    entries: [(&str, TableInstance); N],
) -> BTreeMap<TableName, TableInstance> {
    entries.into_iter().map(|(name, instance)| (TableName::public(name), instance)).collect()
}

pub(crate) fn cell<'a>(table: &'a TableInstance, row_idx: usize, column: &str) -> &'a CellValue {
    let col_idx = table
        .column_index(&ColumnName::new(column))
        .unwrap_or_else(|| panic!("missing column `{column}`"));
    &table.rows[row_idx].cells[col_idx]
}
