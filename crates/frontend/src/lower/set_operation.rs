use sqlparser::ast::{SetExpr, SetOperator, SetQuantifier, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, ColumnType, JoinKind, Literal, Numeric, OutputColumn,
    ProjectionItem, RelationName, RelationalExpression, ScalarExpression, SqlType, UnaryOp,
};

use super::from::join_plan;
use super::integer::{Projection, ProjectionType};
use super::output::OutputNames;
use super::rank::RANK_USE;
use super::rewrite::fold;
use super::select::LoweredQuery;
use super::{Lowerer, Result};
use crate::dialects::Extension;

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum SetOperationError {
    #[error(
        "set operation branches need equal column counts: the left has {left}, the right has {right} and column `{unmatched}` has no match"
    )]
    ColumnCount { left: usize, right: usize, unmatched: ColumnName },

    #[error("column `{column}` of a set operation is {left} on the left and {right} on the right")]
    ColumnType { column: ColumnName, left: SqlType, right: SqlType },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SetOperation {
    UnionAll,
    Union,
    Intersect,
    Except,
}

struct Branch<'q> {
    body: &'q SetExpr,
    rows: Projection,
    columns: Vec<OutputColumn>,
}

impl Branch<'_> {
    fn column_span(&self, index: usize) -> Span {
        if let SetExpr::Select(select) = self.body
            && select.projection.len() == self.columns.len()
            && let Some(item) = select.projection.get(index)
        {
            return item.span();
        }
        self.body.span()
    }

    fn converted(self, targets: &[ColumnType]) -> RelationalExpression {
        let plan = self.rows.query.plan;
        let keeps = |(column, target): (&OutputColumn, &ColumnType)| keeps_type(column.ty, *target);
        if self.columns.iter().zip(targets).all(keeps) {
            return plan;
        }
        let convert = |(column, target): (OutputColumn, &ColumnType)| {
            let value = ScalarExpression::Column(ColumnRef::unqualified(column.name.clone()));
            // PostgreSQL: adding numeric zero widens an integer and drops a declared precision and
            // scale without changing any value, including NULL, NaN and the infinities.
            let zero = || ScalarExpression::Literal(Literal::Numeric(Numeric::from_i64(0)));
            let expr = if keeps_type(column.ty, *target) {
                value
            } else {
                ScalarExpression::binary(BinaryOp::Add, value, zero())
            };
            ProjectionItem { expr, alias: column.name }
        };
        let items = self.columns.into_iter().zip(targets).map(convert).collect();
        RelationalExpression::Project { input: Box::new(plan), items }
    }
}

impl Lowerer<'_> {
    pub(super) fn set_operation(
        &self,
        operator: SetOperator,
        quantifier: SetQuantifier,
        span: Span,
    ) -> Result<SetOperation> {
        self.require(Extension::SetOperations, "set operation (UNION/INTERSECT/EXCEPT)", span)?;
        let construct = match (operator, quantifier) {
            (SetOperator::Union, SetQuantifier::All) => return Ok(SetOperation::UnionAll),
            (SetOperator::Union, SetQuantifier::None | SetQuantifier::Distinct) => {
                return Ok(SetOperation::Union);
            }
            (SetOperator::Intersect, SetQuantifier::None | SetQuantifier::Distinct) => {
                return Ok(SetOperation::Intersect);
            }
            (SetOperator::Except, SetQuantifier::None | SetQuantifier::Distinct) => {
                return Ok(SetOperation::Except);
            }
            (SetOperator::Minus, _) => "MINUS (use EXCEPT)".to_owned(),
            (SetOperator::Union | SetOperator::Intersect | SetOperator::Except, _) => {
                format!("{operator} {quantifier}")
            }
        };
        Err(self.unsupported(construct, span))
    }

    pub(super) fn combine(
        &self,
        operation: SetOperation,
        [left, right]: [&SetExpr; 2],
        names: OutputNames,
    ) -> Result<Projection> {
        let span = left.span().union(&right.span());
        let left = self.lower_branch(left, names)?;
        let right = self.lower_branch(right, names)?;
        let targets = self.common_types(&left, &right)?;
        let types: Vec<ProjectionType> =
            left.rows.types.iter().zip(&right.rows.types).map(|(l, r)| l.coalesced(*r)).collect();
        let labels = left.rows.labels.clone();
        let names = [&left, &right]
            .map(|branch| branch.columns.iter().map(|column| column.name.clone()).collect());
        let inputs = [left.converted(&targets), right.converted(&targets)];
        let plan = match operation {
            SetOperation::UnionAll => all_rows(inputs),
            SetOperation::Union => {
                RelationalExpression::Distinct { input: Box::new(all_rows(inputs)) }
            }
            SetOperation::Intersect => matched_rows(JoinKind::Semi, inputs, names),
            SetOperation::Except => matched_rows(JoinKind::Anti, inputs, names),
        };
        self.reject_mixed_cutoffs(&plan, span)?;
        let mut output_schema = self.plan_schema(&plan, span)?;
        self.declare_types(&mut output_schema, &types, span)?;
        let query = LoweredQuery { plan, output_schema };
        Ok(Projection { query, types, labels, ranking: None })
    }

    fn lower_branch<'q>(&self, body: &'q SetExpr, names: OutputNames) -> Result<Branch<'q>> {
        let rows = self.lower_body(body, None, None, names)?;
        if let Some(ranking) = &rows.ranking {
            return Err(self.unsupported(RANK_USE, ranking.span));
        }
        let columns = self.plan_schema(&rows.query.plan, body.span())?.columns;
        Ok(Branch { body, rows, columns })
    }

    fn common_types(&self, left: &Branch<'_>, right: &Branch<'_>) -> Result<Vec<ColumnType>> {
        let (left_width, right_width) = (left.columns.len(), right.columns.len());
        let wider = if left_width > right_width { left } else { right };
        if let Some(unmatched) = wider.rows.label(left_width.min(right_width)).cloned() {
            let source =
                SetOperationError::ColumnCount { left: left_width, right: right_width, unmatched };
            return Err(self.set_operation_error(source, right.body.span()));
        }
        let pairs = left.columns.iter().zip(&right.columns).enumerate();
        pairs
            .map(|(index, (first, second))| {
                common_type(first.ty, second.ty).ok_or_else(|| {
                    let column = left.rows.label(index).unwrap_or(&first.name).clone();
                    let (left, right_type) = (first.ty.sql, second.ty.sql);
                    let source = SetOperationError::ColumnType { column, left, right: right_type };
                    self.set_operation_error(source, right.column_span(index))
                })
            })
            .collect()
    }
}

