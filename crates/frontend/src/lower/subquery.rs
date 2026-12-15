use std::collections::BTreeMap;

use sqlparser::ast::{
    BinaryOperator, Expr, InTarget, Query, Select, SelectItem, SetExpr, Spanned, UnaryOperator,
};
use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, JoinKind, Literal, OutputSchema, ProjectionItem, RelationName,
    RelationalExpression, ScalarExpression, SqlType, TableQualifier, UnaryOp, validate_plan,
};

use super::compare::{ComparisonOp, Operand};
use super::expr::{ExprCx, unwrap_nested};
use super::from::contains_limit;
use super::scope::FromScope;
use super::{Lowerer, Result, has_wildcard_modifier};

struct Subquery<'a> {
    operand: Option<&'a Expr>,
    query: &'a Query,
    kind: JoinKind,
}

impl<'a> Subquery<'a> {
    fn predicate(expr: &'a Expr) -> Option<Self> {
        let mut expr = unwrap_nested(expr);
        let mut invert = false;
        while let Expr::UnaryOp { op: UnaryOperator::Not, expr: inner } = expr {
            invert = !invert;
            expr = unwrap_nested(inner);
        }
        let (operand, query, negated) = if let Expr::Exists { subquery, negated } = expr {
            (None, subquery, negated)
        } else if let Expr::In {
            expr: left,
            target: InTarget::Subquery(query),
            negated,
            global: false,
        } = expr
        {
            (Some(left.as_ref()), query, negated)
        } else {
            return None;
        };
        let kind = if *negated == invert { JoinKind::Semi } else { JoinKind::Anti };
        Some(Self { operand, query, kind })
    }
}

impl Lowerer<'_> {
    pub(super) fn lower_where(
        &self,
        input: RelationalExpression,
        predicate: &Expr,
        schema: &OutputSchema,
        from: &FromScope,
    ) -> Result<RelationalExpression> {
        let (input, condition) = self.lower_terms(input, predicate, schema, from)?;
        Ok(match condition {
            None => input,
            Some(predicate) => RelationalExpression::Filter { input: Box::new(input), predicate },
        })
    }

    fn lower_terms(
        &self,
        input: RelationalExpression,
        predicate: &Expr,
        schema: &OutputSchema,
        from: &FromScope,
    ) -> Result<(RelationalExpression, Option<ScalarExpression>)> {
        if let Expr::BinaryOp { left, op: BinaryOperator::And, right } = unwrap_nested(predicate) {
            let (input, lhs) = self.lower_terms(input, left, schema, from)?;
            let (input, rhs) = self.lower_terms(input, right, schema, from)?;
            return Ok((input, conjunction(lhs, rhs)));
        }
        if let Some(test) = Subquery::predicate(predicate) {
            return Ok((self.lower_subquery(input, from, &test)?, None));
        }
        let term = self.lower_row_expr(predicate, schema, from)?;
        Ok((input, Some(term)))
    }

    fn lower_subquery(
        &self,
        left: RelationalExpression,
        outer: &FromScope,
        test: &Subquery<'_>,
    ) -> Result<RelationalExpression> {
        let select = self.predicate_select(test)?;
        let (input, inner) = self.lower_from(&select.from, select.span())?;
        if contains_limit(&input) {
            return Err(self.unsupported("subquery depending on LIMIT", select.span()));
        }
        let columns = validate_plan(self.catalog, &input)
            .map_err(|source| self.ir_error(source, select.span()))?;
        let (right, targets) = isolate(input, columns, outer);
        let schema = self.join_scope(&left, &right);
        let mut cx = ExprCx::correlated(&schema, &inner, outer, &targets);
        let matched = if let Some(operand) = test.operand {
            let eq = self.in_comparison(operand, outer, select, &mut cx)?;
            Some(if test.kind == JoinKind::Anti { true_or_unknown(eq) } else { eq })
        } else {
            self.check_exists_projection(select, &mut cx)?;
            None
        };
        let condition =
            select.selection.as_ref().map(|expr| self.lower_expr(expr, &mut cx)).transpose()?;
        let on = conjunction(condition, matched)
            .unwrap_or(ScalarExpression::Literal(Literal::Bool(true)));
        Ok(RelationalExpression::Join {
            kind: test.kind,
            left: Box::new(left),
            right: Box::new(right),
            on,
        })
    }

    fn predicate_select<'s>(&self, test: &Subquery<'s>) -> Result<&'s Select> {
        let query = test.query;
        self.reject_query_clauses(query)?;
        if query.with.is_some() || query.order_by.is_some() || query.limit_clause.is_some() {
            return Err(
                self.unsupported("WITH, ordering or limit in a predicate subquery", query.span())
            );
        }
        let SetExpr::Select(select) = query.body.as_ref() else {
            return Err(self.unsupported("non-SELECT predicate subquery", query.span()));
        };
        let span = select.span();
        self.reject_select_clauses(select, span)?;
        if !self.group_by_exprs(&select.group_by, span)?.is_empty() {
            return Err(self.unsupported("grouped predicate subquery", span));
        }
        if self.is_distinct(select.distinct.as_ref(), span)? && test.operand.is_none() {
            return Err(self.unsupported("DISTINCT in EXISTS", span));
        }
        Ok(select)
    }

    fn check_exists_projection(&self, select: &Select, cx: &mut ExprCx<'_>) -> Result<()> {
        for item in &select.projection {
            if let SelectItem::Wildcard(options) = item
                && !has_wildcard_modifier(options)
            {
                continue;
            }
            let expr =
                target(item).ok_or_else(|| self.unsupported("EXISTS target", item.span()))?;
            if !matches!(expr, Expr::Value(_)) && self.column_ref(expr)?.is_none() {
                return Err(self
                    .unsupported("EXISTS target other than a column, literal or *", expr.span()));
            }
            self.lower_expr(expr, cx)?;
        }
        Ok(())
    }

    fn in_comparison(
        &self,
        operand: &Expr,
        outer: &FromScope,
        select: &Select,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let Some(lhs) = self.column_ref(unwrap_nested(operand))? else {
            return Err(self.unsupported("non-column IN subquery operand", operand.span()));
        };
        let left = outer.bound(&lhs).map_err(|err| self.ir_error(err, operand.span()))?;
        let [item] = select.projection.as_slice() else {
            return Err(self.unsupported("multi-column IN subquery", select.span()));
        };
        let expr =
            target(item).ok_or_else(|| self.unsupported("IN subquery target", item.span()))?;
        if self.column_ref(expr)?.is_none() {
            return Err(self.unsupported("non-column IN subquery target", expr.span()));
        }
        let operands = [
            Operand::Typed(ScalarExpression::Column(left.target.clone())),
            Operand::Typed(self.lower_expr(expr, cx)?),
        ];
        if operands.iter().any(|v| v.static_type(cx.scope) == Some(SqlType::Opaque)) {
            return Err(self.unsupported("opaque IN subquery operand", expr.span()));
        }
        self.lower_comparison(ComparisonOp::Eq, operands, expr.span(), cx.scope)
    }
}

