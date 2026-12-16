use std::fmt::Write as _;

use sqlws_frontend::{FrontendError, JoinSide, JoinUsingError};
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, OutputColumn, RelationName, SqlType, TableQualifier,
    TypeContext,
};

use crate::common::{
    assert_unsupported, ir_source, lower_err, lower_ok, schema_summary, span_text,
};

const SCHEMA: &str = r#"
[[tables]]
name = "a"
columns = [
  { name = "x", type = "int", nullable = false },
  { name = "y", type = "int", nullable = true },
  { name = "z", type = "text", nullable = false },
  { name = "a_only", type = "text", nullable = false },
]

[[tables]]
name = "b"
columns = [
  { name = "x", type = "int", nullable = true },
  { name = "y", type = "int", nullable = false },
  { name = "b_only", type = "int", nullable = false },
]

[[tables]]
name = "c"
columns = [
  { name = "y", type = "int", nullable = false },
  { name = "z", type = "text", nullable = false },
  { name = "c_only", type = "bool", nullable = false },
]

[[tables]]
name = "d"
columns = [
  { name = "x", type = "int", nullable = true },
  { name = "d_only", type = "int", nullable = false },
]

[[tables]]
name = "k"
columns = [
  { name = "x", type = "int", nullable = false },
  { name = "y", type = "int", nullable = false },
  { name = "z", type = "text", nullable = false },
  { name = "k_only", type = "bool", nullable = false },
]

[[tables]]
name = "t1"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "t1_only", type = "text", nullable = false },
]

[[tables]]
name = "t2"
columns = [
  { name = "a_id", type = "int", nullable = false },
  { name = "val", type = "int", nullable = false },
]

[[tables]]
name = "t3"
columns = [
  { name = "val", type = "int", nullable = false },
  { name = "t3_only", type = "bool", nullable = false },
]

[[tables]]
name = "orders"
columns = [
  { name = "order_id", type = "int", nullable = false },
  { name = "customer_id", type = "int", nullable = true },
  { name = "amount", type = "int", nullable = false },
]

[[tables]]
name = "left_items"
columns = [
  { name = "Id", type = "int", nullable = false },
  { name = "left_val", type = "text", nullable = false },
]

[[tables]]
name = "right_items"
columns = [
  { name = "Id", type = "int", nullable = false },
  { name = "right_val", type = "int", nullable = false },
]

[[tables]]
name = "ta"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "event_day", type = "date", nullable = false },
  { name = "ts", type = "timestamp", nullable = false },
]

[[tables]]
name = "tb"
columns = [
  { name = "event_day", type = "date", nullable = true },
  { name = "label", type = "text", nullable = false },
]

[[tables]]
name = "mismatch_text"
columns = [
  { name = "id", type = "text", nullable = false },
  { name = "note", type = "text", nullable = true },
]

[[tables]]
name = "mismatch_ts"
columns = [
  { name = "event_day", type = "timestamp", nullable = false },
  { name = "extra", type = "int", nullable = true },
]
"#;

fn plan_report(queries: &[&str]) -> String {
    let mut report = String::new();
    for sql in queries {
        let lowered = lower_ok(SCHEMA, sql);
        let plan = lowered.plan.to_string().replace('\n', "\n  ");
        let columns: Vec<String> = lowered.output_schema.columns.iter().map(column_line).collect();
        writeln!(report, "{sql}\n  {plan}\n  columns: {}", columns.join(", "))
            .expect("writing to a String succeeds");
    }
    report
}

fn column_line(column: &OutputColumn) -> String {
    let nullability = if column.nullable { "NULL" } else { "NOT NULL" };
    format!("{} {:?} {nullability}", column.name, column.ty.sql)
}

fn assert_span_is_last_occurrence(sql: &str, err: &FrontendError, spanned: &str) {
    assert_eq!(span_text(sql, err), spanned, "`{sql}`");
    assert_eq!(err.span().map(|span| span.offset), sql.rfind(spanned), "`{sql}`");
}

fn missing(column: &str, side: JoinSide) -> JoinUsingError {
    JoinUsingError::MissingColumn { column: ColumnName::new(column), side }
}

fn ambiguous(column: &str, side: JoinSide) -> JoinUsingError {
    JoinUsingError::AmbiguousColumn { column: ColumnName::new(column), side }
}

#[test]
fn using_merges_columns_in_using_order_with_left_nullability() {
    insta::assert_snapshot!(plan_report(&[
        "SELECT * FROM a INNER JOIN d USING (x)",
        "SELECT x, a_only, d_only FROM a INNER JOIN d USING (x)",
        "SELECT * FROM a LEFT JOIN d USING (x)",
        "SELECT * FROM a INNER JOIN b USING (x, y)",
        "SELECT * FROM a LEFT JOIN b USING (y, x)",
        "SELECT * FROM a INNER JOIN k USING (x, y, z)",
        r#"SELECT * FROM left_items INNER JOIN right_items USING ("Id")"#,
    ]));
}

