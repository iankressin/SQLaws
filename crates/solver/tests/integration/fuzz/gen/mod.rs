mod expr;
mod plan;
mod schema;

use proptest::prelude::{BoxedStrategy, Just, Strategy};

use plan::{
    PlanState, join_aggregate_plan_strategy, join_plan_strategy, single_table_plan_strategy,
};
use schema::{
    JoinSetup, axiom_draw_strategy, join_setup_strategy, law_draw_strategy,
    single_table_catalog_strategy,
};
pub(crate) use schema::{axiom_candidates, law_candidates};

use crate::support::prelude::*;

type CaseSetup = (Catalog, VerificationBound, BoxedStrategy<PlanState>);

#[derive(Clone, Debug)]
pub(crate) struct FuzzCase {
    pub(crate) plan: RelationalExpression,
    pub(crate) spec: CallSpec,
}

impl FuzzCase {
    pub(crate) fn fmt_context(&self) -> String {
        format!("plan: {:#?}\nspec: {:#?}", self.plan, self.spec)
    }

    pub(crate) fn bound_spec(&self) -> BoundSpec {
        self.spec.bind(&self.plan).unwrap_or_else(|err| {
            panic!("the fuzz case must bind: {err:?}\n{}", self.fmt_context())
        })
    }
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn single_table_case_strategy() -> BoxedStrategy<FuzzCase> {
    let setups = (single_table_catalog_strategy(), (2_usize..=3_usize).prop_map(bound));
    case_strategy(setups.prop_map(|(catalog, max_bound)| {
        let plans = single_table_plan_strategy(&catalog);
        (catalog, max_bound, plans)
    }))
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn join_case_strategy() -> BoxedStrategy<FuzzCase> {
    join_setup_case_strategy(join_plan_strategy)
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn join_aggregate_case_strategy() -> BoxedStrategy<FuzzCase> {
    join_setup_case_strategy(join_aggregate_plan_strategy)
}

fn join_setup_case_strategy(
    plans: fn(&JoinSetup) -> BoxedStrategy<PlanState>,
) -> BoxedStrategy<FuzzCase> {
    case_strategy(join_setup_strategy().prop_map(move |setup| {
        let plans = plans(&setup);
        (setup.catalog, bound(2), plans)
    }))
}

fn case_strategy(setups: impl Strategy<Value = CaseSetup> + 'static) -> BoxedStrategy<FuzzCase> {
    setups
        .prop_flat_map(|(catalog, max_bound, plans)| {
            (Just(catalog.clone()), Just(max_bound), plans, axiom_draw_strategy(&catalog))
        })
        .prop_flat_map(|(catalog, max_bound, built, axioms)| {
            let laws = law_draw_strategy(&catalog, &built.plan);
            (Just(catalog), Just(max_bound), Just(built.plan), Just(axioms), laws)
        })
        .prop_map(|(catalog, max_bound, plan, axioms, laws)| {
            let case = FuzzCase { plan, spec: CallSpec { catalog, axioms, laws, max_bound } };
            case.bound_spec();
            case
        })
        .boxed()
}
