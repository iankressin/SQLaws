use sqlparser::ast::{Expr, Spanned, UnaryOperator, Value};
use sqlws_ir::{
    AggFunc, BinaryOp, ColumnName, ColumnType, IrError, Literal, NumericTypmod, ScalarExpression,
    SqlType, UnaryOp,
};

use super::aggregate::SelectAggregates;
use super::analyze::Names;
use super::cast::ConstantOperand;
use super::cast_type::{CastTarget, CastType};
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct ProjectionType {
    pub(super) typmod: Option<NumericTypmod>,
    pub(super) integer: IntegerResult,
}

#[derive(Clone)]
pub(super) struct Projection {
    pub(super) query: LoweredQuery,
    pub(super) types: Vec<ProjectionType>,
    pub(super) labels: Vec<ColumnName>,
}

impl Projection {
    pub(super) fn exposed(mut self) -> LoweredQuery {
        for (column, ty) in self.query.output_schema.columns.iter_mut().zip(self.types) {
            if column.ty.sql == SqlType::Int && ty.integer == IntegerResult::Numeric {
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
    pub(super) const fn column(column: &BoundColumn) -> Self {
        Self { typmod: column.ty.typmod, integer: column.integer }
    }

    fn coalesced(self, other: Self) -> Self {
        Self {
            typmod: self.typmod.filter(|ty| Some(*ty) == other.typmod),
            integer: self.integer.max(other.integer),
        }
    }

    pub(super) fn cast(target: CastTarget) -> Self {
        let integer = if target.ty == CastType::BigInt {
            IntegerResult::Bigint
        } else {
            IntegerResult::Integer
        };
        Self { typmod: target.typmod, integer }
    }
}

impl Lowerer<'_> {
    pub(super) fn literal_modifier(&self, expr: &Expr) -> Result<Option<NumericTypmod>> {
        if let crate::NumericInputs::Unrestricted = self.dialect.value_requirements().numeric {
            return Ok(None);
        }
        let expr = unwrap_nested(expr);
        if let Some(parameter) = self.parameter_use(expr)? {
            return self.parameter_modifier(parameter);
        }
        if let Some(constant) = self.typed_constant(expr)? {
            if let ConstantOperand::Text(value) = constant.operand
                && let Some(raw) = super::parse::single_quoted_value(value)
            {
                return self
                    .dialect
                    .decimal_modifier(raw)
                    .map_err(|source| self.numeric_error(source, constant.span));
            }
            let target = CastTarget::from_data_type(constant.data_type)
                .map_err(|source| self.numeric_error(source, constant.span))?;
            return Ok(target.and_then(|target| target.typmod));
        }
        let value = if let Expr::UnaryOp { op: UnaryOperator::Minus, expr } = expr {
            unwrap_nested(expr)
        } else {
            expr
        };
        if let Expr::Value(value) = value
            && let Value::Number(raw, false) = &value.value
        {
            return self
                .dialect
                .decimal_modifier(raw)
                .map_err(|source| self.numeric_error(source, value.span));
        }
        Ok(None)
    }

    pub(super) fn projected_type(
        &self,
        expr: &Expr,
        lowered: &ScalarExpression,
        scope: &FromScope,
        aggs: &SelectAggregates,
    ) -> Result<ProjectionType> {
        let expr = unwrap_nested(expr);
        if matches!(lowered, ScalarExpression::Literal(Literal::Numeric(_)))
            && let Some(typmod) = self.literal_modifier(expr)?
        {
            return Ok(ProjectionType { typmod: Some(typmod), ..ProjectionType::default() });
        }
        if self.parameter_use(expr)?.is_some() {
            return Ok(ProjectionType::default());
        }
        if let Expr::Function(func) = expr
            && let ScalarExpression::Binary { op: BinaryOp::Coalesce, left, right } = lowered
        {
            let [first, second] = self.coalesce_arguments(func)?;
            let first = self.projected_type(first, left, scope, aggs)?;
            let second = self.projected_type(second, right, scope, aggs)?;
            return Ok(first.coalesced(second));
        }
        if let Some(column) = self.bind_column(expr, Names::Local(scope))? {
            return Ok(ProjectionType::column(self.bound_column(&column, scope)?));
        }
        if let Some(constant) = self.typed_constant(expr)?
            && let Some(target) = CastTarget::from_data_type(constant.data_type)
                .map_err(|source| self.numeric_error(source, constant.span))?
        {
            return Ok(ProjectionType::cast(target));
        }
        let integer = match lowered {
            ScalarExpression::Column(column) => {
                return aggs.result_type(column).ok_or_else(|| {
                    self.ir_error(IrError::UnknownColumn(column.clone()), expr.span())
                });
            }
            ScalarExpression::Literal(Literal::Int(n)) if i32::try_from(*n).is_err() => {
                IntegerResult::Bigint
            }
            ScalarExpression::Unary { op: UnaryOp::Neg, expr: operand } => {
                let Expr::UnaryOp { expr: inner, .. } = expr else {
                    return Err(
                        self.unsupported("integer width of rewritten negation", expr.span())
                    );
                };
                self.projected_type(inner, operand, scope, aggs)?.integer
            }
            ScalarExpression::Binary { op: BinaryOp::Add | BinaryOp::Sub, left, right } => {
                let Expr::BinaryOp { left: lhs, right: rhs, .. } = expr else {
                    return Err(
                        self.unsupported("integer width of rewritten arithmetic", expr.span())
                    );
                };
                let lhs = self.projected_type(lhs, left, scope, aggs)?.integer;
                let rhs = self.projected_type(rhs, right, scope, aggs)?.integer;
                lhs.max(rhs)
            }
            ScalarExpression::Literal(_)
            | ScalarExpression::Parameter(_)
            | ScalarExpression::Unary { .. }
            | ScalarExpression::Binary { .. } => IntegerResult::Integer,
        };
        Ok(ProjectionType { typmod: None, integer })
    }
}
