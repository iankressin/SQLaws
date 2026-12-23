//! Divisions that `PostgreSQL` can evaluate before a CTE drops rows.

use sqlparser::tokenizer::Span;
use sqlws_ir::{
    BinaryOp, JoinKind, Literal, Numeric, ProjectionItem, RelationalExpression, ScalarExpression,
    UnaryOp,
};

use super::super::{Lowerer, Result};

impl Lowerer<'_> {
    // PostgreSQL: merges a CTE into the query that reads it. On the optional side of a LEFT JOIN,
    // it computes a column that can replace NULL as soon as it has read the operands.
    pub(in crate::lower) fn check_optional_side(
        &self,
        side: &RelationalExpression,
        span: Span,
    ) -> Result<()> {
        let nodes = merged_nodes(side);
        if !drops_rows(&nodes) {
            return Ok(());
        }
        let projections: Vec<_> = nodes.into_iter().filter_map(projection).collect();
        let replaced = projections.iter().any(|(items, _)| replaces_null(items));
        let evaluated = self.evaluated.borrow();
        let early = evaluated.sites.iter().find(|site| {
            projection(&site.rows).is_some_and(|(operands, rows)| {
                (replaced || replaces_null(operands) || site.null_if.is_some())
                    && !is_guarded(operands)
                    && projections.iter().any(|(_, input)| *input == rows)
            })
        });
        early.map_or(Ok(()), |site| {
            let problem = format!(
                "`{}` in a CTE on the optional side of a LEFT JOIN, where PostgreSQL can divide \
                 before the CTE drops rows (use `NULLIF(divisor, 0)`)",
                site.expression
            );
            Err(self.unsupported(problem, span))
        })
    }
}

fn projection(plan: &RelationalExpression) -> Option<(&[ProjectionItem], &RelationalExpression)> {
    let RelationalExpression::Project { input, items } = plan else { return None };
    Some((items, input))
}

// PostgreSQL: finishes a CTE with grouping, DISTINCT or LIMIT before it joins the result.
fn merged_nodes(plan: &RelationalExpression) -> Vec<&RelationalExpression> {
    use RelationalExpression::{Aggregate, Distinct, Limit};

    if matches!(plan, Aggregate { .. } | Distinct { .. } | Limit { .. }) {
        return Vec::new();
    }
    let below = plan.inputs().into_iter().flat_map(merged_nodes);
    std::iter::once(plan).chain(below).collect()
}

// PostgreSQL: tests a filter on one table while it reads the table, and keeps every row that is
// on the other side of a LEFT JOIN.
fn drops_rows(nodes: &[&RelationalExpression]) -> bool {
    use RelationalExpression::{Filter, Join};

    let joins = |kept: bool| {
        nodes
            .iter()
            .any(|node| matches!(node, Join { kind, .. } if (*kind == JoinKind::Left) == kept))
    };
    joins(false) || (joins(true) && nodes.iter().any(|node| matches!(node, Filter { .. })))
}

/// Whether the operands of a division site have a divisor that is never zero.
fn is_guarded(operands: &[ProjectionItem]) -> bool {
    let [_, divisor, guard @ ..] = operands else { return false };
    let zero = |item: &ProjectionItem| {
        let ScalarExpression::Literal(literal) = &item.expr else { return None };
        Some(*literal == Literal::Int(0) || *literal == Literal::Numeric(Numeric::zero()))
    };
    zero(divisor) == Some(false) || guard.iter().any(|guard| zero(guard) == Some(true))
}

fn replaces_null(items: &[ProjectionItem]) -> bool {
    items.iter().flat_map(|item| item.expr.nodes()).any(|node| {
        matches!(
            node,
            ScalarExpression::Unary { op: UnaryOp::IsNull | UnaryOp::IsNotNull, .. }
                | ScalarExpression::Binary {
                    op: BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce | BinaryOp::NullIf,
                    ..
                }
        )
    })
}
