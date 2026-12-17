use sqlws_frontend::{FrontendError, PreparedQuery, SchemaSpec, prepare_query};
use sqlws_ir::{Catalog, Claim, ClaimResult, Outcome, Parameter, VerificationBound};
use sqlws_solver::{InputDomain, SolverError};

use crate::ReportedResult;
use crate::violation::{ViolationError, violation};

#[derive(Debug)]
pub struct AnnotatedQuery(PreparedQuery);

impl AnnotatedQuery {
    #[doc = "Bind the laws declared in an annotated statement before solving it.\n\n# Errors\nReturns a diagnostic for invalid SQL, directives or law bindings."]
    pub fn prepare(
        sql: &str,
        schema: &SchemaSpec,
        bound: Option<VerificationBound>,
    ) -> Result<Self, FrontendError> {
        prepare_query(sql, schema, bound).map(Self)
    }

    #[must_use]
    pub fn bound(&self) -> VerificationBound {
        self.0.spec.max_bound
    }

    #[doc = "# Errors\nReturns a solver or witness diagnostic if the check cannot complete."]
    pub fn verify(self) -> Result<Vec<ReportedResult>, SolveError> {
        solve(self.0, &[])
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SolveError {
    #[error("solver error: {0}")]
    Solver(#[from] SolverError),
    #[error("cannot describe the violation: {0}")]
    Violation(#[from] ViolationError),
}

pub(crate) fn solve(
    prepared: PreparedQuery,
    parameters: &[Parameter],
) -> Result<Vec<ReportedResult>, SolveError> {
    let (plan, specs) = prepared.into_scoped_specs();
    let mut results = Vec::new();
    for spec in specs {
        let verified =
            sqlws_solver::verify_with_parameters(&plan, &spec, InputDomain::POSTGRES, parameters)?;
        for (claim, result) in spec.laws.iter().zip(verified) {
            results.push(report_result(&spec.catalog, claim, result)?);
        }
    }
    Ok(results)
}

fn report_result(
    catalog: &Catalog,
    claim: &Claim,
    result: ClaimResult,
) -> Result<ReportedResult, ViolationError> {
    let violation = match &result.outcome {
        Outcome::Proven { .. } => None,
        Outcome::Violated { witness, .. } => Some(violation(catalog, claim, witness)?),
    };
    Ok(ReportedResult { label: result.label, outcome: result.outcome, violation })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use sqlws_ir::{ClaimResult, Counterexample, Outcome, TableInstance, VerificationBound};

    use super::report_result;
    use crate::tests::{law_claims, witness};
    use crate::{ReportedResult, ViolationError};

    fn violated(probe: usize) -> Outcome {
        let counterexample = Counterexample {
            parameters: sqlws_ir::ParameterValues::new(),
            inputs: BTreeMap::new(),
            output: TableInstance::default(),
        };
        Outcome::Violated { counterexample, witness: witness(probe, Vec::new()) }
    }

    #[test]
    fn report_result_describes_violations_only() {
        let (catalog, claims) = law_claims("-- @law not_null(a)\nSELECT a FROM t");
        let [claim] = claims.as_slice() else { panic!("expected one law claim, got: {claims:?}") };
        let proven = Outcome::Proven { bound: VerificationBound::MIN, uses: Vec::new() };
        let cases = [
            (proven, Ok(None)),
            (violated(0), Ok(Some(String::from("a is NULL")))),
            (violated(1), Err(ViolationError::MissingProbe { probe: 1 })),
        ];
        for (outcome, expected) in cases {
            let label = claim.label.clone();
            let result = ClaimResult { label: label.clone(), outcome: outcome.clone() };
            let expected = expected.map(|violation| ReportedResult { label, outcome, violation });
            assert_eq!(report_result(&catalog, claim, result), expected);
        }
    }
}
