use sqlparser::ast::{
    Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, ObjectNamePart, Spanned,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, Numeric, OutputSchema, ScalarExpression, SqlType, UnaryOp};

use super::analyze::{sql_type, wider_type};
use super::compare::Operand;
use super::expr::ExprCx;
use super::{Lowerer, Result};

pub(super) fn is_coalesce(func: &Function) -> bool {
    matches!(func.name.0.as_slice(), [ObjectNamePart::Identifier(name)]
        if name.quote_style.is_none() && name.value.eq_ignore_ascii_case("coalesce"))
}

impl Lowerer<'_> {
    pub(super) fn coalesce_arguments<'f>(&self, func: &'f Function) -> Result<[&'f Expr; 2]> {
        self.binary_arguments(func, "COALESCE")
    }

    pub(super) fn binary_arguments<'f>(
        &self,
        func: &'f Function,
        name: &str,
    ) -> Result<[&'f Expr; 2]> {
        let invalid = || {
            self.unsupported(
                format!("{name} requires exactly two positional expressions"),
                func.span(),
            )
        };
        let FunctionArguments::List(list) = &func.args else { return Err(invalid()) };
        if list.duplicate_treatment.is_some() || !list.clauses.is_empty() {
            return Err(invalid());
        }
        let [
            FunctionArg::Unnamed(FunctionArgExpr::Expr(left)),
            FunctionArg::Unnamed(FunctionArgExpr::Expr(right)),
        ] = list.args.as_slice()
        else {
            return Err(invalid());
        };
        Ok([left, right])
    }

    pub(super) fn lower_coalesce(
        &self,
        func: &Function,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        self.reject_call_modifiers(func, "COALESCE FILTER clause")?;
        let [first, second] = self.coalesce_arguments(func)?;
        let left = self.lower_operand(first, cx)?;
        let right =
            self.refusing("a later COALESCE argument", || self.lower_operand(second, cx))?;
        let grouped = self.grouped_scope(cx, func.span())?;
        let scope = grouped.as_ref().unwrap_or(cx.scope);
        let types = [&left, &right].map(|operand| self.operand_type(operand, scope, sql_type));
        self.reject_opaque(types, "COALESCE on an opaque column", func.span())?;
        if self.dialect.max_decimal_precision().is_some() && types.contains(&Some(SqlType::Numeric))
        {
            return Err(self.unsupported("COALESCE with decimal result", func.span()));
        }
        let target = match types {
            [Some(a), Some(b)] => wider_type(self.dialect, a, b).ok_or_else(|| {
                self.unsupported(format!("incompatible COALESCE types {a} and {b}"), func.span())
            })?,
            [Some(ty), None] | [None, Some(ty)] => ty,
            [None, None] => {
                self.require(
                    crate::dialects::Extension::UnknownAsText,
                    "COALESCE without a known type",
                    func.span(),
                )?;
                SqlType::Text
            }
        };
        let left = self.coalesce_operand(left, target, scope, first.span())?;
        let right = self.coalesce_operand(right, target, scope, second.span())?;
        Ok(ScalarExpression::binary(BinaryOp::Coalesce, left, right))
    }

    fn coalesce_operand(
        &self,
        operand: Operand,
        target: SqlType,
        scope: &OutputSchema,
        span: Span,
    ) -> Result<ScalarExpression> {
        let expr = self.resolve_operand(operand, Some(target))?;
        if let ScalarExpression::Literal(literal) = &expr
            && literal.is_null()
        {
            return Ok(ScalarExpression::Literal(Literal::TypedNull(target)));
        }
        if sql_type(scope, &expr) == Some(target) {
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
        }
        Err(self.unsupported(format!("COALESCE argument requiring conversion to {target}"), span))
    }
}
