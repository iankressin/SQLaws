use std::fmt;

use crate::names::{ColumnName, ColumnRef, RelationName, TableQualifier};
use crate::schema::SqlType;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum TypeContext {
    SumArgument,
    AvgArgument,
    NotOperand,
    UnaryNegationOperand,
    EqualityComparison,
    OrderingComparison,
    TextPattern,
    ArithmeticOperand,
    LogicalOperand,
    PreservesSumInputColumn,
    PreservesSumOutputColumn,
}

impl fmt::Display for TypeContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SumArgument => "SUM argument",
            Self::AvgArgument => "AVG argument",
            Self::NotOperand => "NOT operand",
            Self::UnaryNegationOperand => "unary negation operand",
            Self::EqualityComparison => "equality comparison",
            Self::OrderingComparison => "ordering comparison",
            Self::TextPattern => "text pattern comparison",
            Self::ArithmeticOperand => "arithmetic operand",
            Self::LogicalOperand => "logical operand",
            Self::PreservesSumInputColumn => "PreservesSum input column",
            Self::PreservesSumOutputColumn => "PreservesSum output column",
        })
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum IrError {
    #[error("unknown table `{0}`")]
    UnknownTable(TableQualifier),

    #[error("duplicate table scope `{0}`")]
    DuplicateTableScope(TableQualifier),

    #[error("ambiguous table reference `{0}`")]
    AmbiguousTable(RelationName),

    #[error("unknown column `{0}`")]
    UnknownColumn(ColumnRef),

    #[error("ambiguous column `{0}`")]
    AmbiguousColumn(ColumnName),

    #[error("duplicate column name `{0}`")]
    DuplicateColumnName(ColumnName),

    #[error("projection must contain at least one item")]
    EmptyProjection,

    #[error("uniqueness constraint must list at least one column")]
    EmptyUniqueColumns,

    #[error("aggregate must specify at least one group-by column or aggregate expression")]
    EmptyAggregate,

    #[error("COUNT(DISTINCT ...) requires known equality for opaque column `{0}`")]
    OpaqueDistinctCount(ColumnRef),

    #[error("AVG requires a known numeric scale for column `{0}`")]
    UnknownAverageScale(ColumnRef),

    #[error("MIN and MAX do not support {0} arguments")]
    UnsupportedExtremum(SqlType),

    #[error(
        "LIKE and ILIKE require a valid literal pattern with a complete escape sequence and ASCII for ILIKE"
    )]
    InvalidTextPattern,

    #[error("ordered limit requires at least one sort key")]
    EmptyOrder,

    #[error("cannot compare {0} keys for an ordered limit")]
    UnorderedLimitKey(SqlType),

    #[error("type mismatch in {context}: expected {expected}, found {actual}")]
    TypeMismatch { expected: SqlType, actual: SqlType, context: TypeContext },

    #[error("predicate must have type BOOL, found {actual}")]
    PredicateNotBool { actual: SqlType },

    #[error("foreign key type mismatch: child is {child}, parent is {parent}")]
    ForeignKeyTypeMismatch { child: SqlType, parent: SqlType },

    #[error("column `{column}` has a numeric typmod but type {ty}")]
    TypmodOnNonNumericColumn { column: ColumnName, ty: SqlType },

    #[error("claim `{claim}` has no probes")]
    ClaimWithoutProbes { claim: String },
}

#[cfg(test)]
mod tests {
    use super::{IrError, TypeContext};
    use crate::schema::SqlType;

    #[test]
    fn type_context_display_matches_expected_labels() {
        assert_eq!(TypeContext::SumArgument.to_string(), "SUM argument");
        assert_eq!(TypeContext::NotOperand.to_string(), "NOT operand");
        assert_eq!(TypeContext::UnaryNegationOperand.to_string(), "unary negation operand");
        assert_eq!(TypeContext::EqualityComparison.to_string(), "equality comparison");
        assert_eq!(TypeContext::OrderingComparison.to_string(), "ordering comparison");
        assert_eq!(TypeContext::ArithmeticOperand.to_string(), "arithmetic operand");
        assert_eq!(TypeContext::LogicalOperand.to_string(), "logical operand");
        assert_eq!(TypeContext::PreservesSumInputColumn.to_string(), "PreservesSum input column");
        assert_eq!(TypeContext::PreservesSumOutputColumn.to_string(), "PreservesSum output column");

        let err = IrError::TypeMismatch {
            expected: SqlType::Int,
            actual: SqlType::Text,
            context: TypeContext::SumArgument,
        };
        assert_eq!(err.to_string(), "type mismatch in SUM argument: expected INT, found TEXT");
    }
}
