use std::collections::BTreeMap;

use sqlws_ir::{Catalog, CellValue, ColumnDef, ColumnName, TableInstance, TableName, TableSchema};
use sqlws_laws::Call;

use super::error::OracleError;
use super::normalize_inputs;
use crate::support::case::{CallSpec, subject_table};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NullabilityPolicy {
    EnforceSchemaNotNull,
    AllowNulls,
}

pub(crate) fn check_schema_and_axioms(
    spec: &CallSpec,
    inputs: &BTreeMap<TableName, TableInstance>,
) -> Result<(), OracleError> {
    validate_input_tables(&spec.catalog, inputs, NullabilityPolicy::EnforceSchemaNotNull)?;
    let tables = normalize_inputs(&spec.catalog, inputs);
    for axiom in &spec.axioms {
        check_axiom(spec, axiom, &tables)?;
    }
    Ok(())
}

fn check_axiom(
    spec: &CallSpec,
    axiom: &Call,
    tables: &BTreeMap<TableName, TableInstance>,
) -> Result<(), OracleError> {
    let table = subject_table(axiom)?;
    if !tables.contains_key(&table) {
        return Err(OracleError::UnknownInputTable(table));
    }
    if spec.axiom_holds(axiom, tables)? {
        return Ok(());
    }
    Err(OracleError::AxiomViolated { axiom: Box::new(axiom.clone()) })
}

pub(super) fn validate_input_tables(
    catalog: &Catalog,
    inputs: &BTreeMap<TableName, TableInstance>,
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
    let expected_columns: Vec<ColumnName> =
        schema.columns.iter().map(|col| col.name.clone()).collect();
    if instance.columns != expected_columns {
        return Err(OracleError::ColumnMismatch {
            table: table.clone(),
            expected: expected_columns,
            actual: instance.columns.clone(),
        });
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
    if !cell.matches_type(col_def.ty.sql) {
        return Err(OracleError::CellTypeMismatch {
            table: table.clone(),
            column: col_def.name.clone(),
            expected: col_def.ty.sql,
            actual: cell.clone(),
        });
    }
    if policy == NullabilityPolicy::EnforceSchemaNotNull && !col_def.nullable && cell.is_null() {
        return Err(OracleError::SchemaNotNullViolated {
            table: table.clone(),
            column: col_def.name.clone(),
            row_index,
        });
    }
    validate_numeric_typmod(table, col_def, row_index, cell)
}

fn validate_numeric_typmod(
    table: &TableName,
    col_def: &ColumnDef,
    row_index: usize,
    cell: &CellValue,
) -> Result<(), OracleError> {
    let (CellValue::Numeric(numeric), Some(typmod)) = (cell, col_def.ty.typmod) else {
        return Ok(());
    };
    // PostgreSQL stores a numeric(p,s) value rounded to scale s and rejects magnitudes of
    // 10^(p-s) or more, so a stored cell is a fixed point of that rounding.
    if numeric.apply_typmod(typmod).is_ok_and(|stored| &stored == numeric) {
        return Ok(());
    }
    Err(OracleError::NumericTypmodViolated {
        table: table.clone(),
        column: col_def.name.clone(),
        typmod,
        row_index,
        value: cell.clone(),
    })
}
