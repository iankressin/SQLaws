use std::fmt;

use sqlparser::ast::{Expr, Function, Spanned};
use sqlparser::tokenizer::{Token, Tokenizer};
use sqlws_ir::{
    AggFunc, ColumnRef, OutputSchema, ScalarExpression, SqlType, expression_type,
    validate_predicate,
};

use super::super::analyze::Names;
use super::super::expr::Aggregates;
use super::super::expr::ExprCx;
use super::super::functions::calls_aggregate;
use super::super::integer::ProjectionType;
use super::super::scope::{ColumnForm, FromScope};
use super::super::{Lowerer, Result};
use crate::error::FrontendError;

/// The clause whose expression `PostgreSQL` evaluates for each row an aggregate query reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::lower) enum RowClause {
    Argument(AggFunc),
    Filter,
    GroupBy,
}

impl fmt::Display for RowClause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Argument(func) => func.name(),
            Self::Filter => "FILTER",
            Self::GroupBy => "GROUP BY",
        })
    }
}

// PostgreSQL: matches expressions by their analyzed form. The integer width or numeric scale of a
// constant, a relabeled column and a parameter's position each make a different expression.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RowExpression {
    pub(super) value: ScalarExpression,
    pub(super) ty: ProjectionType,
    forms: Vec<ColumnForm>,
    constants: Vec<String>,
}

impl Lowerer<'_> {
    pub(super) fn row_expression(
        &self,
        expr: &Expr,
        clause: RowClause,
        rows: &OutputSchema,
        from_scope: &FromScope,
    ) -> Result<RowExpression> {
        let mut forms = Vec::new();
        let aggs = Aggregates::Above { clause, forms: &mut forms };
        let names = Names::Local(from_scope);
        let lowered = self.lower_expr(expr, &mut ExprCx { scope: rows, names, aggs })?;
        let ty = self.projected_type(expr, &lowered, from_scope, None)?;
        let ir_error = |source| self.ir_error(source, expr.span());
        let mut resolve = |column: &ColumnRef| {
            let source = rows.resolve(column)?;
            let (table, column) = (source.qualifier.clone(), source.name.clone());
            Ok(ScalarExpression::Column(ColumnRef { table, column }))
        };
        let value = lowered.try_map_columns(&mut resolve).map_err(ir_error)?;
        expression_type(rows, &value).map_err(ir_error)?;
        Ok(RowExpression { value, ty, forms, constants: self.constants(expr) })
    }

    pub(super) fn filter_condition(
        &self,
        expr: &Expr,
        rows: &OutputSchema,
        from_scope: &FromScope,
    ) -> Result<RowExpression> {
        self.expect_type(expr, SqlType::Bool)?;
        let condition = self.row_expression(expr, RowClause::Filter, rows, from_scope)?;
        validate_predicate(rows, &condition.value)
            .map_err(|source| self.ir_error(source, expr.span()))?;
        Ok(condition)
    }

    pub(in crate::lower) fn unsupported_row_function(
        &self,
        func: &Function,
        clause: RowClause,
    ) -> FrontendError {
        let construct = if func.over.is_some() {
            "window function (OVER)".to_owned()
        } else if !calls_aggregate(func) {
            format!("function `{}` inside {clause}", func.name)
        } else if let RowClause::Argument(_) = clause {
            format!("nested aggregate inside {clause}")
        } else {
            format!("aggregate inside {clause}")
        };
        self.unsupported(construct, func.span())
    }

    fn constants(&self, expr: &Expr) -> Vec<String> {
        let text = expr.to_string();
        let tokens = Tokenizer::new(self.dialect.parser(), &text).tokenize().unwrap_or_default();
        let constant = |token| {
            if let Token::Placeholder(text) | Token::Number(text, _) = token {
                Some(text)
            } else {
                None
            }
        };
        tokens.into_iter().filter_map(constant).collect()
    }
}
