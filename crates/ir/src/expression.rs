use serde::{Deserialize, Serialize};

use crate::names::{ColumnName, ColumnRef};
use crate::numeric::Numeric;
use crate::schema::SqlType;
use crate::temporal::{Date, Timestamp};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Literal {
    Null,
    TypedNull(SqlType),
    Int(i64),
    Bool(bool),
    Text(String),
    Date(Date),
    Timestamp(Timestamp),
    TimestampTz(#[serde(with = "crate::temporal::utc_text")] Timestamp),
    Numeric(Numeric),
}

impl Literal {
    /// The literal's SQL type, or `None` for an untyped `NULL`.
    #[must_use]
    pub const fn sql_type(&self) -> Option<SqlType> {
        match self {
            Self::Null => None,
            Self::TypedNull(ty) => Some(*ty),
            Self::Int(_) => Some(SqlType::Int),
            Self::Bool(_) => Some(SqlType::Bool),
            Self::Text(_) => Some(SqlType::Text),
            Self::Date(_) => Some(SqlType::Date),
            Self::Timestamp(_) => Some(SqlType::Timestamp),
            Self::TimestampTz(_) => Some(SqlType::TimestampTz),
            Self::Numeric(_) => Some(SqlType::Numeric),
        }
    }

    #[must_use]
    pub const fn is_null(&self) -> bool {
        match self {
            Self::Null | Self::TypedNull(_) => true,
            Self::Int(_)
            | Self::Bool(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Timestamp(_)
            | Self::TimestampTz(_)
            | Self::Numeric(_) => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum UnaryOp {
    Not,
    Neg,
    IsNull,
    IsNotNull,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum BinaryOp {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    TextBefore,
    Like,
    ILike,
    And,
    Or,
    Add,
    Sub,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ScalarExpression {
    Column(ColumnRef),
    Literal(Literal),
    Unary { op: UnaryOp, expr: Box<ScalarExpression> },
    Binary { op: BinaryOp, left: Box<ScalarExpression>, right: Box<ScalarExpression> },
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum AggOp {
    CountStar,
    CountColumn(ColumnRef),
    CountDistinct(ColumnRef),
    Sum(ColumnRef),
    Avg(ColumnRef),
    Min(ColumnRef),
    Max(ColumnRef),
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct AggregateExpression {
    pub op: AggOp,
    pub alias: ColumnName,
}
