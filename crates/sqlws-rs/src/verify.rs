use sqlws_frontend::{
    Evidence, FailsOn, FrontendError, IntegerInputs, NumericInputs, PreparedQuery, SchemaSpec,
    ValueRequirements, accepts_operands, evidence_for, fails_on, prepare_query,
    prepare_query_with_loader,
};
use sqlws_ir::{
    Catalog, Claim, ClaimResult, OperandEvidence, Outcome, OutputSchema, Parameter,
    RelationalExpression, ReportOutcome, ReportViolation, TableInstance, VerificationBound,
    VerificationSpec,
};
use sqlws_solver::{InputDomain, InputDomainError, SolverError};

use crate::violation::{ViolationError, violation};
use crate::{Note, ReportedResult};

#[derive(Debug)]
pub struct AnnotatedQuery {
    prepared: PreparedQuery,
    requirements: ValueRequirements,
}

impl AnnotatedQuery {
    fn new(prepared: PreparedQuery, schema: &SchemaSpec) -> Self {
        Self { prepared, requirements: schema.dialect().value_requirements() }
    }

    #[doc = "Bind the laws declared in an annotated statement before solving it.\n\nLaws that name a reference query need [`Self::prepare_with_loader`].\n\n# Errors\nReturns a diagnostic for invalid SQL, directives or law bindings."]
    pub fn prepare(
        sql: &str,
        schema: &SchemaSpec,
        bound: Option<VerificationBound>,
    ) -> Result<Self, FrontendError> {
        Ok(Self::new(prepare_query(sql, schema, bound)?, schema))
    }

    #[doc = "Bind the declared laws, calling `load` with the name of each reference query to get its SQL.\n\n# Errors\nReturns a diagnostic for invalid SQL, directives, law bindings or references."]
    pub fn prepare_with_loader(
        sql: &str,
        schema: &SchemaSpec,
        bound: Option<VerificationBound>,
        load: impl FnMut(&str) -> std::io::Result<String>,
    ) -> Result<Self, FrontendError> {
        Ok(Self::new(prepare_query_with_loader(sql, schema, bound, load)?, schema))
    }

    #[must_use]
    pub fn bound(&self) -> VerificationBound {
        self.prepared.spec.max_bound
    }

    #[doc = "# Errors\nReturns an input domain, solver or witness diagnostic if the check cannot complete."]
    pub fn verify(self) -> Result<Vec<ReportedResult>, SolveError> {
        solve(self.prepared, self.requirements, &[])
    }

