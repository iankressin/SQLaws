use sqlws_ir::{Row, TableInstance};

use super::error::OracleError;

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
    if !bags_equal(&expected.rows, &actual.rows) {
        return Err(OracleError::OutputBagMismatch {
            expected: expected.clone(),
            actual: actual.clone(),
        });
    }
    Ok(())
}

// SQL results use bag (multiset) semantics: row order is ignored and multiplicities must match.
fn bags_equal(expected: &[Row], actual: &[Row]) -> bool {
    expected.len() == actual.len() && sorted(expected) == sorted(actual)
}

fn sorted(rows: &[Row]) -> Vec<&Row> {
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_unstable();
    sorted
}
