use crate::common::{
    assert_error_rows, assert_outcomes, assert_plan_report, assert_unsupported_rows, lower_ok, rows,
};

const SCHEMA: &str = "
a(x int not null, y int, a_only text not null)
b(x int, b_only int not null)
c(x int not null, c_only bool not null)
d(d_only int not null)
t(x text not null)
k1(k opaque not null)
k2(k opaque not null)
n1(m numeric(10,2))
n2(m numeric(10,2))
n3(m numeric(12,4))
";

const PLANS: &str = "
## on_makes_both_sides_nullable_and_keeps_the_written_order
SELECT * FROM d FULL OUTER JOIN c ON d_only = x
  Project [public.d.d_only AS d_only, public.c.x AS x, public.c.c_only AS c_only]
    Join [FULL ON d_only = x]
      Scan public.d
      Scan public.c
  columns: d_only int, x int, c_only bool
## using_merges_the_key_with_coalesce_once_and_keeps_both_inputs
SELECT * FROM a FULL JOIN c USING (x)
  Project [x AS x, public.a.y AS y, public.a.a_only AS a_only, public.c.c_only AS c_only]
    Project [COALESCE(public.a.x, public.c.x) AS x, public.a.x AS public.a.x, public.a.y AS public.a.y, public.a.a_only AS public.a.a_only, public.c.x AS public.c.x, public.c.c_only AS public.c.c_only]
      Join [FULL ON public.a.x = public.c.x]
        Scan public.a
        Scan public.c
  columns: x int, y int, a_only text, c_only bool
SELECT j.*, a.x AS ax, c.x AS cx FROM a FULL JOIN c USING (x) AS j WHERE j.x > 0 ORDER BY x
  Project [x AS x, public.a.x AS ax, public.c.x AS cx]
    Project [COALESCE(public.a.x, public.c.x) AS x, public.a.x AS public.a.x, public.a.y AS public.a.y, public.a.a_only AS public.a.a_only, public.c.x AS public.c.x, public.c.c_only AS public.c.c_only]
      Filter [(COALESCE(public.a.x, public.c.x)) > 0]
        Join [FULL ON public.a.x = public.c.x]
          Scan public.a
          Scan public.c
  columns: x int, ax int, cx int
## grouping_and_aggregates_read_the_projected_key_above_where
SELECT x, COUNT(*) AS n, COUNT(c.x) AS cn FROM a FULL JOIN c USING (x) WHERE a.y > 0 GROUP BY x
  Project [x AS x, n AS n, cn AS cn]
    Aggregate [group_by: x; aggs: COUNT(*) AS n, COUNT(public.c.x) AS cn]
      Project [COALESCE(public.a.x, public.c.x) AS x, public.a.x AS public.a.x, public.a.y AS public.a.y, public.a.a_only AS public.a.a_only, public.c.x AS public.c.x, public.c.c_only AS public.c.c_only]
        Filter [a.y > 0]
          Join [FULL ON public.a.x = public.c.x]
            Scan public.a
            Scan public.c
  columns: x int, n int not null, cn int not null
SELECT COUNT(x) AS n FROM c FULL JOIN b USING (x)
  Project [n AS n]
    Aggregate [aggs: COUNT(x) AS n]
      Project [COALESCE(public.c.x, public.b.x) AS x, public.c.x AS public.c.x, public.c.c_only AS public.c.c_only, public.b.x AS public.b.x, public.b.b_only AS public.b.b_only]
        Join [FULL ON public.c.x = public.b.x]
          Scan public.c
          Scan public.b
  columns: n int not null
## later_joins_compare_the_merged_key
SELECT x FROM b FULL JOIN c USING (x) FULL JOIN c c2 USING (x)
  Project [x AS x]
    Project [COALESCE(COALESCE(public.b.x, public.c.x), c2.x) AS x, public.b.x AS public.b.x, public.b.b_only AS public.b.b_only, public.c.x AS public.c.x, public.c.c_only AS public.c.c_only, c2.x AS c2.x, c2.c_only AS c2.c_only]
      Join [FULL ON (COALESCE(public.b.x, public.c.x)) = c2.x]
        Join [FULL ON public.b.x = public.c.x]
          Scan public.b
          Scan public.c
        Scan public.c AS c2
  columns: x int
