use std::iter;

use sqlws_ir::{
    Catalog, Claim, Outcome, OutputSchema, Probe, RelationalExpression, VerificationBound,
};
use z3::ast::{Bool, Int};
use z3::{Config, SatResult, Solver};

use crate::domain::{DecimalRefinement, InputDomain};
use crate::encode::{
    alloc_input_tables, decimal_refinement_constraints, output_magnitude_constraints,
    unconstrained_numeric_cells,
};
use crate::error::{Result, SolverError};
use crate::extract::{Extractor, ViolationReading};
use crate::relational::encode_rel;
use crate::sym::{SymInputs, SymTable, SymVal};
use crate::text_domain::TextDomain;
use crate::z3_ops::z3_or;

pub(crate) struct Engine<'a> {
    plan: &'a RelationalExpression,
    catalog: &'a Catalog,
    axioms: &'a [Claim],
    output_schema: OutputSchema,
    input_domain: InputDomain,
}

pub(crate) struct Encoded {
    pub(crate) inputs: SymInputs,
    pub(crate) output: SymTable,
    pub(crate) probes: Vec<SymTable>,
}

impl<'a> Engine<'a> {
    pub(crate) const fn new(
        plan: &'a RelationalExpression,
        catalog: &'a Catalog,
        axioms: &'a [Claim],
        output_schema: OutputSchema,
        input_domain: InputDomain,
    ) -> Self {
        Self { plan, catalog, axioms, output_schema, input_domain }
    }

    pub(crate) fn verify(&self, law: &Claim, max_bound: VerificationBound) -> Result<Outcome> {
        self.check_prerequisite(law, max_bound)?;
        self.verify_probes(&law.probes, max_bound)
    }

    fn check_prerequisite(&self, law: &Claim, bound: VerificationBound) -> Result<()> {
        let Some(check) = &law.prerequisite else { return Ok(()) };
        match self.verify_probes(&check.probes, bound)? {
            Outcome::Proven { .. } => Ok(()),
            Outcome::Violated { .. } => {
                Err(SolverError::Inconclusive { reason: check.reason.clone() })
            }
        }
    }

    fn verify_probes(&self, probes: &[Probe], max_bound: VerificationBound) -> Result<Outcome> {
        let text_domain = self.text_domain(probes, max_bound)?;
        for bound in 1..=max_bound.get() {
            let violation = self.solve(probes, bound, &text_domain, |solver, encoded| {
                self.find_violation(solver, encoded, &text_domain)
            })?;
            if let Some(outcome) = violation {
                return Ok(outcome);
            }
        }
        Ok(Outcome::Proven { bound: max_bound, uses: Vec::new() })
    }

    pub(crate) fn dump_smt2(&self, law: &Claim, bound: VerificationBound) -> Result<String> {
        self.check_prerequisite(law, bound)?;
        let text_domain = self.text_domain(&law.probes, bound)?;
        self.solve(&law.probes, bound.get(), &text_domain, |solver, _| Ok(solver.to_string()))
    }

