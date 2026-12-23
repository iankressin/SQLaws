//! `DISTINCT ON` and filtered `row_number()`, which keep the first rows of each group.

use sqlws_frontend::prepare_query;
use sqlws_ir::{ColumnName, ColumnRef, IrError, LimitId, RelationalExpression, VerificationBound};

use crate::common::{
    assert_plan_report, assert_unsupported_rows, ir_source, join_wrapped_cells, lower, lower_err,
    lower_ok, parse_schema, rows, span_text,
};

const SCHEMA: &str = "
t(a int not null, b int, c int, note text, u opaque)
r(id int not null, k int)
";

fn ranked(table: &str) -> String {
    let numbered = "SELECT a, row_number() OVER (PARTITION BY b ORDER BY a) AS rn FROM t";
    table.replace("RANKED", &format!("WITH w AS ({numbered})"))
}

const DISTINCT_ON_PLANS: &str = "
## the sort keys after the group keys choose the row
SELECT DISTINCT ON (b) a, b FROM t ORDER BY b, c DESC, a
  Project [a AS a, b AS b]
    Limit 1 PER [b] [c DESC NULLS FIRST, a ASC NULLS LAST]
      Scan public.t
  columns: a int not null, b int
SELECT DISTINCT ON (b) * FROM t ORDER BY b, a
  Project [public.t.a AS a, public.t.b AS b, public.t.c AS c, public.t.note AS note, public.t.u AS u]
    Limit 1 PER [public.t.b] [public.t.a ASC NULLS LAST]
      Scan public.t
  columns: a int not null, b int, c int, note text, u opaque
SELECT DISTINCT ON (x.b) x.a, r.k FROM t x JOIN r ON r.id = x.a ORDER BY x.b, r.k
  Project [x.a AS a, r.k AS k]
    Limit 1 PER [x.b] [r.k ASC NULLS LAST]
      Join [INNER ON r.id = x.a]
        Scan public.t AS x
        Scan public.r
  columns: a int not null, k int
SELECT DISTINCT ON (note) a FROM t ORDER BY note, a
  Project [a AS a]
    Limit 1 PER [note] [a ASC NULLS LAST]
      Scan public.t
  columns: a int not null
## aliases and positions name output columns
SELECT DISTINCT ON (k) b AS k, a FROM t ORDER BY k, a
  Project [b AS k, a AS a]
    Limit 1 PER [b] [a ASC NULLS LAST]
      Scan public.t
  columns: k int, a int not null
SELECT DISTINCT ON (2) a, b + 1 AS next FROM t ORDER BY next, a
  Project [a AS a, b + 1 AS next]
    Limit 1 PER [b + 1] [a ASC NULLS LAST]
      Scan public.t
  columns: a int not null, next int
SELECT DISTINCT ON (b) b, b AS other, a FROM t ORDER BY b, a
  Project [b AS b, b AS other, a AS a]
    Limit 1 PER [b] [a ASC NULLS LAST]
      Scan public.t
  columns: b int, other int, a int not null
## groups come before the cutoff and LIMIT after it
SELECT DISTINCT ON (b) SUM(a) AS n, b, c FROM t GROUP BY b, c ORDER BY b, SUM(a) DESC, c
  Project [n AS n, b AS b, c AS c]
    Limit 1 PER [b] [n DESC NULLS FIRST, c ASC NULLS LAST]
      Aggregate [group_by: b, c; aggs: SUM(a) AS n]
        Scan public.t
  columns: n int, b int, c int
SELECT DISTINCT ON (b) SUM(a) AS n, b FROM t GROUP BY b, c HAVING SUM(a) > 0 ORDER BY b, n DESC
  Project [n AS n, b AS b]
    Limit 1 PER [b] [n DESC NULLS FIRST]
      Filter [n > 0]
        Aggregate [group_by: b, c; aggs: SUM(a) AS n]
          Scan public.t
  columns: n int, b int