#[test]
fn qualified_references_and_wildcards_see_each_side_of_the_using_join() {
    insta::assert_snapshot!(plan_report(&[
        "SELECT x, a.x AS ax, b.x AS bx FROM a LEFT JOIN b USING (x)",
        "SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE b.x IS NULL",
        "SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE x IS NULL",
        "SELECT a.* FROM a LEFT JOIN b USING (x)",
        "SELECT b.* FROM a LEFT JOIN b USING (x)",
    ]));
}

#[test]
fn chained_and_mixed_joins_bind_merged_columns_to_the_leftmost_source() {
    insta::assert_snapshot!(plan_report(&[
        "SELECT x, a.a_only, b.b_only, k.k_only \
         FROM a LEFT JOIN b USING (x) INNER JOIN k USING (x)",
        "SELECT * FROM a JOIN d USING (x) JOIN c USING (y, z)",
        "SELECT * FROM t1 LEFT JOIN t2 ON t1.id = t2.a_id LEFT JOIN t3 USING (val)",
        "SELECT a.x, c.c_only FROM a JOIN d USING (x) INNER JOIN c ON x = c.y",
    ]));
}

#[test]
fn using_alias_exposes_only_merged_columns_in_every_clause() {
    insta::assert_snapshot!(plan_report(&[
        "SELECT j.x AS jx, a.x AS ax, b.x AS bx, x FROM a LEFT JOIN b USING (x) AS j",
        "SELECT j.* FROM a INNER JOIN b USING (y, x) AS j",
        "SELECT * FROM a INNER JOIN b USING (x, y) AS j",
        "SELECT j.x, COUNT(j.x) AS cnt, SUM(j.x) AS total \
         FROM a LEFT JOIN b USING (x) AS j WHERE j.x > 0 GROUP BY j.x",
        "SELECT j.x, k.k_only FROM a JOIN d USING (x) AS j INNER JOIN k ON j.x = k.x",
        "SELECT j.* FROM a LEFT JOIN b USING (x) AS j INNER JOIN k USING (x)",
    ]));
}

#[test]
fn self_joins_and_ctes_on_either_side_merge_using_columns() {
    insta::assert_snapshot!(plan_report(&[
        "SELECT order_id, a.amount AS left_amount, b.amount AS right_amount \
         FROM orders a JOIN orders b USING (order_id)",
        "WITH oa AS (SELECT order_id, amount AS left_amount FROM orders) \
         SELECT * FROM oa JOIN orders o USING (order_id)",
        "WITH ob AS (SELECT order_id, customer_id AS right_customer FROM orders) \
         SELECT * FROM orders o JOIN ob USING (order_id)",
        "WITH oa AS (SELECT order_id, amount FROM orders), \
         ob AS (SELECT order_id, customer_id FROM orders) \
         SELECT * FROM oa JOIN ob USING (order_id)",
    ]));
}

#[test]
fn group_by_and_aggregates_accept_merged_and_left_columns() {
    insta::assert_snapshot!(plan_report(&[
        "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x",
        "SELECT a.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x",
        "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY a.x",
        "SELECT COUNT(x) AS c, SUM(x) AS s FROM a LEFT JOIN b USING (x)",
    ]));
}

#[test]
fn temporal_predicates_and_same_type_casts_apply_to_merged_columns() {
    insta::assert_snapshot!(plan_report(&[
        "SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day = '2026-11-01'",
        "SELECT ta.id FROM ta JOIN tb USING (event_day) \
         WHERE event_day BETWEEN '2026-11-01' AND '2026-11-08'",
        "SELECT ta.id FROM ta JOIN tb USING (event_day) \
         WHERE event_day <@ daterange('2026-11-01', '2026-11-08')",
        "SELECT event_day::date AS d FROM ta JOIN tb USING (event_day)",
    ]));
}

#[test]
fn equivalent_join_and_group_by_spellings_lower_identically() {
    let group_by_x = "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x";
    let cases = [
        ("SELECT * FROM a INNER JOIN d USING (x)", "SELECT * FROM a JOIN d USING (x)"),
        ("SELECT * FROM a LEFT JOIN d USING (x)", "SELECT * FROM a LEFT OUTER JOIN d USING (x)"),
        (group_by_x, "SELECT j.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) AS j GROUP BY x"),
        (group_by_x, "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) AS j GROUP BY j.x"),
    ];
    for (canonical, variant) in cases {
        let expected = lower_ok(SCHEMA, canonical);
        let lowered = lower_ok(SCHEMA, variant);
        assert_eq!(lowered.plan.to_string(), expected.plan.to_string(), "`{variant}`");
        assert_eq!(
            schema_summary(&lowered.output_schema.columns),
            schema_summary(&expected.output_schema.columns),
            "`{variant}`"
        );
    }
}

