use sqlparser::ast::{Expr, Spanned};
use sqlws_ir::{
    AggFunc, BinaryOp, CaseBranch, ColumnName, ColumnType, IrError, Literal, NumericTypmod,
    ScalarExpression, SqlType, UnaryOp,
};

use super::aggregate::SelectAggregates;
use super::analyze::Names;
use super::cast_type::{CastTarget, CastType};
use super::coalesce::is_widened;
use super::rank::{RANK_USE, Ranking};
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
    pub(super) ranking: Option<Ranking>,
}

impl Projection {
    /// The name a query gives its output column, before repeated names are made unique.
    pub(super) fn label(&self, index: usize) -> Option<&ColumnName> {
        let column = || self.query.output_schema.columns.get(index).map(|column| &column.name);
        self.labels.get(index).or_else(column)
    }

    pub(super) fn label_every_output(&mut self) {
        if self.labels.is_empty() {
            let columns = self.query.output_schema.columns.iter();
            self.labels = columns.map(|column| column.name.clone()).collect();
        }
    }
}

impl ProjectionType {
    pub(super) const fn column(column: &BoundColumn) -> Self {
        Self { typmod: column.ty.typmod, integer: column.integer }
    }

    pub(super) fn coalesced(self, other: Self) -> Self {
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
    /// The query that callers outside a FROM clause read.
    pub(super) fn exposed(&self, projection: Projection) -> Result<LoweredQuery> {
        let Projection { mut query, types, labels, ranking } = projection;
        if let Some(ranking) = ranking {
            return Err(self.unsupported(RANK_USE, ranking.span));
        }
        for (column, ty) in query.output_schema.columns.iter_mut().zip(types) {
            if column.ty.sql == SqlType::Int && ty.integer == IntegerResult::Numeric {
                column.ty = ColumnType::numeric(None);
            }
        }
        for (column, label) in query.output_schema.columns.iter_mut().zip(labels) {
            column.name = label;
        }
        Ok(query)
    }

    pub(super) fn projected_type(
        &self,
        expr: &Expr,
        lowered: &ScalarExpression,
        scope: &FromScope,
        aggs: Option<&SelectAggregates>,
    ) -> Result<ProjectionType> {
        let expr = unwrap_nested(expr);
        if let Expr::Subquery(query) = expr {
            return self.scalar_value(query, scope).map(|value| value.ty);
        }
        if let Some(typmod) = self.literal_modifier(expr, lowered)? {
            return Ok(ProjectionType { typmod: Some(typmod), ..ProjectionType::default() });
        }
        if self.parameter_use(expr)?.is_some() {
            return Ok(ProjectionType::default());
        }
        if let Expr::Function(func) = expr
            && let ScalarExpression::Binary { op: BinaryOp::Coalesce, .. } = lowered
        {
            return self.coalesced_type(&self.coalesce_arguments(func)?, lowered, scope, aggs);
        }
        if let ScalarExpression::Case { branches, otherwise } = lowered {
            return self.conditional_type(expr, (branches, otherwise), scope, aggs);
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
                let source = || scope.bound_to(column).map(ProjectionType::column);
                let aggregate = aggs.and_then(|aggs| aggs.result_type(column));
                return aggregate.or_else(source).ok_or_else(|| {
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
            ScalarExpression::Binary {
                op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                left,
                right,
            } => self.arithmetic_integer(expr, [left, right], scope, aggs)?,
            ScalarExpression::Literal(_)
            | ScalarExpression::Parameter(_)
            | ScalarExpression::Unary { .. }
            | ScalarExpression::Binary { .. }
            | ScalarExpression::Case { .. } => IntegerResult::Integer,
        };
        Ok(ProjectionType { typmod: None, integer })
    }

    fn coalesced_type(
        &self,
        arguments: &[&Expr],
        lowered: &ScalarExpression,
        scope: &FromScope,
        aggs: Option<&SelectAggregates>,
    ) -> Result<ProjectionType> {
        let Some((first, rest)) = arguments.split_first() else {
            return Ok(ProjectionType::default());
        };
        if let ScalarExpression::Binary { op: BinaryOp::Coalesce, left, right } = lowered
            && !rest.is_empty()
        {
            let first = self.projected_type(first, left, scope, aggs)?;
            return Ok(first.coalesced(self.coalesced_type(rest, right, scope, aggs)?));
        }
        self.projected_type(first, lowered, scope, aggs)
    }

    fn conditional_type(
        &self,
        expr: &Expr,
        (branches, otherwise): (&[CaseBranch], &ScalarExpression),
        scope: &FromScope,
        aggs: Option<&SelectAggregates>,
    ) -> Result<ProjectionType> {
        let value_type = |expr, value| {
            if is_widened(value) {
                return Ok(ProjectionType::default());
            }
            self.projected_type(expr, value, scope, aggs)
        };
        if let Expr::Function(func) = expr {
            let [first, second] = self.binary_arguments(func, "NULLIF")?;
            let mut ty = value_type(first, otherwise)?;
            // PostgreSQL: `a = b` converts an integer to numeric when the other operand is numeric.
            if let [CaseBranch { condition, .. }] = branches
                && let ScalarExpression::Binary { op: BinaryOp::Eq, right, .. } = condition
                && value_type(second, right)?.integer == IntegerResult::Numeric
            {
                ty.integer = IntegerResult::Numeric;
            }
            return Ok(ty);
        }
        let Expr::Case { conditions, else_result, .. } = expr else {
            return Err(self.unsupported("integer width of rewritten CASE", expr.span()));
        };
        // PostgreSQL: a missing ELSE is a NULL without a modifier.
        let mut ty = match else_result {
            Some(result) => value_type(result, otherwise)?,
            None => ProjectionType::default(),
        };
        for (when, branch) in conditions.iter().zip(branches) {
            ty = ty.coalesced(value_type(&when.result, &branch.value)?);
        }
        Ok(ty)
    }

    /// The wider integer result of the two operands of `+`, `-` or `*`.
    fn arithmetic_integer(
        &self,
        expr: &Expr,
        [left, right]: [&ScalarExpression; 2],
        scope: &FromScope,
        aggs: Option<&SelectAggregates>,
    ) -> Result<IntegerResult> {
        let Expr::BinaryOp { left: lhs, right: rhs, .. } = expr else {
            return Err(self.unsupported("integer width of rewritten arithmetic", expr.span()));
        };
        let lhs = self.projected_type(lhs, left, scope, aggs)?.integer;
        Ok(lhs.max(self.projected_type(rhs, right, scope, aggs)?.integer))
    }
}
