use sqlparser::ast::{Expr, Spanned, UnaryOperator};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, Numeric, OutputSchema, ScalarExpression, SqlType, UnaryOp};

use super::analyze::{sql_type, wider_type};
use super::compare::Operand;
use super::expr::ExprCx;
use super::operators::ComparisonOp;
use super::temporal::{TemporalType, TemporalValue};
use super::{Lowerer, Result};

pub(super) fn unwrap_nested(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

pub(super) fn fold(
    op: BinaryOp,
    operands: impl IntoIterator<Item = ScalarExpression>,
) -> Option<ScalarExpression> {
    operands.into_iter().reduce(|left, right| ScalarExpression::binary(op, left, right))
}

pub(super) fn negated_if(negated: bool, expr: ScalarExpression) -> ScalarExpression {
    if negated { ScalarExpression::unary(UnaryOp::Not, expr) } else { expr }
}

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
    // SQL: `x BETWEEN a AND b` means `x >= a AND x <= b`.
    pub(super) fn lower_between(
        &self,
        operand: &Expr,
        [low, high]: [&Expr; 2],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let mut operands = [
            self.lower_operand(operand, cx)?,
            self.lower_operand(low, cx)?,
            self.lower_operand(high, cx)?,
        ];
        let grouped = self.comparison_scope(cx, span)?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        self.prepare_decimals(&mut operands, scope, span)?;
        let [operand, low, high] = operands;
        let at_least_low =
            self.compare_prepared(ComparisonOp::Gte, [operand.clone(), low], span, scope)?;
        let at_most_high =
            self.compare_prepared(ComparisonOp::Lte, [operand, high], span, scope)?;
        Ok(ScalarExpression::binary(BinaryOp::And, at_least_low, at_most_high))
    }

    // SQL: `x IN (a, b)` means `x = a OR x = b`.
    pub(super) fn lower_membership(
        &self,
        operand: &Expr,
        list: &[Expr],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let mut operands = std::iter::once(operand)
            .chain(list)
            .map(|e| self.membership_operand(e, cx))
            .collect::<Result<Vec<_>>>()?;
        let grouped = self.operand_scope(cx, span)?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        self.prepare_decimals(&mut operands, scope, span)?;
        let mut items = operands.into_iter();
        let left = items.next().ok_or_else(|| self.unsupported("empty IN list", span))?;
        let common = self.list_type(&left, items.as_slice(), scope, span)?;
        let mut comparisons = Vec::with_capacity(items.len());
        for item in items {
            let pair = if let Some(ty) = common
                && !is_column(&item)
            {
                [self.coerce_item(left.clone(), ty, span)?, self.coerce_item(item, ty, span)?]
            } else {
                [left.clone(), item]
            };
            comparisons.push(self.compare_prepared(ComparisonOp::Eq, pair, span, scope)?);
        }
        disjunction(comparisons).ok_or_else(|| self.unsupported("empty IN list", span))
    }

    fn membership_operand(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<Operand> {
        let expr = unwrap_nested(expr);
        let operand = self.lower_operand(expr, cx)?;
        let construct = "IN comparison on an opaque column";
        let grouped = self.operand_scope(cx, expr.span())?;
        let ty = self.operand_type(&operand, grouped.as_ref().unwrap_or(cx.scope), sql_type);
        self.reject_opaque([ty], construct, expr.span())?;
        let Operand::Typed { expr: value, .. } = &operand else { return Ok(operand) };
        if matches!(value, ScalarExpression::Literal(_))
            || self.column_ref(expr)?.is_some()
            || (cx.in_having() && is_column(&operand))
        {
            return Ok(operand);
        }
        if matches!(value, ScalarExpression::Unary { op: UnaryOp::Time(_), .. }) {
            return Ok(operand);
        }
        if let ScalarExpression::Unary { op: UnaryOp::Neg, expr } = value
            && matches!(expr.as_ref(), ScalarExpression::Literal(Literal::Int(_)))
        {
            return Ok(operand);
        }
        Err(self.unsupported("IN requires scalar columns or literals", expr.span()))
    }

    // PostgreSQL: groups two or more non-column items into an array with one common type.
    // Each item that reads a column is instead compared directly with the original operand.
    fn list_type(
        &self,
        left: &Operand,
        items: &[Operand],
        scope: &OutputSchema,
        span: Span,
    ) -> Result<Option<SqlType>> {
        if matches!(left, Operand::Interval(_)) {
            return Ok(None);
        }
        let independent =
            self.dialect.supports(crate::dialects::Extension::IndependentListComparisons);
        let constants = items.iter().filter(|item| !independent || !is_column(item));
        if independent && constants.clone().take(2).count() < 2 {
            return Ok(None);
        }
        let operands = std::iter::once(left).chain(constants);
        let has_parameter = operands.clone().any(|v| matches!(v, Operand::Parameter(_)));
        let mut types = operands.filter_map(|v| self.operand_type(v, scope, sql_type));
        let Some(first) = types.next() else {
            return Ok((!has_parameter
                && self.dialect.supports(crate::dialects::Extension::UnknownAsText))
            .then_some(SqlType::Text));
        };
        let incompatible = || self.unsupported("incompatible types in IN list", span);
        types
            .try_fold(first, |a, b| wider_type(self.dialect, a, b).ok_or_else(incompatible))
            .map(Some)
    }

    fn coerce_item(&self, item: Operand, ty: SqlType, span: Span) -> Result<Operand> {
        if matches!(item, Operand::Computed(_) | Operand::Interval(_)) {
            return Ok(item);
        }
        let value = self.resolve_operand(item, Some(ty))?;
        let ScalarExpression::Literal(literal) = &value else { return Ok(Operand::typed(value)) };
        if literal.sql_type() == Some(ty) {
            return Ok(Operand::typed(value));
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
        Ok(Operand::typed(ScalarExpression::Literal(converted)))
    }
}

fn is_column(value: &Operand) -> bool {
    matches!(value, Operand::Typed { expr: ScalarExpression::Column(_), .. })
}

fn disjunction(mut comparisons: Vec<ScalarExpression>) -> Option<ScalarExpression> {
    if comparisons.len() < 2 {
        return comparisons.pop();
    }
    let right_half = comparisons.split_off(comparisons.len() / 2);
    let left = disjunction(comparisons)?;
    let right = disjunction(right_half)?;
    Some(ScalarExpression::binary(BinaryOp::Or, left, right))
}
