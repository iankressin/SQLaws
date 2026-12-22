use sqlparser::ast::Expr;
use sqlparser::tokenizer::Span;
use sqlws_ir::{Literal, Numeric, OutputSchema, ScalarExpression, SqlType};

use crate::dialects::Extension;
use crate::temporal::TemporalError;

use super::analyze::{operator_type, sql_type};
use super::expr::ExprCx;
use super::operators::{ComparisonOp, Side};
use super::parameters::ParameterUse;
use super::parse::single_quoted;
use super::preimage::Preimage;
use super::rewrite::unwrap_nested;
use super::temporal::{Placement, TemporalType, TemporalValue};
use super::{Lowerer, Result};

const OPAQUE_LITERAL_COMPARISON: &str = "comparing an opaque column with a string literal (literal \
     parsing and equivalence depend on the unmodelled PostgreSQL type)";

/// A comparison operand before `PostgreSQL` type resolution: a string literal stays of unknown
/// type until the other operand's type is known.
#[derive(Clone, Debug)]
pub(super) enum Operand {
    Untyped { text: String, span: Span },
    Parameter(ParameterUse),
    Typed(ScalarExpression),
    DecimalLiteral(ScalarExpression, sqlws_ir::NumericTypmod),
}

#[derive(Clone, Copy, Debug)]
struct TemporalOperand {
    side: Side,
    ty: TemporalType,
    literal: Option<TemporalValue>,
    is_typed_null: bool,
}

#[derive(Clone, Copy, Debug)]
struct LiteralConversion {
    literal_side: Side,
    value: TemporalValue,
    target: TemporalType,
}

