use sqlparser::ast::{Expr, Spanned};
use sqlws_ir::{BinaryOp, Literal, ScalarExpression};

use super::expr::ExprCx;
use super::parse::single_quoted;
use super::rewrite::unwrap_nested;
use super::{Lowerer, Result};

impl Lowerer<'_> {
    pub(super) fn lower_pattern(
        &self,
        op: BinaryOp,
        value: &Expr,
        pattern: &Expr,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        self.require_collation(op, pattern.span())?;
        let (text, span) = single_quoted(unwrap_nested(pattern))
            .ok_or_else(|| self.unsupported(format!("nonliteral {op} pattern"), pattern.span()))?;
        if op == BinaryOp::ILike && !text.is_ascii() {
            return Err(self.unsupported("non-ASCII ILIKE pattern", span));
        }
        let left = self.lower_expr(value, cx)?;
        let right = ScalarExpression::Literal(Literal::Text(text.to_owned()));
        Ok(ScalarExpression::binary(op, left, right))
    }
}
