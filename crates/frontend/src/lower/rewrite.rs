use sqlparser::ast::{Expr, Spanned, UnaryOperator};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, Numeric, OutputSchema, ScalarExpression, SqlType, UnaryOp};

use super::compare::Operand;
use super::expr::ExprCx;
use super::operators::ComparisonOp;
use super::temporal::{TemporalType, TemporalValue};
use super::{Lowerer, Result};

/// The expression inside any parentheses. `sqlparser` gives a parenthesized expression the span
/// of its contents, so stripping them keeps every reported span.
pub(super) fn unwrap_nested(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

pub(super) fn negated_if(negated: bool, expr: ScalarExpression) -> ScalarExpression {
    if negated { ScalarExpression::unary(UnaryOp::Not, expr) } else { expr }
}

/// The expression under any `NOT`s and parentheses, and whether an odd number of `NOT`s apply.
pub(super) fn without_negation(expr: &Expr) -> (&Expr, bool) {
    let mut expr = unwrap_nested(expr);
    let mut invert = false;
    while let Expr::UnaryOp { op: UnaryOperator::Not, expr: inner } = expr {
        invert = !invert;
        expr = unwrap_nested(inner);
    }
    (expr, invert)
}

impl Lowerer<'_> {
    // SQL `x BETWEEN a AND b` means `x >= a AND x <= b`, each comparison typed on its own.
    pub(super) fn lower_between(
        &self,
        operand: &Expr,
        [low, high]: [&Expr; 2],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let operand = self.lower_operand(operand, cx)?;
        let low = self.lower_operand(low, cx)?;
        let high = self.lower_operand(high, cx)?;
        let at_least_low =
            self.lower_comparison(ComparisonOp::Gte, [operand.clone(), low], span, cx.scope)?;
        let at_most_high =
            self.lower_comparison(ComparisonOp::Lte, [operand, high], span, cx.scope)?;
        Ok(ScalarExpression::binary(BinaryOp::And, at_least_low, at_most_high))
    }

    // SQL `x IN (a, b)` means `x = a OR x = b`.
    pub(super) fn lower_membership(
        &self,
        operand: &Expr,
        list: &[Expr],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let left = self.membership_operand(operand, cx)?;
        let items =
            list.iter().map(|e| self.membership_operand(e, cx)).collect::<Result<Vec<_>>>()?;
        let common = self.list_type(&left, &items, cx.scope, span)?;
        let items_count = items.len();
        let mut comparisons = Vec::with_capacity(items_count);
        for item in items {
            let pair = if let Some(ty) = common
                && !is_column(&item)
            {
                [self.coerce_item(left.clone(), ty, span)?, self.coerce_item(item, ty, span)?]
            } else {
                [left.clone(), item]
            };
            comparisons.push(self.lower_comparison(ComparisonOp::Eq, pair, span, cx.scope)?);
        }
        disjunction(&mut comparisons.into_iter(), items_count)
            .ok_or_else(|| self.unsupported("empty IN list", span))
    }

    fn membership_operand(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<Operand> {
        let expr = unwrap_nested(expr);
        let operand = self.lower_operand(expr, cx)?;
        if operand.static_type(cx.scope) == Some(SqlType::Opaque) {
            return Err(self.unsupported("IN comparison on an opaque column", expr.span()));
        }
        if let Operand::Typed(ScalarExpression::Unary { op: UnaryOp::Neg, expr }) = &operand
            && matches!(expr.as_ref(), ScalarExpression::Literal(Literal::Int(_)))
        {
            return Ok(operand);
        }
        if matches!(operand, Operand::Untyped { .. } | Operand::Typed(ScalarExpression::Literal(_)))
            || self.column_ref(expr)?.is_some()
        {
            return Ok(operand);
        }
        Err(self.unsupported("IN requires scalar columns or literals", expr.span()))
    }

    // PostgreSQL groups two or more non-column items into an array with one common type.
    // Each item that reads a column is instead compared directly with the original operand.
    fn list_type(
        &self,
        left: &Operand,
        items: &[Operand],
        scope: &OutputSchema,
        span: Span,
    ) -> Result<Option<SqlType>> {
        let constants = items.iter().filter(|item| !is_column(item));
        if constants.clone().take(2).count() < 2 {
            return Ok(None);
        }
        let mut types = std::iter::once(left).chain(constants).filter_map(|v| v.static_type(scope));
        let first = types.next().unwrap_or(SqlType::Text);
        types
            .try_fold(first, |a, b| {
                wider_type(a, b)
                    .ok_or_else(|| self.unsupported("incompatible types in IN list", span))
            })
            .map(Some)
    }

    fn coerce_item(&self, item: Operand, ty: SqlType, span: Span) -> Result<Operand> {
        let value = self.resolve_operand(item, Some(ty))?;
        let ScalarExpression::Literal(literal) = &value else {
            return Ok(Operand::Typed(value));
        };
        if literal.sql_type() == Some(ty) {
            return Ok(Operand::Typed(value));
        }
        let converted = if literal.is_null() {
            Literal::TypedNull(ty)
        } else if let (Literal::Int(n), SqlType::Numeric) = (literal, ty) {
            Literal::Numeric(Numeric::from_i64(*n))
        } else if let Some((value, target)) =
            TemporalValue::from_literal(literal).zip(TemporalType::from_sql_type(ty))
        {
            value
                .cast(target, self.session)
                .map_err(|error| self.temporal_error(error, span))?
                .literal()
        } else {
            return Err(self.unsupported("unsupported IN list coercion", span));
        };
        Ok(Operand::Typed(ScalarExpression::Literal(converted)))
    }
}

fn is_column(value: &Operand) -> bool {
    matches!(value, Operand::Typed(ScalarExpression::Column(_)))
}

fn wider_type(a: SqlType, b: SqlType) -> Option<SqlType> {
    if a == b {
        return Some(a);
    }
    if matches!((a, b), (SqlType::Int, SqlType::Numeric) | (SqlType::Numeric, SqlType::Int)) {
        return Some(SqlType::Numeric);
    }
    let lhs = TemporalType::from_sql_type(a)?;
    let rhs = TemporalType::from_sql_type(b)?;
    Some(if lhs.is_narrower_than(rhs) { b } else { a })
}

fn disjunction(
    comparisons: &mut impl Iterator<Item = ScalarExpression>,
    count: usize,
) -> Option<ScalarExpression> {
    let half = count / 2;
    if half == 0 {
        return comparisons.next();
    }
    let left = disjunction(comparisons, half)?;
    let right = disjunction(comparisons, count - half)?;
    Some(ScalarExpression::binary(BinaryOp::Or, left, right))
}
