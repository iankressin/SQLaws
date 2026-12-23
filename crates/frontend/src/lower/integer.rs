use std::rc::Rc;

use sqlparser::ast::{Expr, Spanned, UnaryOperator, Value, ValueWithSpan};
use sqlws_ir::{
    AggFunc, BinaryOp, ColumnName, ColumnType, IrError, Literal, NumericTypmod, ScalarExpression,
    SqlType, UnaryOp, ZeroDivisorSite,
};

use super::aggregate::SelectAggregates;
use super::analyze::Names;
use super::cast::ConstantOperand;
use super::cast_type::{CastTarget, CastType};
use super::division::UnknownQuotient;
use super::parse::single_quoted_value;
use super::rewrite::unwrap_nested;
use super::scope::{BoundColumn, FromScope};
use super::{LoweredQuery, Lowerer, Result};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum IntegerResult {
    #[default]
    Integer,
    Bigint,
    Numeric,
}

impl IntegerResult {
    pub(super) fn aggregated(self, func: AggFunc) -> Self {
        // PostgreSQL: COUNT and SUM(int4) return bigint. A further SUM over
        // bigint returns numeric, even though all stored values are integral.
        match func {
            AggFunc::Count => Self::Bigint,
            AggFunc::Sum if self == Self::Integer => Self::Bigint,
            AggFunc::Sum | AggFunc::Avg => Self::Numeric,
            AggFunc::Min | AggFunc::Max => self,
        }
    }
}

/// How `PostgreSQL` stores a number. The IR type keeps neither the width nor the scale.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct NumberForm {
    /// The type if every integer column of the schema is an `integer`.
    pub(super) integer: IntegerResult,
    /// The type if every integer column of the schema is a `bigint`.
    pub(super) widest: IntegerResult,
    /// The digits `PostgreSQL` displays after the point, if every value has the same number.
    pub(super) scale: Option<u16>,
}

impl NumberForm {
    pub(super) const COLUMN: Self =
        Self { integer: IntegerResult::Integer, widest: IntegerResult::Bigint, scale: Some(0) };

    pub(super) fn stored(ty: ColumnType) -> Self {
        let scale = if ty.sql == SqlType::Int { Some(0) } else { ty.typmod.map(display_scale) };
        Self { scale, ..Self::COLUMN }
    }

    const fn literal(integer: IntegerResult, scale: Option<u16>) -> Self {
        Self { integer, widest: integer, scale }
    }

    pub(super) fn aggregated(self, func: AggFunc) -> Self {
        let scale = match func {
            AggFunc::Count => Some(0),
            AggFunc::Avg => None,
            // PostgreSQL: SUM, MIN and MAX display as many digits as their widest input.
            AggFunc::Sum | AggFunc::Min | AggFunc::Max => self.scale,
        };
        let [integer, widest] = [self.integer, self.widest].map(|ty| ty.aggregated(func));
        Self { integer, widest, scale }
    }

    pub(super) fn widened(self, other: Self) -> Self {
        Self {
            integer: self.integer.max(other.integer),
            widest: self.widest.max(other.widest),
            scale: self.scale.zip(other.scale).map(|(a, b)| a.max(b)),
        }
    }

    /// The form of a value taken from either side.
    pub(super) fn either(self, other: Self) -> Self {
        let scale = self.scale.filter(|scale| Some(*scale) == other.scale);
        Self { scale, ..self.widened(other) }
    }
}

fn display_scale(typmod: NumericTypmod) -> u16 {
    u16::try_from(typmod.scale()).unwrap_or(0)
}

// PostgreSQL: a numeric constant displays the digits after its point, less its exponent.
fn text_scale(text: &str) -> Option<u16> {
    let text = text.trim().replace('_', "").to_ascii_lowercase();
    let unsigned = text.trim_start_matches(['+', '-']);
    if !unsigned.starts_with(|first: char| first.is_ascii_digit() || first == '.') {
        return Some(0);
    }
    let (mantissa, exponent) = unsigned.split_once('e').unwrap_or((unsigned, "0"));
    let fraction = mantissa.split_once('.').map_or("", |(_, digits)| digits);
    let digits = i64::try_from(fraction.len()).ok()?.checked_sub(exponent.parse().ok()?)?;
    u16::try_from(digits.max(0)).ok()
}

/// What a read of a column gives besides its stored value.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum Reading {
    #[default]
    Plain,
    Quotient,
    Unknown(Rc<UnknownQuotient>),
}

/// How a query computes a column.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ColumnSource {
    pub(super) number: NumberForm,
    pub(super) reading: Reading,
    /// `PostgreSQL` can replace the column by its value before it reads a row.
    pub(super) constant: bool,
}