    #[doc = "Checks like [`Self::verify`], then looks for a reason why the laws had little to test.\n\nThe notes never change a result. A search that ends without a clear answer adds none.\n\n# Errors\nReturns the same diagnostics as [`Self::verify`]."]
    pub fn verify_with_notes(self) -> Result<(Vec<ReportedResult>, Vec<Note>), SolveError> {
        let Self { prepared, requirements } = self;
        let domain = input_domain(requirements)?;
        let (plan, spec) = (prepared.plan.clone(), prepared.query_spec());
        let results = solve(prepared, requirements, &[])?;
        let notes = notes(&plan, &spec, domain, &results);
        Ok((results, notes))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SolveError {
    #[error("unsupported input domain: {0}")]
    InputDomain(#[from] InputDomainError),
    #[error("solver error: {0}")]
    Solver(#[from] SolverError),
    #[error("cannot describe the violation: {0}")]
    Violation(#[from] ViolationError),
}

fn input_domain(requirements: ValueRequirements) -> Result<InputDomain, InputDomainError> {
    let mut domain = InputDomain::default();
    if let IntegerInputs::Bounded { min, max } = requirements.integers {
        domain = domain.with_integer_range(min, max)?;
    }
    if let NumericInputs::FiniteDecimal { max_precision } = requirements.numeric {
        domain = domain.with_bounded_numeric(max_precision, 0)?;
    }
    Ok(domain)
}

pub(crate) fn solve(
    mut prepared: PreparedQuery,
    requirements: ValueRequirements,
    parameters: &[Parameter],
) -> Result<Vec<ReportedResult>, SolveError> {
    let domain = input_domain(requirements)?;
    let output_schema = std::mem::take(&mut prepared.output_schema);
    let (plan, specs) = prepared.into_scoped_specs();
    let mut results = Vec::new();
    for spec in specs {
        let verified = sqlws_solver::verify_with_parameters(&plan, &spec, domain, parameters)?;
        for (claim, result) in spec.laws.iter().zip(verified) {
            results.push(report_result(&spec.catalog, claim, result, &output_schema)?);
        }
    }
    Ok(results)
}

fn notes(
    plan: &RelationalExpression,
    spec: &VerificationSpec,
    domain: InputDomain,
    results: &[ReportedResult],
) -> Vec<Note> {
    let max_rows = plan.max_rows();
    let mut notes = Vec::new();
    if never_returns_rows(plan, spec, domain, results) {
        notes.push(Note::never_returns_rows(spec.max_bound, max_rows));
    }
    if max_rows == Some(1) {
        let labels = results.iter().map(|result| &result.label);
        let pairs = labels.filter(|label| fails_on(label).ok() == Some(FailsOn::RowPairs));
        notes.extend(pairs.map(Note::at_most_one_row));
    }
    notes
}

fn never_returns_rows(
    plan: &RelationalExpression,
    spec: &VerificationSpec,
    domain: InputDomain,
    results: &[ReportedResult],
) -> bool {
    let reads_rows =
        |result: &ReportedResult| evidence_for(&result.label).ok() != Some(Evidence::Schema);
    if !results.iter().any(reads_rows) || results.iter().any(shows_a_row) {
        return false;
    }
    plan.max_rows() == Some(0) || sqlws_solver::returns_row(plan, spec, domain, &[]) == Ok(false)
}

fn shows_a_row(result: &ReportedResult) -> bool {
    matches!(&result.outcome, ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. })
        if !counterexample.output.rows.is_empty())
}

fn report_result(
    catalog: &Catalog,
    claim: &Claim,
    result: ClaimResult,
    output: &OutputSchema,
) -> Result<ReportedResult, ViolationError> {
    let (outcome, violation) = match result.outcome {
        Outcome::Proven { bound, uses } => (ReportOutcome::Proven { bound, uses }, None),
        Outcome::Violated { mut counterexample, witness } => {
            let (reason, columns) = violation(catalog, claim, &witness)?;
            let format = evidence_for(&claim.label)
                .map_err(|source| ViolationError::UnknownEvidence(source.to_string()))?;
            let evidence = match format {
                Evidence::Schema => ReportViolation::Schema { schema: output.clone() },
                Evidence::Operands { key, .. } => {
                    let operands = TableInstance {
                        columns: columns.into_iter().map(|column| column.name).collect(),
                        rows: vec![witness.row.clone()],
                    };
                    if !accepts_operands(&claim.label.law, &operands.columns, &witness.row) {
                        return Err(ViolationError::InvalidOperands);
                    }
                    let data = OperandEvidence {
                        inputs: counterexample.inputs,
                        parameters: counterexample.parameters,
                        operands,
                    };
                    ReportViolation::Operands { key: key.to_owned(), data, witness }
                }
                Evidence::Rows => {
                    counterexample.output.columns =
                        output.columns.iter().map(|column| column.name.clone()).collect();
                    ReportViolation::Rows { counterexample, witness }
                }
            };
            (ReportOutcome::Violated(evidence), Some(reason))
        }
    };
    Ok(ReportedResult { label: result.label, outcome, violation })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::num::NonZeroUsize;

    use sqlws_frontend::{
        NumericInputs, SchemaSpec, ValueRequirements, parse_schema_toml, prepare_query_with_loader,
    };
    use sqlws_ir::{
        CellValue, ClaimResult, ColumnName, Counterexample, Outcome, OutputSchema, ParameterValues,
        ReportOutcome, ReportViolation, Row, SqlType, TableInstance, TableName, VerificationBound,
    };
    use sqlws_solver::InputDomainError;

    use super::{AnnotatedQuery, SolveError, report_result, solve};
    use crate::tests::{law_claims, witness};
    use crate::{ReportedResult, ViolationError};

    const SCHEMA: &str = r#"
[[tables]]
name = "t"
columns = [{ name = "a", type = "int", nullable = true }]
"#;
    const SAME_AS_PRIOR: &str = "-- @law same_as(\"prior.sql\")\nSELECT a FROM t";

    fn schema() -> SchemaSpec {
        parse_schema_toml(SCHEMA).unwrap()
    }

    fn violated(probe: usize) -> Outcome {
        let counterexample = Counterexample {
            parameters: ParameterValues::new(),
            inputs: BTreeMap::new(),
            output: TableInstance::default(),
        };
        Outcome::Violated { counterexample, witness: witness(probe, Vec::new()) }
    }

    fn reported_violation(law: &str, query: &str) -> ReportViolation {
        let sql = format!("-- @law {law}\n{query}");
        let bound = Some(VerificationBound::MIN);
        let results = AnnotatedQuery::prepare(&sql, &schema(), bound).unwrap().verify().unwrap();
        let [result] = results.as_slice() else { panic!("expected one result: {results:?}") };
        assert!(result.violation.is_some(), "{result:?}");
        let ReportOutcome::Violated(evidence) = &result.outcome else {
            panic!("expected a violation of {law}, got: {result:?}")
        };
        evidence.clone()
    }

    #[test]
    fn prepare_with_loader_checks_against_the_sql_the_caller_supplies() {
        let (schema, bound) = (schema(), VerificationBound::MIN);
        let cases = [("SELECT a FROM t", true), ("SELECT a FROM t WHERE a IS NOT NULL", false)];
        for (reference, same) in cases {
            let mut names = Vec::new();
            let load = |name: &str| {
                names.push(name.to_owned());
                Ok(reference.to_owned())
            };
            let prepared =
                AnnotatedQuery::prepare_with_loader(SAME_AS_PRIOR, &schema, Some(bound), load);
            let prepared = prepared.unwrap();
            assert_eq!(names, ["prior.sql"]);
            assert_eq!(prepared.bound(), bound);
            let results = prepared.verify().unwrap();
            let [result] = results.as_slice() else { panic!("expected one result: {results:?}") };
            let proven = matches!(result.outcome, ReportOutcome::Proven { .. });
            assert_eq!(proven, same, "{reference}: {result:?}");
        }
    }

    #[test]
    fn one_numeric_domain_applies_to_the_query_and_reference_scopes() {
        let schema = parse_schema_toml(
            r#"tables = [
                { name = "offers", columns = [{ name = "price", type = "numeric(1,1)" }] },
                { name = "prior", columns = [{ name = "price", type = "numeric(1,1)" }] },
            ]"#,
        )
        .unwrap();
        let sql = "-- @law finite(price)\n-- @law same_as(\"prior.sql\")\n\
                   SELECT price FROM offers WHERE price > 1";
        let load = |_: &str| Ok("SELECT price FROM prior WHERE price > 1".to_owned());
        let bound = VerificationBound::MIN;
        let prepared = prepare_query_with_loader(sql, &schema, Some(bound), load).unwrap();
        let check = |requirements| solve(prepared.clone(), requirements, &[]);
        let decimal = |max_precision| ValueRequirements {
            numeric: NumericInputs::FiniteDecimal { max_precision },
            ..ValueRequirements::default()
        };
        let unrestricted = check(ValueRequirements::default()).unwrap();
        assert_eq!(unrestricted.len(), 2);
        assert!(unrestricted.iter().all(|r| matches!(r.outcome, ReportOutcome::Violated(_))));
        for max_precision in [1, 38] {
            let results = check(decimal(max_precision)).unwrap();
            assert_eq!(results.len(), 2);
            for result in results {
                assert_eq!(result.outcome, ReportOutcome::Proven { bound, uses: Vec::new() });
            }
        }
        for max_precision in [0, 39] {
            let error = check(decimal(max_precision)).unwrap_err();
            let SolveError::InputDomain(source) = error else { panic!("{error:?}") };
            assert_eq!(source, InputDomainError::NumericPrecisionOutOfRange { max_precision });
        }
    }

    #[test]
    fn references_fail_without_a_loader_and_forward_its_errors() {
        let denied = |_: &str| Err(io::Error::other("access denied"));
        let loaded = AnnotatedQuery::prepare_with_loader(SAME_AS_PRIOR, &schema(), None, denied);
        let plain = AnnotatedQuery::prepare(SAME_AS_PRIOR, &schema(), None);
        for (prepared, reason) in [(loaded, "access denied"), (plain, "no reference loader")] {
            let error = prepared.unwrap_err().to_string();
            assert!(error.contains("prior.sql") && error.contains(reason), "{error}");
        }
    }

    #[test]
    fn verify_reports_the_evidence_each_law_declares() {
        let rows = reported_violation("not_null(item)", "SELECT a AS item FROM t");
        let ReportViolation::Rows { counterexample, .. } = rows else {
            panic!("expected rows, got: {rows:?}")
        };
        assert_eq!(counterexample.output.columns, [ColumnName::new("item")]);
        assert_eq!(counterexample.output.rows, [Row { cells: vec![CellValue::Null] }]);

        let columns = reported_violation("returns(item text)", "SELECT a AS item FROM t");
        let ReportViolation::Schema { schema } = columns else {
            panic!("expected a schema, got: {columns:?}")
        };
        let found: Vec<_> = schema.columns.iter().map(|c| (c.name.as_str(), c.ty.sql)).collect();
        assert_eq!(found, [("item", SqlType::Int)]);

        let division = reported_violation("safe_division()", "SELECT 1 / a AS item FROM t");
        let ReportViolation::Operands { key, data, witness } = division else {
            panic!("expected operands, got: {division:?}")
        };
        assert_eq!(key, "division");
        assert_eq!(data.operands.rows, [Row { cells: vec![CellValue::Int(1), CellValue::Int(0)] }]);
        assert_eq!(data.operands.rows, [witness.row]);
        assert_eq!(data.inputs[&TableName::public("t")].rows.len(), 1);
    }

    #[test]
    fn operand_evidence_keeps_exact_parameters_and_rejects_harmless_operands() {
        let (catalog, claims) = law_claims("-- @law safe_division()\nSELECT 1 / a AS q FROM t");
        let [claim] = claims.as_slice() else { panic!("expected one law claim, got: {claims:?}") };
        let parameters = ParameterValues::from([(NonZeroUsize::MIN, CellValue::Int(i128::MAX))]);
        let report = |denominator| {
            let counterexample = Counterexample {
                parameters: parameters.clone(),
                inputs: BTreeMap::new(),
                output: TableInstance::default(),
            };
            let witness = witness(0, vec![CellValue::Int(1), CellValue::Int(denominator)]);
            let outcome = Outcome::Violated { counterexample, witness };
            let result = ClaimResult { label: claim.label.clone(), outcome };
            report_result(&catalog, claim, result, &OutputSchema::default())
        };
        let outcome = report(0).unwrap().outcome;
        let ReportOutcome::Violated(ReportViolation::Operands { data, .. }) = outcome else {
            panic!("expected operands, got: {outcome:?}")
        };
        assert_eq!(data.parameters, parameters);
        assert_eq!(report(1), Err(ViolationError::InvalidOperands));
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
            let outcome = match outcome {
                Outcome::Proven { bound, uses } => ReportOutcome::Proven { bound, uses },
                Outcome::Violated { counterexample, witness } => {
                    ReportOutcome::Violated(ReportViolation::Rows { counterexample, witness })
                }
            };
            let expected = expected.map(|violation| ReportedResult { label, outcome, violation });
            assert_eq!(report_result(&catalog, claim, result, &OutputSchema::default()), expected);
        }
    }
}
