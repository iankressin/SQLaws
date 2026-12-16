use sqlws_frontend::JoinSide::{Left, Right};
use sqlws_frontend::{FrontendError, JoinUsingError};
use sqlws_ir::{ColumnName, IrError, SqlType, TypeContext};

use crate::common::{
    assert_ir_error, assert_ir_error_rows, assert_plan_report, assert_unsupported_rows,
    described_ir_error, ir_source, lower_err, lower_ok, rows, span_text,
};

const SCHEMA: &str = "
a(x int not null, y int, z text not null, a_only text not null)
b(x int, y int not null, b_only int not null)
c(y int not null, z text not null, c_only bool not null)
d(x int, d_only int not null)
k(x int not null, y int not null, z text not null, k_only bool not null)
e(x int not null, y int not null, e_z int not null, e_only int)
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

/// Asserts that the error spans the last occurrence of `spanned` in `sql`.
fn assert_span_is_last_occurrence(sql: &str, err: &FrontendError, spanned: &str) {
    assert_eq!(span_text(sql, err), spanned, "`{sql}`");
    assert_eq!(err.span().map(|span| span.offset), sql.rfind(spanned), "`{sql}`");
}

const PLANS: &str = r#"
## using_merges_columns_in_using_order_with_left_nullability
SELECT * FROM a INNER JOIN d USING (x)
  Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.d.d_only AS d_only]
    Join [INNER ON public.a.x = public.d.x]
      Scan public.a
      Scan public.d
  columns: x int not null, y int, z text not null, a_only text not null, d_only int not null
SELECT x, a_only, d_only FROM a INNER JOIN d USING (x)
  Project [public.a.x AS x, a_only AS a_only, d_only AS d_only]
    Join [INNER ON public.a.x = public.d.x]
      Scan public.a
      Scan public.d
  columns: x int not null, a_only text not null, d_only int not null
SELECT * FROM a LEFT JOIN d USING (x)
  Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.d.d_only AS d_only]
    Join [LEFT ON public.a.x = public.d.x]
      Scan public.a
      Scan public.d
  columns: x int not null, y int, z text not null, a_only text not null, d_only int
SELECT * FROM a INNER JOIN b USING (x, y)
  Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.b.b_only AS b_only]
    Join [INNER ON (public.a.x = public.b.x) AND (public.a.y = public.b.y)]
      Scan public.a
      Scan public.b
  columns: x int not null, y int, z text not null, a_only text not null, b_only int not null
SELECT * FROM a LEFT JOIN b USING (y, x)
  Project [public.a.y AS y, public.a.x AS x, public.a.z AS z, public.a.a_only AS a_only, public.b.b_only AS b_only]
    Join [LEFT ON (public.a.y = public.b.y) AND (public.a.x = public.b.x)]
      Scan public.a
      Scan public.b
  columns: y int, x int not null, z text not null, a_only text not null, b_only int
SELECT * FROM a INNER JOIN k USING (x, y, z)
  Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.k.k_only AS k_only]
    Join [INNER ON ((public.a.x = public.k.x) AND (public.a.y = public.k.y)) AND (public.a.z = public.k.z)]
      Scan public.a
      Scan public.k
  columns: x int not null, y int, z text not null, a_only text not null, k_only bool not null
SELECT * FROM a INNER JOIN e USING (x, y)
  Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.e.e_z AS e_z, public.e.e_only AS e_only]
    Join [INNER ON (public.a.x = public.e.x) AND (public.a.y = public.e.y)]
      Scan public.a
      Scan public.e
  columns: x int not null, y int, z text not null, a_only text not null, e_z int not null, e_only int
SELECT * FROM left_items INNER JOIN right_items USING ("Id")
  Project [public.left_items.Id AS Id, public.left_items.left_val AS left_val, public.right_items.right_val AS right_val]
    Join [INNER ON public.left_items.Id = public.right_items.Id]
      Scan public.left_items
      Scan public.right_items
  columns: Id int not null, left_val text not null, right_val int not null
## qualified_references_and_wildcards_see_each_side_of_the_using_join
SELECT x, a.x AS ax, b.x AS bx FROM a LEFT JOIN b USING (x)
  Project [public.a.x AS x, a.x AS ax, b.x AS bx]
    Join [LEFT ON public.a.x = public.b.x]
      Scan public.a
      Scan public.b
  columns: x int not null, ax int not null, bx int
SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE b.x IS NULL
  Project [public.a.x AS x, a.a_only AS a_only]
    Filter [b.x IS NULL]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: x int not null, a_only text not null
SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE x IS NULL
  Project [public.a.x AS x, a.a_only AS a_only]
    Filter [public.a.x IS NULL]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: x int not null, a_only text not null
SELECT a.* FROM a LEFT JOIN b USING (x)
  Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only]
    Join [LEFT ON public.a.x = public.b.x]
      Scan public.a
      Scan public.b
  columns: x int not null, y int, z text not null, a_only text not null
SELECT b.* FROM a LEFT JOIN b USING (x)
  Project [public.b.x AS x, public.b.y AS y, public.b.b_only AS b_only]
    Join [LEFT ON public.a.x = public.b.x]
      Scan public.a
      Scan public.b
  columns: x int, y int, b_only int
## chained_and_mixed_joins_bind_merged_columns_to_the_leftmost_source
SELECT x, a.a_only, b.b_only, k.k_only FROM a LEFT JOIN b USING (x) INNER JOIN k USING (x)
  Project [public.a.x AS x, a.a_only AS a_only, b.b_only AS b_only, k.k_only AS k_only]
    Join [INNER ON public.a.x = public.k.x]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
      Scan public.k
  columns: x int not null, a_only text not null, b_only int, k_only bool not null
SELECT x, k_only FROM a LEFT JOIN b USING (x) LEFT OUTER JOIN k USING (x)
  Project [public.a.x AS x, k_only AS k_only]
    Join [LEFT ON public.a.x = public.k.x]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
      Scan public.k
  columns: x int not null, k_only bool
SELECT * FROM a JOIN d USING (x) JOIN c USING (y, z)
  Project [public.a.y AS y, public.a.z AS z, public.a.x AS x, public.a.a_only AS a_only, public.d.d_only AS d_only, public.c.c_only AS c_only]
    Join [INNER ON (public.a.y = public.c.y) AND (public.a.z = public.c.z)]
      Join [INNER ON public.a.x = public.d.x]
        Scan public.a
        Scan public.d
      Scan public.c
  columns: y int, z text not null, x int not null, a_only text not null, d_only int not null, c_only bool not null
WITH a_clean AS (SELECT x, z, a_only FROM a), c_clean AS (SELECT y, z, c_only FROM c) SELECT * FROM b JOIN a_clean USING (x) JOIN c_clean USING (y, z)
  Project [public.b.y AS y, a_clean.z AS z, public.b.x AS x, public.b.b_only AS b_only, a_clean.a_only AS a_only, c_clean.c_only AS c_only]
    Join [INNER ON (public.b.y = c_clean.y) AND (a_clean.z = c_clean.z)]
      Join [INNER ON public.b.x = a_clean.x]
        Scan public.b
        Rename AS a_clean
          Project [x AS x, z AS z, a_only AS a_only]
            Scan public.a
      Rename AS c_clean
        Project [y AS y, z AS z, c_only AS c_only]
          Scan public.c
  columns: y int not null, z text not null, x int, b_only int not null, a_only text not null, c_only bool not null
SELECT * FROM t1 LEFT JOIN t2 ON t1.id = t2.a_id LEFT JOIN t3 USING (val)
  Project [public.t2.val AS val, public.t1.id AS id, public.t1.t1_only AS t1_only, public.t2.a_id AS a_id, public.t3.t3_only AS t3_only]
    Join [LEFT ON public.t2.val = public.t3.val]
      Join [LEFT ON t1.id = t2.a_id]
        Scan public.t1
        Scan public.t2
      Scan public.t3
  columns: val int, id int not null, t1_only text not null, a_id int, t3_only bool
SELECT a.x, c.c_only FROM a JOIN d USING (x) INNER JOIN c ON x = c.y
  Project [a.x AS x, c.c_only AS c_only]
    Join [INNER ON public.a.x = c.y]
      Join [INNER ON public.a.x = public.d.x]
        Scan public.a
        Scan public.d
      Scan public.c
  columns: x int not null, c_only bool not null
