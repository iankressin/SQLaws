use proptest::bool::weighted;
use proptest::collection::vec;
use proptest::option::of;
use proptest::prelude::{BoxedStrategy, Just, Strategy, any};
use proptest::prop_oneof;
use proptest::sample::select;
use proptest::strategy::Union;
use sqlws_ir::RelationalExpression as Rel;

use super::expr::{
    RefStyle, any_proj_expr_strategy, col_ref_choices, column_ref, int_expr_strategy,
    join_on_strategy, numeric_proj_expr_strategy, numeric_weight, predicate_strategy,
};
use super::schema::JoinSetup;
use crate::support::prelude::*;

type Stage = fn(PlanState) -> BoxedStrategy<PlanState>;

#[derive(Clone, Debug)]
pub(super) struct PlanState {
    catalog: Catalog,
    pub(super) plan: Rel,
    pub(super) schema: OutputSchema,
}

impl PlanState {
    fn from_plan(catalog: Catalog, plan: Rel) -> Self {
        let schema = validate_plan(&catalog, &plan).expect("generated plan failed validate_plan");
        Self { catalog, plan, schema }
    }

    fn with_plan(&self, plan: Rel) -> Self {
        Self::from_plan(self.catalog.clone(), plan)
    }

    fn wrapped_if(&self, apply: bool, wrap: impl FnOnce(Rel) -> Rel) -> Self {
        if apply { self.with_plan(wrap(self.plan.clone())) } else { self.clone() }
    }
}

pub(super) fn single_table_plan_strategy(catalog: &Catalog) -> BoxedStrategy<PlanState> {
    let catalog = catalog.clone();
    of(Just("a"))
        .prop_map(move |alias| PlanState::from_plan(catalog.clone(), scan("t0", alias)))
        .prop_flat_map(optional_filter_strategy)
        .prop_flat_map(|input| optionally(input, aggregate_strategy))
        .prop_flat_map(|input| optionally(input, renamed_strategy))
        .prop_flat_map(project_strategy)
        .prop_flat_map(optional_union_strategy)
        .prop_flat_map(optional_distinct_strategy)
        .boxed()
}

pub(super) fn join_plan_strategy(setup: &JoinSetup) -> BoxedStrategy<PlanState> {
    filtered_join_strategy(setup)
        .prop_flat_map(project_strategy)
        .prop_flat_map(optional_union_strategy)
        .prop_flat_map(optional_distinct_strategy)
        .boxed()
}

pub(super) fn join_aggregate_plan_strategy(setup: &JoinSetup) -> BoxedStrategy<PlanState> {
    filtered_join_strategy(setup)
        .prop_flat_map(aggregate_strategy)
        .prop_flat_map(|input| optionally(input, renamed_strategy))
        .prop_flat_map(project_strategy)
        .boxed()
}

fn filtered_join_strategy(setup: &JoinSetup) -> BoxedStrategy<PlanState> {
    let catalog = setup.catalog.clone();
    let left = PlanState::from_plan(catalog.clone(), scan("t0", Some("a")));
    let right = PlanState::from_plan(catalog.clone(), scan(setup.right_table, Some("b")));
    prop_oneof![Just(JoinKind::Inner), Just(JoinKind::Left), Just(JoinKind::Full)]
        .prop_flat_map(move |kind| {
            let (left_plan, right_plan) = (left.plan.clone(), right.plan.clone());
            let join_on = move |on| join(kind, left_plan.clone(), right_plan.clone(), on);
            let placeholder_join = join_on(bool_lit(true));
            let combined = PlanState::from_plan(catalog.clone(), placeholder_join).schema;
            let catalog = catalog.clone();
            join_on_strategy(&left.schema, &right.schema, &combined)
                .prop_map(move |on| PlanState::from_plan(catalog.clone(), join_on(on)))
        })
        .prop_flat_map(optional_filter_strategy)
        .boxed()
}

fn optional_filter_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    (any::<bool>(), predicate_strategy(&input.schema, 1))
        .prop_map(move |(apply, predicate)| input.wrapped_if(apply, |plan| filter(plan, predicate)))
        .boxed()
}

fn optional_union_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    (weighted(0.25), predicate_strategy(&input.schema, 1))
        .prop_map(move |(apply, predicate)| {
            input.wrapped_if(apply, |plan| union_all(plan.clone(), filter(plan, predicate)))
        })
        .boxed()
}

