//! Precision and scale for exact literals, casts and whole predicates.

use sqlparser::ast::{Expr, Spanned, UnaryOperator, Value, ValueWithSpan};
use sqlparser::tokenizer::Span;
use sqlws_ir::{Literal, Numeric, NumericTypmod, OutputSchema, ScalarExpression, SqlType};

use super::analyze::operator_type;
use super::cast_type::CastTarget;
use super::compare::Operand;
use super::parse::single_quoted_value;
use super::rewrite::unwrap_nested;
use super::{Lowerer, Result};

impl Lowerer<'_> {
    pub(super) fn parse_numeric_text(&self, text: &str, span: Span) -> Result<Numeric> {
        self.dialect.parse_numeric(text).map_err(|source| self.numeric_error(source, span))
    }

    // SQL: literal scale comes from the spelling, including trailing zeroes.
    pub(super) fn literal_modifier(
        &self,
        expr: &Expr,
        lowered: &ScalarExpression,
    ) -> Result<Option<NumericTypmod>> {
        let ScalarExpression::Literal(literal) = lowered else { return Ok(None) };
        self.decimal_modifier(expr, literal)
    }

    fn decimal_modifier(&self, expr: &Expr, literal: &Literal) -> Result<Option<NumericTypmod>> {
        if self.dialect.max_decimal_precision().is_none()
            || literal.sql_type() != Some(SqlType::Numeric)
        {
            return Ok(None);
        }
        let expr = unwrap_nested(expr);
        if let Some(parameter) = self.parameter_use(expr)? {
            return self.parameter_modifier(parameter);
        }
        if let Expr::Cast { data_type, .. } = expr {
            return CastTarget::from_data_type(data_type)
                .map(|target| target.and_then(|t| t.typmod))
                .map_err(|error| self.numeric_error(error, expr.span()));
        }
        let unsigned = if let Expr::UnaryOp { op: UnaryOperator::Minus, expr } = expr {
            unwrap_nested(expr)
        } else {
            expr
        };
        let (text, span) = if let Expr::TypedString(literal) = expr {
            let Some(raw) = single_quoted_value(&literal.value) else { return Ok(None) };
            (raw, expr.span())
        } else if let Expr::Value(ValueWithSpan { value: Value::Number(raw, false), span }) =
            unsigned
        {
            (raw.as_str(), *span)
        } else {
            return Ok(None);
        };
        self.dialect.decimal_modifier(text).map_err(|error| self.numeric_error(error, span))
    }

    pub(super) fn exact_decimal(
        &self,
        value: &Literal,
        source: &Expr,
        target: NumericTypmod,
        span: Span,
    ) -> Result<Option<Numeric>> {
        let (number, scale) = if let Literal::Text(text) = value {
            (self.parse_numeric_text(text, span)?, None)
        } else {
            let Some(number) = numeric_value(value) else { return Ok(None) };
            let scale = self.decimal_modifier(source, value)?.map_or(0, NumericTypmod::scale);
            (number, Some(scale))
        };
        Ok(self.dialect.represents_exactly(&number, scale, target).then_some(number))
    }

    // SQL: a predicate with a single comparison type must accommodate all operands
    // before IN or BETWEEN is expanded into binary comparisons.
    pub(super) fn prepare_decimals(
        &self,
        operands: &mut [Operand],
        scope: &OutputSchema,
        span: Span,
    ) -> Result<()> {
        let Some(max_precision) = self.dialect.max_decimal_precision() else { return Ok(()) };
        if !operands
            .iter()
            .any(|op| self.operand_type(op, scope, operator_type) == Some(SqlType::Numeric))
        {
            return Ok(());
        }
        let incompatible =
            || self.unsupported("decimal comparison requiring an unmodeled coercion", span);
        let mut column_type = None;
        let mut literal_scale = 0;
        for operand in operands.iter_mut() {
            if let Operand::Parameter(parameter) = *operand {
                let expr = self.parameter_value(parameter, Some(SqlType::Numeric))?;
                let typmod = self.parameter_modifier(parameter)?;
                *operand = Operand::Typed { expr, typmod };
            }
            let Operand::Typed { expr, typmod } = operand else { return Err(incompatible()) };
            if matches!(expr, ScalarExpression::Literal(_)) {
                literal_scale = literal_scale.max(typmod.map_or(0, NumericTypmod::scale));
                continue;
            }
            let current = sqlws_ir::expression_type(scope, expr)
                .ok()
                .flatten()
                .and_then(|ty| ty.typmod)
                .ok_or_else(incompatible)?;
            if column_type.replace(current).is_some_and(|other| other != current) {
                return Err(incompatible());
            }
        }
        let target = match column_type {
            Some(modifier) if modifier.scale() < literal_scale => return Err(incompatible()),
            Some(modifier) => modifier,
            None => NumericTypmod::new(max_precision, literal_scale).map_err(|_| incompatible())?,
        };
        if operands.iter().all(|op| self.literal_fits(op, target)) {
            Ok(())
        } else {
            Err(incompatible())
        }
    }

    fn literal_fits(&self, operand: &Operand, target: NumericTypmod) -> bool {
        let Operand::Typed { expr: ScalarExpression::Literal(value), typmod } = operand else {
            return true;
        };
        let scale = typmod.map_or(0, NumericTypmod::scale);
        value.is_null()
            || numeric_value(value)
                .is_some_and(|n| self.dialect.represents_exactly(&n, Some(scale), target))
    }
}

pub(super) fn numeric_value(value: &Literal) -> Option<Numeric> {
    match value {
        Literal::Numeric(n) => Some(n.clone()),
        Literal::Int(n) => Some(Numeric::from_i64(*n)),
        Literal::Null
        | Literal::TypedNull(_)
        | Literal::Text(_)
        | Literal::Bool(_)
        | Literal::Date(_)
        | Literal::Timestamp(_)
        | Literal::TimestampTz(_) => None,
    }
}
