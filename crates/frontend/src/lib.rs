//! Frontend for the SQL verifier: parses SQL queries and TOML law/schema files and lowers
//! them into `ir` values.
//!
//! This crate never talks to the solver.

mod axioms;
mod directives;
mod error;
mod host;
mod lower;
mod numeric;
mod prepare;
mod reference;
mod schema;
mod span;
mod temporal;
#[cfg(test)]
mod tsv;

pub use directives::{
    DirectiveHelp, DirectiveKind, DirectiveLine, DirectivePlacement, DirectiveToken,
    DirectiveTokenKind, QueryDirectives, SpannedLaw, directive_help, directive_laws,
    parse_sql_directives, scan_directives,
};
pub use error::FrontendError;
pub use lower::{
    CastType, JoinSide, JoinUsingError, LoweredQuery, MalformedRangeDetail, RangeError, RangeType,
    check_sql_syntax, parse_and_lower_sql,
};
pub use numeric::{IntegerTarget, NumericError};
pub use prepare::{PreparedQuery, prepare_query};
pub use reference::{SQL_FEATURES, SqlFeature, sql_reference_table};
pub use schema::{SchemaSpec, parse_schema_toml};
pub use span::{TextSpan, diagnostic_span};
pub use temporal::{
    DateOrder, SessionSettings, SessionTimeZone, TemporalError, TextCollation, UtcOffset,
};
