use std::collections::BTreeMap;
use std::iter;
use std::num::NonZeroUsize;

use sqlws_ir::{
    BinaryOp, Catalog, Claim, Decimal, IrError, Outcome, OutputSchema, Parameter, Prerequisite,
    Probe, RelationalExpression, ScalarExpression, SqlType, VerificationBound, collect_parameters,
};
use z3::ast::{Bool, Int};
use z3::{Config, Model, SatResult, Solver};

use crate::domain::{DecimalRefinement, InputDomain};
use crate::encode::{
    alloc_input_tables, decimal_refinement_constraints, output_magnitude_constraints,
    parameter_constraints, parameter_prefix, parameter_value, unconstrained_numeric_cells,
};
use crate::error::{Result, SolverError};
use crate::extract::{Extractor, ViolationReading};
use crate::relational::encode_rel;
use crate::scalar::{Divisors, ScalarDomain};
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

type ParameterDomain = BTreeMap<NonZeroUsize, Parameter>;

struct Domains<'p> {
    text: TextDomain,
    parameters: &'p ParameterDomain,
}

/// Rows that no result may have, and rows on which the statement raises before it has a result.
#[derive(Clone, Copy)]
struct Search<'p> {
    probes: &'p [Probe],
    raising: &'p [RelationalExpression],
}

impl<'p> Search<'p> {
    fn plans(self) -> impl Iterator<Item = &'p RelationalExpression> {
        self.probes.iter().map(|probe| &probe.rows).chain(self.raising)
    }
}

/// A search among inputs of at most `bound` rows for each table.
#[derive(Clone, Copy)]
struct Case<'p> {
    search: Search<'p>,
    bound: usize,
    domains: &'p Domains<'p>,
}

