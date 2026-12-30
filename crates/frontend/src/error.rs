use std::fmt;

use sqlws_ir::{
    IrError, LawName, OrderedLimit, RelationName, SqlType, TableName, VerificationBound,
};
use sqlws_laws::LawError;

use crate::directives::law_list;
use crate::lower::{CastType, JoinUsingError, RangeError, SetOperationError};
use crate::numeric::NumericError;
use crate::span::TextSpan;
use crate::temporal::TemporalError;

/// How many rows a cutoff keeps.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Cutoff {
    Limit(u64),
    PerGroup(u64),
}

impl From<&OrderedLimit> for Cutoff {
    fn from(limit: &OrderedLimit) -> Self {
        if limit.partition.is_empty() {
            Self::Limit(limit.count)
        } else {
            Self::PerGroup(limit.count)
        }
    }
}

impl fmt::Display for Cutoff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(count) => write!(f, "LIMIT {count}"),
            Self::PerGroup(count) => write!(f, "a cutoff of {count} per group"),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum FrontendError {
    #[error("TOML parse error: {message}")]
    TomlParse { message: String, span: Option<TextSpan> },

    #[error("schema must define at least one table")]
    EmptyCatalog,

    #[error("duplicate table name `{0}`")]
    DuplicateTableName(TableName),

    #[error("invalid verification bound {max_bound}: bound must be at least 1")]
    InvalidBound { max_bound: usize, span: Option<TextSpan> },

    #[error(
        "`{law}` cannot exercise {cutoff} in {target} at bound {bound}.\n{guidance}",
        target = reference.as_ref().map_or_else(
            || "the query".to_owned(),
            |path| format!("reference `{path}`"),
        ),
        guidance = required.map_or_else(
            || format!("The required bound exceeds the platform maximum of {}.", usize::MAX),
            |n| format!("Set the bound to at least {n} (`--bound {n}`)."),
        ),
    )]
    InsufficientCutoffBound {
        law: LawName,
        reference: Option<String>,
        cutoff: Cutoff,
        bound: VerificationBound,
        /// `None` if the required bound exceeds the platform maximum.
        required: Option<VerificationBound>,
        span: TextSpan,
    },

    #[error("unknown directive `@{name}`")]
    UnknownDirective { name: String, span: TextSpan },

    #[error("invalid directive syntax: {message}")]
    InvalidDirectiveSyntax { message: String, span: TextSpan },

    #[error("unsupported directive style: directives must use `-- @...` line comments")]
    UnsupportedDirectiveStyle { span: TextSpan },

    #[error("directive must appear before SQL statements")]
    DirectiveAfterSql { span: TextSpan },

    #[error("duplicate `@bound` directive")]
    DuplicateBoundDirective { span: TextSpan },

    #[error("query must declare at least one law directive")]
    NoLawsDeclared,

    /// No law directive in SQL that carries its own directives.
    #[error(
        "query must declare at least one law directive.\n\
         Add a line such as `-- @law {example}` above the statement.\n\
         The law can be {laws}.\n\
         sqlws has not checked the SQL yet.",
        laws = law_list(),
    )]
    NoLawDirective { example: String },

    #[error("cannot use reference query `{path}`: {reason}")]
    ReferenceQuery { path: String, reason: String, span: TextSpan },

    #[error("SQL parse error: {message}")]
    SqlParse { message: String },

    #[error("query contains no SQL statement")]
    EmptyQuery,

    #[error("expected a single SQL statement, found {count}")]
    MultipleStatements { count: usize, span: Option<TextSpan> },

    #[error("unsupported SQL construct: {construct}")]
    UnsupportedConstruct { construct: String, span: Option<TextSpan> },

    #[error("expression `{expr}` in SELECT list requires an explicit AS alias")]
    MissingAlias { expr: String, span: Option<TextSpan> },

    #[error(
        "relation `{relation}` has {available} columns available but {specified} columns specified"
    )]
    ColumnAliasCount {
        relation: RelationName,
        available: usize,
        specified: usize,
        span: Option<TextSpan>,
    },

    #[error("{source}")]
    InvalidNumeric { source: NumericError, span: Option<TextSpan> },

    #[error("{source}")]
    InvalidTemporalLiteral { source: TemporalError, span: Option<TextSpan> },

    #[error("cannot cast type {from} to {to}")]
    InvalidCast { from: SqlType, to: CastType, span: Option<TextSpan> },

    #[error("{source}")]
    InvalidRange { source: RangeError, span: Option<TextSpan> },

    #[error("{source}")]
    InvalidJoinUsing { source: JoinUsingError, span: Option<TextSpan> },

    #[error("{source}")]
    InvalidSetOperation { source: SetOperationError, span: Option<TextSpan> },

    #[error("{source}")]
    Ir { source: IrError, span: Option<TextSpan> },

    #[error("{source}")]
    Law { source: LawError, span: Option<TextSpan> },
}

impl FrontendError {
    #[must_use]
    pub fn span(&self) -> Option<TextSpan> {
        match self {
            Self::TomlParse { span, .. }
            | Self::InvalidBound { span, .. }
            | Self::MultipleStatements { span, .. }
            | Self::UnsupportedConstruct { span, .. }
            | Self::MissingAlias { span, .. }
            | Self::ColumnAliasCount { span, .. }
            | Self::InvalidNumeric { span, .. }
            | Self::InvalidTemporalLiteral { span, .. }
            | Self::InvalidCast { span, .. }
            | Self::InvalidRange { span, .. }
            | Self::InvalidJoinUsing { span, .. }
            | Self::InvalidSetOperation { span, .. }
            | Self::Ir { span, .. }
            | Self::Law { span, .. } => *span,
            Self::InsufficientCutoffBound { span, .. }
            | Self::ReferenceQuery { span, .. }
            | Self::UnknownDirective { span, .. }
            | Self::InvalidDirectiveSyntax { span, .. }
            | Self::UnsupportedDirectiveStyle { span }
            | Self::DirectiveAfterSql { span }
            | Self::DuplicateBoundDirective { span } => Some(*span),
            Self::EmptyCatalog
            | Self::DuplicateTableName(_)
            | Self::NoLawsDeclared
            | Self::NoLawDirective { .. }
            | Self::SqlParse { .. }
            | Self::EmptyQuery => None,
        }
    }
}

