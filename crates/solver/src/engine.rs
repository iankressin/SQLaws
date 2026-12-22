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
use crate::scalar::ScalarCx;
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
    /// Limits the calendar to a few months, when the query reads any.
    pub(crate) recent_times: Vec<Bool>,
}

type ParameterDomain = BTreeMap<NonZeroUsize, Parameter>;

struct Domains<'p> {
    text: TextDomain,
    parameters: &'p ParameterDomain,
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
        let parameters = self.parameters(law, inputs)?;
        self.check_prerequisite(law, max_bound, &parameters)?;
        self.verify_probes(&law.probes, max_bound, &parameters)
    }

    fn check_prerequisite(
        &self,
        law: &Claim,
        bound: VerificationBound,
        parameters: &ParameterDomain,
    ) -> Result<()> {
        let Some(check) = &law.prerequisite else { return Ok(()) };
        match self.verify_probes(&check.probes, bound, parameters)? {
            Outcome::Proven { .. } => Ok(()),
            Outcome::Violated { .. } => {
                Err(SolverError::Inconclusive { reason: check.reason.clone() })
            }
        }
    }

    fn verify_probes(
        &self,
        probes: &[Probe],
        max_bound: VerificationBound,
        parameters: &ParameterDomain,
    ) -> Result<Outcome> {
        let domains = self.domains(probes, max_bound, parameters)?;
        for bound in 1..=max_bound.get() {
            let violation = self.solve(probes, bound, &domains, |solver, encoded| {
                self.find_violation(solver, encoded, &domains.text)
            })?;
            if let Some(outcome) = violation {
                return Ok(outcome);
            }
        }
        Ok(Outcome::Proven { bound: max_bound, uses: Vec::new() })
    }

    pub(crate) fn dump_smt2(&self, law: &Claim, bound: VerificationBound) -> Result<String> {
        let parameters = self.parameters(law, &[])?;
        self.check_prerequisite(law, bound, &parameters)?;
        let domains = self.domains(&law.probes, bound, &parameters)?;
        self.solve(&law.probes, bound.get(), &domains, |solver, _| Ok(solver.to_string()))
    }

    fn axiom_probes(&self) -> impl Iterator<Item = &'a Probe> {
        self.axioms.iter().flat_map(|axiom| &axiom.probes)
    }

    fn parameters(&self, law: &Claim, inputs: &[Parameter]) -> Result<ParameterDomain> {
        let probe_plans = self.axiom_probes().chain(law.all_probes()).map(|probe| &probe.rows);
        let mut parameters = collect_parameters(iter::once(self.plan).chain(probe_plans))?;
        for &input in inputs {
            if input.ty == SqlType::Opaque {
                return Err(IrError::OpaqueParameter(input.position).into());
            }
            if parameters.insert(input.position, input).is_some_and(|old| old != input) {
                return Err(IrError::ConflictingParameter(input.position).into());
            }
        }
        Ok(parameters)
    }

    fn domains<'p>(
        &self,
        probes: &[Probe],
        bound: VerificationBound,
        parameters: &'p ParameterDomain,
    ) -> Result<Domains<'p>> {
        let probe_plans = self.axiom_probes().chain(probes).map(|probe| &probe.rows);
        let plans = iter::once(self.plan).chain(probe_plans);
        let text = TextDomain::bounded(plans, self.catalog, bound)?;
        Ok(Domains { text, parameters })
    }

    fn solve<T: Send + Sync>(
        &self,
        probes: &[Probe],
        bound: usize,
        domains: &Domains<'_>,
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
            let cx = ScalarCx::new(text_domain);
            let output = encode_rel(self.plan, &inputs, &cx)?;
            let axiom_terms = self.axiom_terms(&inputs, &cx)?;
            let probes = encode_probes(probes, &inputs, &cx)?;
            let present =
                probes.iter().flat_map(|table| &table.rows).map(|row| row.present.clone());
            let violation = z3_or(&present.collect::<Vec<_>>());
            let recent_times = cx.times.recent();
            let time_facts = cx.times.into_facts();
            for constraint in schema_constraints.iter().chain(&axiom_terms).chain(&time_facts) {
                solver.assert(constraint);
            }
            solver.assert(&violation);
            inspect(&solver, &Encoded { inputs, parameters, output, probes, recent_times })
        })
    }

    fn axiom_terms(&self, inputs: &SymInputs, cx: &ScalarCx<'_>) -> Result<Vec<Bool>> {
        let tables = encode_probes(self.axiom_probes(), inputs, cx)?;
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
        let recent = check_recent(solver, &encoded.recent_times);
        let (result, solver) = match &recent {
            Some((result, limited)) => (*result, limited),
            None => (solver.check(), solver),
        };
        match result {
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

/// Searches the times within `limits`, because Z3 is slow to search every year for a counterexample.
/// A counterexample there is one everywhere, and so is a proof that does not use the limits.
fn check_recent(solver: &Solver, limits: &[Bool]) -> Option<(SatResult, Solver)> {
    if limits.is_empty() {
        return None;
    }
    let limited = Solver::new();
    for constraint in solver.get_assertions() {
        limited.assert(&constraint);
    }
    let uses_limit = Bool::new_const("recent_times");
    for limit in limits {
        limited.assert(uses_limit.implies(limit));
    }
    let result = limited.check_assumptions(&[uses_limit]);
    let is_final = match result {
        SatResult::Sat => true,
        SatResult::Unsat => limited.get_unsat_core().is_empty(),
        SatResult::Unknown => false,
    };
    is_final.then_some((result, limited))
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
    cx: &ScalarCx<'_>,
) -> Result<Vec<SymTable>> {
    probes.into_iter().map(|probe| encode_rel(&probe.rows, inputs, cx)).collect()
}

#[cfg(test)]
mod tests;
