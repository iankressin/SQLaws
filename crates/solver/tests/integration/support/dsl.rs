use crate::support::prelude::*;

pub(crate) fn catalog(tables: Vec<(TableName, TableSchema)>) -> Catalog {
    Catalog { tables: tables.into_iter().collect() }
}

pub(crate) fn scan(table: &str, alias: Option<&str>) -> RelationalExpression {
    RelationalExpression::Scan {
        table: TableName::public(table),
        alias: alias.map(RelationName::new),
    }
}

pub(crate) fn qref(table: &str, column: &str) -> ColumnRef {
    ColumnRef::qualified(RelationName::new(table), ColumnName::new(column))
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

pub(crate) fn unique_axiom(table: &str, columns: &[&str], nulls_distinct: bool) -> Call {
    axiom_on(&unique_law(columns, nulls_distinct), &TableName::public(table))
}

pub(crate) fn not_null_axiom(table: &str, column: &str) -> Call {
    axiom_on(&not_null_law(column), &TableName::public(table))
}

pub(crate) fn finite_axiom(table: &str, column: &str) -> Call {
    axiom_on(&finite_law(column), &TableName::public(table))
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
    axiom_on(&call, &TableName::public(child_table))
}

pub(crate) fn axiom_on(call: &Call, table: &TableName) -> Call {
    as_axiom(call, table)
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

pub(crate) fn column_cells(table: &TableInstance, column: &str) -> Vec<CellValue> {
    (0..table.rows.len()).map(|row_idx| cell(table, row_idx, column).clone()).collect()
}

pub(crate) fn input_table<'a>(cx: &'a Counterexample, table: &str) -> &'a TableInstance {
    cx.inputs
        .get(&TableName::public(table))
        .unwrap_or_else(|| panic!("the counterexample has no `{table}` table: {cx:#?}"))
}

pub(crate) fn input_cells(cx: &Counterexample, table: &str, column: &str) -> Vec<CellValue> {
    column_cells(input_table(cx, table), column)
}

/// Tables named as in [`table_name`], each with DDL-like columns as in [`columns`].
pub(crate) fn tables(tables: &[(&str, &str)]) -> Catalog {
    let schema = |ddl| TableSchema { columns: columns(ddl) };
    catalog(tables.iter().map(|&(table, ddl)| (table_name(table), schema(ddl))).collect())
}

pub(crate) fn scan_where(table: &str, predicate: ScalarExpression) -> RelationalExpression {
    filter(scan(table, None), predicate)
}

pub(crate) fn project_columns(
    input: RelationalExpression,
    columns: &[&str],
) -> RelationalExpression {
    project(input, columns.iter().map(|&column| (ucol(column), column)).collect())
}

pub(crate) fn notes_where(predicate: ScalarExpression) -> RelationalExpression {
    project_columns(scan_where("events", predicate), &["note"])
}
