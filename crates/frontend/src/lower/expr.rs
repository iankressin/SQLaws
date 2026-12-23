use sqlparser::ast::{
    BinaryOperator, Expr, ExtractSyntax, Function, InTarget, Spanned, UnaryOperator, Value,
    ValueWithSpan,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, Numeric, OutputSchema, ScalarExpression, SqlType, UnaryOp};

use super::aggregate::{RowClause, SelectAggregates};
use super::analyze::{ColumnBinding, Names, sql_type};
use super::case::is_nullif;
use super::coalesce::is_coalesce;
use super::compare::Operand;
use super::operators::{OperatorKind, Side, binary_operator, unary_operator};
use super::rewrite::{negated_if, unwrap_nested};
use super::scope::{ColumnForm, FromScope};
use super::{Lowerer, Result, is_bare_comparison};
use crate::dialects::Extension;
use crate::schema::OpaqueNulls;

/// The aggregates an expression may call. HAVING runs after grouping, so it reads only grouping
/// columns, shares the aggregates of the SELECT list and types its operands by the grouped output.
pub(super) enum Aggregates<'c> {
    Rejected,
    Select(&'c mut SelectAggregates),
    Having(&'c mut SelectAggregates),
    /// The expression feeds an aggregate or a grouping key, and records the form of each column.
    Above {
        clause: RowClause,
        forms: &'c mut Vec<ColumnForm>,
    },
}

pub(super) struct ExprCx<'c> {
    pub(super) scope: &'c OutputSchema,
    pub(super) names: Names<'c>,
    pub(super) aggs: Aggregates<'c>,
}

impl ExprCx<'_> {
    pub(super) fn read_column(&mut self, column: ColumnBinding) -> ScalarExpression {
        match &mut self.aggs {
            Aggregates::Rejected => {}
            Aggregates::Select(aggs) | Aggregates::Having(aggs) => {
                aggs.record_column(column.clone());
            }
            Aggregates::Above { forms, .. } => forms.push(column.form),
        }
        column.target
    }

    pub(super) const fn in_having(&self) -> bool {
        matches!(self.aggs, Aggregates::Having(_))
    }
}

