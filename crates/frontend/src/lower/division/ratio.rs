use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments,
    ObjectNamePart, Spanned, TableWithJoins,
};
use sqlws_ir::{
    AggFunc, BinaryOp, Literal, Numeric, ScalarExpression, UnaryOp, validate_predicate,
};

use super::super::aggregate::counted_column;
use super::super::functions::aggregate_named;
use super::super::output::ProjectionMode;
use super::super::rewrite::unwrap_nested;
use super::super::{Lowerer, Result};
use super::bare_null;

impl Lowerer<'_> {
    pub(super) fn ratio_count(
        &self,
        left: &Expr,
        denominator: &Expr,
        from: &[TableWithJoins],
    ) -> Result<Option<Expr>> {
        let left = self.widened_operand(left)?;
        let scaled = self.scaled_count(left)?;
        let Expr::Function(numerator) = scaled.unwrap_or(left) else { return Ok(None) };
        if scaled.is_some() && !self.is_count(numerator) {
            return Ok(None);
        }
        let mut count = numerator.clone();
        let filter = count.filter.take();
        let condition = count_condition(&mut count);
        if scaled.is_none() && filter.is_none() && condition.is_none() {
            return Ok(None);
        }
        let Expr::Function(total) = self.widened_operand(denominator)? else {
            return Err(self.unsupported(
                "filtered or scaled numerator without a count divisor",
                denominator.span(),
            ));
        };
        let (input, names) = self.lower_from(from, left.span(), ProjectionMode::Values)?;
        let (input, names) = self.project_computed(input, names, left.span())?;
        let schema = self.plan_schema(&input, left.span())?;
        for predicate in filter.as_deref().into_iter().chain(condition.as_ref()) {
            let value = self.lower_local_expr(predicate, &schema, &names, None)?;
            validate_predicate(&schema, &value).map_err(|e| self.ir_error(e, predicate.span()))?;
            if value.nodes().into_iter().any(can_raise) {
                let construct = "arithmetic or a rounding cast in a count ratio predicate";
                return Err(self.unsupported(construct, predicate.span()));
            }
        }
        let part = counted_column(self, &count, &names, &schema)?;
        let all = counted_column(self, total, &names, &schema)?;
        // SQL: at a zero divisor the counted set must be empty. A FILTER, a CASE
        // returning NULL and a finite factor then leave the numerator at zero.
        if all.is_some_and(|column| column.nullable) && part != all {
            return Err(self
                .unsupported("count divisor can be zero with a nonzero numerator", total.span()));
        }
        Ok(Some(Expr::Function(count)))
    }

    fn is_count(&self, func: &Function) -> bool {
        let [ObjectNamePart::Identifier(name)] = func.name.0.as_slice() else { return false };
        matches!(aggregate_named(&self.dialect.normalize(name)), Some((AggFunc::Count, _)))
    }

    fn scaled_count<'e>(&self, expr: &'e Expr) -> Result<Option<&'e Expr>> {
        let Expr::BinaryOp { op: BinaryOperator::Multiply, left, right } = expr else {
            return Ok(None);
        };
        let ((Expr::Value(factor), counted) | (counted, Expr::Value(factor))) =
            (unwrap_nested(left), unwrap_nested(right))
        else {
            return Ok(None);
        };
        if matches!(
            self.lower_literal(factor)?,
            Literal::Int(_) | Literal::Numeric(Numeric::Finite(_))
        ) {
            return self.widened_operand(counted).map(Some);
        }
        Ok(None)
    }
}

fn can_raise(value: &ScalarExpression) -> bool {
    matches!(
        value,
        ScalarExpression::Binary { op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul, .. }
            | ScalarExpression::Unary {
                op: UnaryOp::Neg | UnaryOp::CastToInt | UnaryOp::CastToNumeric(_),
                ..
            }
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
