use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, Spanned,
};
use sqlws_ir::{BinaryOp, Literal, Numeric, ScalarExpression, UnaryOp, validate_predicate};

use super::super::aggregate::counted_column;
use super::super::expr::ExprCx;
use super::super::rewrite::unwrap_nested;
use super::super::{Lowerer, Result};
use super::{Widened, bare_null};

impl Lowerer<'_> {
    /// The unfiltered count to check in place of a filtered or scaled one, and whether the scaled
    /// count is numeric.
    pub(super) fn ratio_count(
        &self,
        left: Widened<'_>,
        denominator: Widened<'_>,
        cx: &ExprCx<'_>,
    ) -> Result<Option<(Expr, bool)>> {
        let scaled = self.scaled_count(left.expr)?;
        let Widened { expr, numeric } = scaled.unwrap_or(left);
        let Expr::Function(numerator) = expr else { return Ok(None) };
        let mut count = numerator.clone();
        let filter = count.filter.take();
        let condition = count_condition(&mut count);
        if scaled.is_none() && filter.is_none() && condition.is_none() {
            return Ok(None);
        }
        let Expr::Function(total) = denominator.expr else {
            return Err(self.unsupported(
                "filtered or scaled numerator without a count divisor",
                denominator.expr.span(),
            ));
        };
        let (schema, names) = (cx.scope, cx.names.scope());
        for predicate in filter.as_deref().into_iter().chain(condition.as_ref()) {
            let value = self.refusing("a count ratio predicate", || {
                self.lower_local_expr(predicate, schema, names, None)
            })?;
            validate_predicate(schema, &value).map_err(|e| self.ir_error(e, predicate.span()))?;
            if value.nodes().into_iter().any(arithmetic) {
                return Err(
                    self.unsupported("arithmetic in a count ratio predicate", predicate.span())
                );
            }
        }
        let part = counted_column(self, &count, names, schema)?;
        let all = counted_column(self, total, names, schema)?;
        // SQL: at a zero divisor the counted set must be empty. A FILTER, a CASE
        // returning NULL and a finite factor then leave the numerator at zero.
        if all.is_some_and(|column| column.nullable) && part != all {
            return Err(self
                .unsupported("count divisor can be zero with a nonzero numerator", total.span()));
        }
        Ok(Some((Expr::Function(count), numeric)))
    }

    fn scaled_count<'e>(&self, expr: &'e Expr) -> Result<Option<Widened<'e>>> {
        let Expr::BinaryOp { op: BinaryOperator::Multiply, left, right } = expr else {
            return Ok(None);
        };
        let ((Expr::Value(factor), counted) | (counted, Expr::Value(factor))) =
            (unwrap_nested(left), unwrap_nested(right))
        else {
            return Ok(None);
        };
        let numeric = match self.lower_literal(factor)? {
            Literal::Int(_) => false,
            Literal::Numeric(Numeric::Finite(_)) => true,
            Literal::Numeric(_)
            | Literal::Null
            | Literal::TypedNull(_)
            | Literal::Text(_)
            | Literal::Bool(_)
            | Literal::Date(_)
            | Literal::Timestamp(_)
            | Literal::TimestampTz(_) => return Ok(None),
        };
        let counted = self.widened(counted)?;
        Ok(Some(Widened { numeric: numeric || counted.numeric, ..counted }))
    }
}

fn arithmetic(value: &ScalarExpression) -> bool {
    matches!(
        value,
        ScalarExpression::Binary { op: BinaryOp::Add | BinaryOp::Sub, .. }
            | ScalarExpression::Unary { op: UnaryOp::Neg, .. }
    )
}

fn count_condition(count: &mut Function) -> Option<Expr> {
    let FunctionArguments::List(list) = &mut count.args else { return None };
    let [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] = list.args.as_mut_slice() else {
        return None;
    };
    let Expr::Case { operand: None, conditions, else_result, .. } = unwrap_nested(arg) else {
        return None;
    };
    let [branch] = conditions.as_slice() else { return None };
    if else_result.as_deref().is_some_and(|other| !bare_null(other)) {
        return None;
    }
    let condition = branch.condition.clone();
    *arg = branch.result.clone();
    Some(condition)
}
