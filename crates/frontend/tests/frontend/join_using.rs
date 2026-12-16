use sqlws_frontend::{FrontendError, JoinSide, JoinUsingError};
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, RelationName, SqlType, TableQualifier, TypeContext,
};

use crate::common::{
    assert_unsupported, columns, ir_source, lower_err, lower_ok, plan_report, rows, sections,
    span_text,
};

const SCHEMA: &str = "
a(x int not null, y int, z text not null, a_only text not null)
b(x int, y int not null, b_only int not null)
c(y int not null, z text not null, c_only bool not null)
d(x int, d_only int not null)
k(x int not null, y int not null, z text not null, k_only bool not null)
t1(id int not null, t1_only text not null)
t2(a_id int not null, val int not null)
t3(val int not null, t3_only bool not null)
orders(order_id int not null, customer_id int, amount int not null)
left_items(Id int not null, left_val text not null)
right_items(Id int not null, right_val int not null)
ta(id int not null, event_day date not null, ts timestamp not null)
tb(event_day date, label text not null)
mismatch_text(id text not null, note text)
mismatch_ts(event_day timestamp not null, extra int)
";

/// Asserts that lowering failed with `expected` and points at the text `spanned`.
pub(crate) fn assert_ir_error(sql: &str, err: &FrontendError, expected: &IrError, spanned: &str) {
    assert_eq!(ir_source(err), expected, "`{sql}`");
    assert_eq!(span_text(sql, err), spanned, "`{sql}`");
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

const PLAN_SECTIONS: &str = r#"
## using_merges_columns_in_using_order_with_left_nullability
SELECT * FROM a INNER JOIN d USING (x)
SELECT x, a_only, d_only FROM a INNER JOIN d USING (x)
SELECT * FROM a LEFT JOIN d USING (x)
SELECT * FROM a INNER JOIN b USING (x, y)
SELECT * FROM a LEFT JOIN b USING (y, x)
SELECT * FROM a INNER JOIN k USING (x, y, z)
SELECT * FROM left_items INNER JOIN right_items USING ("Id")
## qualified_references_and_wildcards_see_each_side_of_the_using_join
SELECT x, a.x AS ax, b.x AS bx FROM a LEFT JOIN b USING (x)
SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE b.x IS NULL
SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE x IS NULL
SELECT a.* FROM a LEFT JOIN b USING (x)
SELECT b.* FROM a LEFT JOIN b USING (x)
## chained_and_mixed_joins_bind_merged_columns_to_the_leftmost_source
SELECT x, a.a_only, b.b_only, k.k_only FROM a LEFT JOIN b USING (x) INNER JOIN k USING (x)
SELECT * FROM a JOIN d USING (x) JOIN c USING (y, z)
SELECT * FROM t1 LEFT JOIN t2 ON t1.id = t2.a_id LEFT JOIN t3 USING (val)
SELECT a.x, c.c_only FROM a JOIN d USING (x) INNER JOIN c ON x = c.y
## using_alias_exposes_only_merged_columns_in_every_clause
SELECT j.x AS jx, a.x AS ax, b.x AS bx, x FROM a LEFT JOIN b USING (x) AS j
SELECT j.* FROM a INNER JOIN b USING (y, x) AS j
SELECT * FROM a INNER JOIN b USING (x, y) AS j
SELECT j.x, COUNT(j.x) AS cnt, SUM(j.x) AS total FROM a LEFT JOIN b USING (x) AS j WHERE j.x > 0 GROUP BY j.x
SELECT j.x, k.k_only FROM a JOIN d USING (x) AS j INNER JOIN k ON j.x = k.x
SELECT j.* FROM a LEFT JOIN b USING (x) AS j INNER JOIN k USING (x)
## self_joins_and_ctes_on_either_side_merge_using_columns
SELECT order_id, a.amount AS left_amount, b.amount AS right_amount FROM orders a JOIN orders b USING (order_id)
WITH oa AS (SELECT order_id, amount AS left_amount FROM orders) SELECT * FROM oa JOIN orders o USING (order_id)
WITH ob AS (SELECT order_id, customer_id AS right_customer FROM orders) SELECT * FROM orders o JOIN ob USING (order_id)
WITH oa AS (SELECT order_id, amount FROM orders), ob AS (SELECT order_id, customer_id FROM orders) SELECT * FROM oa JOIN ob USING (order_id)
## group_by_and_aggregates_accept_merged_and_left_columns
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x
SELECT a.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY a.x
SELECT COUNT(x) AS c, SUM(x) AS s FROM a LEFT JOIN b USING (x)
## temporal_predicates_and_same_type_casts_apply_to_merged_columns
SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day = '2026-11-01'
SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day BETWEEN '2026-11-01' AND '2026-11-08'
SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day <@ daterange('2026-11-01', '2026-11-08')
SELECT event_day::date AS d FROM ta JOIN tb USING (event_day)
"#;

#[test]
fn using_joins_merge_columns_and_scopes_in_their_plans() {
    let reports = PLAN_SECTIONS.split("\n## ").skip(1).map(|section| {
        let (name, queries) = section.split_once('\n').expect("a section starts with its name");
        (name, plan_report(SCHEMA, &queries.lines().collect::<Vec<_>>()))
    });
    insta::assert_snapshot!(sections(reports));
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
    let plan_and_columns = |sql| {
        let lowered = lower_ok(SCHEMA, sql);
        (lowered.plan.to_string(), columns(&lowered.output_schema.columns))
    };
    for (canonical, variant) in cases {
        assert_eq!(plan_and_columns(variant), plan_and_columns(canonical), "`{variant}`");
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
    let expected = IrError::UnknownColumn(j_a_only);
    for sql in NON_USING_ALIAS_REFERENCES {
        assert_ir_error(sql, &lower_err(SCHEMA, sql), &expected, "j.a_only");
    }
}

#[test]
fn merged_references_reject_ambiguous_duplicate_and_unknown_table_names_with_a_span() {
    let ambiguous_column = |name| IrError::AmbiguousColumn(ColumnName::new(name));
    let duplicate_column = |name| IrError::DuplicateColumnName(ColumnName::new(name));
    let ghost = IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("ghost")));
    let cases = [
        ("SELECT x FROM a JOIN d USING (x) INNER JOIN k ON a.x = k.x", ambiguous_column("x"), "x"),
        ("SELECT y FROM a JOIN b USING (x)", ambiguous_column("y"), "y"),
        (
            "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x, a.x",
            duplicate_column("x"),
            "a.x",
        ),
        ("SELECT b.x FROM ghost JOIN b USING (x)", ghost.clone(), "ghost"),
        ("SELECT a.x FROM a JOIN ghost USING (x)", ghost, "ghost"),
    ];
    for (sql, expected, spanned) in cases {
        assert_ir_error(sql, &lower_err(SCHEMA, sql), &expected, spanned);
    }
    let ambiguous_on = "SELECT a.x, k.k_only FROM a JOIN d USING (x) INNER JOIN k ON x = k.x";
    let spanned_cases = [
        (ambiguous_on, ambiguous_column("x")),
        ("SELECT * FROM a JOIN b USING (x)", duplicate_column("y")),
    ];
    for (sql, expected) in spanned_cases {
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
        assert_ir_error(sql, &err, &IrError::DuplicateTableScope(scope), alias);
        let alias_offset = sql.rfind(&format!("AS {alias}")).map(|offset| offset + 3);
        assert_eq!(err.span().map(|span| span.offset), alias_offset, "`{sql}`");
    }
}