SELECT DISTINCT ON (COUNT(*)) b FROM t GROUP BY b ORDER BY COUNT(*), b
  Project [b AS b]
    Limit 1 PER [__agg_0] [b ASC NULLS LAST]
      Aggregate [group_by: b; aggs: COUNT(*) AS __agg_0]
        Scan public.t
  columns: b int
SELECT DISTINCT ON (b) a, b FROM t WHERE c > 0 ORDER BY b, a LIMIT 2
  Project [a AS a, b AS b]
    Limit 2 [b ASC NULLS LAST, a ASC NULLS LAST]
      Limit 1 PER [b] [a ASC NULLS LAST]
        Filter [c > 0]
          Scan public.t
  columns: a int not null, b int
## subqueries
WITH d AS (SELECT DISTINCT ON (b) a, b FROM t ORDER BY b, a) SELECT a FROM d WHERE b > 0
  Project [a AS a]
    Filter [b > 0]
      Rename AS d
        Project [a AS a, b AS b]
          Limit 1 PER [b] [a ASC NULLS LAST]
            Scan public.t
  columns: a int not null
SELECT id FROM r WHERE id = (SELECT DISTINCT ON (b) a FROM t ORDER BY b, a LIMIT 1)
  Project [id AS id]
    Join [SEMI ON public.r.id = __sqlws_inner.a]
      Scan public.r
      Rename AS __sqlws_inner
        Project [a AS a]
          Limit 1 [b ASC NULLS LAST, a ASC NULLS LAST]
            Limit 1 PER [b] [a ASC NULLS LAST]
              Scan public.t
  columns: id int not null
";

const RANK_FILTER_PLANS: &str = "
## the cutoff applies where the numbering is defined
WITH w AS (SELECT a, b, row_number() OVER (PARTITION BY b ORDER BY c DESC, a) AS rn FROM t) SELECT a, b FROM w WHERE rn = 1
  Project [a AS a, b AS b]
    Rename AS w
      Project [a AS a, b AS b]
        Limit 1 PER [b] [c DESC NULLS FIRST, a ASC NULLS LAST]
          Scan public.t
  columns: a int not null, b int
SELECT x.a FROM (SELECT a, b, row_number() OVER (PARTITION BY b, c ORDER BY a) AS rn FROM t WHERE c > 0) AS x
WHERE x.b > 1 AND 3 >= x.rn AND x.a < 9
  Project [x.a AS a]
    Filter [(x.b > 1) AND (x.a < 9)]
      Rename AS x
        Project [a AS a, b AS b]
          Limit 3 PER [b, c] [a ASC NULLS LAST]
            Filter [c > 0]
              Scan public.t
  columns: a int not null
WITH w AS (SELECT SUM(a) AS n, b, row_number() OVER (PARTITION BY b ORDER BY c) AS rn FROM t GROUP BY b, c) SELECT n, b FROM w WHERE rn < 3
  Project [n AS n, b AS b]
    Rename AS w
      Project [n AS n, b AS b]
        Limit 2 PER [b] [c ASC NULLS LAST]
          Aggregate [group_by: b, c; aggs: SUM(a) AS n]
            Scan public.t
  columns: n int, b int
WITH w AS (SELECT SUM(a) AS n, b, row_number() OVER (PARTITION BY b ORDER BY c) AS rn FROM t GROUP BY b, c HAVING SUM(a) > 0)
SELECT n, b FROM w WHERE rn = 1
  Project [n AS n, b AS b]
    Rename AS w
      Project [n AS n, b AS b]
        Limit 1 PER [b] [c ASC NULLS LAST]
          Filter [n > 0]
            Aggregate [group_by: b, c; aggs: SUM(a) AS n]
              Scan public.t
  columns: n int, b int
