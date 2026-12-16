use serde::{Deserialize, Serialize};

use crate::names::{ColumnName, ColumnRef};
use crate::schema::{ColumnType, SqlType};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum AggArg {
    Star,
    Column(ColumnRef),
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct AggOp {
    pub func: AggFunc,
    pub arg: AggArg,
    pub distinct: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct AggregateExpression {
    pub op: AggOp,
    pub alias: ColumnName,
}

/// The type of an aggregate's result column.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AggResult {
    pub ty: ColumnType,
    pub nullable: bool,
}

impl AggFunc {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Count => "COUNT",
            Self::Sum => "SUM",
            Self::Avg => "AVG",
            Self::Min => "MIN",
            Self::Max => "MAX",
        }
    }

    /// Whether the aggregate accepts `*` as its argument, as in `COUNT(*)`.
    #[must_use]
    pub const fn accepts_star(self) -> bool {
        match self {
            Self::Count => true,
            Self::Sum | Self::Avg | Self::Min | Self::Max => false,
        }
    }

    /// Whether the aggregate compares its argument values by sort order.
    #[must_use]
    pub const fn orders_values(self) -> bool {
        match self {
            Self::Min | Self::Max => true,
            Self::Count | Self::Sum | Self::Avg => false,
        }
    }

    /// The result column for an argument column, or `None` when the argument is not accepted.
    #[must_use]
    pub fn result(self, argument: Option<ColumnType>, distinct: bool) -> Option<AggResult> {
        let Some(argument) = argument else {
            return (self.accepts_star() && !distinct).then_some(COUNT);
        };
        let ty = argument.sql;
        match self {
            Self::Count => (!distinct || ty != SqlType::Opaque).then_some(COUNT),
            // SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
            Self::Sum => is_summable(ty).then_some(nullable(ty.into())),
            Self::Avg => match ty {
                SqlType::Numeric => argument.typmod.map(|_| nullable(SqlType::Numeric.into())),
                SqlType::Int => Some(nullable(SqlType::Numeric.into())),
                SqlType::Bool
                | SqlType::Text
                | SqlType::Date
                | SqlType::Timestamp
                | SqlType::TimestampTz
                | SqlType::Opaque => None,
            },
            Self::Min | Self::Max => {
                (ty.is_orderable() || ty == SqlType::Text).then_some(nullable(argument))
            }
        }
    }
}

const COUNT: AggResult = AggResult {
    ty: ColumnType { sql: SqlType::Int, typmod: None, collation: None },
    nullable: false,
};

const fn nullable(ty: ColumnType) -> AggResult {
    AggResult { ty, nullable: true }
}

const fn is_summable(ty: SqlType) -> bool {
    match ty {
        SqlType::Int | SqlType::Numeric => true,
        SqlType::Bool
        | SqlType::Text
        | SqlType::Date
        | SqlType::Timestamp
        | SqlType::TimestampTz
        | SqlType::Opaque => false,
    }
}

impl AggOp {
    #[must_use]
    pub const fn count_star() -> Self {
        Self { func: AggFunc::Count, arg: AggArg::Star, distinct: false }
    }

    #[must_use]
    pub const fn of(func: AggFunc, column: ColumnRef) -> Self {
        Self { func, arg: AggArg::Column(column), distinct: false }
    }

    #[must_use]
    pub const fn distinct(func: AggFunc, column: ColumnRef) -> Self {
        Self { func, arg: AggArg::Column(column), distinct: true }
    }

    #[must_use]
    pub const fn column(&self) -> Option<&ColumnRef> {
        match &self.arg {
            AggArg::Star => None,
            AggArg::Column(column) => Some(column),
        }
    }

    /// Explains why [`AggFunc::result`] rejects an argument of type `ty`.
    #[must_use]
    pub fn rejection(&self, ty: Option<SqlType>) -> String {
        let func = self.func.name();
        let (Some(ty), Some(column)) = (ty, self.column()) else {
            return format!("{func} does not accept this argument form");
        };
        match self.func {
            AggFunc::Count => {
                format!("COUNT(DISTINCT ...) requires known equality for opaque column `{column}`")
            }
            AggFunc::Avg if ty == SqlType::Numeric => {
                format!("AVG requires a known numeric scale for column `{column}`")
            }
            AggFunc::Sum | AggFunc::Avg => {
                format!("type mismatch in {func} argument: expected INT, found {ty}")
            }
            AggFunc::Min | AggFunc::Max => format!("MIN and MAX do not support {ty} arguments"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AggFunc, AggOp, AggResult};
    use crate::names::{ColumnName, ColumnRef};
    use crate::numeric::NumericTypmod;
    use crate::schema::{ColumnType, SqlType};

    #[test]
    fn result_types_follow_postgresql_aggregate_signatures() {
        let typmod = NumericTypmod::new(10, 2).ok();
        let int = Some(SqlType::Int.into());
        let fixed = Some(ColumnType::numeric(typmod));
        let count = AggResult { ty: SqlType::Int.into(), nullable: false };
        let mean = AggResult { ty: SqlType::Numeric.into(), nullable: true };
        let cases = [
            (AggFunc::Count, None, false, Some(count)),
            (AggFunc::Count, None, true, None),
            (AggFunc::Count, Some(SqlType::Opaque.into()), false, Some(count)),
            (AggFunc::Count, Some(SqlType::Opaque.into()), true, None),
            (AggFunc::Sum, None, false, None),
            (AggFunc::Sum, int, false, Some(AggResult { ty: SqlType::Int.into(), ..mean })),
            (AggFunc::Sum, Some(SqlType::Date.into()), false, None),
            (AggFunc::Avg, int, false, Some(mean)),
            (AggFunc::Avg, fixed, false, Some(mean)),
            (AggFunc::Avg, Some(SqlType::Numeric.into()), false, None),
            (
                AggFunc::Max,
                fixed,
                false,
                Some(AggResult { ty: ColumnType::numeric(typmod), ..mean }),
            ),
            (
                AggFunc::Min,
                Some(SqlType::Text.into()),
                false,
                Some(AggResult { ty: SqlType::Text.into(), ..mean }),
            ),
            (AggFunc::Min, Some(SqlType::Bool.into()), false, None),
        ];
        for (func, argument, distinct, expected) in cases {
            assert_eq!(func.result(argument, distinct), expected, "{func:?} {argument:?}");
        }
    }

    #[test]
    fn rejections_name_the_function_and_argument() {
        let column = ColumnRef::unqualified(ColumnName::new("v"));
        let cases = [
            (AggOp::count_star(), None, "COUNT does not accept this argument form"),
            (
                AggOp::distinct(AggFunc::Count, column.clone()),
                Some(SqlType::Opaque),
                "COUNT(DISTINCT ...) requires known equality for opaque column `v`",
            ),
            (
                AggOp::of(AggFunc::Avg, column.clone()),
                Some(SqlType::Numeric),
                "AVG requires a known numeric scale for column `v`",
            ),
            (
                AggOp::of(AggFunc::Sum, column.clone()),
                Some(SqlType::Text),
                "type mismatch in SUM argument: expected INT, found TEXT",
            ),
            (
                AggOp::of(AggFunc::Max, column),
                Some(SqlType::Bool),
                "MIN and MAX do not support BOOL arguments",
            ),
        ];
        for (op, ty, message) in cases {
            assert_eq!(op.rejection(ty), message);
        }
    }
}
