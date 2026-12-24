mod aggregate;
mod analyze;
mod cast;
mod cast_type;
mod coalesce;
mod compare;
mod computed;
mod condition;
mod containment;
mod decimal;
mod difference;
mod division;
mod expr;
mod extract;
mod from;
mod functions;
mod integer;
mod interval;
mod operators;
mod order;
mod output;
mod parameters;
mod parse;
mod pattern;
mod preimage;
mod range;
mod rank;
mod rewrite;
mod scalar;
mod scope;
mod select;
mod set_operation;
mod subquery;
mod temporal;

use std::collections::BTreeMap;

use sqlparser::ast::{Function, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::{Catalog, IrError, RelationName};

use crate::Dialect;
use crate::dialects::Extension;
use crate::error::FrontendError;
use crate::numeric::NumericError;
use crate::schema::{OpaqueNulls, SchemaSpec};
use crate::span::{TextSpan, from_sqlparser_span};
use crate::temporal::{SessionSettings, TemporalError};

pub use self::cast_type::CastType;
pub(crate) use self::condition::lower_condition;
pub(crate) use self::division::{ProjectionUse, lower_zero_divisors};
pub(crate) use self::operators::is_bare_comparison;
pub(crate) use self::output::describe_sql;
pub(crate) use self::parameters::Parameters;
pub use self::parameters::{ParameterSpec, ResolvedParameter};
pub use self::parse::check_sql_syntax;
pub use self::range::{MalformedRangeDetail, RangeError, RangeType};
pub use self::scope::{JoinSide, JoinUsingError};
pub use self::select::{LoweredQuery, parse_and_lower_sql};
pub(crate) use self::select::{lower_checked_sql, lower_sql};
pub use self::set_operation::SetOperationError;

type Result<T, E = FrontendError> = std::result::Result<T, E>;

pub(crate) fn unsupported_at(
    construct: impl Into<String>,
    span: Option<TextSpan>,
) -> FrontendError {
    FrontendError::UnsupportedConstruct { construct: construct.into(), span }
}

#[derive(Clone)]
pub(super) struct Lowerer<'a> {
    sql: &'a str,
    dialect: Dialect,
    catalog_name: Option<&'a str>,
    pub(super) catalog: &'a Catalog,
    session: &'a SessionSettings,
    opaque_nulls: OpaqueNulls,
    ctes: BTreeMap<RelationName, integer::Projection>,
    siblings: Vec<scope::FromScope>,
    outers: Vec<&'a scope::FromScope>,
    parameters: &'a Parameters,
}

impl<'a> Lowerer<'a> {
    fn new(
        sql: &'a str,
        catalog: &'a Catalog,
        session: &'a SessionSettings,
        parameters: &'a Parameters,
    ) -> Self {
        Self {
            sql,
            dialect: Dialect::default(),
            catalog_name: None,
            catalog,
            session,
            opaque_nulls: OpaqueNulls::Scalar,
            ctes: BTreeMap::new(),
            siblings: Vec::new(),
            outers: Vec::new(),
            parameters,
        }
    }

    fn from_schema(sql: &'a str, schema: &'a SchemaSpec, parameters: &'a Parameters) -> Self {
        Self {
            dialect: schema.dialect(),
            catalog_name: schema.catalog_name(),
            opaque_nulls: schema.opaque_nulls,
            ..Self::new(sql, schema.catalog(), schema.session(), parameters)
        }
    }

    fn for_rows(sql: &'a str, schema: &'a SchemaSpec, parameters: &'a Parameters) -> Self {
        Self { opaque_nulls: OpaqueNulls::Scalar, ..Self::from_schema(sql, schema, parameters) }
    }

    fn require(&self, feature: Extension, construct: &str, span: Span) -> Result<()> {
        if self.dialect.supports(feature) {
            return Ok(());
        }
        Err(self.unsupported(format!("{construct} in {}", self.dialect.name()), span))
    }

    pub(super) fn span(&self, span: Span) -> Option<TextSpan> {
        from_sqlparser_span(self.sql, span)
    }

    pub(super) fn unsupported(&self, construct: impl Into<String>, span: Span) -> FrontendError {
        unsupported_at(construct, self.span(span))
    }

    pub(super) fn unsupported_or(
        &self,
        construct: impl Into<String>,
        span: Span,
        fallback: Span,
    ) -> FrontendError {
        unsupported_at(construct, self.span(span).or_else(|| self.span(fallback)))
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

    pub(super) fn set_operation_error(
        &self,
        source: SetOperationError,
        span: Span,
    ) -> FrontendError {
        FrontendError::InvalidSetOperation { source, span: self.span(span) }
    }

    pub(super) fn call_span(&self, func: &Function) -> Option<TextSpan> {
        let span = self.span(func.span())?;
        let rest = self.sql.get(span.offset + span.len..)?;
        let after_space = rest.trim_start();
        let closing_len =
            if after_space.starts_with(')') { rest.len() - after_space.len() + 1 } else { 0 };
        Some(TextSpan { offset: span.offset, len: span.len + closing_len })
    }

    pub(super) fn reject_clauses<'c>(
        &self,
        fallback: Span,
        clauses: impl IntoIterator<Item = (Option<Span>, &'c str)>,
    ) -> Result<()> {
        let present =
            clauses.into_iter().find_map(|(span, construct)| span.map(|span| (span, construct)));
        let Some((span, construct)) = present else { return Ok(()) };
        Err(self.unsupported_or(construct, span, fallback))
    }
}