pub(crate) fn law_error(error: LawError, span: Option<TextSpan>) -> FrontendError {
    match error.into_ir_error() {
        Ok(source) => FrontendError::Ir { source, span },
        Err(source) => FrontendError::Law { source, span },
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use sqlws_ir::{
        ColumnName, IrError, LawName, RelationName, SqlType, TableName, VerificationBound,
    };
    use sqlws_laws::{FilterRefusal, Form, HostError, LawError, TableRef};

    use super::{Cutoff, FrontendError, law_error};
    use crate::lower::{JoinSide, JoinUsingError};
    use crate::span::TextSpan;

    const SPAN: TextSpan = TextSpan { offset: 3, len: 9 };

    #[test]
    fn an_unrepresentable_bound_still_identifies_the_reference() {
        let error = FrontendError::InsufficientCutoffBound {
            law: LawName::new("same_as"),
            reference: Some("prior.sql".to_owned()),
            cutoff: Cutoff::Limit(u64::MAX),
            bound: VerificationBound::MIN,
            required: None,
            span: SPAN,
        };
        assert_eq!(error.span(), Some(SPAN));
        let message = error.to_string();
        for detail in ["same_as", "LIMIT", "reference `prior.sql`", "bound 1", "platform maximum"] {
            assert!(message.contains(detail), "{message}");
        }
        assert!(!message.contains("--bound"), "{message}");
    }

    #[test]
    fn span_std_error_source_and_message_follow_the_variant() {
        let ghost = IrError::UnknownTable(TableName::public("ghost").qualifier());
        let not_open = LawError::FormNotOpen { law: LawName::new("foreign_key"), form: Form::Law };
        let column = ColumnName::new("order_id");
        let source = JoinUsingError::MissingColumn { column, side: JoinSide::Right };
        let missing_using_column = FrontendError::InvalidJoinUsing { source, span: Some(SPAN) };
        let cases = [
            (FrontendError::InvalidBound { max_bound: 0, span: None }, None, false),
            (FrontendError::InvalidBound { max_bound: 0, span: Some(SPAN) }, Some(SPAN), false),
            (FrontendError::Ir { source: IrError::EmptyUniqueColumns, span: None }, None, true),
            (FrontendError::Ir { source: ghost, span: Some(SPAN) }, Some(SPAN), true),
            (missing_using_column.clone(), Some(SPAN), true),
            (FrontendError::Law { source: not_open, span: Some(SPAN) }, Some(SPAN), true),
            (FrontendError::UnknownDirective { name: "foo".into(), span: SPAN }, Some(SPAN), false),
            (FrontendError::NoLawsDeclared, None, false),
            (FrontendError::NoLawDirective { example: "unique(id)".into() }, None, false),
            (FrontendError::SqlParse { message: "syntax error".into() }, None, false),
        ];
        for (error, span, chains_source) in cases {
            assert_eq!(error.span(), span, "{error:?}");
            assert_eq!(error.source().is_some(), chains_source, "{error:?}");
        }
        assert_eq!(
            missing_using_column.to_string(),
            "column `order_id` specified in USING clause does not exist in right table"
        );
    }

    #[test]
    fn law_error_unwraps_ir_values_and_wraps_registry_and_range_bound_errors() {
        use SqlType::{Date, Int, Text, Timestamp};
        let (law, column) = (LawName::new, ColumnName::new);
        let (count, overlap) = (law("preserves_count"), law("no_overlap"));
        let ghost = TableRef { schema: None, name: RelationName::new("ghost") };
        let unknown = IrError::UnknownTable(ghost.qualifier());
        let ir_values = [
            (LawError::Ir(IrError::EmptyUniqueColumns), IrError::EmptyUniqueColumns),
            (LawError::Host(HostError::Ir(unknown.clone())), unknown.clone()),
            (LawError::Host(HostError::UnknownTable(ghost)), unknown),
        ];
        let law_errors = [
            LawError::FormNotOpen { law: law("foreign_key"), form: Form::Law },
            LawError::NotSummable { law: count.clone(), column: column("label"), actual: Text },
            LawError::NotNumeric { law: law("finite"), column: column("label"), actual: Text },
            LawError::FilteredRefused { law: count.clone(), reason: FilterRefusal::InAxiom },
            LawError::KeyTypeMismatch {
                law: count,
                input: column("block_hash"),
                input_type: Text,
                output: column("number"),
                output_type: Int,
            },
            LawError::NotOrderable { law: overlap.clone(), column: column("token"), actual: Text },
            LawError::BoundTypeMismatch {
                law: overlap,
                start: column("open_date"),
                start_type: Date,
                end: column("close_time"),
                end_type: Timestamp,
            },
        ];
        for span in [None, Some(SPAN)] {
            for (error, source) in ir_values.clone() {
                let expected = FrontendError::Ir { source, span };
                assert_eq!(law_error(error.clone(), span), expected, "{error:?}");
            }
            for error in law_errors.clone() {
                let expected = FrontendError::Law { source: error.clone(), span };
                assert_eq!(law_error(error, span), expected);
            }
        }
    }
}
