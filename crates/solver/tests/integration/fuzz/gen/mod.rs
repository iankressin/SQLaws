mod expr;
mod plan;
mod schema;

use std::collections::BTreeSet;
use std::fmt::Debug;

use proptest::prelude::{BoxedStrategy, Just, Strategy};
use proptest::strategy::Union;
use sqlws_ir::{RelationalExpression, validate_plan};

use plan::{join_plan_strategy, single_table_plan_strategy};
pub(crate) use schema::{axiom_candidates, law_candidates};
use schema::{
    axiom_draw_strategy, join_setup_strategy, law_draw_strategy, single_table_catalog_strategy,
};

use crate::support::case::{BoundSpec, CallSpec};
use crate::support::dsl::bound;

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
            let plan_strategy = single_table_plan_strategy(&catalog);
            let axioms_strategy = axiom_draw_strategy(&catalog);
            (Just(catalog), Just(max_bound), plan_strategy, axioms_strategy)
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
            let plan_strategy = join_plan_strategy(&setup, shape);
            let axioms_strategy = axiom_draw_strategy(&setup.catalog);
            (Just(setup.catalog), plan_strategy, axioms_strategy)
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

pub(super) fn weighted_union<T: Debug + 'static>(
    arms: Vec<(u32, BoxedStrategy<T>)>,
) -> BoxedStrategy<T> {
    Union::new_weighted(arms).boxed()
}

pub(super) fn single_and_pair_subsets<T: Clone>(
    items: &[T],
    pair_allowed: impl Fn(&T, &T) -> bool,
) -> (Vec<Vec<T>>, Vec<Vec<T>>) {
    let mut singles = Vec::with_capacity(items.len());
    let mut pairs = Vec::new();
    for (i, first) in items.iter().enumerate() {
        singles.push(vec![first.clone()]);
        for second in items.iter().skip(i + 1) {
            if pair_allowed(first, second) {
                pairs.push(vec![first.clone(), second.clone()]);
            }
        }
    }
    (singles, pairs)
}

pub(super) fn dedup_ordered<T: Clone + Ord>(items: Vec<T>) -> Vec<T> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}
