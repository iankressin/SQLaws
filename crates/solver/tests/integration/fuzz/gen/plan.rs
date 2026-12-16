use proptest::collection::vec;
use proptest::option::of;
use proptest::prelude::{BoxedStrategy, Just, Strategy, any};
use proptest::prop_oneof;
use proptest::sample::select;
use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, Catalog, ColumnName, ColumnRef, JoinKind, Literal,
    OutputColumn, OutputSchema, ProjectionItem, RelationName, RelationalExpression,
    ScalarExpression, SqlType, TableName, validate_plan,
};

use super::expr::{
    RefStyle, any_proj_expr_strategy, col_ref_choices, column_ref_for, int_expr_strategy,
    join_on_strategy, numeric_expr_strategy, numeric_weight, predicate_strategy,
};
use super::schema::JoinSetup;
use super::{JoinShape, single_and_pair_subsets, weighted_union};

#[derive(Clone, Debug)]
pub(super) struct PlanState {
    catalog: Catalog,
    pub(super) plan: RelationalExpression,
    pub(super) schema: OutputSchema,
}

impl PlanState {
    fn from_plan(catalog: Catalog, plan: RelationalExpression) -> Self {
        let schema = validate_plan(&catalog, &plan)
            .unwrap_or_else(|err| panic!("generated plan failed validate_plan: {err:?}"));
        Self { catalog, plan, schema }
    }

    fn with_plan(&self, plan: RelationalExpression) -> Self {
        Self::from_plan(self.catalog.clone(), plan)
    }
}

pub(super) fn single_table_plan_strategy(catalog: &Catalog) -> BoxedStrategy<PlanState> {
    let t0 = TableName::public("t0");
    let scan_catalog = catalog.clone();
    of(Just(RelationName::new("a")))
        .prop_map(move |alias| {
            PlanState::from_plan(
                scan_catalog.clone(),
                RelationalExpression::Scan { table: t0.clone(), alias },
            )
        })
        .prop_flat_map(optional_filter_strategy)
        .prop_flat_map(optional_aggregate_strategy)
        .prop_flat_map(optional_rename_strategy)
        .prop_flat_map(project_strategy)
        .prop_flat_map(optional_distinct_strategy)
        .boxed()
}

pub(super) fn join_plan_strategy(setup: &JoinSetup, shape: JoinShape) -> BoxedStrategy<PlanState> {
    let join_stage = join_stage_strategy(setup).prop_flat_map(optional_filter_strategy);
    match shape {
        JoinShape::Aggregated => join_stage
            .prop_flat_map(aggregate_strategy)
            .prop_flat_map(optional_rename_strategy)
            .prop_flat_map(project_strategy)
            .boxed(),
        JoinShape::Plain => join_stage
            .prop_flat_map(project_strategy)
            .prop_flat_map(optional_distinct_strategy)
            .boxed(),
    }
}

fn join_stage_strategy(setup: &JoinSetup) -> BoxedStrategy<PlanState> {
    let catalog = setup.catalog.clone();
    let left_plan = RelationalExpression::Scan {
        table: TableName::public("t0"),
        alias: Some(RelationName::new("a")),
    };
    let right_plan = RelationalExpression::Scan {
        table: setup.right_table.clone(),
        alias: Some(RelationName::new("b")),
    };
    let left_schema =
        validate_plan(&catalog, &left_plan).expect("left scan plan must validate against catalog");
    let right_schema = validate_plan(&catalog, &right_plan)
        .expect("right scan plan must validate against catalog");
    prop_oneof![Just(JoinKind::Inner), Just(JoinKind::Left)]
        .prop_flat_map(move |kind| {
            let placeholder_join = RelationalExpression::Join {
                kind,
                left: Box::new(left_plan.clone()),
                right: Box::new(right_plan.clone()),
                on: ScalarExpression::Literal(Literal::Bool(true)),
            };
            let combined = validate_plan(&catalog, &placeholder_join)
                .expect("placeholder join must validate against catalog");
            let on_strategy = join_on_strategy(&left_schema, &right_schema, &combined);
            let catalog = catalog.clone();
            let left_plan = left_plan.clone();
            let right_plan = right_plan.clone();
            on_strategy.prop_map(move |on| {
                PlanState::from_plan(
                    catalog.clone(),
                    RelationalExpression::Join {
                        kind,
                        left: Box::new(left_plan.clone()),
                        right: Box::new(right_plan.clone()),
                        on,
                    },
                )
            })
        })
        .boxed()
}

