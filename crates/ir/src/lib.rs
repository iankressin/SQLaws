//! Pure domain model for the SQL verifier: schemas, axioms, relational IR, laws, and
//! counterexamples.
//!
//! This crate has no knowledge of SQL text, TOML, Z3, or terminal rendering.

pub mod aggregate;
pub mod claim;
pub mod display;
pub mod error;
pub mod expression;
pub mod law;
pub mod names;
pub mod numeric;
pub mod pattern;
pub mod relational;
pub mod result;
pub mod schema;
pub mod temporal;
pub mod time_op;
pub mod validate;

pub use aggregate::{AggArg, AggFunc, AggOp, AggResult, AggregateExpression};
pub use claim::{Claim, ClaimLabel, Message, Piece, Prerequisite, Probe};
pub use display::{InDialect, Postgres, SqlDialect};
pub use error::{IrError, TypeContext};
pub use expression::{
    BinaryOp, CaseBranch, Literal, Parameter, ScalarExpression, UnaryOp, ZeroDivisorSite,
};
pub use law::{VerificationBound, VerificationSpec};
pub use names::{
    ColumnName, ColumnRef, LawName, RelationName, SchemaName, TableName, TableQualifier,
};
pub use numeric::{
    Decimal, Numeric, NumericFieldOverflow, NumericParseError, NumericTypmod, NumericTypmodError,
};
pub use pattern::{PatternCase, PatternState, TextPattern};
pub use relational::{
    JoinKind, LimitId, NullPlacement, OrderKey, OrderedLimit, ProjectionItem, RelationalExpression,
    SortDirection,
};
pub use result::{
    CellValue, ClaimResult, Counterexample, OperandEvidence, Outcome, ParameterValues,
    ReportOutcome, ReportViolation, Row, TableInstance, Witness,
};
pub use schema::{
    Catalog, Collation, ColumnDef, ColumnType, OutputColumn, OutputSchema, SqlType, TableSchema,
};
pub use temporal::{CivilDate, CivilTime, Date, Timestamp, TimestampTzDisplay};
pub use time_op::{CalendarUnit, TimeField, TimeMap, TimeOp, TimeStep};
pub use validate::{
    aggregate_schema, collect_parameters, expression_type, join_schema, project_schema,
    rename_schema, scan_qualifier, union_all_schema, validate_assumptions, validate_catalog,
    validate_claim, validate_plan, validate_predicate, validate_spec,
};
