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
    use crate::aggregate::{AggFunc, AggOp, AggregateExpression};
    use crate::expression::{BinaryOp, Literal, ScalarExpression, UnaryOp};
    use crate::names::{ColumnName, ColumnRef, RelationName, TableName};
    use crate::relational::{JoinKind, ProjectionItem, RelationalExpression};
    use crate::schema::SqlType;
    use crate::temporal::{CivilDate, CivilTime, Date, Timestamp};

    fn uref(column: &str) -> ColumnRef {
        ColumnRef::unqualified(ColumnName::new(column))
    }

    fn qref(table: &str, column: &str) -> ColumnRef {
        ColumnRef::qualified(RelationName::new(table), ColumnName::new(column))
    }

    fn col(name: &str) -> ScalarExpression {
        ScalarExpression::Column(uref(name))
    }

    fn qcol(table: &str, column: &str) -> ScalarExpression {
        ScalarExpression::Column(qref(table, column))
    }

    fn unary(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Unary { op, expr: Box::new(expr) }
    }

    fn binary(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
    }

    fn proj(expr: ScalarExpression, alias: &str) -> ProjectionItem {
        ProjectionItem { expr, alias: ColumnName::new(alias) }
    }

    fn agg(op: AggOp, alias: &str) -> AggregateExpression {
        AggregateExpression { op, alias: ColumnName::new(alias) }
    }

    fn scan(table: &str, alias: Option<&str>) -> RelationalExpression {
        RelationalExpression::Scan {
            table: TableName::public(table),
            alias: alias.map(RelationName::new),
        }
    }

    #[test]
    fn formats_canonical_plan_tree() {
        let join = RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(scan("orders", Some("o"))),
            right: Box::new(scan("payments", Some("p"))),
            on: binary(BinaryOp::Eq, qcol("o", "order_id"), qcol("p", "order_id")),
        };
        let aggregate = RelationalExpression::Aggregate {
            input: Box::new(join),
            group_by: vec![qref("o", "order_id")],
            aggregates: vec![agg(AggOp::of(AggFunc::Sum, qref("p", "amount")), "total")],
        };
        let project = RelationalExpression::Project {
            input: Box::new(aggregate),
            items: vec![proj(qcol("o", "order_id"), "order_id"), proj(col("total"), "total")],
        };

        let expected = [
            "Project [o.order_id AS order_id, total AS total]",
            "  Aggregate [group_by: o.order_id; aggs: SUM(p.amount) AS total]",
            "    Join [LEFT ON o.order_id = p.order_id]",
            "      Scan public.orders AS o",
            "      Scan public.payments AS p",
        ]
        .join("\n");

        assert_eq!(project.to_string(), expected);
    }

    #[test]
    fn formats_rename_above_its_input() {
        let rename = RelationalExpression::Rename {
            input: Box::new(scan("orders", None)),
            alias: RelationName::new("recent"),
        };
        assert_eq!(rename.to_string(), "Rename AS recent\n  Scan public.orders");
    }

    #[test]
    fn formats_filter_distinct_inner_join_and_unaliased_scan() {
        assert_eq!(scan("orders", None).to_string(), "Scan public.orders");

        let filter = RelationalExpression::Filter {
            input: Box::new(scan("orders", None)),
            predicate: binary(
                BinaryOp::Gt,
                col("amount"),
                ScalarExpression::Literal(Literal::Int(0)),
            ),
        };
        assert_eq!(filter.to_string(), "Filter [amount > 0]\n  Scan public.orders");

        let distinct = RelationalExpression::Distinct { input: Box::new(scan("orders", None)) };
        assert_eq!(distinct.to_string(), "Distinct\n  Scan public.orders");

        let inner_join = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(scan("orders", Some("o"))),
            right: Box::new(scan("payments", Some("p"))),
            on: binary(BinaryOp::Eq, qcol("o", "id"), qcol("p", "order_id")),
        };
        assert_eq!(
            inner_join.to_string(),
            "Join [INNER ON o.id = p.order_id]\n  Scan public.orders AS o\n  Scan public.payments AS p"
        );
    }

    #[test]
    fn formats_aggregate_with_omitted_sections() {
        let aggs_only = RelationalExpression::Aggregate {
            input: Box::new(scan("orders", None)),
            group_by: Vec::new(),
            aggregates: vec![
                agg(AggOp::count_star(), "n"),
                agg(AggOp::of(AggFunc::Count, uref("id")), "non_null_n"),
            ],
        };
        assert_eq!(
            aggs_only.to_string(),
            "Aggregate [aggs: COUNT(*) AS n, COUNT(id) AS non_null_n]\n  Scan public.orders"
        );

        let group_only = RelationalExpression::Aggregate {
            input: Box::new(scan("orders", Some("o"))),
            group_by: vec![qref("o", "customer_id"), qref("o", "status")],
            aggregates: Vec::new(),
        };
        assert_eq!(
            group_only.to_string(),
            "Aggregate [group_by: o.customer_id, o.status]\n  Scan public.orders AS o"
        );

        let empty = RelationalExpression::Aggregate {
            input: Box::new(scan("orders", None)),
            group_by: Vec::new(),
            aggregates: Vec::new(),
        };
        assert_eq!(empty.to_string(), "Aggregate []\n  Scan public.orders");
    }

    #[test]
    fn formats_sql_types_column_refs_and_aggregates() {
        assert_eq!(SqlType::Int.to_string(), "INT");
        assert_eq!(SqlType::Bool.to_string(), "BOOL");
        assert_eq!(SqlType::Text.to_string(), "TEXT");

        assert_eq!(qref("o", "order_id").to_string(), "o.order_id");
        assert_eq!(uref("total").to_string(), "total");

        assert_eq!(AggOp::count_star().to_string(), "COUNT(*)");
        assert_eq!(AggOp::of(AggFunc::Count, qref("o", "id")).to_string(), "COUNT(o.id)");
        assert_eq!(AggOp::of(AggFunc::Sum, qref("p", "amount")).to_string(), "SUM(p.amount)");
        for (op, text) in [
            (AggOp::distinct(AggFunc::Count, uref("v")), "COUNT(DISTINCT v)"),
            (AggOp::of(AggFunc::Avg, uref("v")), "AVG(v)"),
            (AggOp::of(AggFunc::Max, uref("v")), "MAX(v)"),
        ] {
            assert_eq!(op.to_string(), text);
        }
        let sum_agg = agg(AggOp::of(AggFunc::Sum, qref("p", "amount")), "total");
        assert_eq!(sum_agg.to_string(), "SUM(p.amount) AS total");

        assert_eq!(JoinKind::Inner.to_string(), "INNER");
        assert_eq!(JoinKind::Left.to_string(), "LEFT");
        assert_eq!(proj(qcol("o", "id"), "order_id").to_string(), "o.id AS order_id");
    }

    #[test]
    fn formats_unary_and_binary_operators() {
        assert_eq!(UnaryOp::Not.to_string(), "NOT");
        assert_eq!(UnaryOp::Neg.to_string(), "-");
        assert_eq!(UnaryOp::IsNull.to_string(), "IS NULL");
        assert_eq!(UnaryOp::IsNotNull.to_string(), "IS NOT NULL");

        assert_eq!(BinaryOp::Eq.to_string(), "=");
        assert_eq!(BinaryOp::Neq.to_string(), "!=");
        assert_eq!(BinaryOp::Lt.to_string(), "<");
        assert_eq!(BinaryOp::Lte.to_string(), "<=");
        assert_eq!(BinaryOp::Gt.to_string(), ">");
        assert_eq!(BinaryOp::Gte.to_string(), ">=");
        assert_eq!(BinaryOp::And.to_string(), "AND");
        assert_eq!(BinaryOp::Or.to_string(), "OR");
        assert_eq!(BinaryOp::Add.to_string(), "+");
        assert_eq!(BinaryOp::Sub.to_string(), "-");
    }

    #[test]
    fn formats_literals_and_escapes_sql_strings() {
        assert_eq!(Literal::Null.to_string(), "NULL");
        assert_eq!(Literal::TypedNull(SqlType::Date).to_string(), "NULL::DATE");
        assert_eq!(Literal::TypedNull(SqlType::Int).to_string(), "NULL::INT");
        assert_eq!(Literal::Int(0).to_string(), "0");
        assert_eq!(Literal::Int(-42).to_string(), "-42");
        assert_eq!(Literal::Bool(true).to_string(), "TRUE");
        assert_eq!(Literal::Bool(false).to_string(), "FALSE");
        assert_eq!(Literal::Text(String::new()).to_string(), "''");
        assert_eq!(Literal::Text(String::from("hello")).to_string(), "'hello'");
        assert_eq!(Literal::Text(String::from("it's")).to_string(), "'it''s'");
        assert_eq!(Literal::Text(String::from("'a''b'")).to_string(), "'''a''''b'''");
    }

    #[test]
    fn formats_temporal_types_and_literals_as_typed_postgres_literals() {
        assert_eq!(SqlType::Date.to_string(), "DATE");
        assert_eq!(SqlType::Timestamp.to_string(), "TIMESTAMP");
        assert_eq!(SqlType::TimestampTz.to_string(), "TIMESTAMPTZ");
        let date = Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date");
        let noon = CivilTime { hour: 12, minute: 0, second: 0, microsecond: 250_000 };
        let timestamp = Timestamp::from_civil(CivilDate::new(2026, 11, 1), noon).expect("valid");
        assert_eq!(Literal::Date(date).to_string(), "DATE '2026-11-01'");
        assert_eq!(Literal::Date(Date::NEG_INFINITY).to_string(), "DATE '-infinity'");
        assert_eq!(Literal::Timestamp(timestamp).to_string(), "TIMESTAMP '2026-11-01 12:00:00.25'");
        assert_eq!(
            Literal::TimestampTz(timestamp).to_string(),
            "TIMESTAMPTZ '2026-11-01 12:00:00.25+00'"
        );
        assert_eq!(Literal::TimestampTz(Timestamp::INFINITY).to_string(), "TIMESTAMPTZ 'infinity'");
    }

    #[test]
    fn formats_numeric_type_and_literals() {
        use crate::numeric::{Decimal, Numeric};

        assert_eq!(SqlType::Numeric.to_string(), "NUMERIC");
        assert_eq!(Literal::TypedNull(SqlType::Numeric).to_string(), "NULL::NUMERIC");
        let val = Decimal::from_plain_str("12.5").expect("valid");
        assert_eq!(Literal::Numeric(Numeric::Finite(val)).to_string(), "NUMERIC '12.5'");
        assert_eq!(Literal::Numeric(Numeric::NaN).to_string(), "NUMERIC 'NaN'");
        assert_eq!(Literal::Numeric(Numeric::Infinity).to_string(), "NUMERIC 'Infinity'");
        assert_eq!(Literal::Numeric(Numeric::NegInfinity).to_string(), "NUMERIC '-Infinity'");
        assert_eq!(SqlType::Opaque.to_string(), "OPAQUE");
        assert_eq!(Literal::TypedNull(SqlType::Opaque).to_string(), "NULL::OPAQUE");
    }

    #[test]
    fn formats_scalar_expressions_with_explicit_compound_parens() {
        assert_eq!(
            binary(BinaryOp::Eq, qcol("o", "order_id"), qcol("p", "order_id")).to_string(),
            "o.order_id = p.order_id"
        );
        assert_eq!(unary(UnaryOp::Not, col("flag")).to_string(), "NOT flag");
        assert_eq!(unary(UnaryOp::Neg, col("x")).to_string(), "-x");
        assert_eq!(unary(UnaryOp::IsNull, col("x")).to_string(), "x IS NULL");
        assert_eq!(unary(UnaryOp::IsNotNull, col("x")).to_string(), "x IS NOT NULL");

        let not_and = unary(UnaryOp::Not, binary(BinaryOp::And, col("a"), col("b")));
        assert_eq!(not_and.to_string(), "NOT (a AND b)");

        let or_and = binary(BinaryOp::And, binary(BinaryOp::Or, col("a"), col("b")), col("c"));
        assert_eq!(or_and.to_string(), "(a OR b) AND c");

        let right_sub = binary(BinaryOp::Sub, col("a"), binary(BinaryOp::Sub, col("b"), col("c")));
        assert_eq!(right_sub.to_string(), "a - (b - c)");

        let neg_add = unary(UnaryOp::Neg, binary(BinaryOp::Add, col("a"), col("b")));
        assert_eq!(neg_add.to_string(), "-(a + b)");

        let double_neg = unary(UnaryOp::Neg, unary(UnaryOp::Neg, col("x")));
        assert_eq!(double_neg.to_string(), "-(-x)");

        let eq_is_null = unary(UnaryOp::IsNull, binary(BinaryOp::Eq, col("a"), col("b")));
        assert_eq!(eq_is_null.to_string(), "(a = b) IS NULL");
    }
}