fn target(item: &SelectItem) -> Option<&Expr> {
    let (SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) = item else {
        return None;
    };
    Some(unwrap_nested(expr))
}

fn isolate(
    input: RelationalExpression,
    schema: OutputSchema,
    outer: &FromScope,
) -> (RelationalExpression, BTreeMap<ColumnRef, ColumnRef>) {
    let mut name = String::from("__sqlws_inner");
    while outer.has_scope(&TableQualifier::unqualified(RelationName::new(name.clone()))) {
        name.push('_');
    }
    let alias = RelationName::new(name);
    let mut targets = BTreeMap::new();
    let mut items = Vec::new();
    for (index, column) in schema.columns.into_iter().enumerate() {
        let source = ColumnRef { table: column.qualifier, column: column.name };
        let name = ColumnName::new(format!("c{index}"));
        targets.insert(source.clone(), ColumnRef::qualified(alias.clone(), name.clone()));
        items.push(ProjectionItem { expr: ScalarExpression::Column(source), alias: name });
    }
    let projection = RelationalExpression::Project { input: Box::new(input), items };
    (RelationalExpression::Rename { input: Box::new(projection), alias }, targets)
}

fn conjunction(
    left: Option<ScalarExpression>,
    right: Option<ScalarExpression>,
) -> Option<ScalarExpression> {
    match (left, right) {
        (Some(left), Some(right)) => Some(ScalarExpression::Binary {
            op: BinaryOp::And,
            left: Box::new(left),
            right: Box::new(right),
        }),
        (condition, None) | (None, condition) => condition,
    }
}

// A qualifying row defeats NOT IN even when its equality comparison is UNKNOWN.
fn true_or_unknown(eq: ScalarExpression) -> ScalarExpression {
    let unknown = ScalarExpression::Unary { op: UnaryOp::IsNull, expr: Box::new(eq.clone()) };
    ScalarExpression::Binary { op: BinaryOp::Or, left: Box::new(eq), right: Box::new(unknown) }
}
