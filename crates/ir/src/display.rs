use std::fmt;

use serde::de::{self, Unexpected};
use serde::{Deserialize, Deserializer};

use crate::aggregate::{AggArg, AggOp, AggregateExpression};
use crate::error::TypeContext;
use crate::expression::{BinaryOp, Literal, ScalarExpression, UnaryOp};
use crate::names::{ColumnRef, write_quoted, write_sql_ident};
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

fn write_joined<T: fmt::Display>(
    items: &[T],
    separator: &str,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            f.write_str(separator)?;
        }
        write!(f, "{item}")?;
    }
    Ok(())
}

fn write_aggregate_header(
    group_by: &[ColumnRef],
    aggregates: &[AggregateExpression],
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    f.write_str("Aggregate [")?;
    if !group_by.is_empty() {
        f.write_str("group_by: ")?;
        write_joined(group_by, ", ", f)?;
    }
    if !group_by.is_empty() && !aggregates.is_empty() {
        f.write_str("; ")?;
    }
    if !aggregates.is_empty() {
        f.write_str("aggs: ")?;
        write_joined(aggregates, ", ", f)?;
    }
    f.write_str("]")
}

fn write_node(
    expr: &RelationalExpression,
    f: &mut fmt::Formatter<'_>,
    depth: usize,
) -> fmt::Result {
    write!(f, "{:indent$}", "", indent = depth * 2)?;
    match expr {
        RelationalExpression::Scan { table, alias: Some(alias) } => {
            write!(f, "Scan {table} AS ")?;
            write_sql_ident(alias.as_str(), f)
        }
        RelationalExpression::Scan { table, alias: None } => write!(f, "Scan {table}"),
        RelationalExpression::Filter { input, predicate } => {
            writeln!(f, "Filter [{predicate}]")?;
            write_node(input, f, depth + 1)
        }
        RelationalExpression::Project { input, items } => {
            f.write_str("Project [")?;
            write_joined(items, ", ", f)?;
            writeln!(f, "]")?;
            write_node(input, f, depth + 1)
        }
        RelationalExpression::Join { kind, left, right, on } => {
            writeln!(f, "Join [{kind} ON {on}]")?;
            write_node(left, f, depth + 1)?;
            writeln!(f)?;
            write_node(right, f, depth + 1)
        }
        RelationalExpression::Aggregate { input, group_by, aggregates } => {
            write_aggregate_header(group_by, aggregates, f)?;
            writeln!(f)?;
            write_node(input, f, depth + 1)
        }
        RelationalExpression::Distinct { input } => {
            writeln!(f, "Distinct")?;
            write_node(input, f, depth + 1)
        }
        RelationalExpression::Limit { input, limit } => {
            write!(f, "Limit {} [", limit.count)?;
            write_joined(&limit.keys, ", ", f)?;
            writeln!(f, "]")?;
            write_node(input, f, depth + 1)
        }
        RelationalExpression::Rename { input, alias } => {
            f.write_str("Rename AS ")?;
            write_sql_ident(alias.as_str(), f)?;
            writeln!(f)?;
            write_node(input, f, depth + 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Display;

    use crate::aggregate::{AggFunc, AggOp, AggregateExpression};
    use crate::expression::{BinaryOp, Literal, ScalarExpression, UnaryOp};
    use crate::names::{ColumnName, ColumnRef, RelationName, TableName};
    use crate::numeric::{Decimal, Numeric};
    use crate::relational::{JoinKind, ProjectionItem, RelationalExpression};
    use crate::schema::SqlType;
    use crate::temporal::{CivilDate, CivilTime, Date, Timestamp};

    type Plan = RelationalExpression;
    type Expr = ScalarExpression;

    fn cref(path: &str) -> ColumnRef {
        match path.split_once('.') {
            Some((table, column)) => {
                ColumnRef::qualified(RelationName::new(table), ColumnName::new(column))
            }
            None => ColumnRef::unqualified(ColumnName::new(path)),
        }
    }

    fn col(path: &str) -> Expr {
        Expr::Column(cref(path))
    }

    fn eq(left: Expr, right: Expr) -> Expr {
        Expr::binary(BinaryOp::Eq, left, right)
    }

    fn scan(from: &str) -> Plan {
        let (table, alias) = from.split_once(' ').map_or((from, None), |(t, a)| (t, Some(a)));
        Plan::Scan { table: TableName::public(table), alias: alias.map(RelationName::new) }
    }

    fn orders_join_payments(kind: JoinKind, on: Expr) -> Plan {
        let (left, right) = (Box::new(scan("orders o")), Box::new(scan("payments p")));
        Plan::Join { kind, left, right, on }
    }

    fn aggregate(input: Plan, group_by: &[&str], aggregates: Vec<AggregateExpression>) -> Plan {
        let group_by = group_by.iter().map(|path| cref(path)).collect();
        Plan::Aggregate { input: Box::new(input), group_by, aggregates }
    }

    fn agg(op: AggOp, alias: &str) -> AggregateExpression {
        AggregateExpression { op, alias: ColumnName::new(alias) }
    }

    fn proj(expr: Expr, alias: &str) -> ProjectionItem {
        ProjectionItem { expr, alias: ColumnName::new(alias) }
    }

    fn joined<T: Display>(items: &[T]) -> String {
        items.iter().map(ToString::to_string).collect::<Vec<_>>().join(" | ")
    }

    struct Bracketed;

    impl super::SqlDialect for Bracketed {
        fn column(&self, column: &ColumnRef, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "[{column}]")
        }

        fn literal(&self, literal: &Literal, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "<{literal}>")
        }

        fn pattern_escape(&self) -> &'static str {
            " ESCAPE '!'"
        }
    }

    #[test]
    fn dialects_spell_columns_literals_and_pattern_escapes() {
        let like =
            Expr::binary(BinaryOp::Like, col("o.note"), Expr::Literal(Literal::Text("a%".into())));
        let neg = |value| Expr::unary(UnaryOp::Neg, Expr::Literal(Literal::Int(value)));
        let cases = [
            (
                Expr::binary(BinaryOp::And, like, eq(col("a"), neg(-5))),
                "([o.note] LIKE <'a%'> ESCAPE '!') AND ([a] = (-(<-5>)))",
            ),
            (neg(5), "-<5>"),
        ];
        for (expr, text) in cases {
            assert_eq!(super::InDialect(&expr, &Bracketed).to_string(), text);
        }
        let count = AggOp::distinct(AggFunc::Count, cref("o.id"));
        assert_eq!(super::InDialect(&count, &Bracketed).to_string(), "COUNT(DISTINCT [o.id])");
        assert_eq!(neg(-5).to_string(), "-(-5)");
    }

    #[test]
    fn formats_canonical_plan_tree() {
        let join = orders_join_payments(JoinKind::Left, eq(col("o.order_id"), col("p.order_id")));
        let total = agg(AggOp::of(AggFunc::Sum, cref("p.amount")), "total");
        let project = Plan::Project {
            input: Box::new(aggregate(join, &["o.order_id"], vec![total])),
            items: vec![proj(col("o.order_id"), "order_id"), proj(col("total"), "total")],
        };
        let expected = [
            "Project [o.order_id AS order_id, total AS total]",
            "  Aggregate [group_by: o.order_id; aggs: SUM(p.amount) AS total]",
            "    Join [LEFT ON o.order_id = p.order_id]",
            "      Scan public.orders AS o",
            "      Scan public.payments AS p",
        ];
        assert_eq!(project.to_string(), expected.join("\n"));
    }

    #[test]
    fn formats_each_plan_node_above_its_indented_input() {
        let orders = || Box::new(scan("orders"));
        let positive = Expr::binary(BinaryOp::Gt, col("amount"), Expr::Literal(Literal::Int(0)));
        let non_null_n = agg(AggOp::of(AggFunc::Count, cref("id")), "non_null_n");
        let counts =
            aggregate(scan("orders"), &[], vec![agg(AggOp::count_star(), "n"), non_null_n]);
        let cases = [
            (
                Plan::Rename { input: orders(), alias: RelationName::new("recent") },
                "Rename AS recent",
            ),
            (Plan::Filter { input: orders(), predicate: positive }, "Filter [amount > 0]"),
            (Plan::Distinct { input: orders() }, "Distinct"),
            (counts, "Aggregate [aggs: COUNT(*) AS n, COUNT(id) AS non_null_n]"),
            (aggregate(scan("orders"), &[], vec![]), "Aggregate []"),
        ];
        for (plan, header) in cases {
            assert_eq!(plan.to_string(), format!("{header}\n  Scan public.orders"));
        }
        assert_eq!(scan("orders").to_string(), "Scan public.orders");
        let grouped = aggregate(scan("orders o"), &["o.customer_id", "o.status"], vec![]);
        let grouped_text =
            "Aggregate [group_by: o.customer_id, o.status]\n  Scan public.orders AS o";
        assert_eq!(grouped.to_string(), grouped_text);
        let inner = orders_join_payments(JoinKind::Inner, eq(col("o.id"), col("p.order_id")));
        let inner_text = [
            "Join [INNER ON o.id = p.order_id]",
            "  Scan public.orders AS o",
            "  Scan public.payments AS p",
        ];
        assert_eq!(inner.to_string(), inner_text.join("\n"));
    }

    #[test]
    fn formats_types_join_kinds_operators_column_refs_and_aggregates() {
        use SqlType::{Bool, Date, Int, Numeric, Opaque, Text, Timestamp, TimestampTz};
        let types = [Int, Bool, Text, Date, Timestamp, TimestampTz, Numeric, Opaque];
        let type_names = "INT | BOOL | TEXT | DATE | TIMESTAMP | TIMESTAMPTZ | NUMERIC | OPAQUE";
        assert_eq!(joined(&types), type_names);
        assert_eq!(joined(&[JoinKind::Inner, JoinKind::Left]), "INNER | LEFT");
        let unary = [UnaryOp::Not, UnaryOp::Neg, UnaryOp::IsNull, UnaryOp::IsNotNull];
        assert_eq!(joined(&unary), "NOT | - | IS NULL | IS NOT NULL");
        let binary = {
            use BinaryOp::{Add, And, Eq, Gt, Gte, Lt, Lte, Neq, Or, Sub};
            [Eq, Neq, Lt, Lte, Gt, Gte, And, Or, Add, Sub]
        };
        assert_eq!(joined(&binary), "= | != | < | <= | > | >= | AND | OR | + | -");
        assert_eq!(joined(&[cref("o.order_id"), cref("total")]), "o.order_id | total");

        let sum = AggOp::of(AggFunc::Sum, cref("p.amount"));
        let ops = [
            AggOp::count_star(),
            AggOp::of(AggFunc::Count, cref("o.id")),
            sum.clone(),
            AggOp::distinct(AggFunc::Count, cref("v")),
            AggOp::of(AggFunc::Avg, cref("v")),
            AggOp::of(AggFunc::Max, cref("v")),
        ];
        let op_texts =
            "COUNT(*) | COUNT(o.id) | SUM(p.amount) | COUNT(DISTINCT v) | AVG(v) | MAX(v)";
        assert_eq!(joined(&ops), op_texts);
        assert_eq!(agg(sum, "total").to_string(), "SUM(p.amount) AS total");
        assert_eq!(proj(col("o.id"), "order_id").to_string(), "o.id AS order_id");
    }

    #[test]
    fn formats_literals_as_typed_postgres_literals_and_escapes_sql_strings() {
        let day = CivilDate::new(2026, 11, 1);
        let date = Date::from_civil(day).expect("valid date");
        let noon = CivilTime { hour: 12, minute: 0, second: 0, microsecond: 250_000 };
        let timestamp = Timestamp::from_civil(day, noon).expect("valid");
        let decimal = Decimal::from_plain_str("12.5").expect("valid");
        let text = |value: &str| Literal::Text(value.to_owned());
        let cases = [
            (Literal::Null, "NULL"),
            (Literal::TypedNull(SqlType::Date), "NULL::DATE"),
            (Literal::TypedNull(SqlType::Int), "NULL::INT"),
            (Literal::TypedNull(SqlType::Numeric), "NULL::NUMERIC"),
            (Literal::TypedNull(SqlType::Opaque), "NULL::OPAQUE"),
            (Literal::Int(0), "0"),
            (Literal::Int(-42), "-42"),
            (Literal::Bool(true), "TRUE"),
            (Literal::Bool(false), "FALSE"),
            (text(""), "''"),
            (text("hello"), "'hello'"),
            (text("it's"), "'it''s'"),
            (text("'a''b'"), "'''a''''b'''"),
            (Literal::Date(date), "DATE '2026-11-01'"),
            (Literal::Date(Date::NEG_INFINITY), "DATE '-infinity'"),
            (Literal::Timestamp(timestamp), "TIMESTAMP '2026-11-01 12:00:00.25'"),
            (Literal::TimestampTz(timestamp), "TIMESTAMPTZ '2026-11-01 12:00:00.25+00'"),
            (Literal::TimestampTz(Timestamp::INFINITY), "TIMESTAMPTZ 'infinity'"),
            (Literal::Numeric(Numeric::Finite(decimal)), "NUMERIC '12.5'"),
            (Literal::Numeric(Numeric::NaN), "NUMERIC 'NaN'"),
            (Literal::Numeric(Numeric::Infinity), "NUMERIC 'Infinity'"),
            (Literal::Numeric(Numeric::NegInfinity), "NUMERIC '-Infinity'"),
        ];
        for (literal, expected) in cases {
            assert_eq!(literal.to_string(), expected);
        }
    }

    #[test]
    fn formats_scalar_expressions_with_explicit_compound_parens() {
        use BinaryOp::{Add, And, Or, Sub};
        use UnaryOp::{IsNotNull, IsNull, Neg, Not};
        let (un, bin) = (Expr::unary, Expr::binary);
        let cases = [
            (eq(col("o.order_id"), col("p.order_id")), "o.order_id = p.order_id"),
            (un(Not, col("flag")), "NOT flag"),
            (un(Neg, col("x")), "-x"),
            (un(IsNull, col("x")), "x IS NULL"),
            (un(IsNotNull, col("x")), "x IS NOT NULL"),
            (un(Not, bin(And, col("a"), col("b"))), "NOT (a AND b)"),
            (bin(And, bin(Or, col("a"), col("b")), col("c")), "(a OR b) AND c"),
            (bin(Sub, col("a"), bin(Sub, col("b"), col("c"))), "a - (b - c)"),
            (un(Neg, bin(Add, col("a"), col("b"))), "-(a + b)"),
            (un(Neg, un(Neg, col("x"))), "-(-x)"),
            (un(IsNull, eq(col("a"), col("b"))), "(a = b) IS NULL"),
        ];
        for (expr, expected) in cases {
            assert_eq!(expr.to_string(), expected);
        }
    }
}
