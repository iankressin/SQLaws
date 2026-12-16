mod expr;
mod plan;
mod schema;

use proptest::prelude::{BoxedStrategy, Just, Strategy};

use plan::{join_plan_strategy, single_table_plan_strategy};
pub(crate) use schema::{axiom_candidates, law_candidates};
use schema::{
    axiom_draw_strategy, join_setup_strategy, law_draw_strategy, single_table_catalog_strategy,
};

use crate::support::prelude::*;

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum JoinShape {
    Plain,
    Aggregated,
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn single_table_case_strategy() -> BoxedStrategy<FuzzCase> {
    (single_table_catalog_strategy(), (2_usize..=3_usize).prop_map(bound))
        .prop_flat_map(|(catalog, max_bound)| {
            let plans = single_table_plan_strategy(&catalog);
            (Just(catalog.clone()), Just(max_bound), plans, axiom_draw_strategy(&catalog))
        })
        .prop_flat_map(|(catalog, max_bound, built, axioms)| {
            let laws = law_draw_strategy(&catalog, &built.plan);
            (Just(catalog), Just(max_bound), Just(built.plan), Just(axioms), laws)
        })
        .prop_map(|(catalog, max_bound, plan, axioms, laws)| {
            finalize_case(plan, CallSpec { catalog, axioms, laws, max_bound })
        })
        .boxed()
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn join_case_strategy() -> BoxedStrategy<FuzzCase> {
    build_join_case_strategy(JoinShape::Plain)
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn join_aggregate_case_strategy() -> BoxedStrategy<FuzzCase> {
    build_join_case_strategy(JoinShape::Aggregated)
}

fn build_join_case_strategy(shape: JoinShape) -> BoxedStrategy<FuzzCase> {
    join_setup_strategy()
        .prop_flat_map(move |setup| {
            let plans = join_plan_strategy(&setup, shape);
            (Just(setup.catalog.clone()), plans, axiom_draw_strategy(&setup.catalog))
        })
        .prop_flat_map(|(catalog, built, axioms)| {
            let laws = law_draw_strategy(&catalog, &built.plan);
            (Just(catalog), Just(built.plan), Just(axioms), laws)
        })
        .prop_map(|(catalog, plan, axioms, laws)| {
            finalize_case(plan, CallSpec { catalog, axioms, laws, max_bound: bound(2) })
        })
        .boxed()
}

fn finalize_case(plan: RelationalExpression, spec: CallSpec) -> FuzzCase {
    validate_plan(&spec.catalog, &plan)
        .unwrap_or_else(|err| panic!("generated plan failed validate_plan: {err:?}"));
    let case = FuzzCase { plan, spec };
    case.bound_spec();
    case
}
