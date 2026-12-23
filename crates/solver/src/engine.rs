use std::collections::BTreeMap;
use std::iter;
use std::num::NonZeroUsize;

use sqlws_ir::{
    Catalog, Claim, IrError, Outcome, OutputSchema, Parameter, Probe, RelationalExpression,
    SqlType, VerificationBound, collect_parameters,
};
use z3::ast::{Ast, Bool, Int};
use z3::{Config, Model, SatResult, Solver};

use crate::domain::{DecimalRefinement, InputDomain};
use crate::encode::{
    alloc_input_tables, decimal_refinement_constraints, output_magnitude_constraints,
    parameter_constraints, parameter_prefix, parameter_value, short_decimal_constraints,
    unconstrained_numeric_cells,
};
use crate::error::{Result, SolverError};
use crate::extract::{Extractor, ViolationReading};
use crate::relational::{encode_cast_errors, encode_condition_errors, encode_rel};
use crate::sym::{
    SymInputs, SymNumericVal, SymTable, SymVal, rounding_limit, rounding_limit_domain,
};
use crate::text_domain::TextDomain;
use crate::z3_ops::{real_zero, z3_or};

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
    pub(crate) rounds_products: bool,
}

/// What a search over the databases within one row bound finds.
enum Search {
    Unbroken,
    OnlyCastErrors,
    Broken(Outcome),
}

const ONLY_CAST_ERRORS: &str = "a rounding cast raises an error on every database found that breaks this law. Filter out the rows that raise the error or add a `finite` axiom";

