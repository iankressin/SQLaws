use std::collections::BTreeMap;

use sqlparser::ast::{
    BinaryOperator, Expr, Function, InTarget, Spanned, UnaryOperator, Value, ValueWithSpan,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, IrError, Literal, Numeric, OutputSchema, RelationName,
    ScalarExpression, SchemaName, TableQualifier, UnaryOp,
};

use crate::numeric::parse_numeric;

use super::aggregate::SelectAggregates;
use super::compare::ComparisonOp;
use super::scope::FromScope;
use super::{Lowerer, Result, normalize_ident};

enum ExprTarget<'a> {
    Row,
    Select(&'a mut SelectAggregates),
    Correlated { outer: &'a FromScope, targets: &'a BTreeMap<ColumnRef, ColumnRef> },
}

pub(super) struct ExprCx<'c> {
    pub(super) scope: &'c OutputSchema,
    pub(super) from_scope: &'c FromScope,
    target: ExprTarget<'c>,
}

impl<'c> ExprCx<'c> {
    pub(super) fn correlated(
        scope: &'c OutputSchema,
        from_scope: &'c FromScope,
        outer: &'c FromScope,
        targets: &'c BTreeMap<ColumnRef, ColumnRef>,
    ) -> Self {
        Self { scope, from_scope, target: ExprTarget::Correlated { outer, targets } }
    }

    pub(super) fn resolve_ref(&self, col: ColumnRef) -> std::result::Result<ColumnRef, IrError> {
        let ExprTarget::Correlated { outer, targets } = &self.target else {
            return self.from_scope.resolve_ref(col);
        };
        let Some(inner) = self.from_scope.lookup(&col)? else {
            return Ok(outer.bound(&col)?.target.clone());
        };
        targets.get(&inner.target).cloned().ok_or(IrError::UnknownColumn(col))
    }
}

