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
        match self.outcome_in(plan, law, InputDomain::POSTGRES) {
            Outcome::Proven { bound: actual, uses: _ } => assert_eq!(actual, bound(self.max_bound)),
            Outcome::Violated { counterexample, witness } => panic!(
                "expected Proven {{ bound: {} }}, got Violated({counterexample:?}, {witness:?})",
                self.max_bound
            ),
        }
    }

    /// The counterexample over the `DuckDB` input domain, which must replay in `DuckDB` as `sql`.
    pub(crate) fn violates(
        &self,
        plan: &RelationalExpression,
        law: &Call,
        sql: &str,
    ) -> Counterexample {
        let cx = match self.outcome_in(plan, law, duckdb_input_domain()) {
            Outcome::Violated { counterexample, witness: _ } => counterexample,
            Outcome::Proven { bound, uses: _ } => {
                panic!("expected Violated, got Proven {{ bound: {bound} }}")
            }
        };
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
        let law_spec = self.spec(law);
        let pairs = verified_in_domain(plan, &law_spec, domain);
        let mut matching = pairs.into_iter().filter(|(call, _)| call == law);
        let (Some((_, result)), None) = (matching.next(), matching.next()) else {
            panic!("expected exactly one result for {law:?}, laws: {:#?}", law_spec.laws);
        };
        result.outcome
    }

    /// The counterexample over the `PostgreSQL` input domain, or `None` once the law is proven up to
    /// this verifier's bound.
    pub(crate) fn find_violation(
        &self,
        plan: &RelationalExpression,
        law: &Call,
    ) -> Option<Counterexample> {
        match self.outcome_in(plan, law, InputDomain::POSTGRES) {
            Outcome::Violated { counterexample, witness: _ } => Some(counterexample),
            Outcome::Proven { bound: proven, uses: _ } => {
                assert_eq!(proven, bound(self.max_bound));
                None
            }
        }
    }

    /// The SMT-LIB dump of the claim `law` binds at `plan`, up to this verifier's bound.
    pub(crate) fn smt2(
        &self,
        plan: &RelationalExpression,
        law: &Call,
    ) -> Result<String, SolverError> {
        let bound_spec =
            self.spec(law).bind(plan).unwrap_or_else(|err| panic!("the spec must bind: {err:?}"));
        let claim =
            bound_spec.spec.laws.first().unwrap_or_else(|| panic!("{law:?} binds no claim"));
        dump_smt2(plan, &bound_spec.spec, claim, bound(self.max_bound))
    }

    /// [`Self::smt2`], asserting that a second dump is identical and that it matches the snapshot
    /// `name`.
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