    fn axiom_probes(&self) -> impl Iterator<Item = &'a Probe> {
        self.axioms.iter().flat_map(|axiom| &axiom.probes)
    }

    fn text_domain(&self, probes: &[Probe], bound: VerificationBound) -> Result<TextDomain> {
        let probe_plans = self.axiom_probes().chain(probes).map(|probe| &probe.rows);
        TextDomain::bounded(iter::once(self.plan).chain(probe_plans), self.catalog, bound)
    }

    fn solve<T: Send + Sync>(
        &self,
        probes: &[Probe],
        bound: usize,
        text_domain: &TextDomain,
        inspect: impl FnOnce(&Solver, &Encoded) -> Result<T> + Send + Sync,
    ) -> Result<T> {
        z3::with_z3_config(&Config::new(), || {
            let solver = Solver::new();
            let (inputs, schema_constraints) =
                alloc_input_tables(self.catalog, bound, self.input_domain);
            if let Some(highest) = text_domain.highest_rank() {
                constrain_text_ranks(&solver, &inputs, highest);
            }
            let output = encode_rel(self.plan, &inputs, text_domain)?;
            let axiom_terms = self.axiom_terms(&inputs, text_domain)?;
            let probes = encode_probes(probes, &inputs, text_domain)?;
            let present =
                probes.iter().flat_map(|table| &table.rows).map(|row| row.present.clone());
            let violation = z3_or(&present.collect::<Vec<_>>());
            for constraint in schema_constraints.iter().chain(&axiom_terms) {
                solver.assert(constraint);
            }
            solver.assert(&violation);
            inspect(&solver, &Encoded { inputs, output, probes })
        })
    }

    fn axiom_terms(&self, inputs: &SymInputs, text_domain: &TextDomain) -> Result<Vec<Bool>> {
        let tables = encode_probes(self.axiom_probes(), inputs, text_domain)?;
        Ok(tables.iter().flat_map(|table| &table.rows).map(|row| row.present.not()).collect())
    }

    /// Solves over the reals first; a model whose unconstrained `numeric` input cell, output cell
    /// or law probe cell holds a value `PostgreSQL` cannot store triggers a re-solve with those
    /// cells restricted to `PostgreSQL`'s decimals, so both verdicts stay exact.
    fn find_violation(
        &self,
        solver: &Solver,
        encoded: &Encoded,
        text_domain: &TextDomain,
    ) -> Result<Option<Outcome>> {
        let mut applied: Option<DecimalRefinement> = None;
        loop {
            let needed = match self.check_and_read(solver, encoded, text_domain)? {
                None => return Ok(None),
                Some(ViolationReading::Found { counterexample, witness }) => {
                    return Ok(Some(Outcome::Violated { counterexample, witness }));
                }
                Some(ViolationReading::NeedsRefinement(needed)) => needed,
            };
            if applied >= Some(needed) {
                return Err(SolverError::invariant(format!(
                    "model holds a numeric value PostgreSQL cannot store after {needed:?} refinement"
                )));
            }
            let constraints = self.refinement_constraints(encoded, needed)?;
            if constraints.is_empty() {
                return Err(SolverError::invariant(
                    "non-decimal value without unconstrained numeric inputs",
                ));
            }
            for constraint in constraints {
                solver.assert(&constraint);
            }
            applied = Some(needed);
        }
    }

    fn check_and_read(
        &self,
        solver: &Solver,
        encoded: &Encoded,
        text_domain: &TextDomain,
    ) -> Result<Option<ViolationReading>> {
        match solver.check() {
            SatResult::Unsat => Ok(None),
            SatResult::Sat => {
                let model = solver.get_model().ok_or(SolverError::ModelMissing)?;
                let extractor = Extractor::new(&model, text_domain);
                extractor.violation(self.catalog, &self.output_schema, encoded).map(Some)
            }
            SatResult::Unknown => {
                let reason = solver.get_reason_unknown().unwrap_or_else(|| "unspecified".into());
                Err(SolverError::SolverUnknown { reason })
            }
        }
    }

    fn refinement_constraints(
        &self,
        encoded: &Encoded,
        needed: DecimalRefinement,
    ) -> Result<Vec<Bool>> {
        let cells = unconstrained_numeric_cells(self.catalog, &encoded.inputs, self.input_domain)?;
        let mut constraints = decimal_refinement_constraints(&cells, needed);
        if needed >= DecimalRefinement::ScaleAndMagnitude {
            for table in iter::once(&encoded.output).chain(&encoded.probes) {
                constraints.extend(output_magnitude_constraints(table)?);
            }
        }
        Ok(constraints)
    }
}

fn constrain_text_ranks(solver: &Solver, inputs: &SymInputs, highest: i64) {
    let first = Int::from_i64(0);
    let last = Int::from_i64(highest);
    for value in inputs.values().flat_map(|table| &table.rows).flat_map(|row| &row.vals) {
        if let SymVal::Text(text) = value {
            solver.assert(text.val.ge(&first));
            solver.assert(text.val.le(&last));
        }
    }
}

fn encode_probes<'p>(
    probes: impl IntoIterator<Item = &'p Probe>,
    inputs: &SymInputs,
    text_domain: &TextDomain,
) -> Result<Vec<SymTable>> {
    probes.into_iter().map(|probe| encode_rel(&probe.rows, inputs, text_domain)).collect()
}

#[cfg(test)]
mod tests;
