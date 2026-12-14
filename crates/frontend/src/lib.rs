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
mod schema;
mod span;
mod temporal;

pub use directives::{
    DirectiveHelp, QueryDirectives, SpannedLaw, directive_help, directive_laws,
    parse_sql_directives,
};
pub use error::FrontendError;
pub use lower::{
    CastType, JoinSide, JoinUsingError, LoweredQuery, MalformedRangeDetail, RangeError, RangeType,
    parse_and_lower_sql,
};
pub use numeric::{IntegerTarget, NumericError};
pub use prepare::{PreparedQuery, prepare_query};
pub use schema::{SchemaSpec, parse_schema_toml};
pub use span::TextSpan;
pub use temporal::{DateOrder, SessionSettings, SessionTimeZone, TemporalError, UtcOffset};
