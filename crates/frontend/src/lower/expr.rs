use sqlparser::ast::{
    BinaryOperator, Expr, Function, InTarget, Spanned, UnaryOperator, Value, ValueWithSpan,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, Numeric, OutputSchema, ScalarExpression, UnaryOp};

use crate::numeric::parse_numeric;

use super::aggregate::SelectAggregates;
use super::analyze::{ColumnBinding, Names};
use super::operators::{OperatorKind, Side, binary_operator, unary_operator};
use super::rewrite::{negated_if, unwrap_nested};
use super::scope::FromScope;
use super::{Lowerer, Result};

/// What an expression can see: the static types of its input, the scope its names bind in, and,
/// in a SELECT list, the aggregates of the query.
pub(super) struct ExprCx<'c> {
    pub(super) scope: &'c OutputSchema,
    pub(super) names: Names<'c>,
    pub(super) aggs: Option<&'c mut SelectAggregates>,
}

impl ExprCx<'_> {
    /// The plan expression reading `column`; a SELECT list also records it for the GROUP BY check.
    pub(super) fn read_column(&mut self, column: ColumnBinding) -> ScalarExpression {
        if let Some(aggs) = &mut self.aggs {
            aggs.record_column(column.clone());
        }
        ScalarExpression::Column(column.target)
    }
}