// PostgreSQL: a result column keeps a declared precision and scale only if both branches have it.
fn common_type(left: ColumnType, right: ColumnType) -> Option<ColumnType> {
    let sql = if left.sql == right.sql {
        left.sql
    } else if left.sql.is_numeric() && right.sql.is_numeric() {
        SqlType::Numeric
    } else {
        return None;
    };
    Some(ColumnType { typmod: left.typmod.filter(|ty| Some(*ty) == right.typmod), ..sql.into() })
}

fn keeps_type(from: ColumnType, to: ColumnType) -> bool {
    (from.sql, from.typmod) == (to.sql, to.typmod)
}

fn all_rows([left, right]: [RelationalExpression; 2]) -> RelationalExpression {
    RelationalExpression::UnionAll { left: Box::new(left), right: Box::new(right) }
}

// SQL: INTERSECT keeps one copy of each left row that also occurs on the right, and EXCEPT one
// copy of each that does not. Both match NULL with NULL.
fn matched_rows(
    kind: JoinKind,
    inputs: [RelationalExpression; 2],
    [left_names, right_names]: [Vec<ColumnName>; 2],
) -> RelationalExpression {
    let [left_scope, right_scope] = ["__sqlws_left", "__sqlws_right"].map(RelationName::new);
    let column = |scope: &RelationName, name: &ColumnName| {
        ScalarExpression::Column(ColumnRef::qualified(scope.clone(), name.clone()))
    };
    let matches = left_names.iter().zip(&right_names).map(|(left, right)| {
        let [left, right] = [column(&left_scope, left), column(&right_scope, right)];
        let [no_left, no_right] =
            [&left, &right].map(|side| ScalarExpression::unary(UnaryOp::IsNull, side.clone()));
        let both_null = ScalarExpression::binary(BinaryOp::And, no_left, no_right);
        let equal = ScalarExpression::binary(BinaryOp::Eq, left, right);
        ScalarExpression::binary(BinaryOp::Or, both_null, equal)
    });
    let on = fold(BinaryOp::And, matches).unwrap_or(ScalarExpression::Literal(Literal::Bool(true)));
    let items = left_names
        .iter()
        .map(|name| ProjectionItem { expr: column(&left_scope, name), alias: name.clone() })
        .collect();
    let [left, right] = inputs;
    let rename = |input, alias| RelationalExpression::Rename { input: Box::new(input), alias };
    let joined = join_plan(kind, rename(left, left_scope), rename(right, right_scope), on);
    let projected = RelationalExpression::Project { input: Box::new(joined), items };
    RelationalExpression::Distinct { input: Box::new(projected) }
}