## using_alias_exposes_only_merged_columns_in_every_clause
SELECT j.x AS jx, a.x AS ax, b.x AS bx, x FROM a LEFT JOIN b USING (x) AS j
  Project [public.a.x AS jx, a.x AS ax, b.x AS bx, public.a.x AS x]
    Join [LEFT ON public.a.x = public.b.x]
      Scan public.a
      Scan public.b
  columns: jx int not null, ax int not null, bx int, x int not null
SELECT j.*, b.x AS bx FROM a LEFT JOIN b USING (x) AS j WHERE j.x > 0
  Project [public.a.x AS x, b.x AS bx]
    Filter [public.a.x > 0]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: x int not null, bx int
SELECT j.* FROM a INNER JOIN b USING (y, x) AS j
  Project [public.a.y AS y, public.a.x AS x]
    Join [INNER ON (public.a.y = public.b.y) AND (public.a.x = public.b.x)]
      Scan public.a
      Scan public.b
  columns: y int, x int not null
SELECT j.x, COUNT(j.x) AS cnt, SUM(j.x) AS total FROM a LEFT JOIN b USING (x) AS j WHERE j.x > 0 GROUP BY j.x
  Project [public.a.x AS x, cnt AS cnt, total AS total]
    Aggregate [group_by: public.a.x; aggs: COUNT(public.a.x) AS cnt, SUM(public.a.x) AS total]
      Filter [public.a.x > 0]
        Join [LEFT ON public.a.x = public.b.x]
          Scan public.a
          Scan public.b
  columns: x int not null, cnt int not null, total int
SELECT j.x, k.k_only FROM a JOIN d USING (x) AS j INNER JOIN k ON j.x = k.x
  Project [public.a.x AS x, k.k_only AS k_only]
    Join [INNER ON public.a.x = k.x]
      Join [INNER ON public.a.x = public.d.x]
        Scan public.a
        Scan public.d
      Scan public.k
  columns: x int not null, k_only bool not null
SELECT j.* FROM a LEFT JOIN b USING (x) AS j INNER JOIN k USING (x)
  Project [public.a.x AS x]
    Join [INNER ON public.a.x = public.k.x]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
      Scan public.k
  columns: x int not null
## self_joins_and_ctes_on_either_side_merge_using_columns
SELECT order_id, a.amount AS left_amount, b.amount AS right_amount FROM orders a JOIN orders b USING (order_id)
  Project [a.order_id AS order_id, a.amount AS left_amount, b.amount AS right_amount]
    Join [INNER ON a.order_id = b.order_id]
      Scan public.orders AS a
      Scan public.orders AS b
  columns: order_id int not null, left_amount int not null, right_amount int not null
WITH oa AS (SELECT order_id, amount AS left_amount FROM orders) SELECT * FROM oa JOIN orders o USING (order_id)
  Project [oa.order_id AS order_id, oa.left_amount AS left_amount, o.customer_id AS customer_id, o.amount AS amount]
    Join [INNER ON oa.order_id = o.order_id]
      Rename AS oa
        Project [order_id AS order_id, amount AS left_amount]
          Scan public.orders
      Scan public.orders AS o
  columns: order_id int not null, left_amount int not null, customer_id int, amount int not null
WITH ob AS (SELECT order_id, customer_id AS right_customer FROM orders) SELECT * FROM orders o JOIN ob USING (order_id)
  Project [o.order_id AS order_id, o.customer_id AS customer_id, o.amount AS amount, ob.right_customer AS right_customer]
    Join [INNER ON o.order_id = ob.order_id]
      Scan public.orders AS o
      Rename AS ob
        Project [order_id AS order_id, customer_id AS right_customer]
          Scan public.orders
  columns: order_id int not null, customer_id int, amount int not null, right_customer int
WITH oa AS (SELECT order_id, amount FROM orders), ob AS (SELECT order_id, customer_id FROM orders) SELECT * FROM oa JOIN ob USING (order_id)
  Project [oa.order_id AS order_id, oa.amount AS amount, ob.customer_id AS customer_id]
    Join [INNER ON oa.order_id = ob.order_id]
      Rename AS oa
        Project [order_id AS order_id, amount AS amount]
          Scan public.orders
      Rename AS ob
        Project [order_id AS order_id, customer_id AS customer_id]
          Scan public.orders
  columns: order_id int not null, amount int not null, customer_id int
