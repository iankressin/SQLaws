use sqlparser::ast::{CastKind, DataType, Expr, Spanned, TypedString, ValueWithSpan};
use sqlparser::tokenizer::Span;
use sqlws_ir::{Literal, Numeric, ScalarExpression, SqlType, UnaryOp};

use super::analyze::ColumnBinding;
use super::cast_type::{CastTarget, CastType, ExplicitCast};
use super::expr::ExprCx;
use super::functions::range_type_named;
use super::parameters::ParameterUse;
use super::parse::{single_quoted, single_quoted_value};
use super::range::RangeType;
use super::rewrite::unwrap_nested;
use super::temporal::{TemporalType, TemporalValue};
use super::{Lowerer, Result};
use crate::error::FrontendError;
use crate::numeric::{IntegerTarget, cast_numeric_to_integer};

#[derive(Clone, Copy, Debug)]
pub(super) struct TypedConstant<'e> {
    pub(super) data_type: &'e DataType,
    pub(super) operand: ConstantOperand<'e>,
    pub(super) span: Span,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ConstantOperand<'e> {
    Text(&'e ValueWithSpan),
    Expr(&'e Expr),
}

impl Lowerer<'_> {
    pub(super) fn typed_constant<'e>(&self, expr: &'e Expr) -> Result<Option<TypedConstant<'e>>> {
        let span = expr.span();
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let constant = match expr {
            Expr::Cast { kind, expr: operand, data_type, format } => {
                let clauses = [
                    (format.is_some().then_some(span), "CAST ... FORMAT"),
                    (is_fallible_cast(kind).then_some(span), "TRY_CAST/SAFE_CAST"),
                ];
                self.reject_clauses(span, clauses)?;
                TypedConstant { data_type, operand: ConstantOperand::Expr(operand), span }
            }
            Expr::TypedString(TypedString { data_type, value, uses_odbc_syntax }) => {
                if *uses_odbc_syntax {
                    return Err(self.unsupported("ODBC literal syntax", span));
                }
                TypedConstant { data_type, operand: ConstantOperand::Text(value), span }
            }
            _ => return Ok(None),
        };
        Ok(Some(constant))
    }

    pub(super) fn lower_typed_constant(
        &self,
        expr: &Expr,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let Some(constant) = self.typed_constant(expr)? else {
            return Err(self.unsupported("unsupported expression", expr.span()));
        };
        if range_type_of(constant.data_type).is_some() {
            return Err(self.unsupported("range value outside `<@`/`@>`", constant.span));
        }
        let target = CastTarget::from_data_type(constant.data_type)
            .map_err(|source| self.numeric_error(source, constant.span))?;
        let Some(target) = target else {
            return Err(self.unsupported(format!("cast to {}", constant.data_type), constant.span));
        };
        match constant.operand {
            ConstantOperand::Text(value) => {
                let Some(text) = single_quoted_value(value) else {
                    return Err(self.unsupported("typed literal without a string", value.span));
                };
                self.text_constant(target, text, value.span, constant.span)
            }
            ConstantOperand::Expr(operand) => {
                if let Some(parameter) = self.parameter_use(operand)? {
                    return self.cast_parameter(parameter, target, &constant);
                }
                self.lower_cast(operand, target, constant.span, cx)
            }
        }
    }

    fn lower_cast(
        &self,
        operand: &Expr,
        target: CastTarget,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let operand = unwrap_nested(operand);
        if let Some((text, text_span)) = single_quoted(operand) {
            return self.text_constant(target, text, text_span, span);
        }
        if let Some(column) = self.bind_column(operand, cx.names)? {
            return self.cast_column(column, target, cx);
        }
        let literal = match self.lower_expr(operand, cx)? {
            ScalarExpression::Literal(literal) => Some(literal),
            ScalarExpression::Unary { op: UnaryOp::Neg, expr } => {
                negated_integer(&expr).filter(|_| target.ty == CastType::Numeric)
            }
            ScalarExpression::Unary { .. }
            | ScalarExpression::Binary { .. }
            | ScalarExpression::Parameter(_)
            | ScalarExpression::Column(_) => None,
        };
        let Some(literal) = literal else {
            let construct = format!("cast of a non-constant expression to {}", target.ty);
            return Err(self.unsupported(construct, operand.span()));
        };
        self.cast_literal(&literal, target, span)
    }

    // PostgreSQL gives an undeclared parameter the type it is cast to, so such a cast only applies
    // the type's modifier, such as the scale of numeric(10, 2) or the length of varchar(5).
    fn cast_parameter(
        &self,
        parameter: ParameterUse,
        target: CastTarget,
        constant: &TypedConstant<'_>,
    ) -> Result<ScalarExpression> {
        let ty = target.ty.sql_type();
        if limits_length(constant.data_type) {
            let problem = format!("cast to {}", constant.data_type);
            return Err(self.unsupported_parameter(parameter, &problem));
        }
        let value = self.parameter_value(parameter, Some(ty))?;
        let ScalarExpression::Literal(literal) = &value else {
            let declared = self.known_parameter_type(parameter);
            if declared == Some(ty) && target.rounding.is_none() && target.typmod.is_none() {
                return Ok(value);
            }
            let problem = format!("cast to {} (give it a fixed value)", constant.data_type);
            return Err(self.unsupported_parameter(parameter, &problem));
        };
        if matches!(literal, Literal::Int(_) | Literal::Numeric(_)) {
            let cast = self.cast_numeric_literal(literal, target, constant.span)?;
            return Ok(ScalarExpression::Literal(cast));
        }
        if literal.sql_type() == Some(ty) && target.rounding.is_none() {
            return Ok(value);
        }
        self.cast_literal(literal, target, constant.span)
    }

    fn cast_column(
        &self,
        column: ColumnBinding,
        target: CastTarget,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let source_type = cx.scope.resolve(&column.target).ok().map(|source| source.ty.sql);
        let is_noop = target.is_identity_on_own_type()
            && source_type.is_none_or(|ty| ty == target.ty.sql_type());
        if !is_noop {
            let construct = format!("cast of column `{}` to {}", column.reference, target.ty);
            return Err(self.unsupported(construct, column.span));
        }
        Ok(cx.read_column(column))
    }

    fn cast_literal(
        &self,
        literal: &Literal,
        target: CastTarget,
        span: Span,
    ) -> Result<ScalarExpression> {
        // SQL: a cast of NULL is a NULL of the target type, but PostgreSQL resolves the cast from
        // the source type when it parses the query, so a source/target pair without a cast is an
        // error even though no value is converted.
        if literal.is_null() {
            if let Some(source) = literal.sql_type() {
                self.require_explicit_cast(source, target.ty, span)?;
            }
            return Ok(ScalarExpression::Literal(Literal::TypedNull(target.ty.sql_type())));
        }
        if let Some(source) = literal.sql_type()
            && (source == SqlType::Numeric || target.ty == CastType::Numeric)
        {
            self.require_explicit_cast(source, target.ty, span)?;
            return self.cast_numeric_literal(literal, target, span).map(ScalarExpression::Literal);
        }
        let value = TemporalValue::from_literal(literal).zip(target.temporal_type());
        let Some((value, temporal_type)) = value else {
            return Err(self.unsupported_literal_cast(literal, target.ty, span));
        };
        self.convert(value, temporal_type, target.rounding, span)
    }

    fn unsupported_literal_cast(
        &self,
        literal: &Literal,
        target: CastType,
        span: Span,
    ) -> FrontendError {
        let source = literal.sql_type().map_or_else(String::new, |ty| format!(" {ty}"));
        self.unsupported(format!("cast of{source} literal to {target}"), span)
    }

    pub(super) fn require_explicit_cast(
        &self,
        source: SqlType,
        target: CastType,
        span: Span,
    ) -> Result<()> {
        match target.explicit_cast_from(source) {
            ExplicitCast::Exists => Ok(()),
            ExplicitCast::Missing => {
                Err(FrontendError::InvalidCast { from: source, to: target, span: self.span(span) })
            }
            ExplicitCast::DependsOnIntegerWidth => {
                let construct = format!(
                    "cast of {source} to {target} (PostgreSQL casts only a 4-byte integer to \
                     boolean, and sqlws INT does not keep the width)"
                );
                Err(self.unsupported(construct, span))
            }
        }
    }

    // PostgreSQL converts an integer to numeric exactly and a numeric to smallint, integer or
    // bigint by rounding half away from zero, failing on NaN, infinities and out-of-range values.
    fn cast_numeric_literal(
        &self,
        literal: &Literal,
        target: CastTarget,
        span: Span,
    ) -> Result<Literal> {
        let unsupported = || self.unsupported_literal_cast(literal, target.ty, span);
        let value = match literal {
            Literal::Int(value) => Numeric::from_i64(*value),
            Literal::Numeric(value) => value.clone(),
            Literal::Null
            | Literal::TypedNull(_)
            | Literal::Bool(_)
            | Literal::Text(_)
            | Literal::Date(_)
            | Literal::Timestamp(_)
            | Literal::TimestampTz(_) => return Err(unsupported()),
        };
        let integer = match target.ty {
            CastType::Numeric => {
                return self.fit_to_typmod(value, target, span).map(Literal::Numeric);
            }
            CastType::SmallInt => IntegerTarget::SmallInt,
            CastType::Int => IntegerTarget::Int,
            CastType::BigInt => IntegerTarget::BigInt,
            CastType::Bool
            | CastType::Text
            | CastType::Date
            | CastType::Timestamp
            | CastType::TimestampTz => return Err(unsupported()),
        };
        cast_numeric_to_integer(&value, integer)
            .map(Literal::Int)
            .map_err(|source| self.numeric_error(source, span))
    }

    // PostgreSQL rounds a value cast to numeric(p, s) half away from zero to s fractional digits,
    // then rejects it unless its absolute value is below 10^(p - s).
    fn fit_to_typmod(&self, value: Numeric, target: CastTarget, span: Span) -> Result<Numeric> {
        let Some(typmod) = target.typmod else { return Ok(value) };
        value.apply_typmod(typmod).map_err(|source| self.numeric_error(source.into(), span))
    }

    fn text_constant(
        &self,
        target: CastTarget,
        text: &str,
        text_span: Span,
        span: Span,
    ) -> Result<ScalarExpression> {
        if target.ty == CastType::Numeric {
            let value = self.parse_numeric_text(text, text_span)?;
            let value = self.fit_to_typmod(value, target, span)?;
            return Ok(ScalarExpression::Literal(Literal::Numeric(value)));
        }
        let Some(temporal_type) = target.temporal_type() else {
            let construct = format!("cast of a string literal to {}", target.ty);
            return Err(self.unsupported(construct, span));
        };
        let value = self.parse_temporal(temporal_type, text, text_span)?;
        self.convert(value, temporal_type, target.rounding, span)
    }

    fn convert(
        &self,
        value: TemporalValue,
        target: TemporalType,
        rounding: Option<u8>,
        span: Span,
    ) -> Result<ScalarExpression> {
        let converted = value.cast(target, self.session).and_then(|converted| {
            rounding.map_or(Ok(converted), |digits| converted.round_to_precision(digits))
        });
        converted.map(TemporalValue::expr).map_err(|source| self.temporal_error(source, span))
    }
}

