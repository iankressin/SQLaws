use std::fmt;

use sqlws_ir::{
    IrError, LawName, OrderedLimit, RelationName, SqlType, TableName, VerificationBound,
};
use sqlws_laws::LawError;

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

/// The setting that supplied a query's verification bound.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum BoundSource {
    /// The schema's `max_bound` or its default.
    Schema,
    /// The `-- @bound` line of the query.
    Directive,
    /// The bound passed for one run, such as `--bound`.
    Override,
    /// The bound of a query whose laws are supplied separately.
    Application,
}

impl BoundSource {
    /// Says how to raise `bound` from this source to `required`.
    fn guidance(
        self,
        bound: VerificationBound,
        required: Option<VerificationBound>,
        reference: Option<&String>,
    ) -> String {
        let Some(n) = required else {
            return format!("The required bound exceeds the platform maximum of {}.", usize::MAX);
        };
        let in_reference = reference.is_some();
        match self {
            Self::Schema => {
                let file = if in_reference { "checked" } else { "query" };
                format!(
                    "Set the bound to at least {n}.\n\
                     Add `-- @bound {n}` to the {file} file, or pass `--bound {n}` for this run."
                )
            }
            Self::Directive => {
                let place = if in_reference { " in the checked file" } else { "" };
                format!(
                    "Set the bound to at least {n}.\n\
                     Change `-- @bound {bound}` to `-- @bound {n}`{place}, \
                     or pass `--bound {n}` for this run."
                )
            }
            Self::Override => format!("Set the bound to at least {n} (`--bound {n}`)."),
            Self::Application => format!("Set the `bound` of this query to at least {n}."),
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
        guidance = bound_source.guidance(*bound, *required, reference.as_ref()),
    )]
    InsufficientCutoffBound {
        law: LawName,
        reference: Option<String>,
        cutoff: Cutoff,
        bound: VerificationBound,
        bound_source: BoundSource,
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

    use super::{BoundSource, Cutoff, FrontendError, law_error};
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
            bound_source: BoundSource::Schema,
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
    fn an_insufficient_bound_names_the_setting_that_supplied_it() {
        use BoundSource::{Application, Directive, Override, Schema};
        let flag = "Set the bound to at least 4 (`--bound 4`).";
        let field = "Set the `bound` of this query to at least 4.";
        let cases = [
            (
                Schema,
                None,
                "Set the bound to at least 4.\n\
                 Add `-- @bound 4` to the query file, or pass `--bound 4` for this run.",
            ),
            (
                Schema,
                Some("prior.sql"),
                "Set the bound to at least 4.\n\
                 Add `-- @bound 4` to the checked file, or pass `--bound 4` for this run.",
            ),
            (
                Directive,
                None,
                "Set the bound to at least 4.\n\
                 Change `-- @bound 1` to `-- @bound 4`, or pass `--bound 4` for this run.",
            ),
            (
                Directive,
                Some("prior.sql"),
                "Set the bound to at least 4.\n\
                 Change `-- @bound 1` to `-- @bound 4` in the checked file, \
                 or pass `--bound 4` for this run.",
            ),
            (Override, None, flag),
            (Override, Some("prior.sql"), flag),
            (Application, None, field),
            (Application, Some("prior.sql"), field),
        ];
        for (source, reference, expected) in cases {
            let error = FrontendError::InsufficientCutoffBound {
                law: LawName::new("same_as"),
                reference: reference.map(str::to_owned),
                cutoff: Cutoff::Limit(3),
                bound: VerificationBound::MIN,
                bound_source: source,
                required: VerificationBound::new(4),
                span: SPAN,
            };
            let target =
                reference.map_or("the query".to_owned(), |path| format!("reference `{path}`"));
            let problem = format!("`same_as` cannot exercise LIMIT 3 in {target} at bound 1.");
            assert_eq!(error.to_string(), format!("{problem}\n{expected}"));
        }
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
