use sqlparser::ast::{Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    BinaryOp, Literal, Numeric, OutputSchema, ScalarExpression, SqlType, UnaryOp, expression_type,
};

use super::analyze::{sql_type, wider_type};
use super::compare::Operand;
use super::expr::ExprCx;
use super::functions::is_keyword_call;
use super::{Lowerer, Result};
use crate::dialects::Extension;

pub(super) fn is_coalesce(func: &Function) -> bool {
    is_keyword_call(func, "coalesce")
}

/// An expression that returns one of several values, all converted to one type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Conditional {
    Coalesce,
    Case,
    NullIf,
}

impl Conditional {
    const fn name(self) -> &'static str {
        match self {
            Self::Coalesce => "COALESCE",
            Self::Case => "CASE",
            Self::NullIf => "NULLIF",
        }
    }

    const fn choice(self) -> &'static str {
        match self {
            Self::Coalesce => "COALESCE argument",
            Self::Case => "CASE result",
            Self::NullIf => "NULLIF argument",
        }
    }
}

/// A value of a [`Conditional`] and where the query has it.
pub(super) type Choice = (Operand, Span);

fn positional_arguments<'f>(func: &'f Function) -> Option<Vec<&'f Expr>> {
    let FunctionArguments::List(list) = &func.args else { return None };
    if list.duplicate_treatment.is_some() || !list.clauses.is_empty() {
        return None;
    }
    let expression = |argument: &'f FunctionArg| match argument {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(expr)) => Some(expr),
        FunctionArg::Unnamed(
            FunctionArgExpr::Wildcard
            | FunctionArgExpr::QualifiedWildcard(_)
            | FunctionArgExpr::WildcardWithOptions(_),
        )
        | FunctionArg::Named { .. }
        | FunctionArg::ExprNamed { .. } => None,
    };
    list.args.iter().map(expression).collect()
}

impl Lowerer<'_> {
    pub(super) fn coalesce_arguments<'f>(&self, func: &'f Function) -> Result<Vec<&'f Expr>> {
        positional_arguments(func).filter(|arguments| arguments.len() > 1).ok_or_else(|| {
            self.unsupported("COALESCE requires two or more positional expressions", func.span())
        })
    }

    pub(super) fn binary_arguments<'f>(
        &self,
        func: &'f Function,
        name: &str,
    ) -> Result<[&'f Expr; 2]> {
        positional_arguments(func).and_then(|arguments| arguments.try_into().ok()).ok_or_else(
            || {
                self.unsupported(
                    format!("{name} requires exactly two positional expressions"),
                    func.span(),
                )
            },
        )
    }

    // SQL: `COALESCE(a, b, c)` means `COALESCE(a, COALESCE(b, c))` once all arguments share a type.
    pub(super) fn lower_coalesce(
        &self,
        func: &Function,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let span = func.span();
        self.reject_call_modifiers(func, Some("COALESCE FILTER clause"))?;
        let arguments = self.coalesce_arguments(func)?;
        if arguments.len() > 2 {
            let construct = "COALESCE with more than two arguments";
            self.require(Extension::ConditionalValues, construct, span)?;
        }
        let choices = arguments
            .into_iter()
            .map(|argument| Ok((self.lower_operand(argument, cx)?, argument.span())))
            .collect::<Result<Vec<_>>>()?;
        let grouped = self.grouped_scope(cx, span)?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        self.unify(Conditional::Coalesce, choices, scope, span)?
            .into_iter()
            .rev()
            .reduce(|rest, first| ScalarExpression::binary(BinaryOp::Coalesce, first, rest))
            .ok_or_else(|| self.unsupported("COALESCE without arguments", span))
    }

    pub(super) fn unify(
        &self,
        construct: Conditional,
        choices: Vec<Choice>,
        scope: &OutputSchema,
        span: Span,
    ) -> Result<Vec<ScalarExpression>> {
        let target = self.common_type(construct, &choices, scope, span)?;
        choices
            .into_iter()
            .map(|choice| self.converted_choice(construct, choice, target, scope))
            .collect()
    }

    fn common_type(
        &self,
        construct: Conditional,
        choices: &[Choice],
        scope: &OutputSchema,
        span: Span,
    ) -> Result<SqlType> {
        let name = construct.name();
        let types = choices.iter().map(|(operand, _)| self.operand_type(operand, scope, sql_type));
        self.reject_opaque(types.clone(), &format!("{name} on an opaque column"), span)?;
        let mut known = types.flatten();
        if self.dialect.max_decimal_precision().is_some()
            && known.clone().any(|ty| ty == SqlType::Numeric)
        {
            return Err(self.unsupported(format!("{name} with decimal result"), span));
        }
        let Some(first) = known.next() else {
            self.require(Extension::UnknownAsText, &format!("{name} without a known type"), span)?;
            return Ok(SqlType::Text);
        };
        known.try_fold(first, |a, b| {
            wider_type(self.dialect, a, b).ok_or_else(|| {
                self.unsupported(format!("incompatible {name} types {a} and {b}"), span)
            })
        })
    }

    pub(super) fn converted_choice(
        &self,
        construct: Conditional,
        (operand, span): Choice,
        target: SqlType,
        scope: &OutputSchema,
    ) -> Result<ScalarExpression> {
        let expr = self.resolve_operand(operand, Some(target))?;
        if let ScalarExpression::Literal(literal) = &expr
            && literal.is_null()
        {
            return Ok(ScalarExpression::Literal(Literal::TypedNull(target)));
        }
        let known = expression_type(scope, &expr).map_err(|source| self.ir_error(source, span))?;
        let ty = known.map(|ty| ty.sql);
        if ty == Some(target) {
            return Ok(expr);
        }
        if target == SqlType::Numeric {
            if let ScalarExpression::Literal(Literal::Int(value)) = expr {
                return Ok(ScalarExpression::Literal(Literal::Numeric(Numeric::from_i64(value))));
            }
            if let ScalarExpression::Unary { op: UnaryOp::Neg, expr: inner } = &expr
                && let ScalarExpression::Literal(Literal::Int(value)) = inner.as_ref()
            {
                let number = Numeric::from_i64(*value).negate();
                return Ok(ScalarExpression::Literal(Literal::Numeric(number)));
            }
            if ty == Some(SqlType::Int) && construct != Conditional::Coalesce {
                return Ok(widened(expr));
            }
        }
        let choice = construct.choice();
        Err(self.unsupported(format!("{choice} requiring conversion to {target}"), span))
    }
}

fn zero() -> ScalarExpression {
    ScalarExpression::Literal(Literal::Numeric(Numeric::from_i64(0)))
}

// PostgreSQL: adding a numeric zero to an integer converts it to numeric and keeps its value.
fn widened(integer: ScalarExpression) -> ScalarExpression {
    ScalarExpression::binary(BinaryOp::Add, integer, zero())
}

pub(super) fn is_widened(value: &ScalarExpression) -> bool {
    matches!(value, ScalarExpression::Binary { op: BinaryOp::Add, right, .. } if **right == zero())
}
