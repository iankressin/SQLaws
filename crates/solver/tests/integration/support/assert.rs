use crate::law_checks::pin::pin_dataset;
use crate::support::prelude::*;

/// One catalog, axiom set and bound, checked against one law at a time.
#[derive(Debug, Clone)]
pub(crate) struct Verifier {
    catalog: Catalog,
    axioms: Vec<Call>,
    max_bound: usize,
}

pub(crate) const fn verifier(catalog: Catalog, max_bound: usize) -> Verifier {
    Verifier { catalog, axioms: Vec::new(), max_bound }
}

impl Verifier {
    /// The same catalog and bound under `axioms`.
    pub(crate) fn with(&self, axioms: Vec<Call>) -> Self {
        Self { axioms, ..self.clone() }
    }

    pub(crate) fn spec(&self, law: &Call) -> CallSpec {
        spec(self.catalog.clone(), self.axioms.clone(), vec![law.clone()], self.max_bound)
    }

    /// Asserts that `law` is proven over the `PostgreSQL` input domain up to this verifier's bound.
    pub(crate) fn proves(&self, plan: &RelationalExpression, law: &Call) {
        let violation = self.find_violation(plan, law);
        assert_eq!(violation, None, "expected Proven {{ bound: {} }}", self.max_bound);
    }

    /// The counterexample over the `DuckDB` input domain, which must replay in `DuckDB` as `sql`.
    pub(crate) fn violates(
        &self,
        plan: &RelationalExpression,
        law: &Call,
        sql: &str,
    ) -> Counterexample {
        let (cx, _) = violated(self.outcome_in(plan, law, duckdb_input_domain()));
        verify_counterexample(sql, plan, &self.spec(law), law, &cx).unwrap_or_else(|err| {
            panic!("DuckDB oracle rejected counterexample for `{sql}`: {err:?}")
        });
        cx
    }

    pub(crate) fn outcome_in(
        &self,
        plan: &RelationalExpression,
        law: &Call,
        domain: InputDomain,
    ) -> Outcome {
        let pairs = verified_in_domain(plan, &self.spec(law), domain);
        let [(_, result)] = <[_; 1]>::try_from(pairs)
            .unwrap_or_else(|pairs| panic!("expected exactly one result for {law:?}: {pairs:#?}"));
        result.outcome
    }

    /// The violation over the `PostgreSQL` input domain, or `None` once the law is proven up to
    /// this verifier's bound.
    pub(crate) fn violation(
        &self,
        plan: &RelationalExpression,
        law: &Call,
    ) -> Option<(Counterexample, Witness)> {
        violation_up_to(self.outcome_in(plan, law, InputDomain::POSTGRES), self.max_bound)
    }

    /// The counterexample of [`Self::violation`].
    pub(crate) fn find_violation(
        &self,
        plan: &RelationalExpression,
        law: &Call,
    ) -> Option<Counterexample> {
        self.violation(plan, law).map(|(counterexample, _)| counterexample)
    }

    /// The SMT-LIB dump of the claim `law` binds at `plan`, up to this verifier's bound.
    pub(crate) fn smt2(
        &self,
        plan: &RelationalExpression,
        law: &Call,
    ) -> Result<String, SolverError> {
        let (bound_spec, claim) = self.spec(law).bind_one(plan);
        dump_smt2(plan, &bound_spec, &claim, bound(self.max_bound))
    }

    /// [`Self::smt2`], asserting that a second dump is identical and matches the snapshot `name`.
    pub(crate) fn assert_smt2_snapshot(
        &self,
        plan: &RelationalExpression,
        law: &Call,
        name: &str,
    ) -> String {
        let smt2 = self.smt2(plan, law).expect("dump_smt2 must succeed");
        assert_eq!(self.smt2(plan, law), Ok(smt2.clone()), "dump_smt2 must be deterministic");
        let mut settings = insta::Settings::clone_current();
        settings.set_snapshot_path(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots"));
        settings.set_prepend_module_to_snapshot(false);
        settings.bind(|| {
            insta::assert_snapshot!(name, smt2);
        });
        smt2
    }
}

pub(crate) fn is_proven_up_to(outcome: &Outcome, max_bound: usize) -> bool {
    match outcome {
        Outcome::Proven { bound: proven, uses: _ } => *proven == bound(max_bound),
        Outcome::Violated { counterexample: _, witness: _ } => false,
    }
}

/// The counterexample and witness of a violation; panics on a proof.
pub(crate) fn violated(outcome: Outcome) -> (Counterexample, Witness) {
    let Outcome::Violated { counterexample, witness } = outcome else {
        panic!("expected Violated, got {outcome:#?}")
    };
    (counterexample, witness)
}

/// The counterexample and witness of a violation, or `None` for a proof up to `max_bound`.
pub(crate) fn violation_up_to(
    outcome: Outcome,
    max_bound: usize,
) -> Option<(Counterexample, Witness)> {
    match outcome {
        Outcome::Violated { counterexample, witness } => Some((counterexample, witness)),
        Outcome::Proven { bound: proven, uses: _ } => {
            assert_eq!(proven, bound(max_bound), "expected Proven {{ bound: {max_bound} }}");
            None
        }
    }
}

/// The outcome of the one law claim of `spec`, whose result must carry its label.
pub(crate) fn sole_outcome(plan: &RelationalExpression, spec: &VerificationSpec) -> Outcome {
    let [law] = spec.laws.as_slice() else { panic!("expected one law claim: {:#?}", spec.laws) };
    let results = verify(plan, spec)
        .unwrap_or_else(|err| panic!("verify must succeed for `{}`: {err:?}", law.label.text));
    let [result]: [ClaimResult; 1] = results.try_into().unwrap_or_else(|results: Vec<_>| {
        panic!("expected one result for `{}`, got {}: {results:#?}", law.label.text, results.len())
    });
    assert_eq!(result.label, law.label, "the result must carry the law claim's label");
    result.outcome
}

/// [`sole_outcome`] of the one claim `law` binds at `plan` once `dataset` is pinned as axioms.
pub(crate) fn pinned_outcome(
    catalog: &Catalog,
    plan: &RelationalExpression,
    law: &Call,
    dataset: &Dataset,
    max_bound: usize,
) -> Outcome {
    let checked = spec(catalog.clone(), Vec::new(), vec![law.clone()], max_bound);
    let (pinned, _) = checked.bind_one(plan);
    let axioms = pin_dataset(catalog, dataset);
    sole_outcome(plan, &VerificationSpec { axioms, ..pinned })
}
