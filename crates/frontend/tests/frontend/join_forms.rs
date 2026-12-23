use crate::common::{
    assert_outcome, assert_outcomes, assert_plan_report, assert_unsupported_rows,
    described_ir_error, ir_source, lower, lower_err, lower_ok, rows, span_text,
};

const SCHEMA: &str = "
a(x int not null, y int, a_only text not null)
b(y int not null, x int, b_only int not null)
c(x int not null, c_only bool not null)
d(d_only int not null)
billing.a(x int not null, paid int not null)
t(x text not null)
";

const PLANS: &str = "
## a_comma_binds_looser_than_join
SELECT a.a_only, b.b_only, c.c_only FROM a, b JOIN c ON b.x = c.x
  Project [a.a_only AS a_only, b.b_only AS b_only, c.c_only AS c_only]
    Join [INNER ON TRUE]
      Scan public.a
      Join [INNER ON b.x = c.x]
        Scan public.b
        Scan public.c
  columns: a_only text not null, b_only int not null, c_only bool not null
SELECT * FROM a a1 LEFT JOIN c USING (x), d
  Project [a1.x AS x, a1.y AS y, a1.a_only AS a_only, public.c.c_only AS c_only, public.d.d_only AS d_only]
    Join [INNER ON TRUE]
      Join [LEFT ON a1.x = public.c.x]
        Scan public.a AS a1
        Scan public.c
      Scan public.d
  columns: x int not null, y int, a_only text not null, c_only bool, d_only int not null
SELECT x, d_only FROM d, (a JOIN c USING (x)) WHERE x = d_only
  Project [public.a.x AS x, d_only AS d_only]
    Filter [public.a.x = d_only]
      Join [INNER ON TRUE]
        Scan public.d
        Join [INNER ON public.a.x = public.c.x]
          Scan public.a
          Scan public.c
  columns: x int not null, d_only int not null
## a_right_join_swaps_the_inputs_and_keeps_the_left_columns_first
SELECT * FROM d RIGHT JOIN c ON d.d_only = c.x
  Project [public.d.d_only AS d_only, public.c.x AS x, public.c.c_only AS c_only]
    Join [LEFT ON d.d_only = c.x]
      Scan public.c
      Scan public.d
  columns: d_only int, x int not null, c_only bool not null
SELECT c.*, d.* FROM d RIGHT JOIN c ON TRUE
  Project [public.c.x AS x, public.c.c_only AS c_only, public.d.d_only AS d_only]
    Join [LEFT ON TRUE]
      Scan public.c
      Scan public.d
  columns: x int not null, c_only bool not null, d_only int
SELECT * FROM a RIGHT JOIN c USING (x)
  Project [public.c.x AS x, public.a.y AS y, public.a.a_only AS a_only, public.c.c_only AS c_only]
    Join [LEFT ON public.a.x = public.c.x]
      Scan public.c
      Scan public.a
  columns: x int not null, y int, a_only text, c_only bool not null
SELECT j.*, a.x AS ax, c.x AS cx FROM a RIGHT JOIN c USING (x) AS j WHERE j.x > 0 ORDER BY x
  Project [public.c.x AS x, a.x AS ax, c.x AS cx]
    Filter [public.c.x > 0]
      Join [LEFT ON public.a.x = public.c.x]
        Scan public.c
        Scan public.a
  columns: x int not null, ax int, cx int not null
SELECT a_only, d_only, c_only FROM a JOIN d ON a.x = d.d_only RIGHT JOIN c ON a.x = c.x
  Project [a_only AS a_only, d_only AS d_only, c_only AS c_only]
    Join [LEFT ON a.x = c.x]
      Scan public.c
      Join [INNER ON a.x = d.d_only]
        Scan public.a
        Scan public.d
  columns: a_only text, d_only int, c_only bool not null
SELECT x FROM a RIGHT JOIN c USING (x) RIGHT JOIN c c2 USING (x)
  Project [c2.x AS x]
    Join [LEFT ON public.c.x = c2.x]
      Scan public.c AS c2
      Join [LEFT ON public.a.x = public.c.x]
        Scan public.c
        Scan public.a
  columns: x int not null
