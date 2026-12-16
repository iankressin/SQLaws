use std::collections::BTreeMap;
use std::iter;
use std::num::NonZeroUsize;

use sqlws_ir::{
    Catalog, Claim, IrError, Outcome, OutputSchema, Parameter, Probe, RelationalExpression,
    SqlType, VerificationBound, collect_parameters,
};
use z3::ast::{Bool, Int};
use z3::{Config, SatResult, Solver};

use crate::domain::{DecimalRefinement, InputDomain};
use crate::encode::{
    alloc_input_tables, decimal_refinement_constraints, output_magnitude_constraints,
    parameter_constraints, parameter_prefix, parameter_value, unconstrained_numeric_cells,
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
    pub(crate) parameters: BTreeMap<NonZeroUsize, SymVal>,
    pub(crate) output: SymTable,
    pub(crate) probes: Vec<SymTable>,
}

struct Domains {
    text: TextDomain,
    parameters: BTreeMap<NonZeroUsize, Parameter>,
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

    pub(crate) fn verify(
        &self,
        law: &Claim,
        max_bound: VerificationBound,
        inputs: &[Parameter],
    ) -> Result<Outcome> {
        let domains = self.domains(law, max_bound, inputs)?;
        for bound in 1..=max_bound.get() {
            let violation = self.solve(law, bound, &domains, |solver, encoded| {
                self.find_violation(solver, encoded, &domains.text)
            })?;
            if let Some(outcome) = violation {
                return Ok(outcome);
            }
        }
        Ok(Outcome::Proven { bound: max_bound, uses: Vec::new() })
    }

    pub(crate) fn dump_smt2(&self, law: &Claim, bound: VerificationBound) -> Result<String> {
        let domains = self.domains(law, bound, &[])?;
        self.solve(law, bound.get(), &domains, |solver, _| Ok(solver.to_string()))
    }

    fn axiom_probes(&self) -> impl Iterator<Item = &'a Probe> {
        self.axioms.iter().flat_map(|axiom| &axiom.probes)
    }

    fn domains(
        &self,
        law: &Claim,
        bound: VerificationBound,
        inputs: &[Parameter],
    ) -> Result<Domains> {
        let probe_plans = self.axiom_probes().chain(&law.probes).map(|probe| &probe.rows);
        let plans: Vec<_> = iter::once(self.plan).chain(probe_plans).collect();
        let mut parameters = collect_parameters(plans.iter().copied())?;
        for &input in inputs {
            if input.ty == SqlType::Opaque {
                return Err(IrError::OpaqueParameter(input.position).into());
            }
            if parameters.insert(input.position, input).is_some_and(|old| old != input) {
                return Err(IrError::ConflictingParameter(input.position).into());
            }
        }
        let text = TextDomain::bounded(plans, self.catalog, bound)?;
        Ok(Domains { text, parameters })
    }

    fn solve<T: Send + Sync>(
        &self,
        law: &Claim,
        bound: usize,
        domains: &Domains,
        inspect: impl FnOnce(&Solver, &Encoded) -> Result<T> + Send + Sync,
    ) -> Result<T> {
        z3::with_z3_config(&Config::new(), || {
            let solver = Solver::new();
            let text_domain = &domains.text;
            let (inputs, mut schema_constraints) =
                alloc_input_tables(self.catalog, bound, self.input_domain);
            let mut parameters = BTreeMap::new();
            for &parameter in domains.parameters.values() {
                let value = parameter_value(parameter);
                schema_constraints.extend(parameter_constraints(
                    parameter,
                    &value,
                    self.input_domain,
                ));
                parameters.insert(parameter.position, value);
            }
            if let Some(highest) = text_domain.highest_rank() {
                let cells = inputs.values().flat_map(|table| &table.rows).flat_map(|row| &row.vals);
                constrain_text_ranks(&solver, cells.chain(parameters.values()), highest);
            }
            let output = encode_rel(self.plan, &inputs, text_domain)?;
            let axiom_terms = self.axiom_terms(&inputs, text_domain)?;
            let probes = encode_probes(&law.probes, &inputs, text_domain)?;
            let present =
                probes.iter().flat_map(|table| &table.rows).map(|row| row.present.clone());
            let violation = z3_or(&present.collect::<Vec<_>>());
            for constraint in schema_constraints.iter().chain(&axiom_terms) {
                solver.assert(constraint);
            }
            solver.assert(&violation);
            inspect(&solver, &Encoded { inputs, parameters, output, probes })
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
        let mut cells =
            unconstrained_numeric_cells(self.catalog, &encoded.inputs, self.input_domain)?;
        for (&position, value) in &encoded.parameters {
            if let SymVal::Numeric(number) = value {
                cells.push((parameter_prefix(position), &number.val));
            }
        }
        let mut constraints = decimal_refinement_constraints(&cells, needed);
        if needed >= DecimalRefinement::ScaleAndMagnitude {
            for table in iter::once(&encoded.output).chain(&encoded.probes) {
                constraints.extend(output_magnitude_constraints(table)?);
            }
        }
        Ok(constraints)
    }
}

fn constrain_text_ranks<'a>(
    solver: &Solver,
    values: impl Iterator<Item = &'a SymVal>,
    highest: i64,
) {
    let first = Int::from_i64(0);
    let last = Int::from_i64(highest);
    for value in values {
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
