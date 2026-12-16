use crate::claim::{Claim, Piece, Probe};
use crate::error::IrError;
use crate::schema::{Catalog, OutputSchema};

use super::plan::validate_plan;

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