#[test]
fn using_columns_must_have_equal_types_on_both_sides() {
    use SqlType::{Date, Int, Text, Timestamp};
    let cases = [
        ("SELECT ta.id FROM ta JOIN mismatch_text m USING (id)", "id", Int, Text),
        ("SELECT ta.id FROM ta JOIN mismatch_ts m USING (event_day)", "event_day", Date, Timestamp),
    ];
    for (sql, column, expected, actual) in cases {
        let err = lower_err(SCHEMA, sql);
        let mismatch =
            IrError::TypeMismatch { expected, actual, context: TypeContext::EqualityComparison };
        assert_eq!(ir_source(&err), &mismatch, "`{sql}`");
        assert_span_is_last_occurrence(sql, &err, column);
    }
}

const UNSUPPORTED: &str = "
SELECT b.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x | ungrouped column `x` in aggregate query | b.x
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY b.x | ungrouped column `x` in aggregate query | x
SELECT event_day::timestamp AS ts FROM ta JOIN tb USING (event_day) | cast of column `event_day` to TIMESTAMP | event_day
SELECT a.x FROM a JOIN b USING (a.x) | qualified column name in JOIN USING | a.x
SELECT a.x FROM a RIGHT JOIN b USING (x) | unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported) | x
SELECT a.x FROM a FULL OUTER JOIN b USING (x) | unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported) | x
SELECT a.x FROM a NATURAL JOIN b | NATURAL JOIN | b
";

#[test]
fn ungrouped_columns_cross_type_casts_qualified_using_and_other_join_kinds_are_unsupported() {
    for [sql, construct, spanned] in rows(UNSUPPORTED) {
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