SELECT x, c.x AS cx, COUNT(a.x) AS n FROM a RIGHT JOIN c USING (x) GROUP BY x
  Project [public.c.x AS x, c.x AS cx, n AS n]
    Aggregate [group_by: public.c.x; aggs: COUNT(a.x) AS n]
      Join [LEFT ON public.a.x = public.c.x]
        Scan public.c
        Scan public.a
  columns: x int not null, cx int not null, n int not null
## a_natural_join_merges_shared_columns_in_left_order
SELECT * FROM b NATURAL JOIN a
  Project [public.b.y AS y, public.b.x AS x, public.b.b_only AS b_only, public.a.a_only AS a_only]
    Join [INNER ON (public.b.y = public.a.y) AND (public.b.x = public.a.x)]
      Scan public.b
      Scan public.a
  columns: y int not null, x int, b_only int not null, a_only text not null
SELECT * FROM b NATURAL RIGHT JOIN c
  Project [public.c.x AS x, public.b.y AS y, public.b.b_only AS b_only, public.c.c_only AS c_only]
    Join [LEFT ON public.b.x = public.c.x]
      Scan public.c
      Scan public.b
  columns: x int not null, y int, b_only int, c_only bool not null
WITH l AS (SELECT x, a_only FROM a) SELECT * FROM l NATURAL LEFT JOIN b
  Project [l.x AS x, l.a_only AS a_only, public.b.y AS y, public.b.b_only AS b_only]
    Join [LEFT ON l.x = public.b.x]
      Rename AS l
        Project [x AS x, a_only AS a_only]
          Scan public.a
      Scan public.b
  columns: x int not null, a_only text not null, y int, b_only int
";

#[test]
fn join_forms_keep_postgresql_scopes_and_column_order_in_existing_joins() {
    assert_plan_report(SCHEMA, PLANS);
}

const EQUIVALENT_SPELLINGS: &str = "
SELECT * FROM a CROSS JOIN d | SELECT * FROM a JOIN d ON TRUE
SELECT * FROM a, d | SELECT * FROM a JOIN d ON TRUE
SELECT a.x, c.x AS cx FROM a, c, d WHERE a.x = c.x | SELECT a.x, c.x AS cx FROM a CROSS JOIN c CROSS JOIN d WHERE a.x = c.x
SELECT * FROM a RIGHT JOIN d ON a.x = d_only | SELECT * FROM a RIGHT OUTER JOIN d ON a.x = d_only
SELECT * FROM a NATURAL JOIN b | SELECT * FROM a JOIN b USING (x, y)
SELECT * FROM a NATURAL INNER JOIN b | SELECT * FROM a JOIN b USING (x, y)
SELECT * FROM a NATURAL LEFT JOIN b | SELECT * FROM a LEFT JOIN b USING (x, y)
SELECT * FROM a NATURAL RIGHT JOIN b | SELECT * FROM a RIGHT JOIN b USING (x, y)
SELECT * FROM a NATURAL JOIN b NATURAL JOIN c | SELECT * FROM a JOIN b USING (x, y) JOIN c USING (x)
SELECT * FROM a NATURAL JOIN d | SELECT * FROM a CROSS JOIN d
SELECT * FROM a NATURAL LEFT JOIN d | SELECT * FROM a LEFT JOIN d ON TRUE
SELECT * FROM a NATURAL RIGHT JOIN d | SELECT * FROM a RIGHT JOIN d ON TRUE
SELECT a.x FROM a WHERE EXISTS (SELECT 1 FROM c, d WHERE c.x = a.x) | SELECT a.x FROM a WHERE EXISTS (SELECT 1 FROM c CROSS JOIN d WHERE c.x = a.x)
";

#[test]
fn equivalent_join_forms_lower_identically() {
    for [variant, canonical] in rows(EQUIVALENT_SPELLINGS) {
        assert_eq!(lower_ok(SCHEMA, variant), lower_ok(SCHEMA, canonical), "`{variant}`");
    }
}

const SCOPES: &str = "
SELECT public.a.x, billing.a.paid FROM public.a, billing.a | x int not null, paid int not null
SELECT x FROM a, d | x int not null
SELECT x FROM a, c | ambiguous column
SELECT x FROM a, b JOIN c USING (x) | ambiguous column
SELECT a.x FROM a, b JOIN c ON a.x = c.x | rejected
SELECT a.x FROM a, b JOIN c USING (a_only) | rejected
SELECT * FROM a, c | rejected
SELECT a.x, COUNT(*) AS n FROM a RIGHT JOIN c USING (x) GROUP BY x | unsupported
SELECT c.x, COUNT(*) AS n FROM a RIGHT JOIN c USING (x) GROUP BY c.x | x int not null, n int not null
SELECT d_only FROM d WHERE EXISTS (SELECT 1 FROM a, c WHERE a.x = d_only) | d_only int not null
WITH r AS (SELECT a_only FROM a, d) SELECT a_only FROM r | a_only text not null
";

