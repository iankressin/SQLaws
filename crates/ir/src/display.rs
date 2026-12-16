use std::fmt;

use crate::aggregate::{AggArg, AggOp, AggregateExpression};
use crate::expression::{BinaryOp, Literal, ScalarExpression, UnaryOp};
use crate::names::{ColumnRef, write_sql_ident};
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
            Self::Text(text) => write_escaped_text(text, f),
            Self::Date(date) => write!(f, "DATE '{date}'"),
            Self::Timestamp(timestamp) => write!(f, "TIMESTAMP '{timestamp}'"),
            Self::TimestampTz(timestamp) => write!(f, "TIMESTAMPTZ '{}'", timestamp.display_utc()),
            Self::Numeric(value) => write!(f, "NUMERIC '{value}'"),
        }
    }
}

impl fmt::Display for ScalarExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Column(col) => write!(f, "{col}"),
            Self::Literal(lit) => write!(f, "{lit}"),
            Self::Unary { op: UnaryOp::Not, expr } => {
                f.write_str("NOT ")?;
                write_operand(expr, f)
            }
            Self::Unary { op: UnaryOp::Neg, expr } => {
                f.write_str("-")?;
                write_operand(expr, f)
            }
            Self::Unary { op: op @ (UnaryOp::IsNull | UnaryOp::IsNotNull), expr } => {
                write_operand(expr, f)?;
                write!(f, " {op}")
            }
            Self::Binary { op, left, right } => {
                write_operand(left, f)?;
                write!(f, " {op} ")?;
                write_operand(right, f)
            }
        }
    }
}

impl fmt::Display for AggOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let distinct = if self.distinct { "DISTINCT " } else { "" };
        match &self.arg {
            AggArg::Star => write!(f, "{}(*)", self.func.name()),
            AggArg::Column(col) => write!(f, "{}({distinct}{col})", self.func.name()),
        }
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

impl fmt::Display for SortDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        })
    }
}

impl fmt::Display for NullPlacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::First => "NULLS FIRST",
            Self::Last => "NULLS LAST",
        })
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

fn write_escaped_text(text: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("'")?;
    for (index, segment) in text.split('\'').enumerate() {
        if index > 0 {
            f.write_str("''")?;
        }
        f.write_str(segment)?;
    }
    f.write_str("'")
}

fn write_operand(expr: &ScalarExpression, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match expr {
        ScalarExpression::Column(_) | ScalarExpression::Literal(_) => write!(f, "{expr}"),
        ScalarExpression::Unary { .. } | ScalarExpression::Binary { .. } => write!(f, "({expr})"),
    }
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