impl Lowerer<'_> {
    pub(super) fn operand_type(
        &self,
        operand: &Operand,
        scope: &OutputSchema,
        typed: fn(&OutputSchema, &ScalarExpression) -> Option<SqlType>,
    ) -> Option<SqlType> {
        match operand {
            Operand::Untyped { .. } => None,
            Operand::Parameter(parameter) => self.known_parameter_type(*parameter),
            Operand::Typed(expr) | Operand::DecimalLiteral(expr, _) => typed(scope, expr),
        }
    }

    pub(super) fn lower_operand(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<Operand> {
        if self.dialect.supports(Extension::UntypedStrings)
            && let Some((text, span)) = single_quoted(unwrap_nested(expr))
        {
            return Ok(Operand::Untyped { text: text.to_owned(), span });
        }
        if let Some(parameter) = self.parameter_use(expr)? {
            return Ok(Operand::Parameter(parameter));
        }
        let lowered = self.lower_expr(expr, cx)?;
        if matches!(
            lowered,
            ScalarExpression::Literal(Literal::Numeric(_) | Literal::TypedNull(SqlType::Numeric))
        ) && let Some(modifier) = self.literal_modifier(expr)?
        {
            return Ok(Operand::DecimalLiteral(lowered, modifier));
        }
        Ok(Operand::Typed(lowered))
    }

    pub(super) fn lower_comparison(
        &self,
        op: ComparisonOp,
        [left, right]: [Operand; 2],
        span: Span,
        scope: &OutputSchema,
    ) -> Result<ScalarExpression> {
        let modifiers = [&left, &right].map(|operand| match operand {
            Operand::DecimalLiteral(_, modifier) => Some(*modifier),
            Operand::Untyped { .. } | Operand::Parameter(_) | Operand::Typed(_) => None,
        });
        let [left, right] = self.resolve_operands([left, right], scope, Self::resolve_operand)?;
        let types = [operator_type(scope, &left), operator_type(scope, &right)];
        if !self.dialect.supports(Extension::NumericWidening)
            && types.contains(&Some(SqlType::Numeric))
        {
            self.require_exact_decimals(scope, [&left, &right], modifiers, span)?;
        }
        if !matches!(op, ComparisonOp::Eq | ComparisonOp::Neq)
            && types.contains(&Some(SqlType::Text))
            && types.into_iter().flatten().all(|ty| ty == SqlType::Text)
        {
            self.require_collation("text ordering", span)?;
            return Ok(op.text_comparison(left, right));
        }
        if !self.dialect.supports(Extension::Temporal) {
            return Ok(op.apply(left, right));
        }
        self.align_temporal_types(op, left, right, scope)
            .map_err(|source| self.temporal_error(source, span))
    }

    fn require_exact_decimals(
        &self,
        scope: &OutputSchema,
        operands: [&ScalarExpression; 2],
        literals: [Option<sqlws_ir::NumericTypmod>; 2],
        span: Span,
    ) -> Result<()> {
        let incompatible =
            || self.unsupported("decimal comparison requiring an unmodeled coercion", span);
        let mut modifier = None;
        for operand in operands {
            if matches!(operand, ScalarExpression::Literal(_)) {
                continue;
            }
            let ty = sqlws_ir::expression_type(scope, operand)
                .ok()
                .flatten()
                .ok_or_else(incompatible)?;
            let current = ty.typmod.ok_or_else(incompatible)?;
            if modifier.replace(current).is_some_and(|previous| previous != current) {
                return Err(incompatible());
            }
        }
        if let Some(column) = modifier {
            if literals.into_iter().flatten().any(|literal| literal.scale() > column.scale()) {
                return Err(incompatible());
            }
        } else {
            modifier = literals.into_iter().flatten().max_by_key(|m| m.scale());
        }
        for operand in operands {
            let ScalarExpression::Literal(value) = operand else { continue };
            if value.is_null() {
                continue;
            }
            let number = match value {
                Literal::Numeric(number) => number.clone(),
                Literal::Int(integer) => Numeric::from_i64(*integer),
                Literal::Bool(_)
                | Literal::Text(_)
                | Literal::Date(_)
                | Literal::Timestamp(_)
                | Literal::TimestampTz(_)
                | Literal::Null
                | Literal::TypedNull(_) => return Err(incompatible()),
            };
            if !modifier.is_some_and(|m| number.apply_typmod(m).as_ref() == Ok(&number)) {
                return Err(incompatible());
            }
        }
        Ok(())
    }

    pub(super) fn parse_temporal(
        &self,
        ty: TemporalType,
        text: &str,
        span: Span,
    ) -> Result<TemporalValue> {
        self.require(Extension::Temporal, "temporal literal", span)?;
        TemporalValue::parse(ty, text, self.session)
            .map_err(|source| self.temporal_error(source, span))
    }

    pub(super) fn parse_numeric_text(&self, text: &str, span: Span) -> Result<Numeric> {
        self.dialect.parse_numeric(text).map_err(|source| self.numeric_error(source, span))
    }

    pub(super) fn resolve_operands(
        &self,
        [left, right]: [Operand; 2],
        scope: &OutputSchema,
        resolve: fn(&Self, Operand, Option<SqlType>) -> Result<ScalarExpression>,
    ) -> Result<[ScalarExpression; 2]> {
        let [left_type, right_type] =
            [&left, &right].map(|operand| self.operand_type(operand, scope, operator_type));
        Ok([resolve(self, left, right_type)?, resolve(self, right, left_type)?])
    }

    // PostgreSQL: resolves an unknown-typed string literal added to or subtracted from a numeric
    // operand as numeric; any other unknown-typed operand of `+` or `-` is read as text here.
    pub(super) fn resolve_arithmetic_operand(
        &self,
        operand: Operand,
        counterpart: Option<SqlType>,
    ) -> Result<ScalarExpression> {
        match operand {
            Operand::Untyped { text, span } if counterpart == Some(SqlType::Numeric) => {
                self.untyped_numeric(&text, span)
            }
            // PostgreSQL: resolves a string literal with no typed counterpart as `text`.
            Operand::Untyped { text, .. } => Ok(ScalarExpression::Literal(Literal::Text(text))),
            Operand::Parameter(parameter) => self.parameter_value(parameter, counterpart),
            Operand::Typed(expr) | Operand::DecimalLiteral(expr, _) => Ok(expr),
        }
    }

    // PostgreSQL: resolves an unknown-typed string literal compared with a typed operand as a value
    // of that operand's type.
    pub(super) fn resolve_operand(
        &self,
        operand: Operand,
        counterpart: Option<SqlType>,
    ) -> Result<ScalarExpression> {
        let (text, span) = match operand {
            Operand::Untyped { text, span } => (text, span),
            Operand::Parameter(parameter) => return self.parameter_value(parameter, counterpart),
            Operand::Typed(expr) | Operand::DecimalLiteral(expr, _) => return Ok(expr),
        };
        // PostgreSQL: reads a string literal compared with an opaque operand through the input
        // function of the unmodelled type, which can give distinct spellings one value (`uuid`
        // ignores letter case, `jsonb` key order, `inet` a `/32` suffix), so the literal's value
        // cannot be modelled.
        self.reject_opaque([counterpart], OPAQUE_LITERAL_COMPARISON, span)?;
        if counterpart == Some(SqlType::Numeric) {
            return self.untyped_numeric(&text, span);
        }
        let Some(ty) = counterpart.and_then(TemporalType::from_sql_type) else {
            return Ok(ScalarExpression::Literal(Literal::Text(text)));
        };
        self.parse_temporal(ty, &text, span).map(TemporalValue::expr)
    }

    fn untyped_numeric(&self, text: &str, span: Span) -> Result<ScalarExpression> {
        self.parse_numeric_text(text, span).map(Literal::Numeric).map(ScalarExpression::Literal)
    }

    // PostgreSQL: compares different temporal types by converting the narrower operand to the wider
    // type (date -> timestamp -> timestamptz). A literal being converted is folded into the other
    // operand's type; when the converted operand is not a literal, the wider literal is placed in
    // the narrower operand's domain instead, which gives the same truth value for every value.
    fn align_temporal_types(
        &self,
        op: ComparisonOp,
        left: ScalarExpression,
        right: ScalarExpression,
        scope: &OutputSchema,
    ) -> Result<ScalarExpression, TemporalError> {
        let left_operand = temporal_operand(Side::Left, &left, scope);
        let operands = left_operand.zip(temporal_operand(Side::Right, &right, scope));
        let Some((lhs, rhs)) = operands.filter(|(lhs, rhs)| lhs.ty != rhs.ty) else {
            return Ok(op.apply(left, right));
        };
        // SQL: comparison operators are strict: a NULL operand makes the result NULL without
        // converting the other operand, so a typed NULL of another temporal type can take the
        // other operand's type.
        if lhs.is_typed_null {
            return Ok(op.apply(typed_null(rhs.ty), right));
        }
        if rhs.is_typed_null {
            return Ok(op.apply(left, typed_null(lhs.ty)));
        }
        let Some(conversion) = literal_conversion(lhs, rhs) else {
            return Ok(op.apply(left, right));
        };
        let placement = conversion.value.place_in(conversion.target, self.session)?;
        let (column, column_op) = match conversion.literal_side {
            Side::Right => (&left, op),
            Side::Left => (&right, op.flipped()),
        };
        let (bound_op, bound) = comparison_bound(column_op, placement);
        // PostgreSQL: converts a date or timestamp operand compared with a timestamptz to
        // timestamptz in the session time zone. Across a daylight-saving transition that
        // conversion skips or repeats instants, so the operand values satisfying the comparison
        // need not be those on one side of the literal's wall-clock time.
        if let TemporalValue::TimestampTz(instant) = conversion.value
            && let Some(preimage) =
                Preimage::of_zone_conversion(conversion.target, column_op, instant, self.session)?
            && !preimage.matches_comparison(bound_op, bound)
        {
            return Ok(preimage.predicate(column));
        }
        Ok(match conversion.literal_side {
            Side::Right => bound_op.apply(left, bound.expr()),
            Side::Left => bound_op.flipped().apply(bound.expr(), right),
        })
    }
}