SELECT x, b.x AS bx FROM b FULL JOIN c USING (x) RIGHT JOIN a USING (x)
  Project [public.a.x AS x, b.x AS bx]
    Join [LEFT ON (COALESCE(public.b.x, public.c.x)) = public.a.x]
      Scan public.a
      Join [FULL ON public.b.x = public.c.x]
        Scan public.b
        Scan public.c
  columns: x int not null, bx int
SELECT x FROM d, (b FULL JOIN c USING (x)) WHERE x = d_only
  Project [x AS x]
    Project [COALESCE(public.b.x, public.c.x) AS x, public.d.d_only AS public.d.d_only, public.b.x AS public.b.x, public.b.b_only AS public.b.b_only, public.c.x AS public.c.x, public.c.c_only AS public.c.c_only]
      Filter [(COALESCE(public.b.x, public.c.x)) = d_only]
        Join [INNER ON TRUE]
          Scan public.d
          Join [FULL ON public.b.x = public.c.x]
            Scan public.b
            Scan public.c
  columns: x int
## subqueries_and_ctes_read_the_merged_key
SELECT a_only FROM a WHERE x IN (SELECT x FROM b FULL JOIN c USING (x))
  Project [a_only AS a_only]
    Join [SEMI ON public.a.x = (COALESCE(__sqlws_inner.c0, __sqlws_inner.c2))]
      Scan public.a
      Rename AS __sqlws_inner
        Project [public.b.x AS c0, public.b.b_only AS c1, public.c.x AS c2, public.c.c_only AS c3]
          Join [FULL ON public.b.x = public.c.x]
            Scan public.b
            Scan public.c
  columns: a_only text not null
WITH r AS (SELECT x FROM b FULL JOIN c USING (x)) SELECT x FROM r WHERE x = 1
  Project [x AS x]
    Filter [x = 1]
      Rename AS r
        Project [x AS x]
          Project [COALESCE(public.b.x, public.c.x) AS x, public.b.x AS public.b.x, public.b.b_only AS public.b.b_only, public.c.x AS public.c.x, public.c.c_only AS public.c.c_only]
            Join [FULL ON public.b.x = public.c.x]
              Scan public.b
              Scan public.c
  columns: x int
";

#[test]
fn full_joins_keep_both_sides_and_compute_one_merged_key() {
    assert_plan_report(SCHEMA, PLANS);
}

const EQUIVALENT_SPELLINGS: &str = "
SELECT * FROM a FULL OUTER JOIN c USING (x) | SELECT * FROM a FULL JOIN c USING (x)
SELECT * FROM a NATURAL FULL JOIN c | SELECT * FROM a FULL JOIN c USING (x)
SELECT * FROM a NATURAL FULL JOIN d | SELECT * FROM a FULL JOIN d ON TRUE
SELECT x, COUNT(*) AS n FROM a FULL JOIN c USING (x) AS j GROUP BY j.x | SELECT x, COUNT(*) AS n FROM a FULL JOIN c USING (x) GROUP BY x
SELECT DISTINCT x FROM a FULL JOIN c USING (x) AS j ORDER BY j.x | SELECT DISTINCT x FROM a FULL JOIN c USING (x)
SELECT a.y FROM a FULL JOIN c ON a.x IN (c.x) | SELECT a.y FROM a FULL JOIN c ON a.x = c.x
";

#[test]
fn equivalent_full_joins_lower_identically() {
    for [variant, canonical] in rows(EQUIVALENT_SPELLINGS) {
        assert_eq!(lower_ok(SCHEMA, variant), lower_ok(SCHEMA, canonical), "`{variant}`");
    }
}