#[test]
fn join_forms_expose_only_the_names_postgresql_exposes() {
    assert_outcomes(SCHEMA, SCOPES);
}

const DUPLICATE_SCOPES: &str = "
SELECT a.x FROM a, ^a | duplicate scope public.a
SELECT a.x FROM a, b JOIN ^a ON TRUE | duplicate scope public.a
SELECT a.x FROM a CROSS JOIN d ^a | duplicate scope a
SELECT a.x FROM a, b JOIN c USING (x) AS ^a | duplicate scope a
SELECT a.x FROM a JOIN c USING (x) AS j, d AS ^j | duplicate scope j
SELECT a.x FROM d, (a JOIN ^d ON TRUE) | duplicate scope public.d
";

#[test]
fn comma_items_cannot_reuse_a_scope_name() {
    for [marked, error] in rows(DUPLICATE_SCOPES) {
        let sql = marked.replacen('^', "", 1);
        let err = lower_err(SCHEMA, &sql);
        assert_eq!(ir_source(&err), &described_ir_error(error), "`{sql}`");
        assert_eq!(err.span().map(|span| span.offset), marked.find('^'), "`{sql}`");
    }
}

const NATURAL_ERRORS: &str = "
SELECT a_only FROM a JOIN c ON a.x = c.x NATURAL JOIN b | b | common column name `x` appears more than once in left table
SELECT a_only FROM a NATURAL JOIN t | t | type mismatch in equality comparison: expected INT, found TEXT
";

#[test]
fn natural_joins_report_the_same_errors_as_using() {
    for [sql, spanned, message] in rows(NATURAL_ERRORS) {
        let err = lower_err(SCHEMA, sql);
        assert_eq!(err.to_string(), message, "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

const UNSUPPORTED: &str = "
SELECT a.x FROM a RIGHT JOIN c | JOIN without ON or USING clause | c
SELECT a.x FROM a LEFT SEMI JOIN c ON a.x = c.x | unsupported JOIN type (only INNER, LEFT, RIGHT, FULL and CROSS joins are supported) | a.x = c.x
SELECT a.x FROM a CROSS JOIN (c JOIN d ON TRUE) | non-table FROM item | c JOIN d ON TRUE
SELECT a.x, COUNT(*) AS n FROM a RIGHT JOIN c USING (x) GROUP BY x | ungrouped column `x` in aggregate query | a.x
";

#[test]
fn joins_without_a_condition_and_foreign_join_types_stay_unsupported() {
    assert_unsupported_rows(SCHEMA, UNSUPPORTED);
}

#[test]
fn right_join_using_averages_the_right_numeric_scale() {
    let schema = "a(v numeric(10,2))\nb(v numeric)\nc(v numeric(10,2))";
    let average = |argument: &str, join: &str| {
        lower(schema, &format!("SELECT AVG({argument}) AS m FROM {join}")).map(|query| query.plan)
    };
    assert_eq!(
        average("v", "b RIGHT JOIN a USING (v)"),
        average("public.a.v", "b RIGHT JOIN a USING (v)")
    );
    assert!(average("v", "a RIGHT JOIN b USING (v)").is_err());
    assert!(average("v", "a RIGHT JOIN c USING (v)").is_ok());
}

#[test]
fn comma_items_hide_an_outer_column_named_like_a_system_column() {
    let query = |from: &str| {
        format!(
            "WITH q AS (SELECT x AS ctid FROM a) SELECT ctid FROM q
             WHERE EXISTS (SELECT 1 FROM {from} WHERE ctid IS NOT NULL)"
        )
    };
    for from in ["a, d", "a, (b JOIN c USING (x))", "(b JOIN c USING (x)), a"] {
        assert_outcome(SCHEMA, &query(from), "unknown column");
    }
    for from in ["a CROSS JOIN d", "(a CROSS JOIN d), (b JOIN c USING (x))"] {
        lower_ok(SCHEMA, &query(from));
    }
}