SELECT a FROM (SELECT a, row_number() OVER (PARTITION BY b ORDER BY a) AS rn FROM t) WHERE rn = 1
  Project [__sqlws_subquery_15.a AS a]
    Rename AS __sqlws_subquery_15
      Project [a AS a]
        Limit 1 PER [b] [a ASC NULLS LAST]
          Scan public.t
  columns: a int not null
RANKED SELECT a FROM w WHERE rn < 1
  Project [a AS a]
    Rename AS w
      Project [a AS a]
        Limit 0 PER [b] [a ASC NULLS LAST]
          Scan public.t
  columns: a int not null
## window keys name input columns, not output aliases
WITH w AS (SELECT a AS b, row_number() OVER (PARTITION BY b ORDER BY a) AS rn FROM t) SELECT b FROM w WHERE rn = 1
  Project [b AS b]
    Rename AS w
      Project [a AS b]
        Limit 1 PER [b] [a ASC NULLS LAST]
          Scan public.t
  columns: b int not null
WITH w AS (SELECT *, row_number() OVER (PARTITION BY u ORDER BY a) AS rn FROM t) SELECT note FROM w WHERE rn = 1
  Project [note AS note]
    Rename AS w
      Project [public.t.a AS a, public.t.b AS b, public.t.c AS c, public.t.note AS note, public.t.u AS u]
        Limit 1 PER [u] [a ASC NULLS LAST]
          Scan public.t
  columns: note text
## the kept rows are an ordinary relation
RANKED SELECT COUNT(*) AS n FROM w x WHERE x.rn = 1
  Project [n AS n]
    Aggregate [aggs: COUNT(*) AS n]
      Rename AS x
        Project [a AS a]
          Limit 1 PER [b] [a ASC NULLS LAST]
            Scan public.t
  columns: n int not null
RANKED SELECT a AS rn FROM w WHERE rn = 1 ORDER BY rn LIMIT 1
  Project [a AS rn]
    Limit 1 [a ASC NULLS LAST]
      Rename AS w
        Project [a AS a]
          Limit 1 PER [b] [a ASC NULLS LAST]
            Scan public.t
  columns: rn int not null
RANKED SELECT a, (SELECT COUNT(*) FROM r WHERE r.id = w.a) AS n FROM w
WHERE rn = 1 AND a > (SELECT MIN(k) FROM r)
  Project [w.a AS a, COALESCE(__sqlws_scalar_0.__agg_0, 0) AS n]
    Join [SEMI ON w.a > __sqlws_inner.min]
      Join [LEFT ON __sqlws_scalar_0.k0 = w.a]
        Rename AS w
          Project [a AS a]
            Limit 1 PER [b] [a ASC NULLS LAST]
              Scan public.t
        Rename AS __sqlws_scalar_0
          Project [public.r.id AS k0, __agg_0 AS __agg_0]
            Aggregate [group_by: public.r.id; aggs: COUNT(*) AS __agg_0]
              Scan public.r
      Rename AS __sqlws_inner
        Project [min AS min]
          Aggregate [aggs: MIN(k) AS min]
            Scan public.r
  columns: a int not null, n int not null
RANKED SELECT a FROM w WHERE rn = 1 AND EXISTS (SELECT 1 FROM r WHERE r.id = w.a) AND a > 0
  Project [a AS a]
    Filter [a > 0]
      Join [SEMI ON __sqlws_inner.c0 = w.a]
        Rename AS w
          Project [a AS a]
            Limit 1 PER [b] [a ASC NULLS LAST]
              Scan public.t
        Rename AS __sqlws_inner
          Project [public.r.id AS c0, public.r.k AS c1]
            Scan public.r
  columns: a int not null
RANKED, f AS (SELECT a FROM w WHERE rn <= 2) SELECT f.a, r.k FROM f JOIN r ON r.id = f.a
  Project [f.a AS a, r.k AS k]
    Join [INNER ON r.id = f.a]
      Rename AS f
        Project [a AS a]
          Rename AS w
            Project [a AS a]
              Limit 2 PER [b] [a ASC NULLS LAST]
                Scan public.t
      Scan public.r
  columns: a int not null, k int
