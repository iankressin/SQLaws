mod claim;
mod plan;
mod spec;

use std::collections::BTreeSet;

use crate::error::{IrError, TypeContext};
use crate::names::{ColumnName, TableName};
use crate::schema::{Catalog, SqlType, TableSchema};

pub use crate::schema::{OutputColumn, OutputSchema};
pub use claim::validate_claim;
pub use plan::{
    aggregate_schema, expression_type, join_schema, project_schema, rename_schema, scan_qualifier,
    validate_plan,
};
pub use spec::{validate_catalog, validate_spec};

fn lookup_table<'a>(catalog: &'a Catalog, table: &TableName) -> Result<&'a TableSchema, IrError> {
    catalog.table(table).ok_or_else(|| IrError::UnknownTable(table.qualifier()))
}

fn claim_unique_name(seen: &mut BTreeSet<ColumnName>, name: &ColumnName) -> Result<(), IrError> {
    if seen.insert(name.clone()) {
        return Ok(());
    }
    Err(IrError::DuplicateColumnName(name.clone()))
}

fn validate_table_columns(table: &TableSchema) -> Result<(), IrError> {
    let mut seen = BTreeSet::new();
    table.columns.iter().try_for_each(|col| {
        claim_unique_name(&mut seen, &col.name)?;
        if col.ty.typmod.is_some() && col.ty.sql != SqlType::Numeric {
            return Err(IrError::TypmodOnNonNumericColumn {
                column: col.name.clone(),
                ty: col.ty.sql,
            });
        }
        Ok(())
    })
}

fn require_type(actual: SqlType, expected: SqlType, context: TypeContext) -> Result<(), IrError> {
    if actual == expected {
        return Ok(());
    }
    Err(IrError::TypeMismatch { expected, actual, context })
}
