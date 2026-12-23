use sqlws_frontend::FrontendError;
use sqlws_ir::NumericTypmod;

use crate::common::{
    assert_error_rows, assert_outcomes, assert_plan_report, lower_err, lower_ok, rows, span_text,
};

const SCHEMA: &str = r#"
axioms = [{ kind = "unique", table = "accounts", columns = ["id"] }]
[session]
time_zone = "+05:00"
events(id int not null, label text, flag bool, event_day date, local_ts timestamp, instant timestamptz)
ledger(id int not null, amount numeric(10,2), fee numeric, label text, flag bool)
accounts(id opaque not null, other_id opaque, label text)
"#;

#[test]
fn case_and_nullif_lower_to_the_first_true_branch() {
    assert_plan_report(
        SCHEMA,
        "
SELECT CASE WHEN id > 1 THEN 'bulk' WHEN flag THEN label ELSE 'single' END AS kind FROM events
  Project [CASE WHEN id > 1 THEN 'bulk' WHEN flag THEN label ELSE 'single' END AS kind]
    Scan public.events
  columns: kind text

SELECT CASE id WHEN 1 THEN 'one' WHEN NULL THEN 'none' END AS word FROM events
  Project [CASE WHEN id = 1 THEN 'one' WHEN id = NULL THEN 'none' ELSE NULL::TEXT END AS word]
    Scan public.events
  columns: word text

SELECT id FROM events WHERE CASE WHEN flag THEN CASE id WHEN 1 THEN NULL ELSE true END ELSE false END
  Project [id AS id]
    Filter [CASE WHEN flag THEN CASE WHEN id = 1 THEN NULL::BOOL ELSE TRUE END ELSE FALSE END]
      Scan public.events
  columns: id int not null

SELECT label, CASE WHEN COUNT(*) > 1 THEN SUM(id) ELSE 0 END AS total FROM ledger GROUP BY label
  Project [label AS label, CASE WHEN __agg_0 > 1 THEN __agg_1 ELSE 0 END AS total]
    Aggregate [group_by: label; aggs: COUNT(*) AS __agg_0, SUM(id) AS __agg_1]
      Scan public.ledger
  columns: label text, total int

SELECT NULLIF(label, '') AS name, COALESCE(NULLIF(id, 0), 1) AS n FROM events WHERE NULLIF(flag, false)
  Project [CASE WHEN label = '' THEN NULL ELSE label END AS name, COALESCE(CASE WHEN id = 0 THEN NULL ELSE id END, 1) AS n]
    Filter [CASE WHEN flag = FALSE THEN NULL ELSE flag END]
      Scan public.events
  columns: name text, n int not null

SELECT CASE WHEN flag THEN 1 ELSE 0 END AS k, SUM(NULLIF(id, 0)) AS s FROM ledger GROUP BY CASE WHEN flag THEN 1 ELSE 0 END
  Project [__expr_0 AS k, s AS s]
    Aggregate [group_by: __expr_0; aggs: SUM(__expr_1) AS s]
      Project [CASE WHEN public.ledger.flag THEN 1 ELSE 0 END AS __expr_0, CASE WHEN public.ledger.id = 0 THEN NULL ELSE public.ledger.id END AS __expr_1]
        Scan public.ledger
  columns: k int not null, s int
",
    );
}

