use sqlws_ir::{ColumnName, IrError, LawName, Prerequisite, Probe, Row, SqlType, TableName};

use crate::call::{Args, Call};
use crate::example::{Example, QueryCase};
use crate::host::{HostError, TableRef};
use crate::params::{Form, Params};
use crate::relation::Relation;
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub struct LawDoc {
    pub name: &'static str,
    pub meaning: &'static str,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum DuckDb {
    Judges,
    CannotJudge,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum QueryInput {
    Rows,
    CheckedRows,
    /// Checked rows whose ordered limits must be able to exclude a row at the chosen bound.
    CutoffRows,
    Descriptor,
    ZeroDivisors,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Evidence {
    Rows,
    Schema,
    Operands { key: &'static str, title: &'static str },
}

pub(crate) trait Law: Sized {
    const EVIDENCE: Evidence = Evidence::Rows;
    const DOC: LawDoc;
    const PARAMS: Params;
    const DUCKDB: DuckDb = DuckDb::Judges;
    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError>;
    fn prerequisite(&self, _site: &Site<'_>) -> Result<Option<Prerequisite>, LawError> {
        Ok(None)
    }
    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError>;
    /// The rows that [`World::with_counted`] must hold, one relation for each aggregate.
    fn counted<'c>(&self, _site: &Site<'c>) -> Result<Vec<Relation<'c>>, LawError> {
        Ok(Vec::new())
    }
    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError>;
    fn candidates(site: &Site<'_>) -> Vec<Call>;
    fn examples() -> Vec<Example>;

    fn accepts_operands(_columns: &[ColumnName], _row: &Row) -> bool {
        false
    }

    fn query_cases() -> Vec<QueryCase> {
        Vec::new()
    }

    fn name() -> LawName {
        LawName::new(Self::DOC.name)
    }

    fn call() -> Call {
        Call::new(Self::name())
    }

    fn call_on(subject: Option<TableRef>) -> Call {
        let fields = Self::PARAMS.subject;
        match subject {
            None => Self::call(),
            Some(table) => Self::call().with_table(fields.table, fields.schema, table),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum LawError {
    #[error("unknown law `{law}`")]
    UnknownLaw { law: LawName },
    #[error("`{law}` has no {form} form")]
    FormNotOpen { law: LawName, form: Form },
    #[error("`{law}` takes no `{field}`")]
    UnknownField { law: LawName, field: String },
    #[error("`{law}` needs `{field}`")]
    MissingField { law: LawName, field: &'static str },
    #[error("`{law}`: `{field}` must be {expected}")]
    WrongKind { law: LawName, field: &'static str, expected: &'static str },
    #[error("`{law}` did not read `{field}`")]
    UnreadField { law: LawName, field: String },
    #[error("`{law}`: `{column}` is {actual}, but a total needs INT or NUMERIC")]
    NotSummable { law: LawName, column: ColumnName, actual: SqlType },
    #[error("`{law}`: `{column}` is {actual}, but the law needs INT or NUMERIC")]
    NotNumeric { law: LawName, column: ColumnName, actual: SqlType },
    #[error("`{law}`: `filtered = true` {reason}")]
    FilteredRefused { law: LawName, reason: FilterRefusal },
    #[error("`{law}`: `{field}` cannot be used in an axiom")]
    OptionInAxiom { law: LawName, field: &'static str },
    #[error("`{law}`: `{output}` reads no aggregate, so no rows are behind it")]
    ReadsNoAggregate { law: LawName, output: ColumnName },
    #[error(
        "`{law}`: `{output}` aggregates the result of another aggregate, so its rows cannot be compared"
    )]
    NestedAggregate { law: LawName, output: ColumnName },
    #[error("`{law}`: key `{input}` is {input_type}, but `{output}` is {output_type}")]
    KeyTypeMismatch {
        law: LawName,
        input: ColumnName,
        input_type: SqlType,
        output: ColumnName,
        output_type: SqlType,
    },
    #[error("`{law}`: `{column}` is {actual}, which has no ordering")]
    NotOrderable { law: LawName, column: ColumnName, actual: SqlType },
    #[error("`{law}`: range bound `{start}` is {start_type}, but `{end}` is {end_type}")]
    BoundTypeMismatch {
        law: LawName,
        start: ColumnName,
        start_type: SqlType,
        end: ColumnName,
        end_type: SqlType,
    },
    #[error("{operation} in `{expression}` requires integer or numeric operands, found {actual}")]
    OperandType { operation: &'static str, expression: String, actual: SqlType },
    #[error(
        "a symbolic parameter determines whether PostgreSQL can evaluate `{expression}` before reading rows. Fix the parameter value to check this expression"
    )]
    ParameterDependentEvaluation { expression: String },
    #[error("reference has {reference} columns, query has {query}")]
    ReferenceWidth { reference: usize, query: usize },
    #[error("cannot compare column {position} of type {query} with reference type {reference}")]
    ReferenceType { position: usize, query: SqlType, reference: SqlType },
    #[error(transparent)]
    Ir(#[from] IrError),
    #[error(transparent)]
    Host(#[from] HostError),
    #[error(transparent)]
    World(Box<WorldError>),
}

impl LawError {
    /// # Errors
    /// Returns the original law error when it does not describe an IR failure.
    pub fn into_ir_error(self) -> Result<IrError, Self> {
        if let Self::Ir(source) | Self::Host(HostError::Ir(source)) = self {
            return Ok(source);
        }
        if let Self::Host(HostError::UnknownTable(table)) = self {
            return Ok(IrError::UnknownTable(table.qualifier()));
        }
        Err(self)
    }
}

impl From<WorldError> for LawError {
    fn from(error: WorldError) -> Self {
        Self::World(Box::new(error))
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum FilterRefusal {
    #[error("cannot be used in an axiom")]
    InAxiom,
    #[error("needs a query that reads `{table}` once, and this query reads it {scans} times")]
    ReadsTableTwice { table: TableName, scans: usize },
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use sqlws_ir::SqlType::{Date, Int, Text, Timestamp};

    use super::LawError::{
        BoundTypeMismatch, KeyTypeMismatch, NotNumeric, NotSummable, OptionInAxiom,
    };
    use super::*;
    use crate::testing::name;

    #[test]
    fn world_errors_keep_their_text_behind_a_box() {
        let error = LawError::from(WorldError::Overflow);
        assert_eq!(error, LawError::World(Box::new(WorldError::Overflow)));
        assert_eq!(error.to_string(), "the exact sum overflows");
        assert!(error.source().is_none());
    }

    #[test]
    fn law_errors_print_their_reasons() {
        let law = LawName::new("preserves_count");
        let cases = [
            (
                NotSummable { law: law.clone(), column: name("label"), actual: Text },
                "`preserves_count`: `label` is TEXT, but a total needs INT or NUMERIC",
            ),
            (
                KeyTypeMismatch {
                    law,
                    input: name("block_hash"),
                    input_type: Text,
                    output: name("number"),
                    output_type: Int,
                },
                "`preserves_count`: key `block_hash` is TEXT, but `number` is INT",
            ),
            (
                BoundTypeMismatch {
                    law: LawName::new("no_overlap"),
                    start: name("open_date"),
                    start_type: Date,
                    end: name("close_time"),
                    end_type: Timestamp,
                },
                "`no_overlap`: range bound `open_date` is DATE, but `close_time` is TIMESTAMP",
            ),
            (
                NotNumeric { law: LawName::new("finite"), column: name("label"), actual: Text },
                "`finite`: `label` is TEXT, but the law needs INT or NUMERIC",
            ),
            (
                OptionInAxiom { law: LawName::new("no_overlap"), field: "option" },
                "`no_overlap`: `option` cannot be used in an axiom",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }
}
