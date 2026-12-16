mod plan;

use std::collections::BTreeSet;

use crate::claim::{Claim, Piece, Probe};
use crate::error::{IrError, TypeContext};
use crate::law::VerificationSpec;
use crate::names::{ColumnName, TableName};
use crate::schema::{Catalog, SqlType, TableSchema};

pub use crate::schema::{OutputColumn, OutputSchema};
pub use plan::{
    aggregate_schema, expression_type, join_schema, project_schema, rename_schema, scan_qualifier,
    validate_plan,
};

/// # Errors
/// Returns [`IrError`] if any catalog table defines duplicate column names.
pub fn validate_catalog(catalog: &Catalog) -> Result<(), IrError> {
    catalog.tables.values().try_for_each(validate_table_columns)
}

/// # Errors
/// Returns [`IrError`] if any catalog table is invalid, or if any axiom claim and then any law
/// claim fails [`validate_claim`]. The first error wins.
pub fn validate_spec(spec: &VerificationSpec) -> Result<(), IrError> {
    validate_catalog(&spec.catalog)?;
    spec.axioms.iter().chain(&spec.laws).try_for_each(|claim| validate_claim(&spec.catalog, claim))
}

/// # Errors
/// Returns [`IrError::ClaimWithoutProbes`] if `claim` has no probes, the error of
/// [`validate_plan`] for the first probe whose rows fail validation, or [`IrError::UnknownColumn`]
/// or [`IrError::AmbiguousColumn`] for the first message piece that names no single column the
/// probe returns.
pub fn validate_claim(catalog: &Catalog, claim: &Claim) -> Result<(), IrError> {
    if claim.probes.is_empty() {
        return Err(IrError::ClaimWithoutProbes { claim: claim.label.text.clone() });
    }
    claim.probes.iter().try_for_each(|probe| validate_probe(catalog, probe))
}

fn validate_probe(catalog: &Catalog, probe: &Probe) -> Result<(), IrError> {
    let schema = validate_plan(catalog, &probe.rows)?;
    probe.says.0.iter().try_for_each(|piece| validate_piece(&schema, piece))
}

fn validate_piece(schema: &OutputSchema, piece: &Piece) -> Result<(), IrError> {
    match piece {
        Piece::Text(_) => Ok(()),
        Piece::Value(column) | Piece::Count(column) => {
            schema.resolve_unqualified(column).map(|_| ())
        }
    }
}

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
