//! Solver backend for the SQL verifier: encodes `ir` values as Z3 constraints, runs
//! bounded model checking, and extracts counterexamples.
//!
//! This crate never sees SQL text or TOML; it consumes only `ir` values.

mod domain;
mod encode;
mod engine;
mod error;
mod extract;
mod relational;
mod scalar;
mod sym;
mod text_domain;
mod z3_ops;

#[cfg(test)]
mod test_support;

use sqlws_ir::{Claim, ClaimResult, RelationalExpression, VerificationBound, VerificationSpec};

use crate::engine::Engine;

pub use domain::{InputDomain, InputDomainError, MAX_BOUNDED_NUMERIC_PRECISION, NumericDomain};
pub use error::SolverError;

/// Checks every law claim of `spec` against `plan` with iterative deepening from bound `1` up to
/// `spec.max_bound`, over every database `PostgreSQL` can store ([`InputDomain::POSTGRES`]).
///
/// Returns one [`ClaimResult`] per law claim, in the order of `spec.laws`.
///
/// # Errors
/// Returns [`SolverError`] if `plan`, the catalog or a claim fails IR validation, encoding fails,
/// Z3 returns `Unknown`, or counterexample extraction fails.
pub fn verify(
    plan: &RelationalExpression,
    spec: &VerificationSpec,
) -> Result<Vec<ClaimResult>, SolverError> {
    verify_in_domain(plan, spec, InputDomain::POSTGRES)
}

/// Checks like [`verify`], but symbolic input cells only take values inside `domain`.
///
/// A law proven here holds only for databases whose input values lie in `domain`; with
/// [`InputDomain::POSTGRES`] this is exactly [`verify`].
///
/// # Errors
/// Returns [`SolverError`] if `plan`, the catalog or a claim fails IR validation, encoding fails,
/// Z3 returns `Unknown`, or counterexample extraction fails.
pub fn verify_in_domain(
    plan: &RelationalExpression,
    spec: &VerificationSpec,
    domain: InputDomain,
) -> Result<Vec<ClaimResult>, SolverError> {
    let output_schema = sqlws_ir::validate_plan(&spec.catalog, plan)?;
    sqlws_ir::validate_spec(spec)?;
    let engine = Engine::new(plan, &spec.catalog, &spec.axioms, output_schema, domain);
    let verify_law = |law: &Claim| {
        let outcome = engine.verify(law, spec.max_bound)?;
        Ok(ClaimResult { label: law.label.clone(), outcome })
    };
    spec.laws.iter().map(verify_law).collect()
}

/// Returns a deterministic SMT-LIB2 representation of the bounded verification constraints for
/// `(plan, spec, claim, bound)` over [`InputDomain::POSTGRES`].
///
/// # Errors
/// Returns [`SolverError`] if `plan`, `spec`'s catalog or axiom claims, or `claim` fails IR
/// validation, or encoding fails.
pub fn dump_smt2(
    plan: &RelationalExpression,
    spec: &VerificationSpec,
    claim: &Claim,
    bound: VerificationBound,
) -> Result<String, SolverError> {
    let output_schema = sqlws_ir::validate_plan(&spec.catalog, plan)?;
    sqlws_ir::validate_catalog(&spec.catalog)?;
    for checked in spec.axioms.iter().chain(std::iter::once(claim)) {
        sqlws_ir::validate_claim(&spec.catalog, checked)?;
    }
    let engine =
        Engine::new(plan, &spec.catalog, &spec.axioms, output_schema, InputDomain::POSTGRES);
    engine.dump_smt2(claim, bound)
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use sqlws_ir::{
        BinaryOp, CellValue, Claim, ClaimLabel, IrError, LawName, Message, Outcome, Piece, Probe,
        ScalarExpression, SqlType, UnaryOp, VerificationBound, VerificationSpec,
    };

    use crate::test_support::{bin, catalog, col, column_def, filter, scan, un};
    use crate::{SolverError, dump_smt2, verify};

    fn is_null(name: &str) -> ScalarExpression {
        un(UnaryOp::IsNull, col(name))
    }

    fn claim(text: &str, table: &str, predicate: ScalarExpression) -> Claim {
        let rows = filter(scan(table), predicate);
        let says = Message(vec![Piece::Text(text.to_owned())]);
        let label =
            ClaimLabel { law: LawName::new(text), text: text.to_owned(), part_of: None, on: None };
        Claim { label, probes: vec![Probe { rows, says }] }
    }

    fn spec(axioms: Vec<Claim>, laws: Vec<Claim>) -> VerificationSpec {
        let catalog = catalog([("t", vec![column_def("a", SqlType::Int, true)])]);
        let max_bound = VerificationBound::new(2).expect("2 is non-zero");
        VerificationSpec { catalog, axioms, laws, max_bound }
    }

    fn assert_unknown_table<T: Debug>(result: &Result<T, SolverError>) {
        let unknown = matches!(result, Err(SolverError::Ir(IrError::UnknownTable(_))));
        assert!(unknown, "unexpected result: {result:?}");
    }

    #[test]
    fn verify_returns_one_result_per_law_in_order() {
        let never = bin(BinaryOp::And, is_null("a"), un(UnaryOp::IsNotNull, col("a")));
        let laws = vec![
            claim("first", "t", is_null("a")),
            claim("second", "t", never),
            claim("third", "t", is_null("a")),
        ];
        let results = verify(&scan("t"), &spec(vec![], laws)).expect("verifies");
        let labels: Vec<&str> = results.iter().map(|result| result.label.text.as_str()).collect();
        assert_eq!(labels, ["first", "second", "third"]);
        let witness_cells = |outcome: &Outcome| match outcome {
            Outcome::Violated { witness, .. } => Some(witness.row.cells.clone()),
            Outcome::Proven { .. } => None,
        };
        let cells: Vec<_> = results.iter().map(|result| witness_cells(&result.outcome)).collect();
        assert_eq!(cells, [Some(vec![CellValue::Null]), None, Some(vec![CellValue::Null])]);
    }

    #[test]
    fn verify_checks_axioms_before_laws_and_dump_smt2_validates_the_claim() {
        let ghost = claim("ghost", "ghost", is_null("a"));
        let missing_column_law = claim("missing", "t", is_null("missing"));
        let axiom_first = spec(vec![ghost.clone()], vec![missing_column_law]);
        assert_unknown_table(&verify(&scan("t"), &axiom_first));
        let empty = spec(vec![], vec![]);
        assert_unknown_table(&dump_smt2(&scan("t"), &empty, &ghost, VerificationBound::MIN));
    }
}