impl ColumnSource {
    pub(super) fn stored(ty: ColumnType) -> Self {
        Self { number: NumberForm::stored(ty), ..Self::default() }
    }

    pub(super) const fn unknown(&self) -> Option<&Rc<UnknownQuotient>> {
        if let Reading::Unknown(quotient) = &self.reading { Some(quotient) } else { None }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ProjectionType {
    pub(super) typmod: Option<NumericTypmod>,
    pub(super) source: ColumnSource,
}

#[derive(Clone)]
pub(super) struct Projection {
    pub(super) query: LoweredQuery,
    pub(super) types: Vec<ProjectionType>,
    pub(super) labels: Vec<ColumnName>,
}

/// A CTE and the divisions that a query evaluates when it refers to it.
#[derive(Clone)]
pub(super) struct CteDefinition {
    pub(super) projection: Projection,
    pub(super) sites: Vec<ZeroDivisorSite>,
}

impl Projection {
    pub(super) fn exposed(mut self) -> LoweredQuery {
        for (column, ty) in self.query.output_schema.columns.iter_mut().zip(self.types) {
            if column.ty.sql == SqlType::Int && ty.source.number.integer == IntegerResult::Numeric {
                column.ty = ColumnType::numeric(None);
            }
        }
        for (column, label) in self.query.output_schema.columns.iter_mut().zip(self.labels) {
            column.name = label;
        }
        self.query
    }
}

impl ProjectionType {
    pub(super) fn column(column: &BoundColumn) -> Self {
        Self { typmod: column.ty.typmod, source: column.source.clone() }
    }

    fn number(typmod: Option<NumericTypmod>, number: NumberForm) -> Self {
        Self { typmod, source: ColumnSource { number, ..ColumnSource::default() } }
    }

    fn coalesced(self, other: &Self) -> Self {
        let typmod = self.typmod.filter(|ty| Some(*ty) == other.typmod);
        Self::number(typmod, self.source.number.either(other.source.number))
    }

    pub(super) fn cast(target: CastTarget) -> Self {
        let integer = if target.ty == CastType::BigInt {
            IntegerResult::Bigint
        } else {
            IntegerResult::Integer
        };
        let scale = match target.ty {
            CastType::Numeric => target.typmod.map(display_scale),
            CastType::SmallInt | CastType::Int | CastType::BigInt => Some(0),
            CastType::Bool
            | CastType::Text
            | CastType::Date
            | CastType::Timestamp
            | CastType::TimestampTz => None,
        };
        Self::number(target.typmod, NumberForm::literal(integer, scale))
    }
}

impl Lowerer<'_> {
    pub(super) fn projected_type(
        &self,
        expr: &Expr,
        lowered: &ScalarExpression,
        scope: &FromScope,
        aggs: &SelectAggregates,
    ) -> Result<ProjectionType> {
        let mut ty = self.computed_type(expr, lowered, scope, aggs)?;
        if let ScalarExpression::Column(column) = lowered
            && aggs.result_type(column).is_some()
        {
            return Ok(ty);
        }
        ty.source.constant = scope.is_constant(lowered);
        if scope.reads_quotient(lowered) {
            ty.source.reading = Reading::Quotient;
        }
        Ok(ty)
    }

    fn computed_type(
        &self,
        expr: &Expr,
        lowered: &ScalarExpression,
        scope: &FromScope,
        aggs: &SelectAggregates,
    ) -> Result<ProjectionType> {
        let expr = unwrap_nested(expr);
        if let Some(number) = self.quotient_form(expr) {
            return Ok(ProjectionType::number(None, number));
        }
        if let Some(typmod) = self.literal_modifier(expr, lowered)? {
            return Ok(ProjectionType::number(Some(typmod), self.number_form(expr, lowered)?));
        }
        if self.parameter_use(expr)?.is_some() {
            return Ok(ProjectionType::number(None, parameter_form(lowered)));
        }
        if let Expr::Function(func) = expr
            && let ScalarExpression::Binary { op: BinaryOp::Coalesce, left, right } = lowered
        {
            let [first, second] = self.coalesce_arguments(func)?;
            let first = self.computed_type(first, left, scope, aggs)?;
            let second = self.computed_type(second, right, scope, aggs)?;
            return Ok(first.coalesced(&second));
        }
        if let Some(column) = self.bind_column(expr, Names::Local(scope))? {
            return Ok(ProjectionType::column(self.bound_column(&column, scope)?));
        }
        if let Some(constant) = self.typed_constant(expr)?
            && let Some(target) = CastTarget::from_data_type(constant.data_type)
                .map_err(|source| self.numeric_error(source, constant.span))?
        {
            let mut cast = ProjectionType::cast(target);
            if target.ty == CastType::Numeric && target.typmod.is_none() {
                let inner = |inner| self.computed_type(inner, lowered, scope, aggs);
                cast.source.number.scale = operand_scale(constant.operand, inner)?;
            }
            return Ok(cast);
        }
        self.operator_type(expr, lowered, scope, aggs)
    }

    fn operator_type(
        &self,
        expr: &Expr,
        lowered: &ScalarExpression,
        scope: &FromScope,
        aggs: &SelectAggregates,
    ) -> Result<ProjectionType> {
        let number = match lowered {
            ScalarExpression::Column(column) => {
                return aggs.result_type(column).ok_or_else(|| {
                    self.ir_error(IrError::UnknownColumn(column.clone()), expr.span())
                });
            }
            ScalarExpression::Unary { op: UnaryOp::Neg, expr: operand } => {
                let Expr::UnaryOp { expr: inner, .. } = expr else {
                    return Err(
                        self.unsupported("integer width of rewritten negation", expr.span())
                    );
                };
                self.computed_type(inner, operand, scope, aggs)?.source.number
            }
            ScalarExpression::Binary { op: BinaryOp::Add | BinaryOp::Sub, left, right } => {
                let Expr::BinaryOp { left: lhs, right: rhs, .. } = expr else {
                    return Err(
                        self.unsupported("integer width of rewritten arithmetic", expr.span())
                    );
                };
                let lhs = self.computed_type(lhs, left, scope, aggs)?.source.number;
                lhs.widened(self.computed_type(rhs, right, scope, aggs)?.source.number)
            }
            ScalarExpression::Literal(_) => self.number_form(expr, lowered)?,
            ScalarExpression::Parameter(_)
            | ScalarExpression::Unary { .. }
            | ScalarExpression::Binary { .. } => NumberForm::default(),
        };
        Ok(ProjectionType::number(None, number))
    }

    fn number_form(&self, expr: &Expr, lowered: &ScalarExpression) -> Result<NumberForm> {
        let bigint = matches!(lowered, ScalarExpression::Literal(Literal::Int(n))
            if i32::try_from(*n).is_err());
        let integer = if bigint { IntegerResult::Bigint } else { IntegerResult::Integer };
        Ok(NumberForm::literal(integer, self.literal_scale(expr)?))
    }

    fn literal_scale(&self, expr: &Expr) -> Result<Option<u16>> {
        let mut expr = unwrap_nested(expr);
        while let Expr::UnaryOp { op: UnaryOperator::Minus, expr: inner } = expr {
            expr = unwrap_nested(inner);
        }
        if let Some(constant) = self.typed_constant(expr)? {
            let target = CastTarget::from_data_type(constant.data_type)
                .map_err(|source| self.numeric_error(source, constant.span))?;
            if let Some(typmod) = target.and_then(|target| target.typmod) {
                return Ok(Some(display_scale(typmod)));
            }
            return match constant.operand {
                ConstantOperand::Text(text) => Ok(single_quoted_value(text).and_then(text_scale)),
                ConstantOperand::Expr(inner) => self.literal_scale(inner),
            };
        }
        let Expr::Value(ValueWithSpan { value, .. }) = expr else { return Ok(None) };
        if let Value::Number(text, false) | Value::SingleQuotedString(text) = value {
            return Ok(text_scale(text));
        }
        Ok((*value == Value::Null).then_some(0))
    }
}

/// The decimal places of a number cast to unconstrained `numeric`, which keeps them.
fn operand_scale<'e>(
    operand: ConstantOperand<'e>,
    computed: impl FnOnce(&'e Expr) -> Result<ProjectionType>,
) -> Result<Option<u16>> {
    Ok(match operand {
        ConstantOperand::Text(text) => single_quoted_value(text).and_then(text_scale),
        ConstantOperand::Expr(inner) => computed(inner)?.source.number.scale,
    })
}

fn parameter_form(lowered: &ScalarExpression) -> NumberForm {
    let int = match lowered {
        ScalarExpression::Parameter(parameter) => parameter.ty == SqlType::Int,
        ScalarExpression::Literal(literal) => literal.sql_type() == Some(SqlType::Int),
        ScalarExpression::Column(_)
        | ScalarExpression::Unary { .. }
        | ScalarExpression::Binary { .. } => false,
    };
    NumberForm { scale: int.then_some(0), ..NumberForm::COLUMN }
}
