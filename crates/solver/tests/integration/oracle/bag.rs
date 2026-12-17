use super::error::OracleError;
use crate::support::prelude::*;

pub(crate) fn assert_bag_eq(
    expected: &TableInstance,
    actual: &TableInstance,
) -> Result<(), OracleError> {
    if expected.columns != actual.columns {
        return Err(OracleError::OutputColumnsMismatch {
            expected: expected.columns.clone(),
            actual: actual.columns.clone(),
        });
    }
    // SQL: results use bag (multiset) semantics: row order is ignored and multiplicities must match.
    if sorted(&expected.rows) != sorted(&actual.rows) {
        return Err(OracleError::OutputBagMismatch {
            expected: expected.clone(),
            actual: actual.clone(),
        });
    }
    Ok(())
}

fn sorted(rows: &[Row]) -> Vec<&Row> {
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_unstable();
    sorted
}
