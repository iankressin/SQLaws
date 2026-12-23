use std::collections::BTreeMap;
use std::fmt::Display;

use sqlparser::ast::{Expr, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    BinaryOp, ColumnRef, ColumnType, IrError, OutputSchema, RelationalExpression, ScalarExpression,
    SqlType, TableQualifier, UnaryOp, expression_type, validate_plan,
};

use crate::error::FrontendError;
use crate::temporal::TextCollation;

use super::rank::RANK_USE;
use super::scope::{BoundColumn, ColumnForm, FromScope};
use super::temporal::TemporalType;
use super::{Lowerer, Result};

/// The FROM scope a column name binds in. A correlated subquery binds a name in its own FROM
/// scope first and in the outer query's scope otherwise, and reads its own columns through the
/// renamed outputs of its isolated FROM plan.
#[derive(Clone, Copy, Debug)]
pub(super) enum Names<'s> {
    Local(&'s FromScope),
    Correlated {
        inner: &'s FromScope,
        outer: &'s FromScope,
        targets: &'s BTreeMap<ColumnRef, ColumnRef>,
    },
}

impl<'s> Names<'s> {
    pub(super) const fn scope(self) -> &'s FromScope {
        match self {
            Self::Local(scope) | Self::Correlated { inner: scope, .. } => scope,
        }
    }

    fn reads_rank(self, column: &ColumnRef) -> Result<bool, IrError> {
        match self {
            Self::Local(scope) => Ok(scope.reads_rank(column)),
            Self::Correlated { inner, outer, .. } => {
                Ok(outer.reads_rank(column) && inner.lookup(column)?.is_none())
            }
        }
    }

    fn finds(self, column: &ColumnRef) -> bool {
        let finds = |scope: &FromScope| !matches!(scope.lookup(column), Ok(None));
        match self {
            Self::Local(scope) => finds(scope),
            Self::Correlated { inner, outer, .. } => finds(inner) || finds(outer),
        }
    }

    fn resolve(self, column: ColumnRef) -> Result<ScalarExpression, IrError> {
        let Self::Correlated { inner, outer, targets } = self else {
            return self.scope().resolve_ref(column);
        };
        let Some(bound) = inner.lookup(&column)? else {
            return Ok(outer.bound(&column)?.target.clone());
        };
        bound.target.try_map_columns(&mut |source| {
            let target = targets.get(source).cloned().map(ScalarExpression::Column);
            target.ok_or_else(|| IrError::UnknownColumn(column.clone()))
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct ColumnBinding {
    pub(super) reference: ColumnRef,
    pub(super) target: ScalarExpression,
    pub(super) form: ColumnForm,
    pub(super) span: Span,
}

impl Lowerer<'_> {
    pub(super) fn bind_column(
        &self,
        expr: &Expr,
        names: Names<'_>,
    ) -> Result<Option<ColumnBinding>> {
        let Some(reference) = self.column_ref(expr)? else { return Ok(None) };
        let span = expr.span();
        if let Expr::CompoundIdentifier(parts) = expr
            && let Some(table) = &reference.table
        {
            self.check_qualifier(names.scope(), table, parts.len() - 1, span)?;
        }
        let reads_outer_rank = || {
            !names.finds(&reference) && self.outers.iter().any(|outer| outer.reads_rank(&reference))
        };
        if names.reads_rank(&reference).map_err(|source| self.ir_error(source, span))?
            || reads_outer_rank()
        {
            return Err(self.unsupported(RANK_USE, span));
        }
        if !names.finds(&reference)
            && self.outers.iter().any(|outer| matches!(outer.lookup(&reference), Ok(Some(_))))
        {
            let construct = format!(
                "outer column `{reference}` in a scalar subquery (only `inner column = outer \
                 column` filters of one aggregate SELECT are supported)"
            );
            return Err(self.unsupported(construct, span));
        }
        self.reject_sibling_column(&reference, names, span)?;
        let form = names.scope().column_form(&reference);
        let target =
            names.resolve(reference.clone()).map_err(|source| self.ir_error(source, span))?;
        Ok(Some(ColumnBinding { reference, target, form, span }))
    }

    // PostgreSQL: a subquery in FROM sees earlier FROM items only when it is marked LATERAL.
    fn reject_sibling_column(
        &self,
        column: &ColumnRef,
        names: Names<'_>,
        span: Span,
    ) -> Result<()> {
        let reads = |sibling: &FromScope| {
            matches!(sibling.lookup(column), Ok(Some(_)) | Err(IrError::AmbiguousColumn(_)))
        };
        if self.siblings.iter().any(reads) && !names.finds(column) {
            return Err(self.requires_lateral(column, span));
        }
        Ok(())
    }

    pub(super) fn wildcard_error(
        &self,
        source: IrError,
        qualifier: &TableQualifier,
        span: Span,
    ) -> FrontendError {
        let mut siblings = self.siblings.iter();
        if matches!(source, IrError::UnknownTable(_))
            && siblings.any(|sibling| sibling.qualified(qualifier).is_ok())
        {
            return self.requires_lateral(qualifier, span);
        }
        self.ir_error(source, span)
    }

    fn requires_lateral(&self, reference: impl Display, span: Span) -> FrontendError {
        let construct =
            format!("reference to `{reference}` from a subquery in FROM (requires LATERAL)");
        self.unsupported(construct, span)
    }

    pub(super) fn require_column(
        &self,
        expr: &Expr,
        scope: &FromScope,
        construct: &str,
    ) -> Result<ColumnBinding> {
        let column = self.bind_column(expr, Names::Local(scope))?;
        column.ok_or_else(|| self.unsupported(construct, expr.span()))
    }

    pub(super) fn plain_column(&self, column: &ColumnBinding) -> Result<ColumnRef> {
        let ScalarExpression::Column(target) = &column.target else {
            let construct = format!("computed column `{}` as a plain column", column.reference);
            return Err(self.unsupported(construct, column.span));
        };
        Ok(target.clone())
    }

    pub(super) fn declared_type(
        &self,
        column: &ColumnBinding,
        scope: &FromScope,
    ) -> Result<Option<ColumnType>> {
        let bound = scope.lookup(&column.reference).map_err(|e| self.ir_error(e, column.span))?;
        Ok(bound.map(|bound| bound.ty))
    }

    pub(super) fn bound_column<'s>(
        &self,
        column: &ColumnBinding,
        scope: &'s FromScope,
    ) -> Result<&'s BoundColumn> {
        scope.bound(&column.reference).map_err(|source| self.ir_error(source, column.span))
    }

    // PostgreSQL: compares, sorts and coerces values of an opaque type with that type's own
    // operators and input function, which sqlws does not model.
    pub(super) fn reject_opaque(
        &self,
        types: impl IntoIterator<Item = Option<SqlType>>,
        construct: &str,
        span: Span,
    ) -> Result<()> {
        if types.into_iter().any(|ty| ty == Some(SqlType::Opaque)) {
            return Err(self.unsupported(construct, span));
        }
        Ok(())
    }

    // PostgreSQL: orders and matches text under its collation, which sqlws models only for the
    // byte order of C.UTF-8.
    pub(super) fn require_collation(&self, construct: impl Display, span: Span) -> Result<()> {
        if self.session.text_collation != TextCollation::BuiltinCUtf8 {
            let construct = format!("{construct} without a confirmed [session].text_collation");
            return Err(self.unsupported(construct, span));
        }
        Ok(())
    }

    pub(super) fn plan_schema(
        &self,
        plan: &RelationalExpression,
        span: Span,
    ) -> Result<OutputSchema> {
        validate_plan(self.catalog, plan).map_err(|source| self.ir_error(source, span))
    }

    pub(super) fn static_scope(&self, plan: &RelationalExpression) -> OutputSchema {
        validate_plan(self.catalog, plan).unwrap_or_default()
    }

    pub(super) fn join_scope(
        &self,
        left: &RelationalExpression,
        right: &RelationalExpression,
    ) -> OutputSchema {
        combined_scope(self.static_scope(left), self.static_scope(right))
    }
}

