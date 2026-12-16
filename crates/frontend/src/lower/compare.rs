use std::cmp::Ordering;

use sqlparser::ast::{Expr, Value, ValueWithSpan};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, Numeric, OutputSchema, ScalarExpression, SqlType, UnaryOp};

use crate::numeric::parse_numeric;
use crate::temporal::TemporalError;

use super::expr::{ExprCx, unwrap_nested};
use super::preimage::Preimage;
use super::temporal::{Placement, TemporalType, TemporalValue};
use super::{Lowerer, Result};

const OPAQUE_LITERAL_COMPARISON: &str = "comparing an opaque column with a string literal (literal \
     parsing and equivalence depend on the unmodelled PostgreSQL type)";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ComparisonOp {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

/// A comparison operand before `PostgreSQL` type resolution: a string literal stays of unknown
/// type until the other operand's type is known.
#[derive(Clone, Debug)]
pub(super) enum Operand {
    Untyped { text: String, span: Span },
    Typed(ScalarExpression),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Side {
    Left,
    Right,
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

impl ComparisonOp {
    pub(super) const fn from_binary_op(op: BinaryOp) -> Option<Self> {
        match op {
            BinaryOp::Eq => Some(Self::Eq),
            BinaryOp::Neq => Some(Self::Neq),
            BinaryOp::Lt => Some(Self::Lt),
            BinaryOp::Lte => Some(Self::Lte),
            BinaryOp::Gt => Some(Self::Gt),
            BinaryOp::Gte => Some(Self::Gte),
            BinaryOp::Like
            | BinaryOp::ILike
            | BinaryOp::TextBefore
            | BinaryOp::And
            | BinaryOp::Or
            | BinaryOp::Add
            | BinaryOp::Sub => None,
        }
    }

    const fn binary_op(self) -> BinaryOp {
        match self {
            Self::Eq => BinaryOp::Eq,
            Self::Neq => BinaryOp::Neq,
            Self::Lt => BinaryOp::Lt,
            Self::Lte => BinaryOp::Lte,
            Self::Gt => BinaryOp::Gt,
            Self::Gte => BinaryOp::Gte,
        }
    }

    pub(super) const fn flipped(self) -> Self {
        match self {
            Self::Eq => Self::Eq,
            Self::Neq => Self::Neq,
            Self::Lt => Self::Gt,
            Self::Lte => Self::Gte,
            Self::Gt => Self::Lt,
            Self::Gte => Self::Lte,
        }
    }

    pub(super) fn apply(self, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Binary {
            op: self.binary_op(),
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    fn text_comparison(self, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
        let (a, b, negate) = match self {
            Self::Lt => (left, right, false),
            Self::Gt => (right, left, false),
            Self::Gte => (left, right, true),
            Self::Lte => (right, left, true),
            Self::Eq | Self::Neq => return self.apply(left, right),
        };
        let before = ScalarExpression::Binary {
            op: BinaryOp::TextBefore,
            left: Box::new(a),
            right: Box::new(b),
        };
        if negate {
            ScalarExpression::Unary { op: UnaryOp::Not, expr: Box::new(before) }
        } else {
            before
        }
    }

    /// Whether `left OP right` holds for operands ordered as `ordering`.
    pub(super) const fn holds(self, ordering: Ordering) -> bool {
        match self {
            Self::Eq => ordering.is_eq(),
            Self::Neq => ordering.is_ne(),
            Self::Lt => ordering.is_lt(),
            Self::Lte => ordering.is_le(),
            Self::Gt => ordering.is_gt(),
            Self::Gte => ordering.is_ge(),
        }
    }
}

impl Operand {
    // PostgreSQL resolves a string literal with no typed counterpart as `text`.
    pub(super) fn into_text_expr(self) -> ScalarExpression {
        match self {
            Self::Untyped { text, .. } => ScalarExpression::Literal(Literal::Text(text)),
            Self::Typed(expr) => expr,
        }
    }

    pub(super) fn static_type(&self, scope: &OutputSchema) -> Option<SqlType> {
        match self {
            Self::Untyped { .. } => None,
            Self::Typed(expr) => static_type(scope, expr),
        }
    }
}

impl Lowerer<'_> {
    pub(super) fn lower_operand(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<Operand> {
        if let Some((text, span)) = single_quoted(unwrap_nested(expr)) {
            return Ok(Operand::Untyped { text: text.to_owned(), span });
        }
        self.lower_expr(expr, cx).map(Operand::Typed)
    }

    pub(super) fn lower_comparison(
        &self,
        op: ComparisonOp,
        [left, right]: [Operand; 2],
        span: Span,
        scope: &OutputSchema,
    ) -> Result<ScalarExpression> {
        let left_type = left.static_type(scope);
        let right_type = right.static_type(scope);
        let left = self.resolve_operand(left, right_type)?;
        let right = self.resolve_operand(right, left_type)?;
        let types = [static_type(scope, &left), static_type(scope, &right)];
        if !matches!(op, ComparisonOp::Eq | ComparisonOp::Neq)
            && types.contains(&Some(SqlType::Text))
            && types.into_iter().flatten().all(|ty| ty == SqlType::Text)
        {
            self.require_text_order(span)?;
            return Ok(op.text_comparison(left, right));
        }
        self.align_temporal_types(op, left, right, scope)
            .map_err(|source| self.temporal_error(source, span))
    }

    pub(super) fn require_text_order(&self, span: Span) -> Result<()> {
        if self.session.text_collation != crate::TextCollation::BuiltinCUtf8 {
            return Err(self
                .unsupported("text ordering without a confirmed [session].text_collation", span));
        }
        Ok(())
    }

    pub(super) fn parse_temporal(
        &self,
        ty: TemporalType,
        text: &str,
        span: Span,
    ) -> Result<TemporalValue> {
        TemporalValue::parse(ty, text, self.session)
            .map_err(|source| self.temporal_error(source, span))
    }

    pub(super) fn parse_numeric_text(&self, text: &str, span: Span) -> Result<Numeric> {
        parse_numeric(text).map_err(|source| self.numeric_error(source, span))
    }

    // PostgreSQL resolves an unknown-typed string literal added to or subtracted from a numeric
    // operand as numeric; any other unknown-typed operand of `+` or `-` is read as text here.
    pub(super) fn resolve_arithmetic_operands(
        &self,
        [left, right]: [Operand; 2],
        scope: &OutputSchema,
    ) -> Result<[ScalarExpression; 2]> {
        let left_type = left.static_type(scope);
        let right_type = right.static_type(scope);
        let left = self.resolve_arithmetic_operand(left, right_type)?;
        let right = self.resolve_arithmetic_operand(right, left_type)?;
        Ok([left, right])
    }

    fn resolve_arithmetic_operand(
        &self,
        operand: Operand,
        counterpart: Option<SqlType>,
    ) -> Result<ScalarExpression> {
        if counterpart != Some(SqlType::Numeric) {
            return Ok(operand.into_text_expr());
        }
        match operand {
            Operand::Untyped { text, span } => self.untyped_numeric(&text, span),
            Operand::Typed(expr) => Ok(expr),
        }
    }

    // PostgreSQL resolves an unknown-typed string literal compared with a typed operand as a value
    // of that operand's type.
    pub(super) fn resolve_operand(
        &self,
        operand: Operand,
        counterpart: Option<SqlType>,
    ) -> Result<ScalarExpression> {
        match operand {
            Operand::Untyped { text, span } => self.resolve_untyped(text, span, counterpart),
            Operand::Typed(expr) => Ok(expr),
        }
    }

    // PostgreSQL reads a string literal compared with an opaque operand through the input function
    // of the unmodelled type, which can give distinct spellings one value (`uuid` ignores letter
    // case, `jsonb` key order, `inet` a `/32` suffix), so the literal's value cannot be modelled.
    fn resolve_untyped(
        &self,
        text: String,
        span: Span,
        counterpart: Option<SqlType>,
    ) -> Result<ScalarExpression> {
        if counterpart == Some(SqlType::Opaque) {
            return Err(self.unsupported(OPAQUE_LITERAL_COMPARISON, span));
        }
        if counterpart == Some(SqlType::Numeric) {
            return self.untyped_numeric(&text, span);
        }
        let Some(ty) = counterpart.and_then(TemporalType::from_sql_type) else {
            return Ok(ScalarExpression::Literal(Literal::Text(text)));
        };
        let value = self.parse_temporal(ty, &text, span)?;
        Ok(ScalarExpression::Literal(value.literal()))
    }

    fn untyped_numeric(&self, text: &str, span: Span) -> Result<ScalarExpression> {
        let value = self.parse_numeric_text(text, span)?;
        Ok(ScalarExpression::Literal(Literal::Numeric(value)))
    }

    // PostgreSQL compares different temporal types by converting the narrower operand to the wider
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
        let operands = temporal_operand(Side::Left, &left, scope).zip(temporal_operand(
            Side::Right,
            &right,
            scope,
        ));
        if let Some((side, ty)) = operands.and_then(|(lhs, rhs)| typed_null_retype(lhs, rhs)) {
            return Ok(retype_null(op, [left, right], side, ty));
        }
        let Some(conversion) = operands.and_then(|(lhs, rhs)| literal_conversion(lhs, rhs)) else {
            return Ok(op.apply(left, right));
        };
        let placement = conversion.value.place_in(conversion.target, self.session)?;
        let (column, column_op) = match conversion.literal_side {
            Side::Right => (&left, op),
            Side::Left => (&right, op.flipped()),
        };
        let (bound_op, bound) = comparison_bound(column_op, placement);
        if let Some(preimage) = self.zone_conversion_preimage(conversion, column_op)?
            && !preimage.matches_comparison(bound_op, bound)
        {
            return Ok(preimage.predicate(column));
        }
        let bound = ScalarExpression::Literal(bound.literal());
        Ok(match conversion.literal_side {
            Side::Right => bound_op.apply(left, bound),
            Side::Left => bound_op.flipped().apply(bound, right),
        })
    }

    // PostgreSQL converts a date or timestamp operand compared with a timestamptz to timestamptz
    // in the session time zone. Across a daylight-saving transition that conversion skips or
    // repeats instants, so the operand values satisfying the comparison need not be those on one
    // side of the literal's wall-clock time.
    fn zone_conversion_preimage(
        &self,
        conversion: LiteralConversion,
        column_op: ComparisonOp,
    ) -> Result<Option<Preimage>, TemporalError> {
        let TemporalValue::TimestampTz(instant) = conversion.value else {
            return Ok(None);
        };
        Preimage::of_zone_conversion(conversion.target, column_op, instant, self.session)
    }
}

pub(super) fn single_quoted(expr: &Expr) -> Option<(&str, Span)> {
    let Expr::Value(value) = expr else {
        return None;
    };
    single_quoted_value(value).map(|text| (text, value.span))
}

pub(super) fn single_quoted_value(value: &ValueWithSpan) -> Option<&str> {
    let Value::SingleQuotedString(text) = &value.value else {
        return None;
    };
    Some(text)
}

pub(super) fn static_type(scope: &OutputSchema, expr: &ScalarExpression) -> Option<SqlType> {
    match expr {
        ScalarExpression::Column(col_ref) => {
            scope.resolve(col_ref).ok().map(|column| column.ty.sql)
        }
        ScalarExpression::Literal(literal) => literal.sql_type(),
        ScalarExpression::Unary { op, expr } => Some(match op {
            UnaryOp::Not | UnaryOp::IsNull | UnaryOp::IsNotNull => SqlType::Bool,
            UnaryOp::Neg => arithmetic_type(&[static_type(scope, expr)]),
        }),
        ScalarExpression::Binary { op, left, right } => Some(match op {
            BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Lte
            | BinaryOp::Gt
            | BinaryOp::Gte
            | BinaryOp::TextBefore
            | BinaryOp::Like
            | BinaryOp::ILike
            | BinaryOp::And
            | BinaryOp::Or => SqlType::Bool,
            BinaryOp::Add | BinaryOp::Sub => {
                arithmetic_type(&[static_type(scope, left), static_type(scope, right)])
            }
        }),
    }
}

// PostgreSQL promotes an integer operand of `+`, `-` or unary `-` to numeric when another
// operand is numeric, so the result is numeric; otherwise it is an integer.
fn arithmetic_type(operands: &[Option<SqlType>]) -> SqlType {
    if operands.contains(&Some(SqlType::Numeric)) { SqlType::Numeric } else { SqlType::Int }
}

fn temporal_operand(
    side: Side,
    expr: &ScalarExpression,
    scope: &OutputSchema,
) -> Option<TemporalOperand> {
    let ty = static_type(scope, expr).and_then(TemporalType::from_sql_type)?;
    let (literal, is_typed_null) = match expr {
        ScalarExpression::Literal(literal) => {
            (TemporalValue::from_literal(literal), literal.is_null())
        }
        ScalarExpression::Column(_)
        | ScalarExpression::Unary { .. }
        | ScalarExpression::Binary { .. } => (None, false),
    };
    Some(TemporalOperand { side, ty, literal, is_typed_null })
}

// SQL comparison operators are strict: a NULL operand makes the result NULL without converting
// the other operand, so a typed NULL of another temporal type can take the other operand's type.
fn typed_null_retype(
    left: TemporalOperand,
    right: TemporalOperand,
) -> Option<(Side, TemporalType)> {
    if left.ty == right.ty {
        return None;
    }
    if left.is_typed_null {
        return Some((Side::Left, right.ty));
    }
    right.is_typed_null.then_some((Side::Right, left.ty))
}

fn retype_null(
    op: ComparisonOp,
    [left, right]: [ScalarExpression; 2],
    side: Side,
    ty: TemporalType,
) -> ScalarExpression {
    let typed_null = ScalarExpression::Literal(Literal::TypedNull(ty.sql_type()));
    match side {
        Side::Left => op.apply(typed_null, right),
        Side::Right => op.apply(left, typed_null),
    }
}

fn literal_conversion(left: TemporalOperand, right: TemporalOperand) -> Option<LiteralConversion> {
    if left.ty == right.ty {
        return None;
    }
    let (narrow, wide) =
        if left.ty.is_narrower_than(right.ty) { (left, right) } else { (right, left) };
    if let Some(value) = narrow.literal {
        return Some(LiteralConversion { literal_side: narrow.side, value, target: wide.ty });
    }
    let value = wide.literal?;
    Some(LiteralConversion { literal_side: wide.side, value, target: narrow.ty })
}

// A literal that falls strictly between two consecutive values of the kept operand's type equals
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