WITH w AS (SELECT a, b, row_number() OVER (PARTITION BY b ORDER BY a) AS rn FROM t),
v AS (SELECT a, row_number() OVER (PARTITION BY a ORDER BY b) AS again FROM w WHERE rn <= 2) SELECT a FROM v WHERE again = 1
  Project [a AS a]
    Rename AS v
      Project [a AS a]
        Limit 1 PER [a] [b ASC NULLS LAST]
          Rename AS w
            Project [a AS a, b AS b]
              Limit 2 PER [b] [a ASC NULLS LAST]
                Scan public.t
  columns: a int not null
## a ranked query that nothing reads
RANKED SELECT id FROM r
  Project [id AS id]
    Scan public.r
  columns: id int not null
";

const SAME_ROWS: &str = "
SELECT DISTINCT ON (b) a FROM t ORDER BY b, a
  => SELECT DISTINCT ON (b, b) a FROM t ORDER BY b DESC, b, a, a, b
SELECT DISTINCT ON (b, c) a FROM t ORDER BY b, c, a
  => SELECT DISTINCT ON (b, c) a FROM t ORDER BY c DESC NULLS LAST, b, a
SELECT DISTINCT ON (b, c) a FROM t ORDER BY b, c
  => SELECT DISTINCT ON (b, c) a FROM t ORDER BY b
SELECT DISTINCT ON (next) a, b + 1 AS next FROM t ORDER BY 2, 1
  => SELECT DISTINCT ON (2) a, b + 1 AS next FROM t ORDER BY next, a
RANKED SELECT a FROM w WHERE rn = 1 | RANKED SELECT a FROM w WHERE ((1) >= (rn))
RANKED SELECT a FROM w WHERE rn <= 2 AND a > 0 | RANKED SELECT a FROM w WHERE a > 0 AND 3 > rn
RANKED SELECT a FROM w WHERE rn < 0 | RANKED SELECT a FROM w WHERE rn <= 0
";

const DISTINCT_ON_ERRORS: &str = "
## the group keys must lead ORDER BY
SELECT DISTINCT ON (b) a FROM t ORDER BY a, b | DISTINCT ON key that does not lead ORDER BY | b
SELECT DISTINCT ON (b, c) a FROM t ORDER BY b, a, c | DISTINCT ON key that does not lead ORDER BY | c
SELECT DISTINCT ON (b, c) a FROM t ORDER BY b, a | DISTINCT ON key that does not lead ORDER BY | c
SELECT DISTINCT ON (b) a FROM t ORDER BY a | DISTINCT ON key that does not lead ORDER BY | b
SELECT DISTINCT ON (x) a AS x, a AS y FROM t ORDER BY y, x | DISTINCT ON key that does not lead ORDER BY | x
SELECT DISTINCT ON (y) a AS x, a AS y FROM t ORDER BY a, y | DISTINCT ON key that does not lead ORDER BY | y
SELECT DISTINCT ON (b) a FROM t | DISTINCT ON without ORDER BY | b
## keys are columns, output names or positions
SELECT DISTINCT ON () a FROM t ORDER BY a | SELECT DISTINCT ON without keys | SELECT DISTINCT ON () a FROM t
SELECT DISTINCT ON (3) a FROM t ORDER BY a | invalid DISTINCT ON position | 3
SELECT DISTINCT ON (b + 1) a FROM t ORDER BY b | DISTINCT ON expression | b + 1
SELECT DISTINCT ON (c) b FROM t GROUP BY b ORDER BY c | ungrouped column `c` in aggregate query | c
SELECT DISTINCT ON (u) a FROM t ORDER BY u, a | ORDER BY on an opaque column | u
SELECT DISTINCT ON (b) a FROM t ORDER BY b, note | text ordering without a confirmed [session].text_collation | note
## limits and subqueries
SELECT DISTINCT ON (b) a FROM t LIMIT 1 | LIMIT/OFFSET | 1
SELECT DISTINCT ON (b) a FROM t ORDER BY b FETCH FIRST 1 ROW ONLY | FETCH | 1
SELECT id FROM r WHERE id = (SELECT DISTINCT ON (b) a FROM t ORDER BY b)
  => scalar subquery could return more than one row | SELECT DISTINCT ON (b) a FROM t ORDER BY b