#[test]
fn join_using_clause_errors_point_at_the_last_spelling_of_the_column() {
    use JoinSide::{Left, Right};
    let duplicate = JoinUsingError::DuplicateColumn(ColumnName::new("x"));
    let cases = [
        ("SELECT a.x FROM a JOIN b USING (x, x)", duplicate.clone(), "x"),
        ("SELECT a.x FROM a JOIN b USING (x, X)", duplicate, "X"),
        ("SELECT a.x FROM a JOIN b USING (b_only)", missing("b_only", Left), "b_only"),
        ("SELECT a.x FROM a JOIN b USING (a_only)", missing("a_only", Right), "a_only"),
        ("SELECT * FROM left_items INNER JOIN right_items USING (Id)", missing("id", Left), "Id"),
        ("SELECT a.x FROM a JOIN b ON a.x = b.x JOIN k USING (x)", ambiguous("x", Left), "x"),
        (
            "SELECT a.x FROM a JOIN b USING (x) JOIN d ON a.x = d.x JOIN b b2 USING (x)",
            ambiguous("x", Left),
            "x",
        ),
        ("SELECT a.x FROM a JOIN b USING (x) JOIN c USING (y)", ambiguous("y", Left), "y"),
    ];
    for (sql, expected, spanned) in cases {
        let err = lower_err(SCHEMA, sql);
        let FrontendError::InvalidJoinUsing { source, .. } = &err else {
            panic!("expected InvalidJoinUsing for `{sql}`, got {err:?}");
        };
        assert_eq!(source, &expected, "`{sql}`");
        assert_eq!(err.to_string(), expected.to_string(), "`{sql}`");
        assert_span_is_last_occurrence(sql, &err, spanned);
    }
}

#[test]
fn join_using_errors_display_postgresql_messages() {
    use JoinSide::{Left, Right};
    assert_eq!(Left.to_string(), "left");
    assert_eq!(Right.to_string(), "right");
    let duplicate = JoinUsingError::DuplicateColumn(ColumnName::new("x"));
    let cases = [
        (duplicate, "column name `x` appears more than once in USING clause"),
        (missing("id", Left), "column `id` specified in USING clause does not exist in left table"),
        (
            missing("b_only", Left),
            "column `b_only` specified in USING clause does not exist in left table",
        ),
        (
            missing("a_only", Right),
            "column `a_only` specified in USING clause does not exist in right table",
        ),
        (ambiguous("x", Left), "common column name `x` appears more than once in left table"),
        (ambiguous("y", Left), "common column name `y` appears more than once in left table"),
        (ambiguous("x", Right), "common column name `x` appears more than once in right table"),
    ];
    for (error, message) in cases {
        assert_eq!(error.to_string(), message);
    }
}

const NON_USING_ALIAS_REFERENCES: [&str; 6] = [
    "SELECT j.a_only FROM a JOIN b USING (x) AS j",
    "SELECT j.x FROM a JOIN b USING (x) AS j WHERE j.a_only > 0",
    "SELECT j.x, COUNT(*) AS cnt FROM a JOIN b USING (x) AS j GROUP BY j.a_only",
    "SELECT SUM(j.a_only) AS total FROM a JOIN b USING (x) AS j",
    "SELECT j.a_only::int AS bad FROM a JOIN b USING (x) AS j",
    "SELECT j.x FROM a JOIN d USING (x) AS j INNER JOIN k ON j.a_only = k.x",
];

#[test]
fn using_alias_rejects_references_to_non_using_columns_in_every_clause() {
    let j_a_only = ColumnRef::qualified(RelationName::new("j"), ColumnName::new("a_only"));
    for sql in NON_USING_ALIAS_REFERENCES {
        let err = lower_err(SCHEMA, sql);
        assert_eq!(ir_source(&err), &IrError::UnknownColumn(j_a_only.clone()), "`{sql}`");
        assert_eq!(span_text(sql, &err), "j.a_only", "`{sql}`");
    }
}

