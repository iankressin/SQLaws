use std::num::NonZeroUsize;

use serde::{Deserialize, Serialize};

use crate::names::{ColumnName, ColumnRef};
use crate::numeric::Numeric;
use crate::relational::RelationalExpression;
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

impl From<i64> for Literal {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for Literal {
    fn from(value: i32) -> Self {
        Self::Int(value.into())
    }
}

impl From<bool> for Literal {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<String> for Literal {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for Literal {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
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
        matches!(self, Self::Null | Self::TypedNull(_))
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
    /// Has no value for a zero divisor. A [`Claim`](crate::Claim) lists the rows that raise.
    Div(Quotient),
    /// The integer remainder, with the sign of the dividend.
    Rem,
    Coalesce,
    NullIf,
}

/// How a division turns the exact quotient into its result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Quotient {
    /// Drops the fraction of the quotient of two integers.
    Integer,
    /// Rounds as `PostgreSQL` does when the larger display scale of the operands is `scale`.
    Numeric { scale: u16 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Parameter {
    pub position: NonZeroUsize,
    pub ty: SqlType,
    pub nullable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ScalarExpression {
    Column(ColumnRef),
    Literal(Literal),
    Parameter(Parameter),
    Unary { op: UnaryOp, expr: Box<ScalarExpression> },
    Binary { op: BinaryOp, left: Box<ScalarExpression>, right: Box<ScalarExpression> },
}

impl ScalarExpression {
    #[must_use]
    pub fn unary(op: UnaryOp, expr: Self) -> Self {
        Self::Unary { op, expr: Box::new(expr) }
    }

    #[must_use]
    pub fn binary(op: BinaryOp, left: Self, right: Self) -> Self {
        Self::Binary { op, left: Box::new(left), right: Box::new(right) }
    }

    /// The operands of this node, left to right.
    #[must_use]
    pub fn children(&self) -> Vec<&Self> {
        match self {
            Self::Column(_) | Self::Literal(_) | Self::Parameter(_) => Vec::new(),
            Self::Unary { expr, .. } => vec![expr],
            Self::Binary { left, right, .. } => vec![left, right],
        }
    }

    /// This node and every node below it, in pre-order.
    #[must_use]
    pub fn nodes(&self) -> Vec<&Self> {
        let descendants = self.children().into_iter().flat_map(Self::nodes);
        std::iter::once(self).chain(descendants).collect()
    }

    /// Every column reference in the expression, with repeats.
    #[must_use]
    pub fn columns(&self) -> Vec<&ColumnRef> {
        self.nodes()
            .into_iter()
            .filter_map(|node| match node {
                Self::Column(column) => Some(column),
                Self::Literal(_)
                | Self::Parameter(_)
                | Self::Unary { .. }
                | Self::Binary { .. } => None,
            })
            .collect()
    }

    /// Splits a predicate into its top-level `AND` operands.
    // SQL: WHERE keeps a row only when `a AND b` is TRUE, which holds exactly when both `a` and `b`
    // are TRUE; an AND under OR or NOT does not split that way.
    #[must_use]
    pub fn conjuncts(&self) -> Vec<&Self> {
        match self {
            Self::Binary { op: BinaryOp::And, left, right } => {
                [left.conjuncts(), right.conjuncts()].concat()
            }
            Self::Binary { .. }
            | Self::Column(_)
            | Self::Literal(_)
            | Self::Parameter(_)
            | Self::Unary { .. } => {
                vec![self]
            }
        }
    }

    /// Rebuilds the expression with every column reference replaced by `f(column)`.
    ///
    /// # Errors
    /// Returns the first error `f` returns.
    pub fn try_map_columns<E>(
        &self,
        f: &mut impl FnMut(&ColumnRef) -> Result<Self, E>,
    ) -> Result<Self, E> {
        Ok(match self {
            Self::Column(column) => f(column)?,
            Self::Literal(literal) => Self::Literal(literal.clone()),
            Self::Parameter(parameter) => Self::Parameter(*parameter),
            Self::Unary { op, expr } => Self::unary(*op, expr.try_map_columns(f)?),
            Self::Binary { op, left, right } => {
                Self::binary(*op, left.try_map_columns(f)?, right.try_map_columns(f)?)
            }
        })
    }
}

// SQL: a filtered count can be reduced when the divisor is zero. These projected
// operands preserve division-by-zero behavior only, never quotient values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ZeroDivisorSite {
    pub expression: String,
    /// One row of operands for each evaluation of the division.
    pub rows: RelationalExpression,
    pub numerator: ColumnName,
    pub denominator: ColumnName,
    pub null_if: Option<ColumnName>,
}
