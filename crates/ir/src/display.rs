use std::fmt;

use serde::de::{self, Unexpected};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::aggregate::{AggArg, AggOp, AggregateExpression};
use crate::error::TypeContext;
use crate::expression::{BinaryOp, CaseBranch, Literal, ScalarExpression, UnaryOp};
use crate::names::{ColumnRef, SqlIdent, TableName, TableQualifier, write_quoted};
use crate::numeric::Numeric;
use crate::relational::{
    JoinKind, NullPlacement, OrderKey, ProjectionItem, RelationalExpression, SortDirection,
};
use crate::schema::SqlType;
use crate::temporal::{Date, Timestamp};
use crate::time_op::{CalendarUnit, TimeField, TimeMap, TimeOp, TimeStep};

macro_rules! display_keywords {
    ($ty:ty { $($variant:ident => $keyword:literal),+ $(,)? }) => {
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(match self {
                    $(Self::$variant => $keyword,)+
                })
            }
        }
    };
}

macro_rules! serialize_as_display {
    ($($ty:ty),+ $(,)?) => {
        $(impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        })+
    };
}

serialize_as_display!(Numeric, Date, Timestamp, TableName, TableQualifier);

display_keywords!(SqlType {
    Int => "INT", Bool => "BOOL", Text => "TEXT",
    Date => "DATE", Timestamp => "TIMESTAMP", TimestampTz => "TIMESTAMPTZ",
    Numeric => "NUMERIC", Opaque => "OPAQUE",
});
display_keywords!(JoinKind {
    Inner => "INNER", Left => "LEFT", Full => "FULL", Semi => "SEMI", Anti => "ANTI",
});
display_keywords!(BinaryOp {
    Eq => "=", Neq => "!=", Lt => "<", Lte => "<=", Gt => ">", Gte => ">=",
    TextBefore => "<", Like => "LIKE", ILike => "ILIKE",
    And => "AND", Or => "OR", Add => "+", Sub => "-", Mul => "*", Coalesce => "COALESCE",
    When => "WHEN",
});
display_keywords!(SortDirection { Asc => "ASC", Desc => "DESC" });
display_keywords!(NullPlacement { First => "NULLS FIRST", Last => "NULLS LAST" });
display_keywords!(TypeContext {
    NotOperand => "NOT operand", UnaryNegationOperand => "unary negation operand",
    EqualityComparison => "equality comparison", OrderingComparison => "ordering comparison",
    TextPattern => "text pattern comparison", ArithmeticOperand => "arithmetic operand",
    LogicalOperand => "logical operand", CaseCondition => "CASE condition",
    CaseResult => "CASE result", UnionColumn => "UNION ALL column",
    TimeOperand => "date/time function operand",
    PreservesSumInputColumn => "PreservesSum input column",
    PreservesSumOutputColumn => "PreservesSum output column",
});
display_keywords!(CalendarUnit {
    Month => "month", Quarter => "quarter", Year => "year", Decade => "decade",
    Century => "century", Millennium => "millennium",
});
display_keywords!(TimeField {
    Epoch => "epoch", Year => "year", Quarter => "quarter", Month => "month", Day => "day",
    DayOfWeek => "dow", IsoDayOfWeek => "isodow", DayOfYear => "doy", Hour => "hour",
    Minute => "minute", Second => "second", Milliseconds => "milliseconds",
    Microseconds => "microseconds",
});

impl fmt::Display for ColumnRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.table {
            Some(table) => write!(f, "{table}.{}", self.column),
            None => write!(f, "{}", self.column),
        }
    }
}

impl fmt::Display for Literal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("NULL"),
            Self::TypedNull(ty) => write!(f, "NULL::{ty}"),
            Self::Int(value) => write!(f, "{value}"),
            Self::Bool(true) => f.write_str("TRUE"),
            Self::Bool(false) => f.write_str("FALSE"),
            Self::Text(text) => write_quoted(text, '\'', f),
            Self::Date(date) => write!(f, "DATE '{date}'"),
            Self::Timestamp(timestamp) => write!(f, "TIMESTAMP '{timestamp}'"),
            Self::TimestampTz(timestamp) => write!(f, "TIMESTAMPTZ '{}'", timestamp.display_utc()),
            Self::Numeric(value) => write!(f, "NUMERIC '{value}'"),
        }
    }
}

/// The spellings that differ between SQL engines when printing scalar expressions.
///
/// [`fmt::Display`] on IR values prints the `PostgreSQL` spelling through [`Postgres`].
pub trait SqlDialect {
    /// Writes a column reference.
    ///
    /// # Errors
    /// Returns any error from the formatter.
    fn column(&self, column: &ColumnRef, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{column}")
    }

    /// Writes a literal.
    ///
    /// # Errors
    /// Returns any error from the formatter.
    fn literal(&self, literal: &Literal, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{literal}")
    }