SELECT id FROM r WHERE id IN (SELECT DISTINCT ON (b) a FROM t)
  => DISTINCT ON in a predicate subquery | SELECT DISTINCT ON (b) a FROM t
SELECT id FROM r WHERE EXISTS (SELECT DISTINCT ON (b) a FROM t)
  => DISTINCT ON in a predicate subquery | SELECT DISTINCT ON (b) a FROM t
WITH d AS (SELECT DISTINCT ON (b) a FROM t ORDER BY b) SELECT id FROM r WHERE id IN (SELECT a FROM d)
  => subquery depending on LIMIT | SELECT a FROM d
WITH d AS NOT MATERIALIZED (SELECT DISTINCT ON (b) a FROM t ORDER BY b) SELECT a FROM d
  => NOT MATERIALIZED CTE depending on LIMIT | SELECT DISTINCT ON (b) a FROM t ORDER BY b
SELECT id, (SELECT DISTINCT ON (b) COUNT(*) FROM t WHERE t.a = r.id) AS n FROM r
  => GROUP BY or DISTINCT in a correlated scalar subquery | SELECT DISTINCT ON (b) COUNT(*) FROM t WHERE t.a = r.id
";

const RANK_USE_ERRORS: &str = "
## the number is never a value
SELECT a, row_number() OVER (PARTITION BY b ORDER BY a) AS rn FROM t | row_number() outside a top-level rank filter | row_number
RANKED SELECT a, rn FROM w WHERE rn = 1 | row_number() outside a top-level rank filter | rn
RANKED SELECT * FROM w WHERE rn = 1 | row_number() outside a top-level rank filter | *
RANKED SELECT w.* FROM w WHERE rn = 1 | row_number() outside a top-level rank filter | *
RANKED SELECT a + rn AS n FROM w WHERE rn <= 2 | row_number() outside a top-level rank filter | rn
RANKED SELECT COUNT(rn) AS n FROM w WHERE rn <= 2 | row_number() outside a top-level rank filter | rn
RANKED SELECT COUNT(*) AS n FROM w WHERE rn <= 2 GROUP BY rn | row_number() outside a top-level rank filter | rn
RANKED SELECT a FROM w WHERE rn = 1 ORDER BY rn | row_number() outside a top-level rank filter | rn
RANKED SELECT DISTINCT ON (rn) a FROM w WHERE rn <= 2 ORDER BY a | row_number() outside a top-level rank filter | rn
RANKED SELECT a FROM w WHERE rn = 1 AND EXISTS (SELECT 1 FROM r WHERE r.id = w.rn)
  => row_number() outside a top-level rank filter | w.rn
RANKED SELECT a FROM w WHERE rn = 1 AND EXISTS (SELECT 1 FROM r WHERE r.id = rn)
  => row_number() outside a top-level rank filter | rn
## one top-level filter sets the cutoff
RANKED SELECT a FROM w | row_number() column without a top-level rank filter | SELECT a FROM w
RANKED SELECT a FROM w WHERE rn = 1 OR a = 1
  => row_number() column without a top-level rank filter | SELECT a FROM w WHERE rn = 1 OR a = 1
RANKED SELECT a FROM w WHERE NOT rn = 1
  => row_number() column without a top-level rank filter | SELECT a FROM w WHERE NOT rn = 1