// PostgreSQL folds unary minus chains applied to an integer constant into the constant, so
// `(-1)::numeric` and `(-(-1))::numeric` cast the folded integer.
fn negated_integer(mut expr: &ScalarExpression) -> Option<Literal> {
    let mut negate = true;
    while let ScalarExpression::Unary { op: UnaryOp::Neg, expr: inner } = expr {
        negate = !negate;
        expr = inner;
    }
    let ScalarExpression::Literal(Literal::Int(value)) = expr else { return None };
    let signed = if negate { i128::from(*value).checked_neg()? } else { i128::from(*value) };
    Some(Literal::Numeric(Numeric::from_i128(signed)))
}

const fn limits_length(data_type: &DataType) -> bool {
    matches!(data_type, DataType::Varchar(Some(_)) | DataType::CharacterVarying(Some(_)))
}

pub(super) fn range_type_of(data_type: &DataType) -> Option<RangeType> {
    let DataType::Custom(name, modifiers) = data_type else { return None };
    range_type_named(name).filter(|_| modifiers.is_empty())
}

const fn is_fallible_cast(kind: &CastKind) -> bool {
    match kind {
        CastKind::Cast | CastKind::DoubleColon => false,
        CastKind::TryCast | CastKind::SafeCast => true,
    }
}