const UNDECIDED: &str = "a violation needs a quotient that sqlws could not find, or inputs on \
                         which a division by zero stops the statement. Guard the divisor with \
                         NULLIF";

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
        let raising = raising(law);
        self.require(law.prerequisite.as_ref(), raising, max_bound, &parameters)?;
        let search = Search { probes: &law.probes, raising };
        let outcome = self.search(search, max_bound, &parameters)?;
        if let Outcome::Proven { .. } = outcome {
            let unfinished = law.errors.as_ref().and_then(|errors| errors.unfinished.as_ref());
            self.require(unfinished, &[], max_bound, &parameters)?;
        }
        Ok(outcome)
    }

    fn require(
        &self,
        check: Option<&Prerequisite>,
        raising: &[RelationalExpression],
        bound: VerificationBound,
        parameters: &ParameterDomain,
    ) -> Result<()> {
        let Some(check) = check else { return Ok(()) };
        match self.search(Search { probes: &check.probes, raising }, bound, parameters)? {
            Outcome::Proven { .. } => Ok(()),
            Outcome::Violated { .. } => {
                Err(SolverError::Inconclusive { reason: check.reason.clone() })
            }
        }
    }

    /// With a division, each bound first asks whether any quotient allows a violation. Only then
    /// does it look for one that `PostgreSQL` returns.
    fn search(
        &self,
        search: Search<'_>,
        max_bound: VerificationBound,
        parameters: &ParameterDomain,
    ) -> Result<Outcome> {
        let domains = self.domains(search, max_bound, parameters)?;
        let divides = self.divides(search);
        let mut undecided = false;
        for bound in 1..=max_bound.get() {
            let case = Case { search, bound, domains: &domains };
            let listed = if divides { self.possible_divisors(case)? } else { Some(Vec::new()) };
            let Some(listed) = listed else { continue };
            let violation = self.solve(case, &Divisors::Listed(listed), |solver, encoded, _| {
                self.find_violation(solver, encoded, &domains.text)
            })?;
            if let Some(outcome) = violation {
                return Ok(outcome);
            }
            undecided |= divides;
        }
        if undecided {
            return Err(SolverError::Inconclusive { reason: UNDECIDED.to_owned() });
        }
        Ok(Outcome::Proven { bound: max_bound, uses: Vec::new() })
    }

    fn divides(&self, search: Search<'_>) -> bool {
        let mut plans = iter::once(self.plan).chain(search.plans());
        !search.raising.is_empty() || plans.any(divides)
    }

    pub(crate) fn dump_smt2(&self, law: &Claim, bound: VerificationBound) -> Result<String> {
        let parameters = self.parameters(law, &[])?;
        let raising = raising(law);
        self.require(law.prerequisite.as_ref(), raising, bound, &parameters)?;
        let search = Search { probes: &law.probes, raising };
        let domains = self.domains(search, bound, &parameters)?;
        let case = Case { search, bound: bound.get(), domains: &domains };
        self.solve(case, &Divisors::Any, |solver, _, _| Ok(solver.to_string()))
    }

    fn axiom_probes(&self) -> impl Iterator<Item = &'a Probe> {
        self.axioms.iter().flat_map(|axiom| &axiom.probes)
    }

    fn parameters(&self, law: &Claim, inputs: &[Parameter]) -> Result<ParameterDomain> {
        let axiom_plans = self.axiom_probes().map(|probe| &probe.rows);
        let plans = iter::once(self.plan).chain(axiom_plans).chain(law.plans());
        let mut parameters = collect_parameters(plans)?;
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
        search: Search<'_>,
        bound: VerificationBound,
        parameters: &'p ParameterDomain,
    ) -> Result<Domains<'p>> {
        let axiom_plans = self.axiom_probes().map(|probe| &probe.rows);
        let plans = iter::once(self.plan).chain(axiom_plans).chain(search.plans());
        let text = TextDomain::bounded(plans, self.catalog, bound)?;
        Ok(Domains { text, parameters })
    }

    fn solve<T: Send + Sync>(
        &self,
        case: Case<'_>,
        divisors: &Divisors,
        inspect: impl FnOnce(&Solver, &Encoded, &ScalarDomain<'_>) -> Result<T> + Send + Sync,
    ) -> Result<T> {
        let Case { search, bound, domains } = case;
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
            let domain = ScalarDomain::new(text_domain, divisors);
            let output = encode_rel(self.plan, &inputs, &domain)?;
            let axiom_terms = self.axiom_terms(&inputs, &domain)?;
            let probes = encode_probes(search.probes, &inputs, &domain)?;
            let finished = finished(search.raising, &inputs, &domain)?;
            let present =
                probes.iter().flat_map(|table| &table.rows).map(|row| row.present.clone());
            let violation = z3_or(&present.collect::<Vec<_>>());
            for constraint in schema_constraints.iter().chain(&axiom_terms).chain(&finished) {
                solver.assert(constraint);
            }
            for constraint in domain.divisions.constraints() {
                solver.assert(&constraint);
            }
            solver.assert(&violation);
            inspect(&solver, &Encoded { inputs, parameters, output, probes }, &domain)
        })
    }

    fn axiom_terms(&self, inputs: &SymInputs, domain: &ScalarDomain<'_>) -> Result<Vec<Bool>> {
        let tables = encode_probes(self.axiom_probes(), inputs, domain)?;
        Ok(absent(&tables))
    }

    /// The divisors of a violation for some quotients, which need not be the real ones.
    fn possible_divisors(&self, case: Case<'_>) -> Result<Option<Vec<Decimal>>> {
        self.solve(case, &Divisors::Any, |solver, encoded, domain| {
            self.chosen_divisors(solver, encoded, &case.domains.text, domain)
        })
    }

    fn chosen_divisors(
        &self,
        solver: &Solver,
        encoded: &Encoded,
        text_domain: &TextDomain,
        domain: &ScalarDomain<'_>,
    ) -> Result<Option<Vec<Decimal>>> {
        let mut applied: Option<DecimalRefinement> = None;
        loop {
            let Some(model) = satisfying_model(solver)? else { return Ok(None) };
            let reading = self.read(&model, encoded, text_domain)?;
            if let ViolationReading::NeedsRefinement(needed) = reading
                && applied < Some(needed)
                && self.refine(solver, encoded, needed)?
            {
                applied = Some(needed);
                continue;
            }
            return domain.divisions.chosen_divisors(&model).map(Some);
        }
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
            let Some(model) = satisfying_model(solver)? else { return Ok(None) };
            let needed = match self.read(&model, encoded, text_domain)? {
                ViolationReading::Found { counterexample, witness } => {
                    return Ok(Some(Outcome::Violated { counterexample, witness }));
                }
                ViolationReading::NeedsRefinement(needed) => needed,
            };
            if applied >= Some(needed) {
                return Err(SolverError::invariant(format!(
                    "model holds a numeric value PostgreSQL cannot store after {needed:?} refinement"
                )));
            }
            if !self.refine(solver, encoded, needed)? {
                return Err(SolverError::invariant(
                    "non-decimal value without unconstrained numeric inputs",
                ));
            }
            applied = Some(needed);
        }
    }

    fn read(
        &self,
        model: &Model,
        encoded: &Encoded,
        text_domain: &TextDomain,
    ) -> Result<ViolationReading> {
        let extractor = Extractor::new(model, text_domain);
        extractor.violation(self.catalog, &self.output_schema, encoded)
    }

    /// Whether `needed` restricts any value.
    fn refine(
        &self,
        solver: &Solver,
        encoded: &Encoded,
        needed: DecimalRefinement,
    ) -> Result<bool> {
        let constraints = self.refinement_constraints(encoded, needed)?;
        for constraint in &constraints {
            solver.assert(constraint);
        }
        Ok(!constraints.is_empty())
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
    domain: &ScalarDomain<'_>,
) -> Result<Vec<SymTable>> {
    probes.into_iter().map(|probe| encode_rel(&probe.rows, inputs, domain)).collect()
}

/// A statement can skip a division that the plans here count, so only exact results may rely on
/// the absence of errors.
fn finished(
    raising: &[RelationalExpression],
    inputs: &SymInputs,
    domain: &ScalarDomain<'_>,
) -> Result<Vec<Bool>> {
    if !domain.divisions.are_exact() {
        return Ok(Vec::new());
    }
    let tables = raising.iter().map(|rows| encode_rel(rows, inputs, domain));
    Ok(absent(&tables.collect::<Result<Vec<_>>>()?))
}

fn absent(tables: &[SymTable]) -> Vec<Bool> {
    tables.iter().flat_map(|table| &table.rows).map(|row| row.present.not()).collect()
}

fn raising(law: &Claim) -> &[RelationalExpression] {
    law.errors.as_ref().map_or(&[], |errors| &errors.rows)
}

fn divides(plan: &RelationalExpression) -> bool {
    plan.scalar_nodes().into_iter().any(|node| {
        matches!(node, ScalarExpression::Binary { op: BinaryOp::Div(_) | BinaryOp::Rem, .. })
    })
}

fn satisfying_model(solver: &Solver) -> Result<Option<Model>> {
    match solver.check() {
        SatResult::Unsat => Ok(None),
        SatResult::Sat => solver.get_model().map(Some).ok_or(SolverError::ModelMissing),
        SatResult::Unknown => {
            let reason = solver.get_reason_unknown().unwrap_or_else(|| "unspecified".into());
            Err(SolverError::SolverUnknown { reason })
        }
    }
}

#[cfg(test)]
mod tests;
