//! Frontend for the SQL verifier: parses SQL queries and TOML law/schema files and lowers
//! them into `ir` values.
//!
//! This crate never talks to the solver.

pub mod application;
mod axioms;
mod dialects;
mod directives;
mod error;
mod host;
mod lower;
mod numeric;
mod prepare;
mod reference;
mod reference_file;
mod schema;
mod span;
mod temporal;
#[cfg(test)]
mod tsv;

pub use dialects::{Dialect, IntegerInputs, NumericInputs, ValueRequirements};
pub use directives::{
    DirectiveHelp, DirectiveKind, DirectiveLine, DirectivePlacement, DirectiveToken,
    DirectiveTokenKind, QueryDirectives, SpannedLaw, directive_help, directive_laws,
    parse_sql_directives, scan_directives,
};
pub use error::{Cutoff, FrontendError};
pub use lower::{
    CastType, JoinSide, JoinUsingError, LoweredQuery, MalformedRangeDetail, RangeError, RangeType,
    SetOperationError, check_sql_syntax, parse_and_lower_sql,
};
pub use numeric::{IntegerTarget, NumericError};
pub use prepare::{PreparedQuery, prepare_query, prepare_query_with_loader};
pub use reference::sql_reference_table;
pub use reference_file::load_reference;
pub use schema::{SchemaSpec, parse_schema_toml};
pub use span::{TextSpan, diagnostic_span};
pub use sqlws_laws::{Evidence, FailsOn, accepts_operands};
pub use temporal::{
    DateOrder, IntervalError, SessionSettings, SessionTimeZone, TemporalError, TextCollation,
    UtcOffset,
};

/// # Errors
/// Returns a frontend error when a claim names an unregistered law.
pub fn evidence_for(label: &sqlws_ir::ClaimLabel) -> Result<Evidence, FrontendError> {
    sqlws_laws::evidence(&label.law).map_err(|source| error::law_error(source, None))
}

/// # Errors
/// Returns a frontend error when a claim names an unregistered law.
pub fn fails_on(label: &sqlws_ir::ClaimLabel) -> Result<FailsOn, FrontendError> {
    sqlws_laws::fails_on(&label.law).map_err(|source| error::law_error(source, None))
}