pub(super) fn combined_scope(left: OutputSchema, right: OutputSchema) -> OutputSchema {
    let columns = left.columns.into_iter().chain(right.columns).collect();
    let scopes = left.scopes.into_iter().chain(right.scopes).collect();
    OutputSchema::with_scopes(columns, scopes)
}

pub(super) fn sql_type(scope: &OutputSchema, expr: &ScalarExpression) -> Option<SqlType> {
    expression_type(scope, expr).ok().flatten().map(|ty| ty.sql)
}

/// The type `PostgreSQL` operator resolution gives `expr`: an operator's result type follows from
/// the operator alone, even when its operands are ill-typed.
pub(super) fn operator_type(scope: &OutputSchema, expr: &ScalarExpression) -> Option<SqlType> {
    match expr {
        ScalarExpression::Column(_)
        | ScalarExpression::Parameter(_)
        | ScalarExpression::Literal(_) => sql_type(scope, expr),
        ScalarExpression::Unary { op, expr } => Some(match op {
            UnaryOp::Not | UnaryOp::IsNull | UnaryOp::IsNotNull => SqlType::Bool,
            UnaryOp::Neg => arithmetic_type(&[operator_type(scope, expr)]),
            UnaryOp::CastToInt => SqlType::Int,
            UnaryOp::CastToNumeric(_) => SqlType::Numeric,
            UnaryOp::Time(op) => op.result_type(operator_type(scope, expr)?),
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
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                arithmetic_type(&[operator_type(scope, left), operator_type(scope, right)])
            }
            BinaryOp::Coalesce => {
                return operator_type(scope, left).or_else(|| operator_type(scope, right));
            }
            BinaryOp::When => return operator_type(scope, right),
        }),
        ScalarExpression::Case { branches, otherwise } => {
            let mut values =
                branches.iter().map(|branch| &branch.value).chain([otherwise.as_ref()]);
            values.find_map(|value| operator_type(scope, value))
        }
    }
}

// PostgreSQL: promotes an integer operand of `+`, `-`, `*` or unary `-` to numeric when another
// operand is numeric, so the result is numeric; otherwise it is an integer.
fn arithmetic_type(operands: &[Option<SqlType>]) -> SqlType {
    if operands.contains(&Some(SqlType::Numeric)) { SqlType::Numeric } else { SqlType::Int }
}

// PostgreSQL: implicitly widens integer to numeric and date -> timestamp -> timestamptz.
pub(super) fn wider_type(dialect: crate::Dialect, a: SqlType, b: SqlType) -> Option<SqlType> {
    if a == b {
        return Some(a);
    }
    if dialect.supports(crate::dialects::Extension::NumericWidening)
        && matches!((a, b), (SqlType::Int, SqlType::Numeric) | (SqlType::Numeric, SqlType::Int))
    {
        return Some(SqlType::Numeric);
    }
    if !dialect.supports(crate::dialects::Extension::Temporal) {
        return None;
    }
    let lhs = TemporalType::from_sql_type(a)?;
    let rhs = TemporalType::from_sql_type(b)?;
    Some(if lhs.is_narrower_than(rhs) { b } else { a })
}
