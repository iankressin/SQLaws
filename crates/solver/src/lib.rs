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

use sqlws_ir::{
    Claim, ClaimResult, Parameter, RelationalExpression, VerificationBound, VerificationSpec,
};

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
    verify_with_parameters(plan, spec, domain, &[])
}

#[doc = "Checks every law and assigns every symbolic input in counterexamples, including parameters from unused CTEs.\n\n# Errors\nReturns a verification error or rejects conflicting parameter declarations."]
pub fn verify_with_parameters(
    plan: &RelationalExpression,
    spec: &VerificationSpec,
    domain: InputDomain,
    parameters: &[Parameter],
) -> Result<Vec<ClaimResult>, SolverError> {
    let output_schema = sqlws_ir::validate_plan(&spec.catalog, plan)?;
    sqlws_ir::validate_spec(spec)?;
    let engine = Engine::new(plan, &spec.catalog, &spec.axioms, output_schema, domain);
    let verify_law = |law: &Claim| {
        let outcome = engine.verify(law, spec.max_bound, parameters)?;
        Ok(ClaimResult { label: law.label.clone(), outcome })
    };
    spec.laws.iter().map(verify_law).collect()
}

/// Whether any database within `spec.max_bound` rows per table that satisfies the catalog and the
/// axioms of `spec` makes `plan` return a row. Reads no law.
///
/// # Errors
/// Returns [`SolverError`] if `plan`, the catalog or an axiom fails IR validation, encoding fails,
/// or the search ends without a clear answer.
pub fn returns_row(
    plan: &RelationalExpression,
    spec: &VerificationSpec,
    domain: InputDomain,
    parameters: &[Parameter],
) -> Result<bool, SolverError> {
    let output_schema = sqlws_ir::validate_plan(&spec.catalog, plan)?;
    sqlws_ir::validate_assumptions(spec)?;
    let engine = Engine::new(plan, &spec.catalog, &spec.axioms, output_schema, domain);
    engine.returns_row(spec.max_bound, parameters)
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
    sqlws_ir::validate_assumptions(spec)?;
    sqlws_ir::validate_claim(&spec.catalog, claim)?;
    let engine =
        Engine::new(plan, &spec.catalog, &spec.axioms, output_schema, InputDomain::POSTGRES);
    engine.dump_smt2(claim, bound)
}

#[cfg(test)]
mod tests;
