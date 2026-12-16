use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, ColumnRef, JoinKind, Literal, RelationalExpression,
    ScalarExpression,
};

use crate::support::dsl::{agg_item, proj_item};

pub(crate) fn project(
    input: RelationalExpression,
    items: Vec<(ScalarExpression, &str)>,
) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(input),
        items: items.into_iter().map(|(expr, alias)| proj_item(expr, alias)).collect(),
    }
}

pub(crate) fn filter(
    input: RelationalExpression,
    predicate: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(input), predicate }
}

pub(crate) fn distinct(input: RelationalExpression) -> RelationalExpression {
    RelationalExpression::Distinct { input: Box::new(input) }
}

pub(crate) fn join(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
    on: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

pub(crate) fn aggregate(
    input: RelationalExpression,
    group_by: Vec<ColumnRef>,
    aggregates: Vec<AggregateExpression>,
) -> RelationalExpression {
    RelationalExpression::Aggregate { input: Box::new(input), group_by, aggregates }
}

pub(crate) fn agg_sum(column: ColumnRef, alias: &str) -> AggregateExpression {
    agg_item(AggOp::of(AggFunc::Sum, column), alias)
}

pub(crate) fn agg_count(column: ColumnRef, alias: &str) -> AggregateExpression {
    agg_item(AggOp::of(AggFunc::Count, column), alias)
}

pub(crate) fn agg_count_star(alias: &str) -> AggregateExpression {
    agg_item(AggOp::count_star(), alias)
}

pub(crate) fn text_lit(value: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Text(value.to_owned()))
}

pub(crate) fn null_lit() -> ScalarExpression {
    ScalarExpression::Literal(Literal::Null)
}
