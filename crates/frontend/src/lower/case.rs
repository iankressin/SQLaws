use sqlparser::ast::{CaseWhen, Expr, Function, Spanned};
use sqlws_ir::{CaseBranch, ColumnName, IrError, Literal, ScalarExpression, SqlType, TypeContext};

use super::analyze::sql_type;
use super::coalesce::{Conditional, is_coalesce};
use super::compare::Operand;
use super::expr::ExprCx;
use super::functions::is_keyword_call;
use super::operators::ComparisonOp;
use super::rewrite::unwrap_nested;
use super::{Lowerer, Result};
use crate::dialects::Extension;

pub(super) fn is_nullif(func: &Function) -> bool {
    is_keyword_call(func, "nullif")
}

impl Lowerer<'_> {
    // SQL: `CASE x WHEN a THEN b END` means `CASE WHEN x = a THEN b ELSE NULL END`.
    pub(super) fn lower_case(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<ScalarExpression> {
        let span = expr.span();
        self.require(Extension::ConditionalValues, "CASE expression", span)?;
        let Expr::Case { operand, conditions: whens, else_result, .. } = expr else {
            return Err(self.unsupported("unsupported expression", span));
        };
        let operand = operand.as_deref().map(|e| self.lower_case_operand(e, cx)).transpose()?;
        let mut conditions = Vec::with_capacity(whens.len());
        let mut choices = Vec::with_capacity(whens.len() + 1);
        for CaseWhen { condition, result } in whens {
            conditions.push(self.lower_case_condition(operand.as_ref(), condition, cx)?);
            choices.push((self.lower_operand(result, cx)?, result.span()));
        }
        choices.push(match else_result {
            Some(result) => (self.lower_operand(result, cx)?, result.span()),
            None => (Operand::typed(ScalarExpression::Literal(Literal::Null)), span),
        });
        let grouped = self.grouped_scope(cx, span)?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        let mut values = self.unify(Conditional::Case, choices, scope, span)?;
        let otherwise =
            values.pop().ok_or_else(|| self.unsupported("CASE without a value", span))?;
        let branches = conditions.into_iter().zip(values);
        let branches = branches.map(|(condition, value)| CaseBranch { condition, value }).collect();
        Ok(ScalarExpression::Case { branches, otherwise: Box::new(otherwise) })
    }

    // PostgreSQL: reads an operand of unknown type as text before it looks at any WHEN value.
    fn lower_case_operand(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<Operand> {
        let operand = self.lower_operand(expr, cx)?;
        let grouped = self.grouped_scope(cx, expr.span())?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        if self.operand_type(&operand, scope, sql_type).is_some() {
            return Ok(operand);
        }
        self.converted_choice(Conditional::Case, (operand, expr.span()), SqlType::Text, scope)
            .map(Operand::typed)
    }

    fn lower_case_condition(
        &self,
        operand: Option<&Operand>,
        condition: &Expr,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let span = condition.span();
        if let Some(operand) = operand {
            let operands = [operand.clone(), self.lower_operand(condition, cx)?];
            let grouped = self.grouped_scope(cx, span)?;
            let scope = grouped.as_ref().unwrap_or(cx.scope);
            return self.lower_comparison(ComparisonOp::Eq, operands, span, scope);
        }
        self.expect_type(condition, SqlType::Bool)?;
        let value = self.lower_expr(condition, cx)?;
        let grouped = self.grouped_scope(cx, span)?;
        if let Some(actual) = sql_type(grouped.as_ref().unwrap_or(cx.scope), &value)
            && actual != SqlType::Bool
        {
            let context = TypeContext::CaseCondition;
            let source = IrError::TypeMismatch { expected: SqlType::Bool, actual, context };
            return Err(self.ir_error(source, span));
        }
        Ok(value)
    }

    // SQL: `NULLIF(a, b)` means `CASE WHEN a = b THEN NULL ELSE a END`.
    pub(super) fn lower_nullif(
        &self,
        func: &Function,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let span = func.span();
        self.require(Extension::ConditionalValues, "NULLIF as a value", span)?;
        self.reject_call_modifiers(func, Some("NULLIF FILTER clause"))?;
        let [first, second] = self.binary_arguments(func, "NULLIF")?;
        let [value, other] = [self.lower_operand(first, cx)?, self.lower_operand(second, cx)?];
        let grouped = self.grouped_scope(cx, span)?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        let types = [&value, &other].map(|operand| self.operand_type(operand, scope, sql_type));
        self.reject_opaque(types, "NULLIF on an opaque column", span)?;
        let convert = |value, ty| {
            self.converted_choice(Conditional::NullIf, (value, first.span()), ty, scope)
        };
        let ty = types.into_iter().flatten().next().unwrap_or(SqlType::Text);
        let value = Operand::typed(convert(value, ty)?);
        let condition =
            self.lower_comparison(ComparisonOp::Eq, [value.clone(), other], span, scope)?;
        // PostgreSQL: returns the first operand of `a = b`, which is numeric if either operand is.
        let ty = if types.contains(&Some(SqlType::Numeric)) { SqlType::Numeric } else { ty };
        let null = ScalarExpression::Literal(Literal::Null);
        Ok(ScalarExpression::Case {
            branches: vec![CaseBranch { condition, value: null }],
            otherwise: Box::new(convert(value, ty)?),
        })
    }

    /// The label `PostgreSQL` gives an unaliased column, `COALESCE`, `NULLIF` or `CASE`.
    pub(super) fn conditional_label(&self, expr: &Expr) -> Result<Option<ColumnName>> {
        if let Some(column) = self.column_ref(expr)? {
            return Ok(Some(column.column));
        }
        let expr = unwrap_nested(expr);
        if let Expr::Case { else_result, .. } = expr {
            let label = else_result.as_deref().map(|result| self.result_label(result));
            return Ok(Some(
                label.transpose()?.flatten().unwrap_or_else(|| ColumnName::new("case")),
            ));
        }
        let Expr::Function(func) = expr else { return Ok(None) };
        let label = if is_coalesce(func) {
            self.require(Extension::ImplicitLabels, "COALESCE without an alias", expr.span())?;
            "coalesce"
        } else if is_nullif(func) {
            "nullif"
        } else {
            return Ok(None);
        };
        Ok(Some(ColumnName::new(label)))
    }

    // PostgreSQL: names an unaliased CASE after the column or function its ELSE returns, looking
    // through casts and nested CASE expressions.
    fn result_label(&self, expr: &Expr) -> Result<Option<ColumnName>> {
        let expr = unwrap_nested(expr);
        if let Expr::Cast { expr, .. } = expr {
            return self.result_label(expr);
        }
        if let Expr::Case { else_result, .. } = expr {
            return else_result.as_deref().map_or(Ok(None), |result| self.result_label(result));
        }
        if let Expr::Function(func) = expr
            && !is_coalesce(func)
            && !is_nullif(func)
        {
            let name = self.single_ident(&func.name, "qualified function name")?;
            return Ok(Some(ColumnName::new(self.dialect.normalize(name))));
        }
        self.conditional_label(expr)
    }
}
