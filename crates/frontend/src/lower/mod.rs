mod aggregate;
mod cast;
mod cast_type;
mod compare;
mod containment;
mod expr;
mod from;
mod functions;
mod operators;
mod order;
mod parse;
mod pattern;
mod preimage;
mod range;
mod rewrite;
mod scope;
mod select;
mod subquery;
mod temporal;

use std::collections::BTreeMap;

use sqlparser::ast::{Function, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::{Catalog, IrError, OutputSchema, RelationName, RelationalExpression, validate_plan};

use crate::error::FrontendError;
use crate::numeric::NumericError;
use crate::span::{TextSpan, from_sqlparser_span};
use crate::temporal::{SessionSettings, TemporalError};

pub use self::cast_type::CastType;
pub use self::parse::check_sql_syntax;
pub use self::range::{MalformedRangeDetail, RangeError, RangeType};
pub use self::scope::{JoinSide, JoinUsingError};
pub use self::select::{LoweredQuery, parse_and_lower_sql};

type Result<T, E = FrontendError> = std::result::Result<T, E>;

#[derive(Clone)]
pub(super) struct Lowerer<'a> {
    sql: &'a str,
    pub(super) catalog: &'a Catalog,
    session: &'a SessionSettings,
    ctes: BTreeMap<RelationName, LoweredQuery>,
}

impl Lowerer<'_> {
    pub(super) fn span(&self, span: Span) -> Option<TextSpan> {
        from_sqlparser_span(self.sql, span)
    }

    pub(super) fn span_or(&self, span: Span, fallback: Span) -> Option<TextSpan> {
        self.span(span).or_else(|| self.span(fallback))
    }

    pub(super) fn unsupported(&self, construct: impl Into<String>, span: Span) -> FrontendError {
        FrontendError::UnsupportedConstruct { construct: construct.into(), span: self.span(span) }
    }

    pub(super) fn unsupported_or(
        &self,
        construct: impl Into<String>,
        span: Span,
        fallback: Span,
    ) -> FrontendError {
        FrontendError::UnsupportedConstruct {
            construct: construct.into(),
            span: self.span_or(span, fallback),
        }
    }

    pub(super) fn ir_error(&self, source: IrError, span: Span) -> FrontendError {
        FrontendError::Ir { source, span: self.span(span) }
    }

    pub(super) fn temporal_error(&self, source: TemporalError, span: Span) -> FrontendError {
        FrontendError::InvalidTemporalLiteral { source, span: self.span(span) }
    }

    pub(super) fn numeric_error(&self, source: NumericError, span: Span) -> FrontendError {
        FrontendError::InvalidNumeric { source, span: self.span(span) }
    }

    pub(super) fn range_error(&self, source: RangeError, span: Span) -> FrontendError {
        FrontendError::InvalidRange { source, span: self.span(span) }
    }

    pub(super) fn join_using_error(&self, source: JoinUsingError, span: Span) -> FrontendError {
        FrontendError::InvalidJoinUsing { source, span: self.span(span) }
    }

    pub(super) fn call_span(&self, func: &Function) -> Option<TextSpan> {
        let span = self.span(func.span())?;
        let rest = self.sql.get(span.offset + span.len..)?;
        let after_space = rest.trim_start();
        let closing_len =
            if after_space.starts_with(')') { rest.len() - after_space.len() + 1 } else { 0 };
        Some(TextSpan { offset: span.offset, len: span.len + closing_len })
    }

    pub(super) fn static_scope(&self, plan: &RelationalExpression) -> OutputSchema {
        validate_plan(self.catalog, plan).unwrap_or_default()
    }

    pub(super) fn reject_clauses<'c>(
        &self,
        fallback: Span,
        clauses: impl IntoIterator<Item = (Option<Span>, &'c str)>,
    ) -> Result<()> {
        for (clause_span, construct) in clauses {
            if let Some(span) = clause_span {
                return Err(self.unsupported_or(construct, span, fallback));
            }
        }
        Ok(())
    }
}