fn optional_distinct_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    any::<bool>().prop_map(move |apply| input.wrapped_if(apply, distinct)).boxed()
}

fn optionally(input: PlanState, stage_strategy: Stage) -> BoxedStrategy<PlanState> {
    any::<bool>()
        .prop_flat_map(move |apply_stage| {
            if apply_stage { stage_strategy(input.clone()) } else { Just(input.clone()).boxed() }
        })
        .boxed()
}

fn renamed_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    optional_filter_strategy(PlanState::from_plan(input.catalog, rename(input.plan, "r")))
}

fn aggregate_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    let columns = &input.schema.columns;
    let single_groups: Vec<_> = columns.iter().map(|col| vec![col.clone()]).collect();
    let pair_groups: Vec<_> = columns
        .iter()
        .enumerate()
        .flat_map(|(idx, first)| columns.iter().skip(idx + 1).map(move |second| (first, second)))
        .filter(|(first, second)| first.name != second.name)
        .map(|(first, second)| vec![first.clone(), second.clone()])
        .collect();
    let mut group_arms = vec![(2, Just(Vec::new()).boxed()), (3, select(single_groups).boxed())];
    if !pair_groups.is_empty() {
        group_arms.push((2, select(pair_groups).boxed()));
    }
    let op_strategy = agg_op_strategy(&input.schema);
    Union::new_weighted(group_arms)
        .prop_flat_map(move |group_cols| {
            let agg_count = if group_cols.is_empty() {
                prop_oneof![3 => Just(1_usize), 2 => Just(2_usize)].boxed()
            } else {
                prop_oneof![1 => Just(0_usize), 3 => Just(1_usize), 2 => Just(2_usize)].boxed()
            };
            let op_strategy = op_strategy.clone();
            let ops = agg_count.prop_flat_map(move |count| vec(op_strategy.clone(), count));
            (Just(group_cols), ops)
        })
        .prop_map(move |(group_cols, ops): (Vec<OutputColumn>, Vec<AggOp>)| {
            let qualified = |col| column_ref(&input.schema, col, RefStyle::Qualified);
            let group_by = group_cols.iter().map(qualified).collect();
            let named = ops.into_iter().enumerate();
            let aggregates = named.map(|(idx, op)| agg_item(op, &format!("agg{idx}"))).collect();
            input.with_plan(aggregate(input.plan.clone(), group_by, aggregates))
        })
        .boxed()
}

fn agg_op_strategy(schema: &OutputSchema) -> BoxedStrategy<AggOp> {
    let all_cols = col_ref_choices(schema, None);
    let mut arms = vec![
        (1, Just(AggOp::count_star()).boxed()),
        (1, select(all_cols).prop_map(|column| AggOp::of(AggFunc::Count, column)).boxed()),
    ];
    for summable in [SqlType::Int, SqlType::Numeric] {
        let cols = col_ref_choices(schema, Some(summable));
        if !cols.is_empty() {
            arms.push((2, select(cols).prop_map(|column| AggOp::of(AggFunc::Sum, column)).boxed()));
        }
    }
    let ordered: Vec<_> = schema
        .columns
        .iter()
        .filter(|col| col.ty.sql.is_orderable() || col.ty.sql == SqlType::Text)
        .map(|col| column_ref(schema, col, RefStyle::Qualified))
        .collect();
    if !ordered.is_empty() {
        let column = select(ordered);
        for func in [AggFunc::Min, AggFunc::Max] {
            arms.push((1, column.clone().prop_map(move |column| AggOp::of(func, column)).boxed()));
        }
    }
    Union::new_weighted(arms).boxed()
}

fn project_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    let first_item = prop_oneof![
        4 => int_expr_strategy(&input.schema, 2),
        numeric_weight(&input.schema) => numeric_proj_expr_strategy(&input.schema),
        1 => any_proj_expr_strategy(&input.schema),
    ];
    let rest_items = vec(any_proj_expr_strategy(&input.schema), 0..=2);
    (first_item, rest_items)
        .prop_map(move |(first, rest)| {
            let exprs = std::iter::once(first).chain(rest).enumerate();
            let items = exprs.map(|(idx, expr)| proj_item(expr, &format!("p{idx}"))).collect();
            input.with_plan(Rel::Project { input: Box::new(input.plan.clone()), items })
        })
        .boxed()
}