fn optional_filter_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    let pred_strategy = predicate_strategy(&input.schema, 1);
    (any::<bool>(), pred_strategy)
        .prop_map(move |(apply_filter, predicate)| {
            if apply_filter {
                input.with_plan(RelationalExpression::Filter {
                    input: Box::new(input.plan.clone()),
                    predicate,
                })
            } else {
                input.clone()
            }
        })
        .boxed()
}

fn optional_aggregate_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    any::<bool>()
        .prop_flat_map(move |apply_agg| {
            if apply_agg { aggregate_strategy(input.clone()) } else { Just(input.clone()).boxed() }
        })
        .boxed()
}

fn optional_distinct_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    any::<bool>()
        .prop_map(move |apply_distinct| {
            if apply_distinct {
                input.with_plan(RelationalExpression::Distinct {
                    input: Box::new(input.plan.clone()),
                })
            } else {
                input.clone()
            }
        })
        .boxed()
}

fn optional_rename_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    any::<bool>()
        .prop_flat_map(move |apply_rename| {
            if !apply_rename {
                return Just(input.clone()).boxed();
            }
            optional_filter_strategy(input.with_plan(RelationalExpression::Rename {
                input: Box::new(input.plan.clone()),
                alias: RelationName::new("r"),
            }))
        })
        .boxed()
}

fn aggregate_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    let (single_groups, pair_groups) =
        single_and_pair_subsets(&input.schema.columns, |first, second| first.name != second.name);
    let mut group_arms = vec![(2, Just(Vec::new()).boxed()), (3, select(single_groups).boxed())];
    if !pair_groups.is_empty() {
        group_arms.push((2, select(pair_groups).boxed()));
    }
    let group_mode = weighted_union(group_arms);
    let op_strategy = agg_op_strategy(&input.schema);
    group_mode
        .prop_flat_map(move |group_cols| {
            let agg_count = if group_cols.is_empty() {
                prop_oneof![3 => Just(1_usize), 2 => Just(2_usize)].boxed()
            } else {
                prop_oneof![1 => Just(0_usize), 3 => Just(1_usize), 2 => Just(2_usize)].boxed()
            };
            let ops = agg_count.prop_flat_map({
                let op_strategy = op_strategy.clone();
                move |count| vec(op_strategy.clone(), count)
            });
            (Just(group_cols), ops)
        })
        .prop_map(move |(group_cols, ops)| build_aggregate_node(&input, &group_cols, ops))
        .boxed()
}

fn build_aggregate_node(
    input: &PlanState,
    group_cols: &[OutputColumn],
    ops: Vec<AggOp>,
) -> PlanState {
    let group_by: Vec<ColumnRef> = group_cols
        .iter()
        .map(|col| column_ref_for(&input.schema, col, RefStyle::Qualified))
        .collect();
    let aggregates = ops
        .into_iter()
        .enumerate()
        .map(|(idx, op)| AggregateExpression { op, alias: ColumnName::new(format!("agg{idx}")) })
        .collect();
    input.with_plan(RelationalExpression::Aggregate {
        input: Box::new(input.plan.clone()),
        group_by,
        aggregates,
    })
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
        .map(|col| column_ref_for(schema, col, RefStyle::Qualified))
        .collect();
    if !ordered.is_empty() {
        let column = select(ordered);
        for func in [AggFunc::Min, AggFunc::Max] {
            arms.push((1, column.clone().prop_map(move |column| AggOp::of(func, column)).boxed()));
        }
    }
    weighted_union(arms)
}

fn project_strategy(input: PlanState) -> BoxedStrategy<PlanState> {
    let first_item = prop_oneof![
        4 => int_expr_strategy(&input.schema, 2),
        numeric_weight(&input.schema) => numeric_expr_strategy(&input.schema, 2),
        1 => any_proj_expr_strategy(&input.schema),
    ];
    let rest_items = vec(any_proj_expr_strategy(&input.schema), 0..=2);
    (first_item, rest_items)
        .prop_map(move |(first, rest)| {
            let items = std::iter::once(first)
                .chain(rest)
                .enumerate()
                .map(|(idx, expr)| ProjectionItem {
                    expr,
                    alias: ColumnName::new(format!("p{idx}")),
                })
                .collect();
            input.with_plan(RelationalExpression::Project {
                input: Box::new(input.plan.clone()),
                items,
            })
        })
        .boxed()
}