    /// Writes a date/time function of `operand`.
    ///
    /// # Errors
    /// Returns any error from the formatter.
    fn time_op(
        &self,
        op: &TimeOp,
        operand: &dyn fmt::Display,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        match op {
            TimeOp::ToDate => write!(f, "CAST({operand} AS DATE)"),
            TimeOp::ToTimestamp => write!(f, "CAST({operand} AS TIMESTAMP)"),
            TimeOp::ToTimestampTz => write!(f, "CAST({operand} AS TIMESTAMPTZ)"),
            TimeOp::Map(map) => write_time_map(map, operand, f),
            TimeOp::Extract(field) => write!(f, "EXTRACT({field} FROM {operand})"),
        }
    }

    /// The escape clause written after `LIKE` and `ILIKE` patterns, such as ` ESCAPE '\'`.
    fn pattern_escape(&self) -> &'static str {
        ""
    }
}

fn write_time_map(
    map: &TimeMap,
    operand: &dyn fmt::Display,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    if map.later.is_empty() {
        return write_time_step(map.first, operand, f);
    }
    f.write_str("CASE")?;
    let mut step = map.first;
    for (until, next) in &map.later {
        write!(f, " WHEN {operand} < TIMESTAMP '{until}' THEN ")?;
        write_time_step(step, operand, f)?;
        step = *next;
    }
    f.write_str(" ELSE ")?;
    write_time_step(step, operand, f)?;
    f.write_str(" END")
}

fn write_time_step(
    step: TimeStep,
    operand: &dyn fmt::Display,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    match step {
        TimeStep::AddMicros(micros) => write!(f, "{operand} + INTERVAL '{micros} microseconds'"),
        TimeStep::AddMonths(months) => write!(f, "{operand} + INTERVAL '{months} months'"),
        TimeStep::Bin { stride, origin } => {
            write!(f, "date_bin(INTERVAL '{stride} microseconds', {operand}, TIMESTAMP '{origin}')")
        }
        TimeStep::Trunc(unit) => write!(f, "date_trunc('{unit}', {operand})"),
    }
}

/// The `PostgreSQL` spelling.
#[derive(Clone, Copy, Debug, Default)]
pub struct Postgres;

impl SqlDialect for Postgres {}

/// Displays an expression or aggregate in a [`SqlDialect`].
#[derive(Debug)]
pub struct InDialect<'a, T: ?Sized, D: ?Sized>(pub &'a T, pub &'a D);

impl<D: SqlDialect + ?Sized> fmt::Display for InDialect<'_, ScalarExpression, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(expr, dialect) = *self;
        match expr {
            ScalarExpression::Column(col) => dialect.column(col, f),
            ScalarExpression::Parameter(parameter) => write!(f, "${}", parameter.position),
            ScalarExpression::Literal(lit) => dialect.literal(lit, f),
            ScalarExpression::Unary { op: UnaryOp::Not, expr } => {
                write!(f, "NOT {}", Operand(expr, dialect))
            }
            // SQL: `--` starts a SQL comment, so a negative literal under a minus needs parentheses.
            ScalarExpression::Unary { op: UnaryOp::Neg, expr } => match expr.as_ref() {
                ScalarExpression::Literal(Literal::Int(value)) if *value < 0 => {
                    write!(f, "-({})", InDialect(expr.as_ref(), dialect))
                }
                ScalarExpression::Column(_)
                | ScalarExpression::Parameter(_)
                | ScalarExpression::Literal(_)
                | ScalarExpression::Unary { .. }
                | ScalarExpression::Binary { .. }
                | ScalarExpression::Case { .. } => write!(f, "-{}", Operand(expr, dialect)),
            },
            ScalarExpression::Unary { op: UnaryOp::IsNull, expr } => {
                write!(f, "{} IS NULL", Operand(expr, dialect))
            }
            ScalarExpression::Unary { op: UnaryOp::IsNotNull, expr } => {
                write!(f, "{} IS NOT NULL", Operand(expr, dialect))
            }
            ScalarExpression::Unary { op: UnaryOp::Time(op), expr } => {
                dialect.time_op(op, &Operand(expr, dialect), f)
            }
            ScalarExpression::Unary { op: UnaryOp::CastToInt, expr } => {
                write!(f, "CAST({} AS {})", InDialect(expr.as_ref(), dialect), SqlType::Int)
            }
            ScalarExpression::Unary { op: UnaryOp::CastToNumeric(typmod), expr } => {
                write!(f, "CAST({} AS {typmod})", InDialect(expr.as_ref(), dialect))
            }
            ScalarExpression::Binary { op: op @ BinaryOp::Coalesce, left, right } => {
                write!(
                    f,
                    "{op}({}, {})",
                    InDialect(left.as_ref(), dialect),
                    InDialect(right.as_ref(), dialect)
                )
            }
            ScalarExpression::Binary { op: op @ BinaryOp::When, left, right } => {
                let (condition, value) =
                    (InDialect(left.as_ref(), dialect), InDialect(right.as_ref(), dialect));
                write!(f, "CASE {op} {condition} THEN {value} END")
            }
            ScalarExpression::Binary { op, left, right } => {
                write!(f, "{} {op} {}", Operand(left, dialect), Operand(right, dialect))?;
                let escape =
                    if op.pattern_case().is_some() { dialect.pattern_escape() } else { "" };
                f.write_str(escape)
            }
            ScalarExpression::Case { branches, otherwise } => {
                write_case(branches, otherwise, dialect, f)
            }
        }
    }
}

