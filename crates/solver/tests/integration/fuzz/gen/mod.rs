mod expr;
mod plan;
mod schema;

use std::ops::RangeInclusive;

use proptest::prelude::{BoxedStrategy, Just, Strategy};
use proptest::sample::{select, subsequence};

use plan::{
    PlanState, join_aggregate_plan_strategy, join_plan_strategy, single_table_plan_strategy,
};
use schema::{
    JoinSetup, join_setup_strategy, single_table_catalog_strategy, timestamp_catalog_strategy,
};
pub(crate) use schema::{axiom_candidates, law_candidates};

use crate::support::prelude::*;

const MAX_DRAWN_LAWS: usize = 2;
const MAX_DRAWN_AXIOMS: usize = 3;

type CaseSetup = (Catalog, VerificationBound, BoxedStrategy<PlanState>);

#[derive(Clone, Debug)]
pub(crate) struct FuzzCase {
    pub(crate) plan: RelationalExpression,
    pub(crate) schema: OutputSchema,
    pub(crate) sql: String,
    pub(crate) spec: CallSpec,
}

impl FuzzCase {
    pub(crate) fn fmt_context(&self) -> String {
        format!("sql: {}\nplan: {:#?}\nspec: {:#?}", self.sql, self.plan, self.spec)
    }

    pub(crate) fn bound_spec(&self) -> BoundSpec {
        self.spec.bind(&self.plan).unwrap_or_else(|err| {
            panic!("the fuzz case must bind: {err:?}\n{}", self.fmt_context())
        })
    }
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn single_table_case_strategy() -> BoxedStrategy<FuzzCase> {
    one_table_case_strategy(single_table_catalog_strategy())
}

#[must_use = "proptest strategies do nothing unless executed"]
pub(crate) fn timestamp_case_strategy() -> BoxedStrategy<FuzzCase> {
    one_table_case_strategy(timestamp_catalog_strategy())
}

fn one_table_case_strategy(catalogs: BoxedStrategy<Catalog>) -> BoxedStrategy<FuzzCase> {
    let setups = (catalogs, (2_usize..=3_usize).prop_map(bound));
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
            let axioms = drawn_calls(axiom_candidates(&catalog), 0..=MAX_DRAWN_AXIOMS);
            (Just(catalog), Just(max_bound), plans, axioms)
        })
        .prop_flat_map(|(catalog, max_bound, built, axioms)| {
            let laws = drawn_calls(law_candidates(&catalog, &built.plan), 1..=MAX_DRAWN_LAWS);
            (Just(catalog), Just(max_bound), Just(built), Just(axioms), laws)
        })
        .prop_map(|(catalog, max_bound, built, axioms, laws)| {
            let spec = CallSpec { catalog, axioms, laws, max_bound };
            let sql = render_sql(&built.plan);
            let case = FuzzCase { plan: built.plan, schema: built.schema, sql, spec };
            case.bound_spec();
            case
        })
        .boxed()
}

/// Draws laws first and then one offered call of each, so a law that offers many calls is drawn
/// as often as a law that offers few.
fn drawn_calls(offered: Vec<Call>, sizes: RangeInclusive<usize>) -> BoxedStrategy<Vec<Call>> {
    let mut by_law: BTreeMap<LawName, Vec<Call>> = BTreeMap::new();
    for call in offered {
        by_law.entry(call.law().clone()).or_default().push(call);
    }
    let laws: Vec<_> = by_law.into_values().collect();
    let most = laws.len().min(*sizes.end());
    subsequence(laws, *sizes.start()..=most)
        .prop_flat_map(|laws| laws.into_iter().map(select).collect::<Vec<_>>())
        .boxed()
}