impl Lowerer<'_> {
    pub(super) fn lower_row_expr(
        &self,
        expr: &Expr,
        scope: &OutputSchema,
        from_scope: &FromScope,
    ) -> Result<ScalarExpression> {
        self.lower_expr(expr, &mut ExprCx { scope, from_scope, target: ExprTarget::Row })
    }

    pub(super) fn lower_select_expr(
        &self,
        expr: &Expr,
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<ScalarExpression> {
        self.lower_expr(expr, &mut ExprCx { scope, from_scope, target: ExprTarget::Select(aggs) })
    }

    pub(super) fn lower_expr(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<ScalarExpression> {
        if let Some(col_ref) = self.column_ref(expr)? {
            let form = cx.from_scope.column_form(&col_ref);
            let col_ref =
                cx.resolve_ref(col_ref).map_err(|source| self.ir_error(source, expr.span()))?;
            if let ExprTarget::Select(aggs) = &mut cx.target {
                aggs.record_column(col_ref.clone(), expr.span(), form);
            }
            return Ok(ScalarExpression::Column(col_ref));
        }
        let span = expr.span();
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        match expr {
            Expr::Value(value) => Ok(ScalarExpression::Literal(self.lower_literal(value)?)),
            Expr::Nested(inner) => self.lower_expr(inner, cx),
            Expr::IsNull(inner) => Ok(unary(UnaryOp::IsNull, self.lower_expr(inner, cx)?)),
            Expr::IsNotNull(inner) => Ok(unary(UnaryOp::IsNotNull, self.lower_expr(inner, cx)?)),
            Expr::UnaryOp { op, expr: inner } => self.lower_unary_expr(*op, inner, span, cx),
            Expr::BinaryOp { left, op: BinaryOperator::ArrowAt, right } => {
                self.lower_containment(left, right, span, cx)
            }
            Expr::BinaryOp { left, op: BinaryOperator::AtArrow, right } => {
                self.lower_containment(right, left, span, cx)
            }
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
        let op = self.lower_unary_op(op, span)?;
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
        Ok(unary(op, lowered))
    }

    fn lower_binary_expr(
        &self,
        op: &BinaryOperator,
        [left, right]: [&Expr; 2],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let op = self.lower_binary_op(op, span)?;
        let left = self.lower_operand(left, cx)?;
        let right = self.lower_operand(right, cx)?;
        if let Some(comparison) = ComparisonOp::from_binary_op(op) {
            return self.lower_comparison(comparison, [left, right], span, cx.scope);
        }
        let [left, right] = self.resolve_arithmetic_operands([left, right], cx.scope)?;
        Ok(ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) })
    }

    // SQL `x BETWEEN a AND b` means `x >= a AND x <= b`, each comparison typed on its own.
    fn lower_between(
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
        Ok(ScalarExpression::Binary {
            op: BinaryOp::And,
            left: Box::new(at_least_low),
            right: Box::new(at_most_high),
        })
    }

    fn lower_function_expr(
        &self,
        func: &Function,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        self.reject_clock_function(func, span)?;
        match &mut cx.target {
            ExprTarget::Select(aggs) => aggs.aggregate(self, func, None, cx.from_scope),
            ExprTarget::Row | ExprTarget::Correlated { .. } if func.over.is_some() => {
                Err(self.unsupported("window function (OVER)", span))
            }
            ExprTarget::Row | ExprTarget::Correlated { .. } => {
                Err(self.unsupported(format!("function `{}` outside SELECT", func.name), span))
            }
        }
    }

    pub(super) fn reject_clock_function(&self, func: &Function, span: Span) -> Result<()> {
        let Some(name) = clock_function_name(func) else {
            return Ok(());
        };
        let construct = format!("`{name}`, which depends on the current time");
        Err(self.unsupported(construct, span))
    }

    pub(super) fn column_ref(&self, expr: &Expr) -> Result<Option<ColumnRef>> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let idents = match expr {
            Expr::Identifier(ident) => std::slice::from_ref(ident),
            Expr::CompoundIdentifier(idents) => idents.as_slice(),
            _ => return Ok(None),
        };
        if let Some(name) = idents.first()
            && super::order::reserved_name(name)
        {
            return Err(self.unsupported("unquoted reserved word in column reference", name.span));
        }
        match idents {
            [column] => Ok(Some(ColumnRef::unqualified(ColumnName::new(normalize_ident(column))))),
            [table, column] => Ok(Some(ColumnRef::qualified(
                RelationName::new(normalize_ident(table)),
                ColumnName::new(normalize_ident(column)),
            ))),
            [schema, table, column] => Ok(Some(ColumnRef::qualified(
                TableQualifier::qualified(
                    SchemaName::new(normalize_ident(schema)),
                    RelationName::new(normalize_ident(table)),
                ),
                ColumnName::new(normalize_ident(column)),
            ))),
            _ => {
                Err(self
                    .unsupported("multi-part identifier with more than three parts", expr.span()))
            }
        }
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

    fn lower_unary_op(&self, op: UnaryOperator, span: Span) -> Result<UnaryOp> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        match op {
            UnaryOperator::Not => Ok(UnaryOp::Not),
            UnaryOperator::Minus => Ok(UnaryOp::Neg),
            _ => Err(self.unsupported(format!("unary operator `{op}`"), span)),
        }
    }

    pub(super) fn lower_binary_op(&self, op: &BinaryOperator, span: Span) -> Result<BinaryOp> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let lowered = match op {
            BinaryOperator::Eq => BinaryOp::Eq,
            BinaryOperator::NotEq => BinaryOp::Neq,
            BinaryOperator::Lt => BinaryOp::Lt,
            BinaryOperator::LtEq => BinaryOp::Lte,
            BinaryOperator::Gt => BinaryOp::Gt,
            BinaryOperator::GtEq => BinaryOp::Gte,
            BinaryOperator::And => BinaryOp::And,
            BinaryOperator::Or => BinaryOp::Or,
            BinaryOperator::Plus => BinaryOp::Add,
            BinaryOperator::Minus => BinaryOp::Sub,
            _ => return Err(self.unsupported(format!("binary operator `{op}`"), span)),
        };
        Ok(lowered)
    }
}

const CLOCK_FUNCTIONS: [&str; 10] = [
    "now",
    "current_timestamp",
    "current_date",
    "current_time",
    "localtimestamp",
    "localtime",
    "transaction_timestamp",
    "statement_timestamp",
    "clock_timestamp",
    "timeofday",
];

fn clock_function_name(func: &Function) -> Option<String> {
    let name = func.name.0.last()?.as_ident()?.value.to_ascii_lowercase();
    CLOCK_FUNCTIONS.contains(&name.as_str()).then_some(name)
}

pub(super) fn unwrap_nested(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

fn unary(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Unary { op, expr: Box::new(expr) }
}

fn negated_if(negated: bool, expr: ScalarExpression) -> ScalarExpression {
    if negated { unary(UnaryOp::Not, expr) } else { expr }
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
