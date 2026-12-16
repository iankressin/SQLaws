use std::fmt;

use serde::de::{self, Unexpected};
use serde::{Deserialize, Deserializer};

use crate::aggregate::{AggArg, AggOp, AggregateExpression};
use crate::error::TypeContext;
use crate::expression::{BinaryOp, Literal, ScalarExpression, UnaryOp};
use crate::names::{ColumnRef, SqlIdent, write_quoted};
use crate::relational::{
    JoinKind, NullPlacement, OrderKey, ProjectionItem, RelationalExpression, SortDirection,
};
use crate::schema::SqlType;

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

display_keywords!(SqlType {
    Int => "INT", Bool => "BOOL", Text => "TEXT",
    Date => "DATE", Timestamp => "TIMESTAMP", TimestampTz => "TIMESTAMPTZ",
    Numeric => "NUMERIC", Opaque => "OPAQUE",
});
display_keywords!(JoinKind { Inner => "INNER", Left => "LEFT", Semi => "SEMI", Anti => "ANTI" });
display_keywords!(UnaryOp {
    Not => "NOT", Neg => "-", IsNull => "IS NULL", IsNotNull => "IS NOT NULL",
});
display_keywords!(BinaryOp {
    Eq => "=", Neq => "!=", Lt => "<", Lte => "<=", Gt => ">", Gte => ">=",
    TextBefore => "<", Like => "LIKE", ILike => "ILIKE",
    And => "AND", Or => "OR", Add => "+", Sub => "-",
});
display_keywords!(SortDirection { Asc => "ASC", Desc => "DESC" });
display_keywords!(NullPlacement { First => "NULLS FIRST", Last => "NULLS LAST" });
display_keywords!(TypeContext {
    NotOperand => "NOT operand", UnaryNegationOperand => "unary negation operand",
    EqualityComparison => "equality comparison", OrderingComparison => "ordering comparison",
    TextPattern => "text pattern comparison", ArithmeticOperand => "arithmetic operand",
    LogicalOperand => "logical operand", PreservesSumInputColumn => "PreservesSum input column",
    PreservesSumOutputColumn => "PreservesSum output column",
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

    /// The escape clause written after `LIKE` and `ILIKE` patterns, such as ` ESCAPE '\'`.
    fn pattern_escape(&self) -> &'static str {
        ""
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
            ScalarExpression::Literal(lit) => dialect.literal(lit, f),
            ScalarExpression::Unary { op: UnaryOp::Not, expr } => {
                write!(f, "NOT {}", Operand(InDialect(expr.as_ref(), dialect)))
            }
            // `--` starts a SQL comment, so a negative literal under a minus needs parentheses.
            ScalarExpression::Unary { op: UnaryOp::Neg, expr } => match expr.as_ref() {
                ScalarExpression::Literal(Literal::Int(value)) if *value < 0 => {
                    write!(f, "-({})", InDialect(expr.as_ref(), dialect))
                }
                ScalarExpression::Column(_)
                | ScalarExpression::Literal(_)
                | ScalarExpression::Unary { .. }
                | ScalarExpression::Binary { .. } => {
                    write!(f, "-{}", Operand(InDialect(expr.as_ref(), dialect)))
                }
            },
            ScalarExpression::Unary { op: op @ (UnaryOp::IsNull | UnaryOp::IsNotNull), expr } => {
                write!(f, "{} {op}", Operand(InDialect(expr.as_ref(), dialect)))
            }
            ScalarExpression::Binary { op, left, right } => {
                write!(
                    f,
                    "{} {op} {}",
                    Operand(InDialect(left.as_ref(), dialect)),
                    Operand(InDialect(right.as_ref(), dialect))
                )?;
                let escape =
                    if op.pattern_case().is_some() { dialect.pattern_escape() } else { "" };
                f.write_str(escape)
            }
        }
    }
}

/// Wraps a compound operand in parentheses so precedence never depends on the engine.
#[derive(Debug)]
struct Operand<'a, D: ?Sized>(InDialect<'a, ScalarExpression, D>);

impl<D: SqlDialect + ?Sized> fmt::Display for Operand<'_, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.0 {
            ScalarExpression::Column(_) | ScalarExpression::Literal(_) => write!(f, "{}", self.0),
            ScalarExpression::Unary { .. } | ScalarExpression::Binary { .. } => {
                write!(f, "({})", self.0)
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

/// Deserializes a value from its canonical text, rejecting any spelling `render` does not produce.
pub(crate) fn deserialize_canonical<'de, D: Deserializer<'de>, T>(
    deserializer: D,
    expected: &'static str,
    parse: fn(&str) -> Option<T>,
    render: fn(&T) -> String,
) -> Result<T, D::Error> {
    let text = String::deserialize(deserializer)?;
    parse(&text)
        .filter(|value| render(value) == text)
        .ok_or_else(|| de::Error::invalid_value(Unexpected::Str(&text), &expected))
}

/// Displays items separated by `, `.
struct CommaSeparated<'a, T>(&'a [T]);

impl<T: fmt::Display> fmt::Display for CommaSeparated<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, item) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{item}")?;
        }
        Ok(())
    }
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
    match expr {
        RelationalExpression::Scan { table, alias: Some(alias) } => {
            write!(f, "Scan {table} AS {}", SqlIdent(alias.as_str()))
        }
        RelationalExpression::Scan { table, alias: None } => write!(f, "Scan {table}"),
        RelationalExpression::Filter { predicate, .. } => write!(f, "Filter [{predicate}]"),
        RelationalExpression::Project { items, .. } => {
            write!(f, "Project [{}]", CommaSeparated(items))
        }
        RelationalExpression::Join { kind, on, .. } => write!(f, "Join [{kind} ON {on}]"),
        RelationalExpression::Aggregate { group_by, aggregates, .. } => {
            let mut sections = Vec::new();
            if !group_by.is_empty() {
                sections.push(format!("group_by: {}", CommaSeparated(group_by)));
            }
            if !aggregates.is_empty() {
                sections.push(format!("aggs: {}", CommaSeparated(aggregates)));
            }
            write!(f, "Aggregate [{}]", sections.join("; "))
        }
        RelationalExpression::Distinct { .. } => f.write_str("Distinct"),
        RelationalExpression::Limit { limit, .. } => {
            write!(f, "Limit {} [{}]", limit.count, CommaSeparated(&limit.keys))
        }
        RelationalExpression::Rename { alias, .. } => {
            write!(f, "Rename AS {}", SqlIdent(alias.as_str()))
        }
    }
}