impl Lowerer<'_> {
    pub(super) fn lower_row_expr(
        &self,
        expr: &Expr,
        scope: &OutputSchema,
        from_scope: &FromScope,
    ) -> Result<ScalarExpression> {
        self.lower_expr(expr, &mut ExprCx { scope, names: Names::Local(from_scope), aggs: None })
    }

    pub(super) fn lower_select_expr(
        &self,
        expr: &Expr,
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<ScalarExpression> {
        let names = Names::Local(from_scope);
        self.lower_expr(expr, &mut ExprCx { scope, names, aggs: Some(aggs) })
    }

    pub(super) fn lower_expr(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<ScalarExpression> {
        let expr = unwrap_nested(expr);
        if let Some(column) = self.bind_column(expr, cx.names)? {
            return Ok(cx.read_column(column));
        }
        let span = expr.span();
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        match expr {
            Expr::Value(value) => Ok(ScalarExpression::Literal(self.lower_literal(value)?)),
            Expr::IsNull(inner) => {
                Ok(ScalarExpression::unary(UnaryOp::IsNull, self.lower_expr(inner, cx)?))
            }
            Expr::IsNotNull(inner) => {
                Ok(ScalarExpression::unary(UnaryOp::IsNotNull, self.lower_expr(inner, cx)?))
            }
            Expr::UnaryOp { op, expr: inner } => self.lower_unary_expr(*op, inner, span, cx),
            Expr::BinaryOp { left, op, right } => {
                self.lower_binary_expr(op, [left, right], span, cx)
            }
            Expr::In { expr: operand, target: InTarget::List(items), negated, global: false } => {
                let matches = self.lower_membership(operand, items, span, cx)?;
                Ok(negated_if(*negated, matches))
            }
            Expr::Like { expr, pattern, any: false, escape_char: None, negated } => {
                Ok(negated_if(*negated, self.lower_pattern(BinaryOp::Like, expr, pattern, cx)?))
            }
            Expr::ILike { expr, pattern, any: false, escape_char: None, negated } => {
                Ok(negated_if(*negated, self.lower_pattern(BinaryOp::ILike, expr, pattern, cx)?))
            }
            Expr::Between { expr: operand, negated, low, high } => {
                let in_range = self.lower_between(operand, [low, high], span, cx)?;
                Ok(negated_if(*negated, in_range))
            }
            Expr::Cast { .. } | Expr::TypedString(_) => self.lower_typed_constant(expr, cx),
            Expr::Function(func) => self.lower_function_expr(func, span, cx),
            _ => Err(self.unsupported("unsupported expression", span)),
        }
    }

    fn lower_unary_expr(
        &self,
        op: UnaryOperator,
        inner: &Expr,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        if is_min_i64_negation(op, inner) {
            return Ok(ScalarExpression::Literal(Literal::Int(i64::MIN)));
        }
        let Some(op) = unary_operator(op) else {
            return Err(self.unsupported(format!("unary operator `{op}`"), span));
        };
        let lowered = self.lower_expr(inner, cx)?;
        // PostgreSQL folds a minus sign applied to a numeric constant (or -i64::MIN, which
        // overflows bigint into numeric) into the constant.
        if op == UnaryOp::Neg {
            match &lowered {
                ScalarExpression::Literal(Literal::Numeric(value)) => {
                    return Ok(ScalarExpression::Literal(Literal::Numeric(value.negate())));
                }
                ScalarExpression::Literal(Literal::Int(i64::MIN)) => {
                    let positive = -i128::from(i64::MIN);
                    return Ok(ScalarExpression::Literal(Literal::Numeric(Numeric::from_i128(
                        positive,
                    ))));
                }
                ScalarExpression::Literal(_)
                | ScalarExpression::Column(_)
                | ScalarExpression::Unary { .. }
                | ScalarExpression::Binary { .. } => {}
            }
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
        let Some(kind) = binary_operator(op) else {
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
                let operands = [self.lower_operand(left, cx)?, self.lower_operand(right, cx)?];
                self.lower_comparison(comparison, operands, span, cx.scope)
            }
            OperatorKind::Arithmetic(op) | OperatorKind::Logical(op) => {
                let operands = [self.lower_operand(left, cx)?, self.lower_operand(right, cx)?];
                let [left, right] =
                    self.resolve_operands(operands, cx.scope, Self::resolve_arithmetic_operand)?;
                Ok(ScalarExpression::binary(op, left, right))
            }
        }
    }

    fn lower_function_expr(
        &self,
        func: &Function,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        self.reject_clock_function(func, span)?;
        if let Some(aggs) = &mut cx.aggs {
            return aggs.aggregate(self, func, None, cx.names.scope());
        }
        if func.over.is_some() {
            return Err(self.unsupported("window function (OVER)", span));
        }
        Err(self.unsupported(format!("function `{}` outside SELECT", func.name), span))
    }

    fn lower_literal(&self, value: &ValueWithSpan) -> Result<Literal> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        match &value.value {
            Value::Null => Ok(Literal::Null),
            Value::Boolean(value) => Ok(Literal::Bool(*value)),
            Value::SingleQuotedString(text) => Ok(Literal::Text(text.clone())),
            Value::Number(_, true) => {
                Err(self.unsupported("long integer literal suffix", value.span))
            }
            Value::Number(raw, false) => self.lower_number_literal(raw, value.span),
            _ => Err(self.unsupported("unsupported literal", value.span)),
        }
    }

    // PostgreSQL types a numeric constant with a decimal point or an exponent, or an integer
    // constant outside the bigint range, as numeric.
    fn lower_number_literal(&self, raw: &str, span: Span) -> Result<Literal> {
        if ["0x", "0X", "0b", "0B", "0o", "0O"].iter().any(|prefix| raw.starts_with(prefix)) {
            return Err(self.unsupported("non-decimal integer literal", span));
        }
        if !raw.contains(['.', 'e', 'E']) {
            let digits = raw.replace('_', "");
            if let Ok(value) = digits.parse::<i64>() {
                return Ok(Literal::Int(value));
            }
            return self.parse_number_literal(&digits, span);
        }
        self.parse_number_literal(raw, span)
    }

    fn parse_number_literal(&self, text: &str, span: Span) -> Result<Literal> {
        parse_numeric(text).map(Literal::Numeric).map_err(|source| self.numeric_error(source, span))
    }
}

// SQL parses -9223372036854775808 as unary minus on a positive literal exceeding i64::MAX.
fn is_min_i64_negation(op: UnaryOperator, inner: &Expr) -> bool {
    let Expr::Value(ValueWithSpan { value: Value::Number(raw, false), .. }) = unwrap_nested(inner)
    else {
        return false;
    };
    op == UnaryOperator::Minus
        && raw.replace('_', "").trim_start_matches('0') == "9223372036854775808"
}
