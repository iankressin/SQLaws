use sqlparser::ast::{Expr, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, ScalarExpression, SqlType};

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
        self.require(crate::dialects::Extension::Patterns, "text patterns", pattern.span())?;
        self.require_collation(op, pattern.span())?;
        let (text, span) = self.pattern_text(op, pattern)?;
        if op == BinaryOp::ILike && !text.is_ascii() {
            return Err(self.unsupported("non-ASCII ILIKE pattern", span));
        }
        self.expect_type(value, SqlType::Text)?;
        let left = self.lower_expr(value, cx)?;
        let right = ScalarExpression::Literal(Literal::Text(text));
        Ok(ScalarExpression::binary(op, left, right))
    }

    fn pattern_text(&self, op: BinaryOp, pattern: &Expr) -> Result<(String, Span)> {
        if let Some((text, span)) = single_quoted(unwrap_nested(pattern)) {
            return Ok((text.to_owned(), span));
        }
        let Some(parameter) = self.parameter_use(pattern)? else {
            return Err(self.unsupported(format!("nonliteral {op} pattern"), pattern.span()));
        };
        let ScalarExpression::Literal(Literal::Text(text)) =
            self.parameter_value(parameter, Some(SqlType::Text))?
        else {
            let problem = format!("as a {op} pattern (give it a fixed text value)");
            return Err(self.unsupported_parameter(parameter, &problem));
        };
        Ok((text, pattern.span()))
    }
}