RANKED SELECT a FROM w WHERE rn BETWEEN 1 AND 2
  => row_number() column without a top-level rank filter | SELECT a FROM w WHERE rn BETWEEN 1 AND 2
RANKED SELECT a FROM w WHERE rn <= 2 AND rn = 1 | more than one row_number() filter | rn = 1
RANKED SELECT a FROM w WHERE rn = 2 | row_number() filter other than = 1, <= n or < n | rn = 2
RANKED SELECT a FROM w WHERE rn > 1 | row_number() filter other than = 1, <= n or < n | rn > 1
RANKED SELECT a FROM w WHERE rn <= a | row_number() filter other than = 1, <= n or < n | rn <= a
RANKED SELECT a FROM w WHERE rn = rn | row_number() filter other than = 1, <= n or < n | rn = rn
RANKED, f AS (SELECT a FROM w WHERE rn = 1), g AS (SELECT a FROM w WHERE rn <= 2) SELECT f.a FROM f JOIN g ON g.a = f.a
  => different row_number() cutoffs on one CTE | SELECT f.a FROM f JOIN g ON g.a = f.a
## the filter reads the numbered query alone
RANKED SELECT w.a FROM w JOIN r ON r.id = w.a WHERE rn = 1 | JOIN on a query with a row_number() column | r ON r.id = w.a
RANKED SELECT w.a FROM r JOIN w ON r.id = w.a AND rn = 1
  => JOIN on a query with a row_number() column | w ON r.id = w.a AND rn = 1
RANKED SELECT w.a FROM w RIGHT JOIN r ON r.id = w.a WHERE rn = 1
  => JOIN on a query with a row_number() column | r ON r.id = w.a
RANKED SELECT w.a FROM r FULL JOIN w ON r.id = w.a WHERE rn = 1
  => JOIN on a query with a row_number() column | w ON r.id = w.a
RANKED SELECT a FROM w NATURAL JOIN r WHERE rn = 1 | JOIN on a query with a row_number() column | r
RANKED SELECT a FROM w CROSS JOIN r WHERE rn = 1 | JOIN on a query with a row_number() column | r
RANKED SELECT a FROM w, r WHERE rn = 1 | comma-separated FROM with a row_number() column | r
RANKED SELECT a FROM r, w WHERE rn = 1 | comma-separated FROM with a row_number() column | w
RANKED SELECT id FROM r WHERE id IN (SELECT a FROM w WHERE rn = 1)
  => row_number() column in EXISTS or IN | SELECT a FROM w WHERE rn = 1
RANKED SELECT id, (SELECT COUNT(*) FROM w WHERE w.a = r.id AND rn = 1) AS n FROM r
  => row_number() column in a correlated scalar subquery | SELECT COUNT(*) FROM w WHERE w.a = r.id AND rn = 1
RANKED SELECT a, (SELECT COUNT(*) FROM r WHERE r.id = w.a AND r.k = rn) AS n FROM w WHERE rn = 1
  => row_number() outside a top-level rank filter | rn
";

const NUMBERING_ERRORS: &str = "
## the numbered SELECT returns its rows as they are
SELECT DISTINCT a, NUMBERED FROM t | row_number() with DISTINCT, ORDER BY or LIMIT in the same SELECT | row_number
SELECT a, NUMBERED FROM t ORDER BY a | row_number() with DISTINCT, ORDER BY or LIMIT in the same SELECT | row_number
SELECT a, NUMBERED, row_number() OVER (PARTITION BY c ORDER BY a) AS rc FROM t
  => more than one row_number() column | row_number() OVER (PARTITION BY c ORDER BY a) AS rc
## keys are input columns
SELECT a, row_number() OVER (PARTITION BY b + 1 ORDER BY a) AS rn FROM t | row_number() key other than a column | b + 1
SELECT a, row_number() OVER (PARTITION BY b ORDER BY 1) AS rn FROM t | row_number() key other than a column | 1
SELECT a, row_number() OVER (PARTITION BY b ORDER BY u) AS rn FROM t | ORDER BY on an opaque column | u
SELECT a, row_number() OVER (PARTITION BY b ORDER BY note) AS rn FROM t
  => text ordering without a confirmed [session].text_collation | note