fn write_case<D: SqlDialect + ?Sized>(
    branches: &[CaseBranch],
    otherwise: &ScalarExpression,
    dialect: &D,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    f.write_str("CASE")?;
    for CaseBranch { condition, value } in branches {
        write!(f, " WHEN {}", InDialect(condition, dialect))?;
        write!(f, " THEN {}", InDialect(value, dialect))?;
    }
    write!(f, " ELSE {} END", InDialect(otherwise, dialect))
}

/// Wraps a compound operand in parentheses so precedence never depends on the engine.
#[derive(Debug)]
struct Operand<'a, D: ?Sized>(&'a ScalarExpression, &'a D);

impl<D: SqlDialect + ?Sized> fmt::Display for Operand<'_, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(expr, dialect) = *self;
        match expr {
            ScalarExpression::Column(_)
            | ScalarExpression::Literal(_)
            | ScalarExpression::Parameter(_) => {
                write!(f, "{}", InDialect(expr, dialect))
            }
            ScalarExpression::Unary { .. }
            | ScalarExpression::Binary { .. }
            | ScalarExpression::Case { .. } => {
                write!(f, "({})", InDialect(expr, dialect))
            }
        }
    }
}

impl fmt::Display for ScalarExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        InDialect(self, &Postgres).fmt(f)
    }
}

impl<D: SqlDialect + ?Sized> fmt::Display for InDialect<'_, AggOp, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(op, dialect) = *self;
        let name = op.func.name();
        let AggArg::Column(col) = &op.arg else {
            return write!(f, "{name}(*)");
        };
        let distinct = if op.distinct { "DISTINCT " } else { "" };
        write!(f, "{name}({distinct}")?;
        dialect.column(col, f)?;
        f.write_str(")")
    }
}

impl fmt::Display for AggOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        InDialect(self, &Postgres).fmt(f)
    }
}

impl fmt::Display for AggregateExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} AS {}", self.op, self.alias)
    }
}

impl fmt::Display for ProjectionItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} AS {}", self.expr, self.alias)
    }
}

impl fmt::Display for OrderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.expr, self.direction, self.nulls)
    }
}

impl fmt::Display for RelationalExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_node(self, f, 0)
    }
}

pub(crate) fn deserialize_canonical<'de, D: Deserializer<'de>, T: fmt::Display>(
    deserializer: D,
    expected: &'static str,
    parse: fn(&str) -> Option<T>,
) -> Result<T, D::Error> {
    let text = String::deserialize(deserializer)?;
    parse(&text)
        .filter(|value| value.to_string() == text)
        .ok_or_else(|| de::Error::invalid_value(Unexpected::Str(&text), &expected))
}

fn comma_separated<T: fmt::Display>(items: &[T]) -> String {
    items.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

fn write_node(
    expr: &RelationalExpression,
    f: &mut fmt::Formatter<'_>,
    depth: usize,
) -> fmt::Result {
    write!(f, "{:indent$}", "", indent = depth * 2)?;
    write_node_header(expr, f)?;
    for input in expr.inputs() {
        writeln!(f)?;
        write_node(input, f, depth + 1)?;
    }
    Ok(())
}

fn write_node_header(expr: &RelationalExpression, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    use RelationalExpression::{
        Aggregate, Distinct, Filter, Join, Limit, Project, Rename, Scan, UnionAll,
    };
    match expr {
        Scan { table, alias: Some(alias) } => {
            write!(f, "Scan {table} AS {}", SqlIdent(alias.as_str()))
        }
        Scan { table, alias: None } => write!(f, "Scan {table}"),
        Filter { predicate, .. } => write!(f, "Filter [{predicate}]"),
        Project { items, .. } => write!(f, "Project [{}]", comma_separated(items)),
        Join { kind, on, .. } => write!(f, "Join [{kind} ON {on}]"),
        UnionAll { .. } => f.write_str("UnionAll"),
        Aggregate { group_by, aggregates, .. } => {
            let mut sections = Vec::new();
            if !group_by.is_empty() {
                sections.push(format!("group_by: {}", comma_separated(group_by)));
            }
            if !aggregates.is_empty() {
                sections.push(format!("aggs: {}", comma_separated(aggregates)));
            }
            write!(f, "Aggregate [{}]", sections.join("; "))
        }
        Distinct { .. } => f.write_str("Distinct"),
        Limit { limit, .. } => {
            let keys = comma_separated(&limit.keys);
            if limit.partition.is_empty() {
                return write!(f, "Limit {} [{keys}]", limit.count);
            }
            write!(f, "Limit {} PER [{}] [{keys}]", limit.count, comma_separated(&limit.partition))
        }
        Rename { alias, .. } => write!(f, "Rename AS {}", SqlIdent(alias.as_str())),
    }
}
