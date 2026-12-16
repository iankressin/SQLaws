use sqlws_ir::{IrError, SqlType, TableName};
use sqlws_laws::{HostError, LawError};

use crate::lower::{CastType, JoinUsingError, RangeError};
use crate::numeric::NumericError;
use crate::span::TextSpan;
use crate::temporal::TemporalError;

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

    #[error("{source}")]
    InvalidNumeric {
        #[source]
        source: NumericError,
        span: Option<TextSpan>,
    },

    #[error("{source}")]
    InvalidTemporalLiteral {
        #[source]
        source: TemporalError,
        span: Option<TextSpan>,
    },

    #[error("cannot cast type {from} to {to}")]
    InvalidCast { from: SqlType, to: CastType, span: Option<TextSpan> },

    #[error("{source}")]
    InvalidRange {
        #[source]
        source: RangeError,
        span: Option<TextSpan>,
    },

    #[error("{source}")]
    InvalidJoinUsing {
        #[source]
        source: JoinUsingError,
        span: Option<TextSpan>,
    },

    #[error("{source}")]
    Ir {
        #[source]
        source: IrError,
        span: Option<TextSpan>,
    },

    #[error("{source}")]
    Law {
        #[source]
        source: LawError,
        span: Option<TextSpan>,
    },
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
            | Self::InvalidNumeric { span, .. }
            | Self::InvalidTemporalLiteral { span, .. }
            | Self::InvalidCast { span, .. }
            | Self::InvalidRange { span, .. }
            | Self::InvalidJoinUsing { span, .. }
            | Self::Ir { span, .. }
            | Self::Law { span, .. } => *span,
            Self::UnknownDirective { span, .. }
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
    match error {
        LawError::Ir(source) | LawError::Host(HostError::Ir(source)) => {
            FrontendError::Ir { source, span }
        }
        LawError::Host(HostError::UnknownTable(table)) => {
            FrontendError::Ir { source: IrError::UnknownTable(table.qualifier()), span }
        }
        source @ (LawError::UnknownLaw { .. }
        | LawError::FormNotOpen { .. }
        | LawError::UnknownField { .. }
        | LawError::MissingField { .. }
        | LawError::WrongKind { .. }
        | LawError::UnreadField { .. }
        | LawError::NotSummable { .. }
        | LawError::NotNumeric { .. }
        | LawError::FilteredRefused { .. }
        | LawError::KeyTypeMismatch { .. }
        | LawError::NotOrderable { .. }
        | LawError::BoundTypeMismatch { .. }
        | LawError::World(_)) => FrontendError::Law { source, span },
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use sqlws_ir::{ColumnName, IrError, LawName, RelationName, SqlType, TableName};
    use sqlws_laws::{FilterRefusal, Form, HostError, LawError, TableRef};

    use super::{FrontendError, law_error};
    use crate::lower::{JoinSide, JoinUsingError};
    use crate::span::TextSpan;

    const SPAN: TextSpan = TextSpan { offset: 3, len: 9 };

    fn column(name: &str) -> ColumnName {
        ColumnName::new(name)
    }

    fn missing_using_column() -> FrontendError {
        let source =
            JoinUsingError::MissingColumn { column: column("order_id"), side: JoinSide::Right };
        FrontendError::InvalidJoinUsing { source, span: Some(SPAN) }
    }

    fn form_not_open() -> LawError {
        LawError::FormNotOpen { law: LawName::new("foreign_key"), form: Form::Law }
    }

    #[test]
    fn span_and_std_error_source_follow_the_variant() {
        let ghost = IrError::UnknownTable(TableName::public("ghost").qualifier());
        let cases = [
            (FrontendError::InvalidBound { max_bound: 0, span: None }, None, false),
            (FrontendError::InvalidBound { max_bound: 0, span: Some(SPAN) }, Some(SPAN), false),
            (FrontendError::Ir { source: IrError::EmptyUniqueColumns, span: None }, None, true),
            (FrontendError::Ir { source: ghost, span: Some(SPAN) }, Some(SPAN), true),
            (missing_using_column(), Some(SPAN), true),
            (FrontendError::Law { source: form_not_open(), span: Some(SPAN) }, Some(SPAN), true),
            (FrontendError::UnknownDirective { name: "foo".into(), span: SPAN }, Some(SPAN), false),
            (FrontendError::NoLawsDeclared, None, false),
            (FrontendError::SqlParse { message: "syntax error".into() }, None, false),
        ];
        for (error, span, chains_source) in cases {
            assert_eq!(error.span(), span, "{error:?}");
            assert_eq!(error.source().is_some(), chains_source, "{error:?}");
        }
    }

    #[test]
    fn messages_name_the_cause() {
        assert_eq!(
            missing_using_column().to_string(),
            "column `order_id` specified in USING clause does not exist in right table"
        );
        let not_open = law_error(form_not_open(), Some(SPAN));
        assert_eq!(not_open.to_string(), "`foreign_key` has no law form");
    }

    #[test]
    fn law_error_keeps_ir_values() {
        let ghost = TableRef { schema: None, name: RelationName::new("ghost") };
        let unknown = IrError::UnknownTable(ghost.qualifier());
        let cases = [
            (LawError::Ir(IrError::EmptyUniqueColumns), IrError::EmptyUniqueColumns),
            (LawError::Host(HostError::Ir(unknown.clone())), unknown.clone()),
            (LawError::Host(HostError::UnknownTable(ghost)), unknown),
        ];
        for (error, source) in cases {
            for span in [None, Some(SPAN)] {
                let expected = FrontendError::Ir { source: source.clone(), span };
                assert_eq!(law_error(error.clone(), span), expected, "{error:?}");
            }
        }
    }

    #[test]
    fn law_error_wraps_registry_and_range_bound_errors() {
        use SqlType::{Date, Int, Text, Timestamp};
        let law = LawName::new;
        let count = law("preserves_count");
        let cases = [
            form_not_open(),
            LawError::NotSummable { law: count.clone(), column: column("label"), actual: Text },
            LawError::NotNumeric { law: law("finite"), column: column("qty"), actual: Int },
            LawError::FilteredRefused { law: count.clone(), reason: FilterRefusal::InAxiom },
            LawError::KeyTypeMismatch {
                law: count,
                input: column("block_hash"),
                input_type: Text,
                output: column("number"),
                output_type: Int,
            },
            LawError::NotOrderable {
                law: law("no_overlap"),
                column: column("token"),
                actual: Text,
            },
            LawError::BoundTypeMismatch {
                law: law("no_overlap"),
                start: column("open_date"),
                start_type: Date,
                end: column("close_time"),
                end_type: Timestamp,
            },
        ];
        for error in cases {
            for span in [None, Some(SPAN)] {
                let expected = FrontendError::Law { source: error.clone(), span };
                assert_eq!(law_error(error.clone(), span), expected);
            }
        }
    }
}