#[test]
fn merged_references_reject_ambiguous_duplicate_and_unknown_table_names() {
    let column = |name| ColumnName::new(name);
    let ghost = IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("ghost")));
    let cases = [
        (
            "SELECT x FROM a JOIN d USING (x) INNER JOIN k ON a.x = k.x",
            IrError::AmbiguousColumn(column("x")),
            "x",
        ),
        ("SELECT y FROM a JOIN b USING (x)", IrError::AmbiguousColumn(column("y")), "y"),
        (
            "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x, a.x",
            IrError::DuplicateColumnName(column("x")),
            "a.x",
        ),
        ("SELECT b.x FROM ghost JOIN b USING (x)", ghost.clone(), "ghost"),
        ("SELECT a.x FROM a JOIN ghost USING (x)", ghost, "ghost"),
    ];
    for (sql, expected, spanned) in cases {
        let err = lower_err(SCHEMA, sql);
        assert_eq!(ir_source(&err), &expected, "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

#[test]
fn ambiguous_on_reference_and_unmerged_star_duplicates_carry_a_span() {
    let cases = [
        (
            "SELECT a.x, k.k_only FROM a JOIN d USING (x) INNER JOIN k ON x = k.x",
            IrError::AmbiguousColumn(ColumnName::new("x")),
        ),
        ("SELECT * FROM a JOIN b USING (x)", IrError::DuplicateColumnName(ColumnName::new("y"))),
    ];
    for (sql, expected) in cases {
        let err = lower_err(SCHEMA, sql);
        assert_eq!(ir_source(&err), &expected, "`{sql}`");
        assert!(!span_text(sql, &err).is_empty());
    }
}

const ALIAS_COLLISIONS: [(&str, &str); 4] = [
    ("SELECT a.x FROM a JOIN b USING (x) AS a", "a"),
    ("SELECT a.x FROM a JOIN b USING (x) AS b", "b"),
    ("SELECT a.x FROM a JOIN d USING (x) AS j JOIN k USING (x) AS j", "j"),
    ("SELECT a.x FROM a JOIN d USING (x) AS j JOIN k AS j ON a.x = j.x", "j"),
];

#[test]
fn using_alias_cannot_reuse_a_table_scope_name() {
    for (sql, alias) in ALIAS_COLLISIONS {
        let err = lower_err(SCHEMA, sql);
        let scope = TableQualifier::unqualified(RelationName::new(alias));
        assert_eq!(ir_source(&err), &IrError::DuplicateTableScope(scope), "`{sql}`");
        assert_eq!(span_text(sql, &err), alias, "`{sql}`");
        let alias_offset = sql.rfind(&format!("AS {alias}")).map(|offset| offset + 3);
        assert_eq!(err.span().map(|span| span.offset), alias_offset, "`{sql}`");
    }
}

#[test]
fn using_columns_must_have_equal_types_on_both_sides() {
    let cases = [
        ("SELECT ta.id FROM ta JOIN mismatch_text m USING (id)", "id", SqlType::Int, SqlType::Text),
        (
            "SELECT ta.id FROM ta JOIN mismatch_ts m USING (event_day)",
            "event_day",
            SqlType::Date,
            SqlType::Timestamp,
        ),
    ];
    for (sql, column, expected, actual) in cases {
        let err = lower_err(SCHEMA, sql);
        let mismatch =
            IrError::TypeMismatch { expected, actual, context: TypeContext::EqualityComparison };
        assert_eq!(ir_source(&err), &mismatch, "`{sql}`");
        assert_span_is_last_occurrence(sql, &err, column);
    }
}

const UNGROUPED_X: &str = "ungrouped column `x` in aggregate query";
const JOIN_KIND: &str = "unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported)";

const UNSUPPORTED: [(&str, &str, &str); 7] = [
    ("SELECT b.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x", UNGROUPED_X, "b.x"),
    ("SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY b.x", UNGROUPED_X, "x"),
    (
        "SELECT event_day::timestamp AS ts FROM ta JOIN tb USING (event_day)",
        "cast of column `event_day` to TIMESTAMP",
        "event_day",
    ),
    ("SELECT a.x FROM a JOIN b USING (a.x)", "qualified column name in JOIN USING", "a.x"),
    ("SELECT a.x FROM a RIGHT JOIN b USING (x)", JOIN_KIND, "x"),
    ("SELECT a.x FROM a FULL OUTER JOIN b USING (x)", JOIN_KIND, "x"),
    ("SELECT a.x FROM a NATURAL JOIN b", "NATURAL JOIN", "b"),
];

#[test]
fn ungrouped_columns_cross_type_casts_qualified_using_and_other_join_kinds_are_unsupported() {
    for (sql, construct, spanned) in UNSUPPORTED {
        assert_unsupported(sql, &lower_err(SCHEMA, sql), construct, spanned);
    }
    let qualified = "SELECT a.x FROM a JOIN b USING (a.x)";
    assert_span_is_last_occurrence(qualified, &lower_err(SCHEMA, qualified), "a.x");
}

#[test]
fn empty_using_and_cross_join_using_are_parse_errors_without_span() {
    for sql in ["SELECT a.x FROM a JOIN b USING ()", "SELECT a.x FROM a CROSS JOIN b USING (x)"] {
        let err = lower_err(SCHEMA, sql);
        assert!(matches!(err, FrontendError::SqlParse { .. }), "`{sql}`: {err:?}");
        assert_eq!(err.span(), None, "`{sql}`");
    }
}
