use super::error::OracleError;
use super::normalize_inputs;
use crate::support::prelude::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NullabilityPolicy {
    EnforceSchemaNotNull,
    AllowNulls,
}

pub(crate) fn check_schema_and_axioms(
    spec: &CallSpec,
    inputs: &Dataset,
) -> Result<(), OracleError> {
    validate_input_tables(&spec.catalog, inputs, NullabilityPolicy::EnforceSchemaNotNull)?;
    let tables = normalize_inputs(&spec.catalog, inputs);
    for axiom in &spec.axioms {
        if !spec.axiom_holds(axiom, &tables)? {
            return Err(OracleError::AxiomViolated { axiom: Box::new(axiom.clone()) });
        }
    }
    Ok(())
}

pub(super) fn validate_input_tables(
    catalog: &Catalog,
    inputs: &Dataset,
    policy: NullabilityPolicy,
) -> Result<(), OracleError> {
    for (table_name, instance) in inputs {
        let Some(schema) = catalog.table(table_name) else {
            return Err(OracleError::UnknownInputTable(table_name.clone()));
        };
        validate_table_instance(table_name, schema, instance, policy)?;
    }
    Ok(())
}

fn validate_table_instance(
    table: &TableName,
    schema: &TableSchema,
    instance: &TableInstance,
    policy: NullabilityPolicy,
) -> Result<(), OracleError> {
    let expected: Vec<ColumnName> = schema.columns.iter().map(|col| col.name.clone()).collect();
    if instance.columns != expected {
        let (table, actual) = (table.clone(), instance.columns.clone());
        return Err(OracleError::ColumnMismatch { table, expected, actual });
    }
    for (row_index, row) in instance.rows.iter().enumerate() {
        if row.cells.len() != schema.columns.len() {
            return Err(OracleError::RowShapeMismatch { table: table.clone(), row_index });
        }
        for (col_def, cell) in schema.columns.iter().zip(&row.cells) {
            validate_cell(table, col_def, row_index, cell, policy)?;
        }
    }
    Ok(())
}

fn validate_cell(
    table: &TableName,
    col_def: &ColumnDef,
    row_index: usize,
    cell: &CellValue,
    policy: NullabilityPolicy,
) -> Result<(), OracleError> {
    let (expected, column) = (col_def.ty.sql, || col_def.name.clone());
    if !cell.matches_type(expected) {
        let (table, actual) = (table.clone(), cell.clone());
        return Err(OracleError::CellTypeMismatch { table, column: column(), expected, actual });
    }
    if policy == NullabilityPolicy::EnforceSchemaNotNull && !col_def.nullable && cell.is_null() {
        let table = table.clone();
        return Err(OracleError::SchemaNotNullViolated { table, column: column(), row_index });
    }
    let Some(typmod) = violated_typmod(cell, col_def.ty) else {
        return Ok(());
    };
    let (table, value) = (table.clone(), cell.clone());
    Err(OracleError::NumericTypmodViolated { table, column: column(), typmod, row_index, value })
}

pub(crate) fn violated_typmod(cell: &CellValue, ty: ColumnType) -> Option<NumericTypmod> {
    let (CellValue::Numeric(numeric), Some(typmod)) = (cell, ty.typmod) else {
        return None;
    };
    // PostgreSQL: stores a numeric(p,s) value rounded to scale s and rejects magnitudes of
    // 10^(p-s) or more, so a stored cell is a fixed point of that rounding.
    if numeric.apply_typmod(typmod).is_ok_and(|stored| &stored == numeric) {
        return None;
    }
    Some(typmod)
}