## group_by_and_aggregates_accept_merged_and_left_columns
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x
  Project [public.a.x AS x, cnt AS cnt]
    Aggregate [group_by: public.a.x; aggs: COUNT(*) AS cnt]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: x int not null, cnt int not null
SELECT a.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x
  Project [a.x AS x, cnt AS cnt]
    Aggregate [group_by: public.a.x; aggs: COUNT(*) AS cnt]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: x int not null, cnt int not null
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY a.x
  Project [public.a.x AS x, cnt AS cnt]
    Aggregate [group_by: a.x; aggs: COUNT(*) AS cnt]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: x int not null, cnt int not null
SELECT COUNT(x) AS c, SUM(x) AS s FROM a LEFT JOIN b USING (x)
  Project [c AS c, s AS s]
    Aggregate [aggs: COUNT(public.a.x) AS c, SUM(public.a.x) AS s]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: c int not null, s int
SELECT a.x, j.x AS jx, COUNT(x) AS cx, COUNT(b.x) AS cbx, SUM(j.x) AS sx FROM a LEFT JOIN b USING (x) AS j GROUP BY x
  Project [a.x AS x, public.a.x AS jx, cx AS cx, cbx AS cbx, sx AS sx]
    Aggregate [group_by: public.a.x; aggs: COUNT(public.a.x) AS cx, COUNT(b.x) AS cbx, SUM(public.a.x) AS sx]
      Join [LEFT ON public.a.x = public.b.x]
        Scan public.a
        Scan public.b
  columns: x int not null, jx int not null, cx int not null, cbx int not null, sx int
## temporal_predicates_and_same_type_casts_apply_to_merged_columns
SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day = '2026-11-01'
  Project [ta.id AS id]
    Filter [public.ta.event_day = DATE '2026-11-01']
      Join [INNER ON public.ta.event_day = public.tb.event_day]
        Scan public.ta
        Scan public.tb
  columns: id int not null
SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day BETWEEN '2026-11-01' AND '2026-11-08'
  Project [ta.id AS id]
    Filter [(public.ta.event_day >= DATE '2026-11-01') AND (public.ta.event_day <= DATE '2026-11-08')]
      Join [INNER ON public.ta.event_day = public.tb.event_day]
        Scan public.ta
        Scan public.tb
  columns: id int not null
SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day <@ daterange('2026-11-01', '2026-11-08')
  Project [ta.id AS id]
    Filter [(public.ta.event_day >= DATE '2026-11-01') AND (public.ta.event_day < DATE '2026-11-08')]
      Join [INNER ON public.ta.event_day = public.tb.event_day]
        Scan public.ta
        Scan public.tb
  columns: id int not null
SELECT event_day::date AS d FROM ta JOIN tb USING (event_day)
  Project [public.ta.event_day AS d]
    Join [INNER ON public.ta.event_day = public.tb.event_day]
      Scan public.ta
      Scan public.tb
  columns: d date not null
"#;

#[test]
fn using_joins_merge_columns_and_scopes_in_their_plans() {
    assert_plan_report(SCHEMA, PLANS);
}

const EQUIVALENT_SPELLINGS: &str = "
SELECT * FROM a INNER JOIN d USING (x) | SELECT * FROM a JOIN d USING (x)
SELECT * FROM a LEFT JOIN d USING (x) | SELECT * FROM a LEFT OUTER JOIN d USING (x)
SELECT * FROM a INNER JOIN b USING (x, y) | SELECT * FROM a INNER JOIN b USING (x, y) AS j
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x | SELECT j.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) AS j GROUP BY x
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x | SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) AS j GROUP BY j.x
";

#[test]
fn equivalent_join_and_group_by_spellings_lower_identically() {
    for [canonical, variant] in rows(EQUIVALENT_SPELLINGS) {
        assert_eq!(lower_ok(SCHEMA, variant), lower_ok(SCHEMA, canonical), "`{variant}`");
    }
}