fn temporal_operand(
    side: Side,
    expr: &ScalarExpression,
    scope: &OutputSchema,
) -> Option<TemporalOperand> {
    let ty = sql_type(scope, expr).and_then(TemporalType::from_sql_type)?;
    let (literal, is_typed_null) = match expr {
        ScalarExpression::Literal(literal) => {
            (TemporalValue::from_literal(literal), literal.is_null())
        }
        ScalarExpression::Column(_)
        | ScalarExpression::Parameter(_)
        | ScalarExpression::Unary { .. }
        | ScalarExpression::Binary { .. } => (None, false),
    };
    Some(TemporalOperand { side, ty, literal, is_typed_null })
}

fn typed_null(ty: TemporalType) -> ScalarExpression {
    ScalarExpression::Literal(Literal::TypedNull(ty.sql_type()))
}

fn literal_conversion(left: TemporalOperand, right: TemporalOperand) -> Option<LiteralConversion> {
    let (narrow, wide) =
        if left.ty.is_narrower_than(right.ty) { (left, right) } else { (right, left) };
    if let Some(value) = narrow.literal {
        return Some(LiteralConversion { literal_side: narrow.side, value, target: wide.ty });
    }
    let value = wide.literal?;
    Some(LiteralConversion { literal_side: wide.side, value, target: narrow.ty })
}

// PostgreSQL: A literal that falls strictly between two consecutive values of the kept operand's type equals
// none of them: `=` is FALSE and `<>` TRUE for every non-NULL operand, which comparing with
// -infinity expresses while keeping the NULL result for a NULL operand.
pub(super) fn comparison_bound(
    op: ComparisonOp,
    placement: Placement,
) -> (ComparisonOp, TemporalValue) {
    let (below, above) = match placement {
        Placement::Exact(value) => return (op, value),
        Placement::Between { below, above } => (below, above),
    };
    match op {
        ComparisonOp::Eq => (ComparisonOp::Lt, below.ty().neg_infinity()),
        ComparisonOp::Neq => (ComparisonOp::Gte, below.ty().neg_infinity()),
        ComparisonOp::Lt | ComparisonOp::Lte => (ComparisonOp::Lte, below),
        ComparisonOp::Gt | ComparisonOp::Gte => (ComparisonOp::Gte, above),
    }
}