const ROUNDED_PRODUCT: &str = "the verdict depends on how PostgreSQL rounds a product of numeric \
    values after 16383 fractional digits; declare numeric(p,s) for the columns it multiplies";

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
        let mut undecided = None;
        for bound in 1..=max_bound.get() {
            let search = self.solve(probes, bound, &domains, |solver, encoded| {
                self.search(solver, encoded, probes, &domains.text)
            });
            match search {
                Ok(Search::Unbroken) => {}
                Ok(Search::OnlyCastErrors) => {
                    let reason = ONLY_CAST_ERRORS.to_owned();
                    undecided.get_or_insert(SolverError::Inconclusive { reason });
                }
                Ok(Search::Broken(outcome)) => return Ok(outcome),
                Err(error @ SolverError::Inconclusive { .. }) => {
                    undecided.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        undecided.map_or(Ok(Outcome::Proven { bound: max_bound, uses: Vec::new() }), Err)
    }

    /// Solves without regard to cast errors first, so a proof also covers a query that
    /// `PostgreSQL` can answer because it skips a cast. A violation must then survive a second
    /// solve in which every rounding cast succeeds on the rows that reach it and no product that
    /// such a cast reads rounds.
    fn search(
        &self,
        solver: &Solver,
        encoded: &Encoded,
        probes: &[Probe],
        text_domain: &TextDomain,
    ) -> Result<Search> {
        let Some(outcome) = self.find_violation(solver, encoded, text_domain)? else {
            return Ok(Search::Unbroken);
        };
        let plans = iter::once(self.plan).chain(probes.iter().map(|probe| &probe.rows));
        let errors = encode_cast_errors(plans, &encoded.inputs, text_domain)?;
        if errors.is_empty() {
            return Ok(Search::Broken(outcome));
        }
        for error in &errors {
            solver.assert(error.not());
        }
        if !encoded.rounds_products && mentions_rounding(solver) {
            self.exclude_rounding(solver, encoded)?;
        }
        let survivor = self.find_violation(solver, encoded, text_domain)?;
        Ok(survivor.map_or(Search::OnlyCastErrors, Search::Broken))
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
            let rounds_products = mentions_rounding(&solver);
            if rounds_products {
                solver.assert(rounding_limit_domain());
            }
            inspect(&solver, &Encoded { inputs, parameters, output, probes, rounds_products })
        })
    }

    fn axiom_terms(&self, inputs: &SymInputs, text_domain: &TextDomain) -> Result<Vec<Bool>> {
        let tables = encode_probes(self.axiom_probes(), inputs, text_domain)?;
        let rows = tables.iter().flat_map(|table| &table.rows);
        let mut terms: Vec<_> = rows.map(|row| row.present.not()).collect();
        for probe in self.axiom_probes() {
            let errors = encode_condition_errors(&probe.rows, inputs, text_domain)?;
            terms.extend(errors.iter().map(Bool::not));
        }
        Ok(terms)
    }

    /// A product that can round is encoded with any error up to the rounding limit, so an
    /// unsatisfiable check covers `PostgreSQL`'s rounding. A satisfiable one may owe its model to
    /// an error `PostgreSQL` never makes, so the violation has to exist without any rounding.
    fn find_violation(
        &self,
        solver: &Solver,
        encoded: &Encoded,
        text_domain: &TextDomain,
    ) -> Result<Option<Outcome>> {
        if !encoded.rounds_products {
            return self.find_decimal_violation(solver, encoded, text_domain);
        }
        if solver.check() == SatResult::Unsat {
            return Ok(None);
        }
        self.exclude_rounding(solver, encoded)?;
        let violation = self.find_decimal_violation(solver, encoded, text_domain)?;
        violation
            .map(Some)
            .ok_or_else(|| SolverError::Inconclusive { reason: ROUNDED_PRODUCT.to_owned() })
    }

    /// Keeps free `numeric` inputs short enough that `PostgreSQL` rounds no product, and fixes
    /// every product to its exact value.
    fn exclude_rounding(&self, solver: &Solver, encoded: &Encoded) -> Result<()> {
        solver.assert(rounding_limit().eq(real_zero()));
        for constraint in short_decimal_constraints(&self.free_numeric_cells(encoded)?) {
            solver.assert(&constraint);
        }
        Ok(())
    }

    /// Solves over the reals first; a model whose unconstrained `numeric` input cell, output cell
    /// or law probe cell holds a value `PostgreSQL` cannot store triggers a re-solve with those
    /// cells restricted to `PostgreSQL`'s decimals, so both verdicts stay exact.
    fn find_decimal_violation(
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
                if refutes_an_assertion(solver, &model) {
                    let reason = "the solver's model does not satisfy the query".to_owned();
                    return Err(SolverError::SolverUnknown { reason });
                }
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
        let cells = self.free_numeric_cells(encoded)?;
        let mut constraints = decimal_refinement_constraints(&cells, needed);
        if needed >= DecimalRefinement::ScaleAndMagnitude {
            for table in iter::once(&encoded.output).chain(&encoded.probes) {
                constraints.extend(output_magnitude_constraints(table)?);
            }
        }
        Ok(constraints)
    }

    fn free_numeric_cells<'e>(
        &self,
        encoded: &'e Encoded,
    ) -> Result<Vec<(String, &'e SymNumericVal)>> {
        let mut cells =
            unconstrained_numeric_cells(self.catalog, &encoded.inputs, self.input_domain)?;
        for (&position, value) in &encoded.parameters {
            if let SymVal::Numeric(number) = value {
                cells.push((parameter_prefix(position), &number.val));
            }
        }
        Ok(cells)
    }
}

/// Z3 can report SAT for an unsatisfiable product such as `n * n = 2.25` over integers, with a
/// model that breaks its own assertions.
fn refutes_an_assertion(solver: &Solver, model: &Model) -> bool {
    let value = |term: &Bool| model.eval(term, true).and_then(|value| value.as_bool());
    solver.get_assertions().iter().any(|term| value(term) == Some(false))
}

fn mentions_rounding(solver: &Solver) -> bool {
    let (limit, zero) = (rounding_limit(), real_zero());
    solver.get_assertions().iter().any(|term| term.substitute(&[(&limit, &zero)]) != *term)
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