#[test]
fn values_share_the_type_and_label_postgres_16_gives_them() {
    assert_outcomes(
        SCHEMA,
        "
## labels
SELECT CASE WHEN flag THEN 1 END FROM events | case int
SELECT (CASE WHEN flag THEN id ELSE 2 END) FROM events | case int not null
SELECT CASE WHEN flag THEN 1 ELSE id END FROM events | id int not null
SELECT CASE WHEN flag THEN label ELSE COALESCE(label, 'a') END FROM events | coalesce text
SELECT CASE WHEN flag THEN 'b' ELSE NULLIF(label, 'a') END FROM events | nullif text
SELECT CASE WHEN flag THEN 'b' ELSE CASE WHEN flag THEN 'a' ELSE label END END FROM events | label text
SELECT CASE WHEN flag THEN 'b' ELSE CASE WHEN flag THEN 'a' END END FROM events | case text
SELECT CASE WHEN COUNT(*) > 1 THEN 0 ELSE SUM(id) END FROM ledger | sum int
SELECT NULLIF(id, 0) FROM events | nullif int
## values
SELECT CASE WHEN flag THEN NULL ELSE NULL END AS x, CASE WHEN flag THEN NULL ELSE 'a' END AS y FROM events | x text, y text
SELECT CASE WHEN NULL THEN 1 ELSE 2 END AS x FROM events | x int not null
SELECT CASE WHEN flag THEN '2026-01-01' ELSE event_day END AS d FROM events | d date
SELECT CASE WHEN flag THEN flag ELSE id > 1 END AS b FROM events | b bool
SELECT CASE WHEN flag THEN id ELSE fee END AS n, CASE WHEN flag THEN -1 ELSE 2.5 END AS m FROM ledger | n numeric, m numeric not null
SELECT CASE WHEN flag THEN amount ELSE '2.5' END AS n FROM ledger | n numeric
SELECT NULLIF(id, 0.5) AS n, NULLIF(id, amount) AS m, NULLIF(amount, id) AS o FROM ledger | n numeric, m numeric, o numeric
SELECT NULLIF('a', 'b') AS n, NULLIF(NULL, NULL) AS m, NULLIF(NULL, label) AS o FROM events | n text, m text, o text
SELECT NULLIF(event_day, '2026-01-01') AS d FROM events | d date
SELECT NULLIF(COUNT(*), 0) AS n, NULLIF(SUM(id), 0) AS s FROM ledger | n int, s int
## simple_operands
SELECT CASE id WHEN 1.5 THEN 1 WHEN 2 THEN 2 END AS w FROM events | w int
SELECT CASE event_day WHEN '2026-01-01' THEN 1 ELSE 0 END AS w FROM events | w int not null
SELECT CASE NULL WHEN 'a' THEN 1 ELSE 0 END AS w FROM events | w int not null
SELECT CASE 'a' WHEN label THEN 1 ELSE 0 END AS w FROM events | w int not null
SELECT CASE id WHEN other_id THEN 1 END AS w FROM accounts | w int
## integer_widths
WITH t AS (SELECT CASE WHEN flag THEN id END AS n FROM ledger) SELECT SUM(n) AS s FROM t | s int
WITH t AS (SELECT CASE WHEN flag THEN id ELSE NULL::bigint END AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT CASE WHEN COUNT(*) > 0 THEN COUNT(*) ELSE 0 END AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT CASE WHEN flag THEN id ELSE amount END AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT NULLIF(id, 0) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s int
WITH t AS (SELECT NULLIF(id, 0.5) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT NULLIF(COUNT(*), 0) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT NULLIF(NULL::bigint, id) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
",
    );
}

#[test]
fn an_integer_beside_a_numeric_is_widened_without_changing_its_value() {
    let select = |expr: &str| lower_ok(SCHEMA, &format!("SELECT {expr} AS n FROM ledger"));
    for [expr, expected] in rows(
        "
CASE WHEN flag THEN id ELSE fee END | CASE WHEN flag THEN id + NUMERIC '0' ELSE fee END
CASE WHEN flag THEN 2 ELSE fee END | CASE WHEN flag THEN NUMERIC '2' ELSE fee END
NULLIF(id, fee) | CASE WHEN id = fee THEN NULL ELSE id + NUMERIC '0' END
",
    ) {
        let plan = select(expr).plan.to_string();
        assert!(plan.contains(&format!("Project [{expected} AS n]")), "{expr}: {plan}");
    }
}

#[test]
fn only_values_with_one_declared_modifier_keep_it() {
    let fixed = Some(NumericTypmod::new(10, 2).unwrap());
    for (expr, expected) in [
        ("CASE WHEN flag THEN amount ELSE amount END", fixed),
        ("CASE WHEN flag THEN amount ELSE NULL::numeric(10,2) END", fixed),
        ("CASE WHEN flag THEN amount END", None),
        ("CASE WHEN flag THEN amount ELSE NULL END", None),
        ("CASE WHEN flag THEN amount ELSE 0 END", None),
        ("CASE WHEN flag THEN amount ELSE fee END", None),
        ("NULLIF(amount, 0)", fixed),
        ("NULLIF(amount, fee)", fixed),
        ("NULLIF(fee, amount)", None),
    ] {
        let sql = format!("SELECT {expr} AS n FROM ledger");
        let output = lower_ok(SCHEMA, &sql).output_schema;
        assert_eq!(output.columns[0].ty.typmod, expected, "{sql}");
    }
}

#[test]
fn values_without_one_modeled_type_are_refused_where_they_appear() {
    assert_error_rows(
        SCHEMA,
        "SELECT ",
        "
CASE WHEN flag THEN label ELSE 1 END AS x FROM events | CASE WHEN flag THEN label ELSE 1 END | unsupported SQL construct: incompatible CASE types TEXT and INT
CASE WHEN flag THEN 1 ELSE 'a' END AS x FROM events | 'a' | unsupported SQL construct: CASE result requiring conversion to INT
CASE WHEN flag THEN event_day ELSE instant END AS x FROM events | event_day | unsupported SQL construct: CASE result requiring conversion to TIMESTAMPTZ
NULLIF('1', id) AS x FROM events | '1' | unsupported SQL construct: NULLIF argument requiring conversion to INT
CASE WHEN label = 'a' THEN id ELSE other_id END AS x FROM accounts | CASE WHEN label = 'a' THEN id ELSE other_id END | unsupported SQL construct: CASE on an opaque column
",
        |error| matches!(error, FrontendError::UnsupportedConstruct { .. }),
    );
    assert_error_rows(
        SCHEMA,
        "SELECT ",
        "
CASE WHEN id THEN 1 END AS x FROM events | id | type mismatch in CASE condition: expected BOOL, found INT
CASE WHEN flag THEN 1 WHEN label THEN 2 END AS x FROM events | label | type mismatch in CASE condition: expected BOOL, found TEXT
",
        |error| matches!(error, FrontendError::Ir { .. }),
    );
    for sql in [
        "SELECT CASE label WHEN 1 THEN 1 END AS x FROM events",
        "SELECT CASE NULL WHEN 1 THEN 1 END AS x FROM events",
        "SELECT CASE '1' WHEN id THEN 1 END AS x FROM events",
        "SELECT NULLIF(label, 1) AS x FROM events",
        "SELECT NULLIF(id) AS x FROM events",
        "SELECT NULLIF(id, 1, 2) AS x FROM events",
        "SELECT NULLIF(DISTINCT id, 1) AS x FROM events",
        "SELECT NULLIF(id, 1) FILTER (WHERE flag) AS x FROM events",
        "SELECT NULLIF(id, 1) OVER () AS x FROM events",
        "SELECT CASE WHEN flag THEN mystery(id) END AS x FROM events",
        "SELECT CASE WHEN missing THEN 1 END AS x FROM events",
        "SELECT id FROM events ORDER BY CASE WHEN flag THEN 1 ELSE 0 END",
    ] {
        let error = lower_err(SCHEMA, sql);
        span_text(sql, &error);
    }
    let opaque = lower_err(SCHEMA, "SELECT NULLIF(id, other_id) AS x FROM accounts").to_string();
    assert!(opaque.contains("NULLIF on an opaque column"), "{opaque}");
}

#[test]
fn a_grouped_case_reads_only_grouped_columns_and_aggregates() {
    let sql = "SELECT CASE WHEN COUNT(*) > 1 THEN id END AS x FROM ledger GROUP BY label";
    let error = lower_err(SCHEMA, sql);
    assert_eq!(span_text(sql, &error), "id");
    assert!(error.to_string().contains("unknown column `id`"), "{error}");
}