SELECT b, row_number() OVER (PARTITION BY b ORDER BY a) AS rn FROM t GROUP BY b
  => ungrouped column `a` in aggregate query | a
## other windows
SELECT a, row_number() OVER (ORDER BY a) AS rn FROM t | row_number() without PARTITION BY | row_number
SELECT a, row_number() OVER (PARTITION BY b) AS rn FROM t | row_number() without ORDER BY | row_number
SELECT a, row_number() OVER w AS rn FROM t WINDOW w AS (PARTITION BY b ORDER BY a) | WINDOW | w
SELECT a, row_number() OVER (PARTITION BY b ORDER BY a ROWS UNBOUNDED PRECEDING) AS rn FROM t
  => row_number() with a window frame | row_number
SELECT a, row_number() OVER (PARTITION BY b ORDER BY a) FROM t | window function (OVER) | row_number
SELECT a, rank() OVER (PARTITION BY b ORDER BY a) AS rn FROM t | window function (OVER) | rank
SELECT a, SUM(a) OVER (PARTITION BY b) AS rn FROM t | window function (OVER) | SUM(a
";

const FROM_ITEM_ERRORS: &str = "
SELECT x.a FROM LATERAL (SELECT a, NUMBERED FROM t) x WHERE rn = 1 | LATERAL subquery | SELECT a, NUMBERED FROM t
WITH w (x) AS (SELECT a, NUMBERED FROM t) SELECT x FROM w WHERE rn = 1
  => column alias list on a query with a row_number() column | x
SELECT w.x FROM (SELECT a, NUMBERED FROM t) AS w (x) WHERE rn = 1
  => column alias list on a query with a row_number() column | x
SELECT id, (SELECT a, NUMBERED FROM t WHERE a = 1) AS n FROM r | row_number() outside a top-level rank filter | row_number
WITH w AS NOT MATERIALIZED (SELECT a, NUMBERED FROM t) SELECT a FROM w WHERE rn = 1
  => NOT MATERIALIZED CTE with a row_number() column | SELECT a, NUMBERED FROM t
";

fn numbered(table: &str) -> String {
    table.replace("NUMBERED", "row_number() OVER (PARTITION BY b ORDER BY a) AS rn")
}

#[test]
fn both_forms_lower_to_a_cutoff_per_group() {
    assert_plan_report(SCHEMA, DISTINCT_ON_PLANS);
    assert_plan_report(SCHEMA, &ranked(RANK_FILTER_PLANS));
}

#[test]
fn equivalent_spellings_choose_the_same_rows() {
    let plan = |sql: &str| lower_ok(SCHEMA, sql).plan.to_string();
    for [first, second] in rows(&join_wrapped_cells(&ranked(SAME_ROWS))) {
        assert_eq!(plan(first), plan(second), "`{first}` and `{second}`");
    }
}

#[test]
fn each_cutoff_keeps_its_own_choice_of_tied_rows() {
    let ids = |sql: &str| -> Vec<LimitId> {
        let limit = |node: &RelationalExpression| {
            let RelationalExpression::Limit { limit, .. } = node else { return None };
            Some(limit.id)
        };
        lower_ok(SCHEMA, sql).plan.nodes().into_iter().filter_map(limit).collect()
    };
    let [trailing, first] = ids("SELECT DISTINCT ON (b) a FROM t ORDER BY b LIMIT 2")[..] else {
        panic!("expected two cutoffs")
    };
    assert_ne!(trailing, first);
    let shared = "RANKED, f AS (SELECT a FROM w WHERE rn <= 2), g AS (SELECT a FROM w WHERE rn < 3) \
                  SELECT f.a FROM f JOIN g ON g.a = f.a";
    let [left, right] = ids(&ranked(shared))[..] else { panic!("expected two cutoffs") };
    assert_eq!(left, right);
}

#[test]
fn unsupported_forms_name_the_construct_and_its_span() {
    for table in [
        DISTINCT_ON_ERRORS,
        &ranked(RANK_USE_ERRORS),
        &numbered(NUMBERING_ERRORS),
        &numbered(FROM_ITEM_ERRORS),
    ] {
        assert_unsupported_rows(SCHEMA, &join_wrapped_cells(table));
    }
}

#[test]
fn group_keys_and_window_keys_resolve_like_postgresql_names() {
    let nested = "WITH w AS (SELECT a AS x, row_number() OVER (PARTITION BY b ORDER BY x) AS rn FROM t) \
                  SELECT x FROM w WHERE rn = 1";
    let repeated = "SELECT a, b AS rn, row_number() OVER (PARTITION BY b ORDER BY a) AS rn FROM t";
    let unknown =
        |name: &str| IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new(name)));
    let duplicate = IrError::DuplicateColumnName(ColumnName::new("rn"));
    for (sql, expected, spanned) in [
        ("SELECT DISTINCT ON (nope) a FROM t ORDER BY a", unknown("nope"), "nope"),
        (nested, unknown("x"), "x"),
        (repeated, duplicate, "row_number"),
    ] {
        let error = lower_err(SCHEMA, sql);
        assert_eq!(ir_source(&error), &expected, "{sql}");
        assert_eq!(span_text(sql, &error), spanned, "{sql}");
    }
}

