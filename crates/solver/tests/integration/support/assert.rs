use super::pin::{largest_table, pin_dataset};
use crate::support::prelude::*;

pub(crate) type Violation = (Counterexample, Witness);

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
    pub(crate) fn with(&self, axioms: Vec<Call>) -> Self {
        Self { axioms, ..self.clone() }
    }

    pub(crate) fn spec(&self, law: &Call) -> CallSpec {
        spec(self.catalog.clone(), self.axioms.clone(), vec![law.clone()], self.max_bound)
    }

    pub(crate) fn proves(&self, plan: &RelationalExpression, law: &Call) {
        let violation = self.violation(plan, law);
        assert_eq!(violation, None, "expected Proven {{ bound: {} }}", self.max_bound);
    }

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

    pub(crate) fn violation(&self, plan: &RelationalExpression, law: &Call) -> Option<Violation> {
        violation_up_to(self.outcome_in(plan, law, InputDomain::POSTGRES), self.max_bound)
    }

    pub(crate) fn find_violation(
        &self,
        plan: &RelationalExpression,
        law: &Call,
    ) -> Option<Counterexample> {
        self.violation(plan, law).map(|(counterexample, _)| counterexample)
    }

    pub(crate) fn returns_row(&self, plan: &RelationalExpression) -> Result<bool, SolverError> {
        let lawless = spec(self.catalog.clone(), self.axioms.clone(), Vec::new(), self.max_bound);
        let bound = lawless.bind(plan).expect("the axioms must bind");
        returns_row(plan, &bound.spec, InputDomain::POSTGRES, &[])
    }

    pub(crate) fn smt2(
        &self,
        plan: &RelationalExpression,
        law: &Call,
    ) -> Result<String, SolverError> {
        let (bound_spec, claim) = self.spec(law).bind_one(plan);
        dump_smt2(plan, &bound_spec, &claim, bound(self.max_bound))
    }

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

pub(crate) fn violated(outcome: Outcome) -> Violation {
    let Outcome::Violated { counterexample, witness } = outcome else {
        panic!("expected Violated, got {outcome:#?}")
    };
    (counterexample, witness)
}

pub(crate) fn violation_up_to(outcome: Outcome, max_bound: usize) -> Option<Violation> {
    match outcome {
        Outcome::Violated { counterexample, witness } => Some((counterexample, witness)),
        Outcome::Proven { bound: proven, uses: _ } => {
            assert_eq!(proven, bound(max_bound), "expected Proven {{ bound: {max_bound} }}");
            None
        }
    }
}

pub(crate) fn claim_outcome(
    plan: &RelationalExpression,
    catalog: &Catalog,
    axioms: &[Claim],
    law: &Claim,
    max_bound: usize,
) -> Outcome {
    let spec = VerificationSpec {
        catalog: catalog.clone(),
        axioms: axioms.to_vec(),
        laws: vec![law.clone()],
        max_bound: bound(max_bound),
    };
    let results = verify(plan, &spec)
        .unwrap_or_else(|err| panic!("verify must succeed for `{}`: {err:?}", law.label.text));
    let [result]: [ClaimResult; 1] = results.try_into().unwrap_or_else(|results: Vec<_>| {
        panic!("expected one result for `{}`, got {}: {results:#?}", law.label.text, results.len())
    });
    assert_eq!(result.label, law.label, "the result must carry the law claim's label");
    result.outcome
}

pub(crate) fn pinned_outcome(
    catalog: &Catalog,
    plan: &RelationalExpression,
    law: &Call,
    dataset: &Dataset,
    max_bound: usize,
) -> Outcome {
    let (_, claim) = spec(catalog.clone(), Vec::new(), vec![law.clone()], max_bound).bind_one(plan);
    claim_outcome(plan, catalog, &pin_dataset(catalog, dataset), &claim, max_bound)
}

pub(crate) fn holds_on_scan(catalog: &Catalog, table: &str, law: &Call, dataset: &Dataset) -> bool {
    let plan = scan(table, None);
    let rows = &dataset[&TableName::public(table)];
    let max_bound = largest_table(dataset).max(2);
    let checked = spec(catalog.clone(), Vec::new(), vec![law.clone()], max_bound);
    let holds = checked.law_holds(&plan, law, dataset, rows).expect("holds must judge the scan");
    let violation =
        violation_up_to(pinned_outcome(catalog, &plan, law, dataset, max_bound), max_bound);
    assert_eq!(violation.is_none(), holds, "{dataset:?}: holds is {holds}, solver {violation:#?}");
    if let Some((counterexample, _)) = violation {
        let found = input_table(&counterexample, table);
        assert_bag_eq(rows, found).unwrap_or_else(|err| panic!("{dataset:?}: {err:?}"));
    }
    holds
}