impl Lowerer<'_> {
    pub(super) fn lower_local_expr(
        &self,
        expr: &Expr,
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: Option<&mut SelectAggregates>,
    ) -> Result<ScalarExpression> {
        let aggs = aggs.map_or(Aggregates::Rejected, Aggregates::Select);
        self.lower_expr(expr, &mut ExprCx { scope, names: Names::Local(from_scope), aggs })
    }

    pub(super) fn lower_expr(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<ScalarExpression> {
        let expr = unwrap_nested(expr);
        if let Some(column) = self.bind_column(expr, cx.names)? {
            if let Aggregates::Having(aggs) = &cx.aggs {
                aggs.require_grouped(self, &column, cx.scope)?;
            }
            return Ok(cx.read_column(column));
        }
        // PostgreSQL: matches an expression with the grouping keys before its operands.
        if let Some(key) = self.repeated_key(expr, cx) {
            return Ok(key);
        }
        if let Some(parameter) = self.parameter_use(expr)? {
            return self.parameter_value(parameter, None);
        }
        if let Some(computed) = self.lower_computed_time(expr, cx)? {
            return self.resolve_operand(computed, None);
        }
        let span = expr.span();
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        match expr {
            Expr::Value(value) => Ok(ScalarExpression::Literal(self.lower_literal(value)?)),
            Expr::IsNull(inner) => self.lower_null_test(UnaryOp::IsNull, inner, cx),
            Expr::IsNotNull(inner) => self.lower_null_test(UnaryOp::IsNotNull, inner, cx),
            Expr::UnaryOp { op, expr: inner } => self.lower_unary_expr(*op, inner, span, cx),
            Expr::BinaryOp { left, op, right } => {
                self.lower_binary_expr(op, [left, right], span, cx)
            }
            Expr::In { expr: operand, target: InTarget::List(items), negated, global: false } => {
                Ok(negated_if(*negated, self.lower_membership(operand, items, span, cx)?))
            }
            Expr::Like { expr, pattern, any: false, escape_char: None, negated } => {
                Ok(negated_if(*negated, self.lower_pattern(BinaryOp::Like, expr, pattern, cx)?))
            }
            Expr::ILike { expr, pattern, any: false, escape_char: None, negated } => {
                Ok(negated_if(*negated, self.lower_pattern(BinaryOp::ILike, expr, pattern, cx)?))
            }
            Expr::Between { expr: operand, negated, low, high } => {
                Ok(negated_if(*negated, self.lower_between(operand, [low, high], span, cx)?))
            }
            Expr::Cast { .. } | Expr::TypedString(_) => self.lower_typed_constant(expr, cx),
            Expr::Function(func) => self.lower_function_expr(func, span, cx),
            Expr::Case { .. } => self.lower_case(expr, cx),
            Expr::Interval(_) => {
                Err(self.unsupported("INTERVAL outside date/time arithmetic", span))
            }
            Expr::Extract { field, syntax: ExtractSyntax::From, expr: source } => {
                self.lower_extract(field, source, span, cx)
            }
            Expr::Subquery(query) => {
                self.scalar_value(query, cx.names.scope()).map(|value| value.expr.clone())
            }
            _ => Err(self.unsupported("unsupported expression", span)),
        }
    }

    /// The grouping key that `expr` repeats in a `SELECT` or `HAVING` that groups by expressions.
    pub(super) fn repeated_key(&self, expr: &Expr, cx: &ExprCx<'_>) -> Option<ScalarExpression> {
        let (Aggregates::Select(aggs) | Aggregates::Having(aggs)) = &cx.aggs else { return None };
        if !aggs.groups_expressions() {
            return None;
        }
        aggs.grouping_key(self, expr, cx.names.scope())
    }

    pub(super) fn grouped_scope(
        &self,
        cx: &ExprCx<'_>,
        span: Span,
    ) -> Result<Option<OutputSchema>> {
        match &cx.aggs {
            Aggregates::Select(aggs) | Aggregates::Having(aggs) if aggs.is_aggregate() => {
                aggs.output_schema(self, span).map(Some)
            }
            Aggregates::Rejected
            | Aggregates::Select(_)
            | Aggregates::Having(_)
            | Aggregates::Above { .. } => Ok(None),
        }
    }

    pub(super) fn operand_scope(
        &self,
        cx: &ExprCx<'_>,
        span: Span,
    ) -> Result<Option<OutputSchema>> {
        if cx.in_having() { self.grouped_scope(cx, span) } else { Ok(None) }
    }

    pub(super) fn comparison_scope(
        &self,
        cx: &ExprCx<'_>,
        span: Span,
    ) -> Result<Option<OutputSchema>> {
        if self.dialect.max_decimal_precision().is_some() {
            self.grouped_scope(cx, span)
        } else {
            self.operand_scope(cx, span)
        }
    }

    fn lower_null_test(
        &self,
        op: UnaryOp,
        inner: &Expr,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        if self.defer_untyped_null_test(inner)? {
            return Ok(ScalarExpression::unary(op, ScalarExpression::Literal(Literal::Null)));
        }
        let value = self.lower_expr(inner, cx)?;
        // PostgreSQL: a partially NULL composite satisfies neither IS NULL nor IS NOT NULL.
        if self.opaque_nulls == OpaqueNulls::Unconfirmed {
            let grouped = self.grouped_scope(cx, inner.span())?;
            let scope = grouped.as_ref().unwrap_or(cx.scope);
            self.reject_opaque(
                [sql_type(scope, &value)],
                "NULL test on an opaque value without confirmed [session].opaque_nulls = \"scalar\"",
                inner.span(),
            )?;
        }
        Ok(ScalarExpression::unary(op, value))
    }

    fn lower_unary_expr(
        &self,
        op: UnaryOperator,
        inner: &Expr,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        if op == UnaryOperator::Minus && !self.dialect.supports(Extension::Arithmetic) {
            let Expr::Value(ValueWithSpan { value: Value::Number(raw, false), .. }) =
                unwrap_nested(inner)
            else {
                return Err(self.unsupported("negation with possible overflow", span));
            };
            return self
                .lower_number_literal(&format!("-{raw}"), span)
                .map(ScalarExpression::Literal);
        }
        if let Some(literal) = signed_boundary(op, inner) {
            return Ok(ScalarExpression::Literal(literal));
        }
        let Some(op) = unary_operator(op) else {
            return Err(self.unsupported(format!("unary operator `{op}`"), span));
        };
        if op == UnaryOp::Neg && is_untyped_literal(inner) {
            return Err(self.unsupported("ambiguous unary `-` on an untyped literal", span));
        }
        if op == UnaryOp::Not {
            self.expect_type(inner, SqlType::Bool)?;
        }
        let lowered = self.lower_expr(inner, cx)?;
        if op == UnaryOp::Neg
            && let ScalarExpression::Literal(Literal::Numeric(value)) = &lowered
        {
            return Ok(ScalarExpression::Literal(Literal::Numeric(value.negate())));
        }
        Ok(ScalarExpression::unary(op, lowered))
    }

    fn lower_binary_expr(
        &self,
        op: &BinaryOperator,
        [left, right]: [&Expr; 2],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let Some(kind) = binary_operator(op).filter(|kind| kind.available(self.dialect)) else {
            return Err(self.unsupported_operator(op, span));
        };
        match kind {
            OperatorKind::Containment { element: Side::Left } => {
                self.lower_containment(left, right, span, cx)
            }
            OperatorKind::Containment { element: Side::Right } => {
                self.lower_containment(right, left, span, cx)
            }
            OperatorKind::Comparison(comparison) => {
                if is_bare_comparison(left) || is_bare_comparison(right) {
                    return Err(self.unsupported("unparenthesized chained comparison", span));
                }
                let operands = [self.lower_operand(left, cx)?, self.lower_operand(right, cx)?];
                if [left, right].iter().any(|side| matches!(unwrap_nested(side), Expr::Subquery(_)))
                {
                    let types =
                        operands.each_ref().map(|v| self.operand_type(v, cx.scope, sql_type));
                    self.reject_opaque(types, "opaque scalar comparison operand", span)?;
                }
                let grouped = self.comparison_scope(cx, span)?;
                self.lower_comparison(
                    comparison,
                    operands,
                    span,
                    grouped.as_ref().unwrap_or(cx.scope),
                )
            }
            OperatorKind::Arithmetic(op) => {
                let value = self.lower_arithmetic(op, [left, right], span, cx)?;
                self.resolve_operand(value, None)
            }
            OperatorKind::Logical(op) => {
                self.expect_type(left, SqlType::Bool)?;
                self.expect_type(right, SqlType::Bool)?;
                let operands = [self.lower_operand(left, cx)?, self.lower_operand(right, cx)?];
                self.lower_operator(op, operands, span, cx)
            }
        }
    }

    pub(super) fn lower_arithmetic(
        &self,
        op: BinaryOp,
        [left, right]: [&Expr; 2],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<Operand> {
        if is_untyped_literal(left) && is_untyped_literal(right) {
            let construct = format!("ambiguous `{op}` on two untyped literals");
            return Err(self.unsupported(construct, span));
        }
        let operands = [self.lower_operand(left, cx)?, self.lower_operand(right, cx)?];
        if op == BinaryOp::Sub && self.dialect.supports(Extension::Intervals) {
            let grouped = self.grouped_scope(cx, span)?;
            let scope = grouped.as_ref().unwrap_or(cx.scope);
            if let Some(difference) = self.difference(operands.each_ref(), scope, span)? {
                return Ok(difference);
            }
        }
        self.lower_operator(op, operands, span, cx).map(Operand::typed)
    }

    fn lower_operator(
        &self,
        op: BinaryOp,
        operands: [Operand; 2],
        span: Span,
        cx: &ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let grouped = self.operand_scope(cx, span)?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        let [left, right] =
            self.resolve_operands(operands, scope, Self::resolve_arithmetic_operand)?;
        Ok(ScalarExpression::binary(op, left, right))
    }

    fn lower_function_expr(
        &self,
        func: &Function,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        if is_coalesce(func) {
            return self.lower_coalesce(func, cx);
        }
        if is_nullif(func) {
            return self.lower_nullif(func, cx);
        }
        self.reject_clock_function(func, span)?;
        if self.is_scalar_function(func) {
            let construct = format!("{} outside date/time arithmetic", func.name);
            return Err(self.unsupported(construct, span));
        }
        match &mut cx.aggs {
            Aggregates::Select(aggs) => aggs.aggregate(self, func, None, cx.names.scope()),
            Aggregates::Having(aggs) => {
                let column = aggs.order_aggregate(self, func, cx.names.scope())?;
                Ok(ScalarExpression::Column(column))
            }
            Aggregates::Above { clause, .. } => Err(self.unsupported_row_function(func, *clause)),
            Aggregates::Rejected if func.over.is_some() => {
                Err(self.unsupported("window function (OVER)", span))
            }
            Aggregates::Rejected => {
                Err(self.unsupported(format!("function `{}` outside SELECT", func.name), span))
            }
        }
    }

    pub(super) fn lower_literal(&self, value: &ValueWithSpan) -> Result<Literal> {
        let span = value.span;
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        match &value.value {
            Value::Null => Ok(Literal::Null),
            Value::Boolean(value) => Ok(Literal::Bool(*value)),
            Value::SingleQuotedString(text) => Ok(Literal::Text(text.clone())),
            Value::Number(_, true) => Err(self.unsupported("long integer literal suffix", span)),
            Value::Number(raw, false) => self.lower_number_literal(raw, span),
            _ => Err(self.unsupported("unsupported literal", span)),
        }
    }

    // PostgreSQL: types a numeric constant with a decimal point or an exponent, or an integer
    // constant outside the bigint range, as numeric.
    fn lower_number_literal(&self, raw: &str, span: Span) -> Result<Literal> {
        if ["0x", "0X", "0b", "0B", "0o", "0O"].iter().any(|prefix| raw.starts_with(prefix)) {
            return Err(self.unsupported("non-decimal integer literal", span));
        }
        let integer = !raw.contains(['.', 'e', 'E']);
        if integer {
            let wide = self.dialect.supports(Extension::WideIntegerLiterals);
            let text = if wide { raw.replace('_', "") } else { raw.to_owned() };
            if let Ok(value) = text.parse::<i64>()
                && self.dialect.integer_fits(value)
            {
                return Ok(Literal::Int(value));
            }
            if !wide {
                return Err(self.unsupported("integer literal outside the input domain", span));
            }
            return self.parse_numeric_text(&text, span).map(Literal::Numeric);
        }
        self.parse_numeric_text(raw, span).map(Literal::Numeric)
    }
}

fn is_untyped_literal(expr: &Expr) -> bool {
    matches!(
        unwrap_nested(expr),
        Expr::Value(ValueWithSpan { value: Value::Null | Value::SingleQuotedString(_), .. })
    )
}

// PostgreSQL: folds consecutive literal signs before typing 2^31 and 2^63.
// A cast ends the literal, so negating a typed bigint keeps the bigint type.
fn signed_boundary(op: UnaryOperator, inner: &Expr) -> Option<Literal> {
    if op != UnaryOperator::Minus {
        return None;
    }
    let mut negative = true;
    let mut value = unwrap_nested(inner);
    while let Expr::UnaryOp { op: UnaryOperator::Minus, expr } = value {
        negative = !negative;
        value = unwrap_nested(expr);
    }
    let Expr::Value(ValueWithSpan { value: Value::Number(raw, false), .. }) = value else {
        return None;
    };
    let magnitude = raw.replace('_', "").parse::<i128>().ok()?;
    if magnitude != -i128::from(i32::MIN) && magnitude != -i128::from(i64::MIN) {
        return None;
    }
    let signed = if negative { -magnitude } else { magnitude };
    Some(
        i64::try_from(signed)
            .map_or_else(|_| Literal::Numeric(Numeric::from_i128(signed)), Literal::Int),
    )
}