#[test]
fn join_using_errors_point_at_the_last_spelling_and_display_postgresql_messages() {
    let missing =
        |column, side| JoinUsingError::MissingColumn { column: ColumnName::new(column), side };
    let ambiguous =
        |column, side| JoinUsingError::AmbiguousColumn { column: ColumnName::new(column), side };
    let duplicate = JoinUsingError::DuplicateColumn(ColumnName::new("x"));
    let rejoined_b = "SELECT a.x FROM a JOIN b USING (x) JOIN d ON a.x = d.x JOIN b b2 USING (x)";
    let cases = [
        ("SELECT a.x FROM a JOIN b USING (x, x)", duplicate.clone(), "x"),
        ("SELECT a.x FROM a JOIN b USING (x, X)", duplicate.clone(), "X"),
        ("SELECT a.x FROM a JOIN b USING (b_only)", missing("b_only", Left), "b_only"),
        ("SELECT a.x FROM a JOIN b USING (a_only)", missing("a_only", Right), "a_only"),
        ("SELECT * FROM left_items INNER JOIN right_items USING (Id)", missing("id", Left), "Id"),
        ("SELECT a.x FROM a JOIN b ON a.x = b.x JOIN k USING (x)", ambiguous("x", Left), "x"),
        (rejoined_b, ambiguous("x", Left), "x"),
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
    assert_eq!([Left, Right].map(|side| side.to_string()), ["left", "right"]);
    let messages = [
        (duplicate, "column name `x` appears more than once in USING clause"),
        (missing("id", Left), "column `id` specified in USING clause does not exist in left table"),
        (missing("x", Left), "column `x` specified in USING clause does not exist in left table"),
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
    for (error, message) in messages {
        assert_eq!(error.to_string(), message);
    }
}

const NAME_ERRORS: &str = "
SELECT j.a_only FROM a JOIN b USING (x) AS j | unknown column j.a_only | j.a_only
SELECT j.x FROM a JOIN b USING (x) AS j WHERE j.a_only > 0 | unknown column j.a_only | j.a_only
SELECT j.x, COUNT(*) AS cnt FROM a JOIN b USING (x) AS j GROUP BY j.a_only | unknown column j.a_only | j.a_only
SELECT SUM(j.a_only) AS total FROM a JOIN b USING (x) AS j | unknown column j.a_only | j.a_only
SELECT j.a_only::int AS bad FROM a JOIN b USING (x) AS j | unknown column j.a_only | j.a_only
SELECT j.x FROM a JOIN d USING (x) AS j INNER JOIN k ON j.a_only = k.x | unknown column j.a_only | j.a_only
SELECT x FROM a JOIN d USING (x) INNER JOIN k ON a.x = k.x | ambiguous column x | x
SELECT y FROM a JOIN b USING (x) | ambiguous column y | y
SELECT a.x, k.k_only FROM a JOIN d USING (x) INNER JOIN k ON x = k.x | ambiguous column x | SELECT a.x, k.k_only FROM a JOIN d USING (x) INNER JOIN k ON x = k.x
SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x, a.x | duplicate column x | a.x
SELECT b.x FROM ghost JOIN b USING (x) | unknown table ghost | ghost
SELECT a.x FROM a JOIN ghost USING (x) | unknown table ghost | ghost
";

#[test]
fn using_aliases_hide_non_using_columns_and_merged_references_reject_ambiguous_names() {
    assert_ir_error_rows(SCHEMA, NAME_ERRORS);
    let star = "SELECT * FROM a JOIN b USING (x)";
    let err = lower_err(SCHEMA, star);
    assert_eq!(ir_source(&err), &described_ir_error("duplicate column y"));
    assert!(!span_text(star, &err).is_empty());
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
        assert_ir_error(sql, &err, &described_ir_error(&format!("duplicate scope {alias}")), alias);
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
SELECT x::date AS d FROM a JOIN b USING (x) | cast of column `x` to DATE | x
SELECT a.x FROM a JOIN b USING (a.x) | qualified column name in JOIN USING | a.x
SELECT a.x FROM a RIGHT JOIN b USING (x) | unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported) | x
SELECT a.x FROM a FULL OUTER JOIN b USING (x) | unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported) | x
SELECT a.x FROM a NATURAL JOIN b | NATURAL JOIN | b
";

#[test]
fn ungrouped_columns_cross_type_casts_qualified_using_and_other_join_kinds_are_unsupported() {
    assert_unsupported_rows(SCHEMA, UNSUPPORTED);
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