const OUTCOMES: &str = "
## merged keys are neither input column
SELECT x, a.x AS ax, c.x AS cx FROM a FULL JOIN c USING (x) | x int, ax int, cx int
SELECT a.x, COUNT(*) AS n FROM a FULL JOIN c USING (x) GROUP BY x | unsupported
SELECT c.x, COUNT(*) AS n FROM a FULL JOIN c USING (x) GROUP BY x | unsupported
SELECT x, COUNT(*) AS n FROM a FULL JOIN c USING (x) GROUP BY a.x | unsupported
SELECT a.x, COUNT(*) AS n FROM a FULL JOIN c USING (x) GROUP BY a.x | x int, n int not null
SELECT DISTINCT x FROM a FULL JOIN c USING (x) ORDER BY a.x | unsupported
SELECT DISTINCT x, a.x AS ax FROM a FULL JOIN c USING (x) ORDER BY a.x, x | x int, ax int
SELECT x + 1 AS up, COUNT(*) AS n FROM a FULL JOIN c USING (x) GROUP BY x | up int, n int not null
SELECT x FROM a FULL JOIN c USING (x) ORDER BY x LIMIT 2 | x int
SELECT \"public.a.x\" FROM a FULL JOIN c USING (x) | unknown column
SELECT x FROM a FULL JOIN c ON a.x = c.x | ambiguous column
## merged keys keep the input type
SELECT k FROM k1 FULL JOIN k2 USING (k) WHERE k IS NOT NULL | k opaque
SELECT k, COUNT(*) AS n FROM k1 FULL JOIN k2 USING (k) GROUP BY k | k opaque, n int not null
SELECT k FROM k1 FULL JOIN k2 USING (k) ORDER BY k | unsupported
SELECT AVG(m) AS mean FROM n1 FULL JOIN n2 USING (m) | mean numeric
SELECT AVG(m) AS mean FROM n1 FULL JOIN n3 USING (m) | rejected
SELECT SUM(m) AS total FROM n1 FULL JOIN n3 USING (m) | total numeric
## conditions PostgreSQL can hash or merge
SELECT a.y FROM a FULL JOIN c ON a.x = c.x AND a.y > 1 | y int
SELECT a.y FROM a FULL JOIN c ON a.x + 1 = c.x | y int
SELECT a.y FROM a FULL JOIN c ON c.x = a.x | y int
SELECT a.y FROM a FULL JOIN c ON TRUE | y int
SELECT a.y FROM a FULL JOIN c ON 1 = 1 | y int
SELECT a.y FROM a FULL JOIN c ON NULL | y int
SELECT a.y FROM a FULL JOIN c ON a.z = c.x | unknown column
";

#[test]
fn merged_keys_and_conditions_follow_postgresql() {
    assert_outcomes(SCHEMA, OUTCOMES);
}

const UNSUPPORTED_CONDITIONS: &str = "
SELECT a.y FROM a FULL JOIN c ON a.x > c.x | FULL JOIN condition without an equality between its two sides | a.x > c.x
SELECT a.y FROM a FULL JOIN c ON a.x > 1 | FULL JOIN condition without an equality between its two sides | a.x > 1
SELECT a.y FROM a FULL JOIN c ON a.x = 1 AND c.x = 1 | FULL JOIN condition without an equality between its two sides | a.x = 1 AND c.x = 1
SELECT a.y FROM a FULL JOIN c ON a.x = a.y | FULL JOIN condition without an equality between its two sides | a.x = a.y
SELECT a.y FROM a FULL JOIN c ON a.x = c.x OR a.x = 1 | FULL JOIN condition without an equality between its two sides | a.x = c.x OR a.x = 1
SELECT a.y FROM a FULL JOIN c ON a.x + c.x = 2 | FULL JOIN condition without an equality between its two sides | a.x + c.x = 2
SELECT a.y FROM a JOIN d ON TRUE FULL JOIN c ON a.x = d_only | FULL JOIN condition without an equality between its two sides | a.x = d_only
SELECT a.y FROM a FULL JOIN c | JOIN without ON or USING clause | c
";

#[test]
fn full_join_conditions_need_an_equality_between_the_two_sides() {
    assert_unsupported_rows(SCHEMA, UNSUPPORTED_CONDITIONS);
}

const USING_ERRORS: &str = "
a FULL JOIN t USING (x) | x | type mismatch in equality comparison: expected INT, found TEXT
a NATURAL FULL JOIN t | t | type mismatch in equality comparison: expected INT, found TEXT
";

#[test]
fn merged_keys_need_equal_types() {
    assert_error_rows(SCHEMA, "SELECT a.y FROM ", USING_ERRORS, |_| true);
}