#[test]
fn only_keys_that_choose_rows_need_a_text_collation() {
    let collated = format!("{SCHEMA}\n[session]\ntext_collation = \"builtin_c_utf8\"");
    let number = |partition: &str, order: &str| {
        format!(
            "WITH w AS (SELECT a, row_number() OVER (PARTITION BY {partition} ORDER BY {order}) AS rn \
             FROM t) SELECT a FROM w WHERE rn = 1"
        )
    };
    for (sql, chooses_by_text) in [
        ("SELECT DISTINCT ON (note) a FROM t ORDER BY note, a".to_owned(), false),
        ("SELECT DISTINCT ON (b) a FROM t ORDER BY b, note".to_owned(), true),
        ("SELECT DISTINCT ON (note) a FROM t ORDER BY note, a LIMIT 1".to_owned(), true),
        (number("note", "a"), false),
        (number("b", "note"), true),
    ] {
        lower_ok(&collated, &sql);
        assert_eq!(lower(SCHEMA, &sql).is_err(), chooses_by_text, "{sql}");
    }
}

#[test]
fn a_cutoff_per_group_needs_room_for_one_more_row_in_a_group() {
    let schema = parse_schema(SCHEMA);
    let ranked = |filter| ranked(&format!("RANKED SELECT a FROM w WHERE {filter}"));
    for (query, count, required) in [
        ("SELECT DISTINCT ON (b) a FROM t ORDER BY b, a".to_owned(), 1, 2),
        (ranked("rn = 1"), 1, 2),
        (ranked("rn <= 3"), 3, 4),
        (ranked("rn < 3"), 2, 3),
    ] {
        let sql = format!("-- @law deterministic()\n{query}");
        let check = |bound| prepare_query(&sql, &schema, VerificationBound::new(bound));
        let error = check(required - 1).unwrap_err();
        let message = error.to_string();
        for detail in [&format!("a cutoff of {count} per group"), &format!("--bound {required}")] {
            assert!(message.contains(detail), "{sql}: {message}");
        }
        assert_eq!(check(required).unwrap().spec.max_bound.get(), required, "{sql}");
    }
    let none = format!("-- @law deterministic()\n{}", ranked("rn < 1"));
    prepare_query(&none, &schema, Some(VerificationBound::MIN)).unwrap();
}
