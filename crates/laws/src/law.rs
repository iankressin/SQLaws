use sqlws_ir::{ColumnName, IrError, LawName, Probe, SqlType, TableName};

use crate::call::{Args, Call};
use crate::example::Example;
use crate::host::HostError;
use crate::params::{Form, Params};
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

pub(crate) trait Law: Sized {
    const DOC: LawDoc;
    const PARAMS: Params;
    const DUCKDB: DuckDb = DuckDb::Judges;
    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError>;
    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError>;
    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError>;
    fn candidates(site: &Site<'_>) -> Vec<Call>;
    fn examples() -> Vec<Example>;

    fn name() -> LawName {
        LawName::new(Self::DOC.name)
    }

    fn call() -> Call {
        Call::new(Self::name())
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
    #[error("`{law}`: `{column}` is {actual}, but the law needs NUMERIC")]
    NotNumeric { law: LawName, column: ColumnName, actual: SqlType },
    #[error("`{law}`: `filtered = true` {reason}")]
    FilteredRefused { law: LawName, reason: FilterRefusal },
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
    #[error(transparent)]
    Ir(#[from] IrError),
    #[error(transparent)]
    Host(#[from] HostError),
    #[error(transparent)]
    World(Box<WorldError>),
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

    use sqlws_ir::{ColumnName, LawName, SqlType, TableName};

    use super::{FilterRefusal, LawError};
    use crate::shared::world::WorldError;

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
        let not_summable = LawError::NotSummable {
            law: law.clone(),
            column: ColumnName::new("label"),
            actual: SqlType::Text,
        };
        assert_eq!(
            not_summable.to_string(),
            "`preserves_count`: `label` is TEXT, but a total needs INT or NUMERIC"
        );
        let in_axiom =
            LawError::FilteredRefused { law: law.clone(), reason: FilterRefusal::InAxiom };
        assert_eq!(
            in_axiom.to_string(),
            "`preserves_count`: `filtered = true` cannot be used in an axiom"
        );
        let reason =
            FilterRefusal::ReadsTableTwice { table: TableName::public("transactions"), scans: 2 };
        let self_join = LawError::FilteredRefused { law: law.clone(), reason };
        assert_eq!(
            self_join.to_string(),
            "`preserves_count`: `filtered = true` needs a query that reads \
             `public.transactions` once, and this query reads it 2 times"
        );
        let mismatch = LawError::KeyTypeMismatch {
            law,
            input: ColumnName::new("block_hash"),
            input_type: SqlType::Text,
            output: ColumnName::new("number"),
            output_type: SqlType::Int,
        };
        assert_eq!(
            mismatch.to_string(),
            "`preserves_count`: key `block_hash` is TEXT, but `number` is INT"
        );
        let no_overlap = LawName::new("no_overlap");
        let not_orderable = LawError::NotOrderable {
            law: no_overlap.clone(),
            column: ColumnName::new("token"),
            actual: SqlType::Text,
        };
        assert_eq!(
            not_orderable.to_string(),
            "`no_overlap`: `token` is TEXT, which has no ordering"
        );
        let bounds = LawError::BoundTypeMismatch {
            law: no_overlap,
            start: ColumnName::new("open_date"),
            start_type: SqlType::Date,
            end: ColumnName::new("close_time"),
            end_type: SqlType::Timestamp,
        };
        assert_eq!(
            bounds.to_string(),
            "`no_overlap`: range bound `open_date` is DATE, but `close_time` is TIMESTAMP"
        );
    }

    #[test]
    fn not_numeric_names_the_column_and_its_type() {
        let not_numeric = LawError::NotNumeric {
            law: LawName::new("finite"),
            column: ColumnName::new("qty"),
            actual: SqlType::Int,
        };
        assert_eq!(not_numeric.to_string(), "`finite`: `qty` is INT, but the law needs NUMERIC");
    }
}
