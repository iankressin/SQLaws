use crate::aggregate::AggOp;
use crate::names::{ColumnName, ColumnRef, RelationName, TableQualifier};
use crate::schema::SqlType;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum TypeContext {
    NotOperand,
    UnaryNegationOperand,
    EqualityComparison,
    OrderingComparison,
    TextPattern,
    ArithmeticOperand,
    LogicalOperand,
    CaseCondition,
    CaseResult,
    UnionColumn,
    TimeOperand,
    PreservesSumInputColumn,
    PreservesSumOutputColumn,
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum IrError {
    #[error("conflicting types or nullability for parameter ${0}")]
    ConflictingParameter(std::num::NonZeroUsize),

    #[error("parameter ${0} needs a concrete SQL type")]
    OpaqueParameter(std::num::NonZeroUsize),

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

    #[error(
        "UNION ALL inputs need equal column counts: the left has {left}, the right has {right}"
    )]
    UnionWidthMismatch { left: usize, right: usize },

    #[error("uniqueness constraint must list at least one column")]
    EmptyUniqueColumns,

    #[error("aggregate must specify at least one group-by column or aggregate expression")]
    EmptyAggregate,

    #[error("{}", .op.rejection(*.ty))]
    UnsupportedAggregateArgument { op: AggOp, ty: Option<SqlType> },

    #[error(
        "LIKE and ILIKE require a valid literal pattern with a complete escape sequence and ASCII for ILIKE"
    )]
    InvalidTextPattern,

    #[error("CASE must have at least one branch")]
    EmptyCase,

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

    #[error("axiom `{claim}` cannot have a prerequisite")]
    ConditionalAxiom { claim: String },
}
