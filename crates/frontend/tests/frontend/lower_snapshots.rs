use sqlws_frontend::{
    FrontendError, LoweredQuery, PreparedQuery, parse_sql_directives, prepare_query,
};
use sqlws_ir::{AggFunc, IrError, RelationalExpression, SqlType, TableName, VerificationBound};

use crate::common::{
    self, assert_error_rows, assert_ir_error_rows, assert_outcome, assert_outcomes,
    assert_plan_report, assert_unsupported_rows, ir_source, join_wrapped_cells, parse_schema, rows,
    span_slice, span_text,
};

const SAMPLE_SCHEMA_TOML: &str = r#"
max_bound = 3
axioms = [
  { kind = "unique", table = "orders", columns = ["order_id"] },
  { kind = "unique", table = "payments", columns = ["payment_id"] },
  { kind = "unique", table = "customers", columns = ["customer_id"] },
  { kind = "not_null", table = "orders", column = "amount" },
  { kind = "foreign_key", child_table = "payments", child_column = "order_id", parent_table = "orders", parent_column = "order_id" },
  { kind = "foreign_key", child_table = "orders", child_column = "customer_id", parent_table = "customers", parent_column = "customer_id" },
]
orders(order_id int not null, customer_id int, amount int not null, note text)
payments(payment_id int not null, order_id int not null, amount int not null)
customers(customer_id int not null, name text not null, active bool not null)
"#;

fn lower_ok(sql: &str) -> LoweredQuery {
    common::lower_ok(SAMPLE_SCHEMA_TOML, sql)
}

fn lower_err(sql: &str) -> FrontendError {
    common::lower_err(SAMPLE_SCHEMA_TOML, sql)
}

fn collated(schema: &str) -> String {
    format!("{schema}\n[session]\ntext_collation = \"builtin_c_utf8\"")
}

const SAMPLE_PLANS: &str = "
## select
SELECT order_id AS id, amount AS order_amount, note AS order_note FROM orders WHERE amount > 100 AND note IS NOT NULL
  Project [order_id AS id, amount AS order_amount, note AS order_note]
    Filter [(amount > 100) AND (note IS NOT NULL)]
      Scan public.orders
  columns: id int not null, order_amount int not null, order_note text
SELECT * FROM orders
  Project [public.orders.order_id AS order_id, public.orders.customer_id AS customer_id, public.orders.amount AS amount, public.orders.note AS note]
    Scan public.orders
  columns: order_id int not null, customer_id int, amount int not null, note text
SELECT o.*, p.amount AS payment_amount FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id
  Project [o.order_id AS order_id, o.customer_id AS customer_id, o.amount AS amount, o.note AS note, p.amount AS payment_amount]
    Join [LEFT ON o.order_id = p.order_id]
      Scan public.orders AS o
      Scan public.payments AS p
  columns: order_id int not null, customer_id int, amount int not null, note text, payment_amount int
SELECT o.order_id, o.amount, p.payment_id, p.amount AS paid_amount FROM orders AS o
LEFT JOIN payments AS p ON o.order_id = p.order_id AND p.amount > 0
  Project [o.order_id AS order_id, o.amount AS amount, p.payment_id AS payment_id, p.amount AS paid_amount]
    Join [LEFT ON (o.order_id = p.order_id) AND (p.amount > 0)]
      Scan public.orders AS o
      Scan public.payments AS p
  columns: order_id int not null, amount int not null, payment_id int, paid_amount int
SELECT c.name AS customer_name, o.order_id, o.amount, p.payment_id FROM orders o
INNER JOIN customers c ON o.customer_id = c.customer_id LEFT JOIN payments p ON o.order_id = p.order_id
  Project [c.name AS customer_name, o.order_id AS order_id, o.amount AS amount, p.payment_id AS payment_id]
    Join [LEFT ON o.order_id = p.order_id]
      Join [INNER ON o.customer_id = c.customer_id]
        Scan public.orders AS o
        Scan public.customers AS c
      Scan public.payments AS p
  columns: customer_name text not null, order_id int not null, amount int not null, payment_id int
SELECT o1.order_id AS primary_order_id, o2.order_id AS related_order_id, o2.amount AS related_amount FROM orders o1
LEFT JOIN orders o2 ON o1.customer_id = o2.customer_id AND o1.order_id <> o2.order_id
  Project [o1.order_id AS primary_order_id, o2.order_id AS related_order_id, o2.amount AS related_amount]
    Join [LEFT ON (o1.customer_id = o2.customer_id) AND (o1.order_id != o2.order_id)]
      Scan public.orders AS o1
      Scan public.orders AS o2
  columns: primary_order_id int not null, related_order_id int, related_amount int
SELECT order_id, amount FROM orders WHERE (note IS NULL OR (note IS NOT NULL AND NOT (amount <> 0))) AND (amount + 10 - 5) > -9223372036854775808
  Project [order_id AS order_id, amount AS amount]
    Filter [((note IS NULL) OR ((note IS NOT NULL) AND (NOT (amount != 0)))) AND (((amount + 10) - 5) > -9223372036854775808)]
      Scan public.orders
  columns: order_id int not null, amount int not null
SELECT o.order_id, SUM(p.amount) AS total, COUNT(*) AS cnt, COUNT(p.payment_id) AS non_null_cnt
FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id
  Project [o.order_id AS order_id, total AS total, cnt AS cnt, non_null_cnt AS non_null_cnt]
    Aggregate [group_by: o.order_id; aggs: SUM(p.amount) AS total, COUNT(*) AS cnt, COUNT(p.payment_id) AS non_null_cnt]
      Join [LEFT ON o.order_id = p.order_id]
        Scan public.orders AS o
        Scan public.payments AS p
  columns: order_id int not null, total int, cnt int not null, non_null_cnt int not null
SELECT SUM(amount) AS total, COUNT(*) AS cnt FROM orders
  Project [total AS total, cnt AS cnt]
    Aggregate [aggs: SUM(amount) AS total, COUNT(*) AS cnt]
      Scan public.orders
  columns: total int, cnt int not null
SELECT o.order_id, SUM(p.amount) + 1 AS adjusted FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id
  Project [o.order_id AS order_id, __agg_0 + 1 AS adjusted]
    Aggregate [group_by: o.order_id; aggs: SUM(p.amount) AS __agg_0]
      Join [LEFT ON o.order_id = p.order_id]
        Scan public.orders AS o
        Scan public.payments AS p
  columns: order_id int not null, adjusted int
SELECT DISTINCT o.customer_id, p.order_id FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id WHERE o.amount >= 50
  Distinct
    Project [o.customer_id AS customer_id, p.order_id AS order_id]
      Filter [o.amount >= 50]
        Join [LEFT ON o.order_id = p.order_id]
          Scan public.orders AS o
          Scan public.payments AS p
  columns: customer_id int, order_id int
SELECT o.order_id, -o.amount AS negated_amount, NULL AS empty_tag FROM orders o
INNER JOIN customers c ON o.customer_id = c.customer_id WHERE c.active AND c.name = 'vip'
  Project [o.order_id AS order_id, -o.amount AS negated_amount, NULL AS empty_tag]
    Filter [c.active AND (c.name = 'vip')]
      Join [INNER ON o.customer_id = c.customer_id]
        Scan public.orders AS o
        Scan public.customers AS c
  columns: order_id int not null, negated_amount int not null, empty_tag text
SELECT (SUM(amount)) AS total FROM orders
  Project [total AS total]
    Aggregate [aggs: SUM(amount) AS total]
      Scan public.orders
  columns: total int
SELECT 1.5 AS ratio FROM orders
  Project [NUMERIC '1.5' AS ratio]
    Scan public.orders
  columns: ratio numeric not null
SELECT 1e5 AS sci FROM orders
  Project [NUMERIC '100000' AS sci]
    Scan public.orders
  columns: sci numeric not null
SELECT customer_id FROM orders GROUP BY customer_id
  Project [customer_id AS customer_id]
    Aggregate [group_by: customer_id]
      Scan public.orders
  columns: customer_id int
SELECT o.order_id AS oid, SUM(p.amount) AS order_id FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id
  Project [o.order_id AS oid, __agg_0 AS order_id]
    Aggregate [group_by: o.order_id; aggs: SUM(p.amount) AS __agg_0]
      Join [LEFT ON o.order_id = p.order_id]
        Scan public.orders AS o
        Scan public.payments AS p
  columns: oid int not null, order_id int
## with
WITH big AS (SELECT order_id, amount FROM orders WHERE amount > 100) SELECT order_id, amount FROM big WHERE amount < 500
  Project [order_id AS order_id, amount AS amount]
    Filter [amount < 500]
      Rename AS big
        Project [order_id AS order_id, amount AS amount]
          Filter [amount > 100]
            Scan public.orders
  columns: order_id int not null, amount int not null
WITH big AS (SELECT order_id, customer_id, amount FROM orders WHERE amount > 100),
big_known AS (SELECT order_id, customer_id FROM big WHERE customer_id IS NOT NULL) SELECT order_id, customer_id FROM big_known
  Project [order_id AS order_id, customer_id AS customer_id]
    Rename AS big_known
      Project [order_id AS order_id, customer_id AS customer_id]
        Filter [customer_id IS NOT NULL]
          Rename AS big
            Project [order_id AS order_id, customer_id AS customer_id, amount AS amount]
              Filter [amount > 100]
                Scan public.orders
  columns: order_id int not null, customer_id int
WITH open_orders AS (SELECT order_id, customer_id, note, NULL AS memo FROM orders)
SELECT c.name, oo.order_id, oo.note, oo.memo FROM customers c LEFT JOIN open_orders oo ON c.customer_id = oo.customer_id
  Project [c.name AS name, oo.order_id AS order_id, oo.note AS note, oo.memo AS memo]
    Join [LEFT ON c.customer_id = oo.customer_id]
      Scan public.customers AS c
      Rename AS oo
        Project [order_id AS order_id, customer_id AS customer_id, note AS note, NULL AS memo]
          Scan public.orders
  columns: name text not null, order_id int, note text, memo text
WITH big AS (SELECT order_id, customer_id FROM orders WHERE amount > 100)
SELECT a.order_id AS first_id, b.order_id AS second_id FROM big a INNER JOIN big b ON a.customer_id = b.customer_id AND a.order_id <> b.order_id
  Project [a.order_id AS first_id, b.order_id AS second_id]
    Join [INNER ON (a.customer_id = b.customer_id) AND (a.order_id != b.order_id)]
      Rename AS a
        Project [order_id AS order_id, customer_id AS customer_id]
          Filter [amount > 100]
            Scan public.orders
      Rename AS b
        Project [order_id AS order_id, customer_id AS customer_id]
          Filter [amount > 100]
            Scan public.orders
  columns: first_id int not null, second_id int not null
WITH totals AS (SELECT order_id, SUM(amount) AS total, COUNT(*) AS cnt FROM payments GROUP BY order_id)
SELECT o.order_id, t.total, t.cnt FROM orders o LEFT JOIN totals t ON o.order_id = t.order_id
  Project [o.order_id AS order_id, t.total AS total, t.cnt AS cnt]
    Join [LEFT ON o.order_id = t.order_id]
      Scan public.orders AS o
      Rename AS t
        Project [order_id AS order_id, total AS total, cnt AS cnt]
          Aggregate [group_by: order_id; aggs: SUM(amount) AS total, COUNT(*) AS cnt]
            Scan public.payments
  columns: order_id int not null, total int, cnt int
WITH buyers AS (SELECT DISTINCT customer_id FROM orders) SELECT c.name FROM customers c INNER JOIN buyers b ON c.customer_id = b.customer_id
  Project [c.name AS name]
    Join [INNER ON c.customer_id = b.customer_id]
      Scan public.customers AS c
      Rename AS b
        Distinct
          Project [customer_id AS customer_id]
            Scan public.orders
  columns: name text not null
WITH paid AS (SELECT order_id, amount AS paid_amount FROM payments) SELECT * FROM paid
  Project [paid.order_id AS order_id, paid.paid_amount AS paid_amount]
    Rename AS paid
      Project [order_id AS order_id, amount AS paid_amount]
        Scan public.payments
  columns: order_id int not null, paid_amount int not null
WITH paid AS (SELECT order_id, amount AS paid_amount FROM payments) SELECT o.note, p.* FROM orders o LEFT JOIN paid p ON o.order_id = p.order_id
  Project [o.note AS note, p.order_id AS order_id, p.paid_amount AS paid_amount]
    Join [LEFT ON o.order_id = p.order_id]
      Scan public.orders AS o
      Rename AS p
        Project [order_id AS order_id, amount AS paid_amount]
          Scan public.payments
  columns: note text, order_id int, paid_amount int
WITH orders AS (SELECT payment_id, amount FROM payments) SELECT * FROM orders
  Project [orders.payment_id AS payment_id, orders.amount AS amount]
    Rename AS orders
      Project [payment_id AS payment_id, amount AS amount]
        Scan public.payments
  columns: payment_id int not null, amount int not null
WITH orders AS (SELECT order_id FROM orders WHERE amount > 0) SELECT order_id FROM orders
  Project [order_id AS order_id]
    Rename AS orders
      Project [order_id AS order_id]
        Filter [amount > 0]
          Scan public.orders
  columns: order_id int not null
WITH big AS (SELECT order_id FROM orders WHERE amount > 100),
summary AS (WITH big_paid AS (SELECT b.order_id, p.payment_id FROM big b INNER JOIN payments p ON b.order_id = p.order_id)
SELECT order_id, COUNT(payment_id) AS paid_cnt FROM big_paid GROUP BY order_id) SELECT order_id, paid_cnt FROM summary
  Project [order_id AS order_id, paid_cnt AS paid_cnt]
    Rename AS summary
      Project [order_id AS order_id, paid_cnt AS paid_cnt]
        Aggregate [group_by: order_id; aggs: COUNT(payment_id) AS paid_cnt]
          Rename AS big_paid
            Project [b.order_id AS order_id, p.payment_id AS payment_id]
              Join [INNER ON b.order_id = p.order_id]
                Rename AS b
                  Project [order_id AS order_id]
                    Filter [amount > 100]
                      Scan public.orders
                Scan public.payments AS p
  columns: order_id int not null, paid_cnt int not null
WITH r AS (SELECT order_id FROM orders), s AS (WITH r AS (SELECT payment_id FROM payments) SELECT payment_id FROM r) SELECT payment_id FROM s
  Project [payment_id AS payment_id]
    Rename AS s
      Project [payment_id AS payment_id]
        Rename AS r
          Project [payment_id AS payment_id]
            Scan public.payments
  columns: payment_id int not null
## hidden sort keys sit below the projection, DISTINCT sort keys above it
SELECT customer_id FROM orders GROUP BY customer_id ORDER BY SUM(amount)
  Project [customer_id AS customer_id]
    Aggregate [group_by: customer_id; aggs: SUM(amount) AS __agg_0]
      Scan public.orders
  columns: customer_id int
SELECT amount FROM orders ORDER BY order_id DESC LIMIT 1
  Project [amount AS amount]
    Limit 1 [order_id DESC NULLS FIRST]
      Scan public.orders
  columns: amount int not null
SELECT DISTINCT amount AS a FROM orders ORDER BY orders.amount LIMIT 2
  Limit 2 [a ASC NULLS LAST]
    Distinct
      Project [amount AS a]
        Scan public.orders
  columns: a int not null
## scalar subqueries join the rows that read them
SELECT c.customer_id, (SELECT COUNT(*) FROM orders) AS n, (SELECT amount FROM payments ORDER BY amount LIMIT 1) AS low FROM customers c
  Project [c.customer_id AS customer_id, __sqlws_scalar_0.count AS n, __sqlws_scalar_1.amount AS low]
    Join [LEFT ON TRUE]
      Join [INNER ON TRUE]
        Scan public.customers AS c
        Rename AS __sqlws_scalar_0
          Project [count AS count]
            Aggregate [aggs: COUNT(*) AS count]
              Scan public.orders
      Rename AS __sqlws_scalar_1
        Project [amount AS amount]
          Limit 1 [amount ASC NULLS LAST]
            Scan public.payments
  columns: customer_id int not null, n int not null, low int
SELECT order_id FROM orders WHERE amount + 1 = (SELECT MAX(amount) FROM payments) OR amount < (SELECT MIN(amount) FROM payments)
  Project [public.orders.order_id AS order_id]
    Filter [((public.orders.amount + 1) = __sqlws_scalar_0.max) OR (public.orders.amount < __sqlws_scalar_1.min)]
      Join [INNER ON TRUE]
        Join [INNER ON TRUE]
          Scan public.orders
          Rename AS __sqlws_scalar_0
            Project [max AS max]
              Aggregate [aggs: MAX(amount) AS max]
                Scan public.payments
        Rename AS __sqlws_scalar_1
          Project [min AS min]
            Aggregate [aggs: MIN(amount) AS min]
              Scan public.payments
  columns: order_id int not null
SELECT o.order_id, (SELECT COUNT(*) + SUM(p.amount) FROM payments p WHERE p.order_id = o.order_id AND p.amount > 0) AS n FROM orders o WHERE o.amount > 0
  Project [o.order_id AS order_id, (COALESCE(__sqlws_scalar_0.__agg_0, 0)) + __sqlws_scalar_0.__agg_1 AS n]
    Filter [o.amount > 0]
      Join [LEFT ON __sqlws_scalar_0.k0 = o.order_id]
        Scan public.orders AS o
        Rename AS __sqlws_scalar_0
          Project [p.order_id AS k0, __agg_0 AS __agg_0, __agg_1 AS __agg_1]
            Aggregate [group_by: p.order_id; aggs: COUNT(*) AS __agg_0, SUM(p.amount) AS __agg_1]
              Filter [p.amount > 0]
                Scan public.payments AS p
  columns: order_id int not null, n int
SELECT customer_id, COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid FROM orders WHERE amount > 0 GROUP BY customer_id
  Project [public.orders.customer_id AS customer_id, n AS n, __sqlws_scalar_0.count AS paid]
    Aggregate [group_by: public.orders.customer_id, __sqlws_scalar_0.count; aggs: COUNT(*) AS n]
      Filter [public.orders.amount > 0]
        Join [INNER ON TRUE]
          Scan public.orders
          Rename AS __sqlws_scalar_0
            Project [count AS count]
              Aggregate [aggs: COUNT(*) AS count]
                Scan public.payments
  columns: customer_id int, n int not null, paid int not null
SELECT o.customer_id, (SELECT MAX(c.customer_id) FROM customers c WHERE c.customer_id = o.customer_id) AS c, COUNT(*) AS n FROM orders o GROUP BY o.customer_id
  Project [o.customer_id AS customer_id, __sqlws_scalar_0.__agg_0 AS c, n AS n]
    Aggregate [group_by: o.customer_id, __sqlws_scalar_0.__agg_0; aggs: COUNT(*) AS n]
      Join [LEFT ON __sqlws_scalar_0.k0 = o.customer_id]
        Scan public.orders AS o
        Rename AS __sqlws_scalar_0
          Project [c.customer_id AS k0, __agg_0 AS __agg_0]
            Aggregate [group_by: c.customer_id; aggs: MAX(c.customer_id) AS __agg_0]
              Scan public.customers AS c
  columns: customer_id int, c int, n int not null
SELECT COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid FROM orders
  Project [n AS n, __sqlws_scalar_0.count AS paid]
    Join [INNER ON TRUE]
      Aggregate [aggs: COUNT(*) AS n]
        Scan public.orders
      Rename AS __sqlws_scalar_0
        Project [count AS count]
          Aggregate [aggs: COUNT(*) AS count]
            Scan public.payments
  columns: n int not null, paid int not null
SELECT 1 AS one WHERE FALSE
  Project [1 AS one]
    Filter [FALSE]
      Aggregate [aggs: COUNT(*) AS __sqlws_row]
        Scan public.customers
  columns: one int not null
SELECT (SELECT COUNT(*) FROM orders) - (SELECT COUNT(*) FROM payments) AS gap
  Project [__sqlws_scalar_0.count - __sqlws_scalar_1.count AS gap]
    Join [INNER ON TRUE]
      Rename AS __sqlws_scalar_0
        Project [count AS count]
          Aggregate [aggs: COUNT(*) AS count]
            Scan public.orders
      Rename AS __sqlws_scalar_1
        Project [count AS count]
          Aggregate [aggs: COUNT(*) AS count]
            Scan public.payments
  columns: gap int not null
SELECT (SELECT amount FROM payments ORDER BY amount LIMIT 1) AS low
  Project [__sqlws_scalar_0.amount AS low]
    Join [LEFT ON TRUE]
      Aggregate [aggs: COUNT(*) AS __sqlws_row]
        Scan public.payments
      Rename AS __sqlws_scalar_0
        Project [amount AS amount]
          Limit 1 [amount ASC NULLS LAST]
            Scan public.payments
  columns: low int
SELECT __sqlws_scalar_0.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = __sqlws_scalar_0.order_id) AS n FROM orders __sqlws_scalar_0
  Project [__sqlws_scalar_0.order_id AS order_id, COALESCE(__sqlws_scalar_0_.__agg_0, 0) AS n]
    Join [LEFT ON __sqlws_scalar_0_.k0 = __sqlws_scalar_0.order_id]
      Scan public.orders AS __sqlws_scalar_0
      Rename AS __sqlws_scalar_0_
        Project [p.order_id AS k0, __agg_0 AS __agg_0]
          Aggregate [group_by: p.order_id; aggs: COUNT(*) AS __agg_0]
            Scan public.payments AS p
  columns: order_id int not null, n int not null
";

const LAWS_ON_A_JOIN: &str = "-- @bound 4\n\
    -- @law unique(order_id)\n\
    -- @law not_null(order_id)\n\
    -- @law preserves_sum(orders.amount -> total_amount)\n\
    SELECT o.order_id, o.amount AS total_amount, COUNT(p.payment_id) AS payment_count\n\
    FROM orders o\n\
    LEFT JOIN payments p ON o.order_id = p.order_id\n\
    GROUP BY o.order_id, o.amount";

const LAWS_ON_A_JOIN_PLAN: &str = "
  Project [o.order_id AS order_id, o.amount AS total_amount, payment_count AS payment_count]
    Aggregate [group_by: o.order_id, o.amount; aggs: COUNT(p.payment_id) AS payment_count]
      Join [LEFT ON o.order_id = p.order_id]
        Scan public.orders AS o
        Scan public.payments AS p
  columns: order_id int not null, total_amount int not null, payment_count int not null
";

const LAWS_ON_A_CTE: &str = "-- @law unique(order_id)\n\
    -- @law not_null(order_id)\n\
    -- @law preserves_sum(payments.amount -> total)\n\
    WITH totals AS (SELECT order_id, SUM(amount) AS total FROM payments GROUP BY order_id)\n\
    SELECT t.order_id, t.total FROM totals t";

const LAWS_ON_A_CTE_PLAN: &str = "
  Project [t.order_id AS order_id, t.total AS total]
    Rename AS t
      Project [order_id AS order_id, total AS total]
        Aggregate [group_by: order_id; aggs: SUM(amount) AS total]
          Scan public.payments
  columns: order_id int not null, total int
";

#[test]
fn queries_lower_to_their_plans_and_output_columns() {
    assert_plan_report(SAMPLE_SCHEMA_TOML, SAMPLE_PLANS);
    assert_plan_report(SAMPLE_SCHEMA_TOML, &format!("{LAWS_ON_A_JOIN}{LAWS_ON_A_JOIN_PLAN}"));
    assert_plan_report(SAMPLE_SCHEMA_TOML, &format!("{LAWS_ON_A_CTE}{LAWS_ON_A_CTE_PLAN}"));
}

fn prepare(sql: &str) -> PreparedQuery {
    let schema = parse_schema(SAMPLE_SCHEMA_TOML);
    let prepared = prepare_query(sql, &schema, None).expect("query should prepare");
    let lowered = lower_ok(sql);
    let lowering = (&prepared.plan, &prepared.output_schema);
    assert_eq!(lowering, (&lowered.plan, &lowered.output_schema), "`{sql}`");
    prepared
}

#[test]
fn preparation_follows_foreign_keys_from_children_to_parents() {
    let schema = parse_schema(SAMPLE_SCHEMA_TOML);
    let prepared = prepare(
        "-- @law not_null(order_id)\n\
         WITH recent AS (SELECT order_id FROM orders WHERE amount > 0)\n\
         SELECT DISTINCT order_id FROM recent",
    );
    let names: Vec<_> = prepared.spec.catalog.tables.keys().cloned().collect();
    assert_eq!(names, [TableName::public("customers"), TableName::public("orders")]);
    let labels: Vec<_> = prepared.spec.axioms.iter().map(|a| a.label.text.as_str()).collect();
    let orders_key = "unique(public.orders.order_id)";
    let customers_key = "unique(public.customers.customer_id)";
    let foreign_key = "foreign_key(public.orders.customer_id -> public.customers.customer_id)";
    assert_eq!(labels, [orders_key, customers_key, "not_null(public.orders.amount)", foreign_key]);
    let prepared = prepare("-- @law unique(payment_id)\nSELECT payment_id FROM payments");
    assert_eq!(prepared.spec.catalog, *schema.catalog());
    assert_eq!(prepared.spec.axioms, schema.axioms());
}

#[test]
fn totals_connect_both_sides_even_when_only_one_side_is_queried() {
    let keyed = ", by = [['order_id', 'order_id']]";
    let original = parse_schema(SAMPLE_SCHEMA_TOML);
    for (input, output, by) in [
        ("orders", "payments", ""),
        ("payments", "orders", ""),
        ("orders", "payments", keyed),
        ("payments", "orders", keyed),
    ] {
        let total = format!(
            "{{ kind = 'preserves_count', input_table = '{input}', output_table = '{output}'{by} }}"
        );
        let axioms = SAMPLE_SCHEMA_TOML.replacen("axioms = [", &format!("axioms = [{total},"), 1);
        let schema = parse_schema(&format!("{axioms}archive.orders(id int)"));
        assert_eq!(schema.axioms().len(), original.axioms().len() + 1);
        let sql = "-- @law unique(order_id)\nSELECT order_id FROM orders";
        let prepared = prepare_query(sql, &schema, None).unwrap();
        assert_eq!(prepared.spec.axioms, schema.axioms());
        assert_eq!(&prepared.spec.catalog, original.catalog());
        let sql = "-- @law unique(id)\nSELECT id FROM archive.orders";
        let prepared = prepare_query(sql, &schema, None).unwrap();
        assert_eq!(prepared.spec.catalog.tables.len(), 1);
        assert!(prepared.spec.axioms.is_empty());
    }
}

#[test]
fn prepare_query_reads_the_bound_and_laws_of_its_directives() {
    let directives = parse_sql_directives(LAWS_ON_A_JOIN).expect("directives should parse");
    assert_eq!(directives.bound_override.map(|(bound, _)| bound.get()), Some(4));
    assert_eq!(directives.laws.len(), 3);
    for law in &directives.laws {
        assert!(!span_slice(LAWS_ON_A_JOIN, law.span).is_empty(), "expected a law directive span");
    }
    let schema = parse_schema(SAMPLE_SCHEMA_TOML);
    let prepared = prepare(LAWS_ON_A_JOIN);
    assert_eq!(prepared.spec.max_bound.get(), 4);
    assert_eq!(&prepared.spec.catalog, schema.catalog());
    assert_eq!(prepared.spec.axioms.as_slice(), schema.axioms());
    let labels: Vec<_> = prepared.spec.laws.iter().map(|claim| claim.label.text.as_str()).collect();
    let sum = "preserves_sum(public.orders.amount -> total_amount)";
    assert_eq!(labels, ["unique(order_id)", "not_null(order_id)", sum]);
    let cli_bound = VerificationBound::new(6).expect("non-zero bound");
    let overridden = prepare_query(LAWS_ON_A_JOIN, &schema, Some(cli_bound)).unwrap();
    assert_eq!(overridden.spec.max_bound.get(), 6);
    assert_eq!(prepare(LAWS_ON_A_CTE).spec.laws.len(), 3);
}

#[test]
fn lowers_out_of_range_integer_literals_as_numeric_and_keeps_quoted_identifiers() {
    for value in ["1.5", "9223372036854775808", "-9223372036854775809"] {
        let sql = format!("SELECT order_id FROM orders WHERE amount > {value}");
        let expected = format!(
            "Project [order_id AS order_id]\n  Filter [amount > NUMERIC '{value}']\n    \
             Scan public.orders"
        );
        assert_eq!(lower_ok(&sql).plan.to_string(), expected, "`{sql}`");
    }
    let quoted = r#"SELECT "OrderId" FROM "Orders""#;
    assert_outcome("Orders(OrderId int not null)", quoted, "OrderId int not null");
}

const SHARED_ID_PLANS: &str = "
WITH r AS (SELECT id, customer_id FROM orders WHERE amount > 0)
SELECT r.id AS cte_id, o.id AS base_id, o.amount FROM r INNER JOIN orders o ON r.id = o.id
  Project [r.id AS cte_id, o.id AS base_id, o.amount AS amount]
    Join [INNER ON r.id = o.id]
      Rename AS r
        Project [id AS id, customer_id AS customer_id]
          Filter [amount > 0]
            Scan public.orders
      Scan public.orders AS o
  columns: cte_id int not null, base_id int not null, amount int not null
SELECT o.id AS order_id, c.id AS customer_id, COUNT(*) AS row_count, SUM(o.amount) AS total_amount FROM orders o
LEFT JOIN customers c ON o.customer_id = c.id GROUP BY o.id, c.id
  Project [o.id AS order_id, c.id AS customer_id, row_count AS row_count, total_amount AS total_amount]
    Aggregate [group_by: o.id, c.id; aggs: COUNT(*) AS row_count, SUM(o.amount) AS total_amount]
      Join [LEFT ON o.customer_id = c.id]
        Scan public.orders AS o
        Scan public.customers AS c
  columns: order_id int not null, customer_id int, row_count int not null, total_amount int
";

const AMBIGUOUS_CTE_COLUMN: &str = "
WITH r AS (SELECT id FROM orders) SELECT id FROM r INNER JOIN orders o ON r.id = o.id | ambiguous column id | id
";

#[test]
fn cte_and_base_table_sharing_a_column_name_need_qualified_references() {
    let schema =
        "orders(id int not null, customer_id int, amount int not null)\ncustomers(id int not null)";
    assert_plan_report(schema, SHARED_ID_PLANS);
    assert_ir_error_rows(schema, AMBIGUOUS_CTE_COLUMN);
}

const UNSUPPORTED_CONSTRUCTS: &str = "
WITH RECURSIVE r AS (SELECT order_id FROM orders) SELECT order_id FROM r | WITH RECURSIVE | WITH RECURSIVE r AS (SELECT order_id FROM orders)
SELECT order_id, SUM(amount) OVER () AS running_total FROM orders | window function (OVER) | SUM(amount
SELECT *, SUM(amount) OVER () AS running_total FROM orders | window function (OVER) | SUM(amount
SELECT SUM(amount) OVER () FROM orders | window function (OVER) | SUM(amount
SELECT order_id, LOWER(note) AS lower_note FROM orders | function `LOWER` (only COUNT, SUM, AVG, MIN and MAX are supported) | LOWER(note
SELECT order_id, LOWER(note) AS lower_note FROM orders GROUP BY order_id | function `LOWER` (only COUNT, SUM, AVG, MIN and MAX are supported) | LOWER(note
SELECT order_id FROM orders WHERE LOWER(note) = 'x' | function `LOWER` outside SELECT | LOWER(note
SELECT o.order_id FROM orders o LEFT JOIN payments p ON COUNT(*) > 0 | function `COUNT` outside SELECT | COUNT
SELECT 1L AS long_lit FROM orders | long integer literal suffix | 1L
SELECT 0x1E AS hex_val FROM orders | non-decimal integer literal | 0x1E
SELECT *, COUNT(*) AS cnt FROM orders | wildcard in aggregate query | *
SELECT o.*, SUM(p.amount) AS total FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id | wildcard in aggregate query | o.*
SELECT ghost.*, COUNT(*) AS cnt FROM orders | wildcard in aggregate query | ghost.*
SELECT a.b.c.d FROM orders | multi-part identifier with more than three parts | a.b.c.d
SELECT order_id FROM db.public.orders | catalog-qualified table name | db.public.orders
SELECT note FROM orders WHERE note > 'é' AND note < 'é\0' | NUL byte in SQL input | \0
SELECT note FROM orders WHERE note <= 'z' | text ordering without a confirmed [session].text_collation | note <= 'z'
SELECT note FROM orders ORDER BY note LIMIT 1 | text ordering without a confirmed [session].text_collation | note
WITH r AS (SELECT order_id FROM orders ORDER BY random()) SELECT order_id FROM r | function `random` (only COUNT, SUM, AVG, MIN and MAX are supported) | random
WITH r AS (SELECT order_id FROM orders INTERSECT ALL SELECT order_id FROM payments) SELECT order_id FROM r | INTERSECT ALL | SELECT order_id FROM orders INTERSECT ALL SELECT order_id FROM payments
SELECT order_id, (SELECT amount FROM payments) AS a FROM orders | scalar subquery could return more than one row | SELECT amount FROM payments
SELECT order_id, (SELECT order_id, amount FROM payments ORDER BY amount LIMIT 1) AS a FROM orders | multi-column scalar subquery | SELECT order_id, amount FROM payments ORDER BY amount LIMIT 1
SELECT o.order_id FROM orders o JOIN payments p ON o.order_id = (SELECT MIN(order_id) FROM payments) | scalar subquery in this position (only SELECT items and top-level WHERE expressions, outside casts and aggregate arguments, are supported) | SELECT MIN(order_id) FROM payments
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT 1 FROM payments WHERE amount > (SELECT AVG(amount) FROM payments)) | scalar subquery in this position (only SELECT items and top-level WHERE expressions, outside casts and aggregate arguments, are supported) | SELECT AVG(amount) FROM payments
SELECT COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid FROM orders WHERE amount > 0 | scalar subquery selected by an aggregate query with WHERE and no GROUP BY | SELECT COUNT(*) FROM payments
SELECT o.customer_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS n, COUNT(*) AS m FROM orders o GROUP BY o.customer_id | ungrouped column `order_id` in aggregate query | o.order_id
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id < o.order_id) AS n FROM orders o | outer column `o.order_id` in a scalar subquery (only `inner column = outer column` filters of one aggregate SELECT are supported) | o.order_id
SELECT o.order_id, (SELECT p.amount FROM payments p WHERE p.order_id = o.order_id) AS a FROM orders o | correlated scalar subquery without an aggregate | SELECT p.amount FROM payments p WHERE p.order_id = o.order_id
SELECT o.order_id, (SELECT p.amount FROM payments p WHERE p.order_id = o.order_id ORDER BY p.amount LIMIT 1) AS a FROM orders o | ORDER BY or LIMIT in a correlated scalar subquery | SELECT p.amount FROM payments p WHERE p.order_id = o.order_id
SELECT o.order_id, (SELECT COUNT(*) + p.order_id FROM payments p WHERE p.order_id = o.order_id) AS a FROM orders o | ungrouped column `order_id` in aggregate query | p.order_id
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id GROUP BY p.order_id) AS a FROM orders o | GROUP BY or DISTINCT in a correlated scalar subquery | SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id GROUP BY p.order_id
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id HAVING COUNT(*) > 1) AS a FROM orders o | HAVING in a correlated scalar subquery | COUNT(*) > 1
WITH q AS (SELECT order_id FROM payments ORDER BY amount LIMIT 1) SELECT o.order_id, (SELECT COUNT(*) FROM q WHERE q.order_id = o.order_id) AS a FROM orders o | correlated scalar subquery depending on LIMIT | SELECT COUNT(*) FROM q WHERE q.order_id = o.order_id
SELECT * | wildcard without FROM | *
SELECT order_id FROM orders WHERE EXISTS (SELECT 1) | SELECT without FROM | SELECT 1
SELECT order_id FROM orders WHERE (SELECT COUNT(*) FROM payments) IN (1, 2) | IN requires scalar columns or literals | SELECT COUNT(*) FROM payments
SELECT (SELECT COUNT(*) FROM payments)::numeric AS n FROM orders | scalar subquery in this position (only SELECT items and top-level WHERE expressions, outside casts and aggregate arguments, are supported) | SELECT COUNT(*) FROM payments
";

const SET_OPERATION_SCHEMA: &str = "
orders(order_id int not null, customer_id int, amount int not null, note text, tag opaque)
payments(payment_id int not null, order_id int not null, amount int not null, note text)
prices(id int not null, fixed numeric(10,2) not null, coarse numeric(8,1), plain numeric, day date)
refunds(id int, fixed numeric(10,2), plain numeric)
";

const UNION_PLANS: &str = "
## UNION ALL keeps every row, UNION removes duplicates and the first branch names the columns
SELECT order_id, note AS memo FROM orders UNION ALL SELECT payment_id, note FROM payments
  UnionAll
    Project [order_id AS order_id, note AS memo]
      Scan public.orders
    Project [payment_id AS payment_id, note AS note]
      Scan public.payments
  columns: order_id int not null, memo text
SELECT order_id FROM orders UNION SELECT order_id FROM payments
  Distinct
    UnionAll
      Project [order_id AS order_id]
        Scan public.orders
      Project [order_id AS order_id]
        Scan public.payments
  columns: order_id int not null
WITH r AS (SELECT order_id FROM orders UNION DISTINCT SELECT id FROM refunds) SELECT order_id FROM r
  Project [order_id AS order_id]
    Rename AS r
      Distinct
        UnionAll
          Project [order_id AS order_id]
            Scan public.orders
          Project [id AS id]
            Scan public.refunds
  columns: order_id int
## an integer branch on either side widens to numeric, and only a shared precision and scale stay
SELECT id AS v, fixed FROM prices UNION ALL SELECT plain, fixed FROM refunds
  UnionAll
    Project [v + NUMERIC '0' AS v, fixed AS fixed]
      Project [id AS v, fixed AS fixed]
        Scan public.prices
    Project [plain AS plain, fixed AS fixed]
      Scan public.refunds
  columns: v numeric, fixed numeric
SELECT fixed, coarse FROM prices UNION ALL SELECT id, fixed FROM refunds
  UnionAll
    Project [fixed + NUMERIC '0' AS fixed, coarse + NUMERIC '0' AS coarse]
      Project [fixed AS fixed, coarse AS coarse]
        Scan public.prices
    Project [id + NUMERIC '0' AS id, fixed + NUMERIC '0' AS fixed]
      Project [id AS id, fixed AS fixed]
        Scan public.refunds
  columns: fixed numeric, coarse numeric
## INTERSECT binds tighter than UNION, and UNION and EXCEPT group from the left
SELECT id FROM prices UNION SELECT id FROM refunds INTERSECT SELECT order_id FROM payments
  Distinct
    UnionAll
      Project [id AS id]
        Scan public.prices
      Distinct
        Project [__sqlws_left.id AS id]
          Join [SEMI ON ((__sqlws_left.id IS NULL) AND (__sqlws_right.order_id IS NULL)) OR (__sqlws_left.id = __sqlws_right.order_id)]
            Rename AS __sqlws_left
              Project [id AS id]
                Scan public.refunds
            Rename AS __sqlws_right
              Project [order_id AS order_id]
                Scan public.payments
  columns: id int
SELECT id FROM prices EXCEPT SELECT id FROM refunds UNION ALL SELECT order_id FROM payments
  UnionAll
    Distinct
      Project [__sqlws_left.id AS id]
        Join [ANTI ON ((__sqlws_left.id IS NULL) AND (__sqlws_right.id IS NULL)) OR (__sqlws_left.id = __sqlws_right.id)]
          Rename AS __sqlws_left
            Project [id AS id]
              Scan public.prices
          Rename AS __sqlws_right
            Project [id AS id]
              Scan public.refunds
    Project [order_id AS order_id]
      Scan public.payments
  columns: id int not null
SELECT id FROM prices UNION SELECT id FROM refunds UNION ALL SELECT order_id FROM payments
  UnionAll
    Distinct
      UnionAll
        Project [id AS id]
          Scan public.prices
        Project [id AS id]
          Scan public.refunds
    Project [order_id AS order_id]
      Scan public.payments
  columns: id int
## a trailing ORDER BY and LIMIT apply to the whole result
SELECT id AS k, plain FROM prices UNION ALL SELECT id, plain FROM refunds ORDER BY 2 DESC NULLS LAST, k LIMIT 3
  Limit 3 [plain DESC NULLS LAST, k ASC NULLS LAST]
    UnionAll
      Project [id AS k, plain AS plain]
        Scan public.prices
      Project [id AS id, plain AS plain]
        Scan public.refunds
  columns: k int, plain numeric
SELECT id AS k FROM prices UNION SELECT id FROM refunds ORDER BY k
  Distinct
    UnionAll
      Project [id AS k]
        Scan public.prices
      Project [id AS id]
        Scan public.refunds
  columns: k int
";

const INTERSECT_AND_EXCEPT_PLANS: &str = "
## NULLs match NULLs, the first branch names the columns and DISTINCT follows the join
SELECT order_id, note AS memo FROM orders INTERSECT SELECT payment_id, note FROM payments
  Distinct
    Project [__sqlws_left.order_id AS order_id, __sqlws_left.memo AS memo]
      Join [SEMI ON (((__sqlws_left.order_id IS NULL) AND (__sqlws_right.payment_id IS NULL)) OR (__sqlws_left.order_id = __sqlws_right.payment_id)) AND (((__sqlws_left.memo IS NULL) AND (__sqlws_right.note IS NULL)) OR (__sqlws_left.memo = __sqlws_right.note))]
        Rename AS __sqlws_left
          Project [order_id AS order_id, note AS memo]
            Scan public.orders
        Rename AS __sqlws_right
          Project [payment_id AS payment_id, note AS note]
            Scan public.payments
  columns: order_id int not null, memo text
## INTERSECT binds tighter than EXCEPT, which groups from the left
SELECT id FROM prices EXCEPT DISTINCT SELECT id FROM refunds INTERSECT DISTINCT SELECT order_id FROM payments
  Distinct
    Project [__sqlws_left.id AS id]
      Join [ANTI ON ((__sqlws_left.id IS NULL) AND (__sqlws_right.id IS NULL)) OR (__sqlws_left.id = __sqlws_right.id)]
        Rename AS __sqlws_left
          Project [id AS id]
            Scan public.prices
        Rename AS __sqlws_right
          Distinct
            Project [__sqlws_left.id AS id]
              Join [SEMI ON ((__sqlws_left.id IS NULL) AND (__sqlws_right.order_id IS NULL)) OR (__sqlws_left.id = __sqlws_right.order_id)]
                Rename AS __sqlws_left
                  Project [id AS id]
                    Scan public.refunds
                Rename AS __sqlws_right
                  Project [order_id AS order_id]
                    Scan public.payments
  columns: id int not null
SELECT id FROM prices EXCEPT SELECT id FROM refunds EXCEPT SELECT order_id FROM payments
  Distinct
    Project [__sqlws_left.id AS id]
      Join [ANTI ON ((__sqlws_left.id IS NULL) AND (__sqlws_right.order_id IS NULL)) OR (__sqlws_left.id = __sqlws_right.order_id)]
        Rename AS __sqlws_left
          Distinct
            Project [__sqlws_left.id AS id]
              Join [ANTI ON ((__sqlws_left.id IS NULL) AND (__sqlws_right.id IS NULL)) OR (__sqlws_left.id = __sqlws_right.id)]
                Rename AS __sqlws_left
                  Project [id AS id]
                    Scan public.prices
                Rename AS __sqlws_right
                  Project [id AS id]
                    Scan public.refunds
        Rename AS __sqlws_right
          Project [order_id AS order_id]
            Scan public.payments
  columns: id int not null
## an integer branch widens to numeric, and a numeric branch loses a scale the other does not share
SELECT id AS v, fixed FROM prices EXCEPT SELECT plain, fixed FROM refunds
  Distinct
    Project [__sqlws_left.v AS v, __sqlws_left.fixed AS fixed]
      Join [ANTI ON (((__sqlws_left.v IS NULL) AND (__sqlws_right.plain IS NULL)) OR (__sqlws_left.v = __sqlws_right.plain)) AND (((__sqlws_left.fixed IS NULL) AND (__sqlws_right.fixed IS NULL)) OR (__sqlws_left.fixed = __sqlws_right.fixed))]
        Rename AS __sqlws_left
          Project [v + NUMERIC '0' AS v, fixed AS fixed]
            Project [id AS v, fixed AS fixed]
              Scan public.prices
        Rename AS __sqlws_right
          Project [plain AS plain, fixed AS fixed]
            Scan public.refunds
  columns: v numeric not null, fixed numeric not null
SELECT fixed FROM prices INTERSECT SELECT coarse FROM prices
  Distinct
    Project [__sqlws_left.fixed AS fixed]
      Join [SEMI ON ((__sqlws_left.fixed IS NULL) AND (__sqlws_right.coarse IS NULL)) OR (__sqlws_left.fixed = __sqlws_right.coarse)]
        Rename AS __sqlws_left
          Project [fixed + NUMERIC '0' AS fixed]
            Project [fixed AS fixed]
              Scan public.prices
        Rename AS __sqlws_right
          Project [coarse + NUMERIC '0' AS coarse]
            Project [coarse AS coarse]
              Scan public.prices
  columns: fixed numeric not null
## a trailing ORDER BY and LIMIT apply to the whole result
SELECT id AS k FROM prices EXCEPT SELECT id FROM refunds ORDER BY k DESC, 1 LIMIT 3
  Limit 3 [k DESC NULLS FIRST, k ASC NULLS LAST]
    Distinct
      Project [__sqlws_left.k AS k]
        Join [ANTI ON ((__sqlws_left.k IS NULL) AND (__sqlws_right.id IS NULL)) OR (__sqlws_left.k = __sqlws_right.id)]
          Rename AS __sqlws_left
            Project [id AS k]
              Scan public.prices
          Rename AS __sqlws_right
            Project [id AS id]
              Scan public.refunds
  columns: k int not null
";

const SET_OPERATION_REJECTIONS: &str = "
SELECT id FROM prices UNION BY NAME SELECT id FROM refunds | UNION BY NAME | SELECT id FROM prices UNION BY NAME SELECT id FROM refunds
SELECT id FROM prices UNION ALL BY NAME SELECT id FROM refunds | UNION ALL BY NAME | SELECT id FROM prices UNION ALL BY NAME SELECT id FROM refunds
SELECT id FROM prices UNION DISTINCT BY NAME SELECT id FROM refunds | UNION DISTINCT BY NAME | SELECT id FROM prices UNION DISTINCT BY NAME SELECT id FROM refunds
SELECT id FROM prices UNION ALL (SELECT id FROM refunds) | parenthesized query | SELECT id FROM refunds
SELECT id FROM prices UNION ALL SELECT id FROM refunds INTERSECT ALL SELECT id FROM refunds | INTERSECT ALL | SELECT id FROM refunds INTERSECT ALL SELECT id FROM refunds
SELECT id FROM prices UNION ALL SELECT id FROM refunds LIMIT 1 | LIMIT/OFFSET | 1
SELECT id FROM prices UNION ALL SELECT id FROM refunds ORDER BY id LIMIT 1 OFFSET 1 | LIMIT/OFFSET | 1 OFFSET 1
SELECT id FROM prices UNION ALL SELECT id FROM refunds ORDER BY id * 2 LIMIT 1 | ORDER BY expression over a set operation | id * 2
SELECT id FROM prices INTERSECT ALL SELECT id FROM refunds | INTERSECT ALL | SELECT id FROM prices INTERSECT ALL SELECT id FROM refunds
SELECT id FROM prices EXCEPT ALL SELECT id FROM refunds | EXCEPT ALL | SELECT id FROM prices EXCEPT ALL SELECT id FROM refunds
SELECT id FROM prices INTERSECT SELECT id FROM refunds EXCEPT ALL SELECT id FROM refunds | EXCEPT ALL | SELECT id FROM prices INTERSECT SELECT id FROM refunds EXCEPT ALL SELECT id FROM refunds
SELECT id FROM prices p MINUS SELECT id FROM refunds | MINUS (use EXCEPT) | SELECT id FROM prices p MINUS SELECT id FROM refunds
SELECT id FROM prices EXCEPT BY NAME SELECT id FROM refunds | EXCEPT BY NAME | SELECT id FROM prices EXCEPT BY NAME SELECT id FROM refunds
SELECT id FROM prices INTERSECT DISTINCT BY NAME SELECT id FROM refunds | INTERSECT DISTINCT BY NAME | SELECT id FROM prices INTERSECT DISTINCT BY NAME SELECT id FROM refunds
SELECT id FROM prices EXCEPT (SELECT id FROM refunds) | parenthesized query | SELECT id FROM refunds
SELECT id FROM prices EXCEPT VALUES (1) | VALUES query | (1)
SELECT id FROM prices EXCEPT SELECT id FROM refunds LIMIT 1 | LIMIT/OFFSET | 1
SELECT id FROM prices EXCEPT SELECT id FROM refunds ORDER BY id + 1 | ORDER BY expression over a set operation | id + 1
SELECT id FROM prices EXCEPT SELECT id FROM refunds ORDER BY prices.id | ORDER BY expression over a set operation | prices.id
SELECT id FROM prices EXCEPT SELECT id FROM refunds ORDER BY 2 | invalid ORDER BY position | 2
SELECT id FROM prices EXCEPT SELECT id FROM refunds ORDER BY end | unquoted reserved word in ORDER BY | end
SELECT note FROM orders EXCEPT SELECT note FROM payments ORDER BY note LIMIT 1 | text ordering without a confirmed [session].text_collation | note
SELECT tag FROM orders EXCEPT SELECT tag FROM orders ORDER BY tag | ORDER BY on an opaque column | tag
SELECT order_id, row_number() OVER (PARTITION BY customer_id ORDER BY order_id) AS rn FROM orders UNION ALL SELECT order_id, amount FROM orders | row_number() outside a top-level rank filter | row_number
WITH r AS (SELECT order_id, row_number() OVER (PARTITION BY customer_id ORDER BY order_id) AS rn FROM orders) SELECT order_id FROM r WHERE rn = 1 UNION ALL SELECT order_id FROM r WHERE rn <= 2 | different row_number() cutoffs on one CTE | SELECT order_id FROM r WHERE rn = 1 UNION ALL SELECT order_id FROM r WHERE rn <= 2
";

const SET_OPERATION_NAME_ERRORS: &str = "
SELECT id AS k FROM prices UNION ALL SELECT order_id FROM payments ORDER BY order_id LIMIT 1 | unknown column `order_id` | order_id
SELECT id AS k FROM prices EXCEPT SELECT order_id FROM payments ORDER BY order_id | unknown column `order_id` | order_id
SELECT id AS k FROM prices EXCEPT SELECT id FROM refunds ORDER BY id LIMIT 1 | unknown column `id` | id
SELECT id, id FROM prices EXCEPT SELECT id, plain FROM refunds | duplicate column name `id` | SELECT id, id FROM prices
SELECT x FROM (SELECT id FROM prices UNION ALL SELECT id FROM refunds ORDER BY x LIMIT 1) AS u (x) | unknown column `x` | x
";

const SET_OPERATION_MISMATCHES: &str = "
SELECT id FROM prices UNION ALL SELECT id, fixed FROM refunds | set operation branches need equal column counts: the left has 1, the right has 2 and column `fixed` has no match | SELECT id, fixed FROM refunds
SELECT id AS k, day FROM prices UNION SELECT id, plain FROM refunds | column `day` of a set operation is DATE on the left and NUMERIC on the right | plain
SELECT id FROM prices UNION ALL SELECT id FROM refunds UNION ALL SELECT note FROM orders | column `id` of a set operation is INT on the left and TEXT on the right | note
SELECT id, fixed FROM prices EXCEPT SELECT id FROM refunds | set operation branches need equal column counts: the left has 2, the right has 1 and column `fixed` has no match | SELECT id FROM refunds
SELECT id FROM prices INTERSECT SELECT * FROM refunds | set operation branches need equal column counts: the left has 1, the right has 3 and column `fixed` has no match | SELECT * FROM refunds
SELECT id AS k, fixed FROM prices EXCEPT SELECT id, 'x' AS label FROM refunds | column `fixed` of a set operation is NUMERIC on the left and TEXT on the right | 'x' AS label
SELECT day FROM prices EXCEPT SELECT id FROM refunds INTERSECT SELECT id FROM prices | column `day` of a set operation is DATE on the left and INT on the right | SELECT id FROM refunds INTERSECT SELECT id FROM prices
SELECT id, fixed, NULL AS missing FROM refunds EXCEPT SELECT * FROM refunds | column `missing` of a set operation is TEXT on the left and NUMERIC on the right | SELECT * FROM refunds
SELECT tag FROM orders EXCEPT SELECT note FROM orders | column `tag` of a set operation is OPAQUE on the left and TEXT on the right | note
";

const SET_OPERATION_OUTCOMES: &str = "
## a CTE, a scalar subquery and a descriptor read the merged types
WITH u AS (SELECT amount AS n FROM orders UNION ALL SELECT amount FROM payments) SELECT SUM(n) AS total FROM u | total int
WITH u AS (SELECT amount AS n FROM orders UNION ALL SELECT COUNT(*) AS n FROM payments) SELECT SUM(n) AS total FROM u | total numeric
WITH u AS (SELECT COUNT(*) AS n FROM payments UNION SELECT amount FROM orders) SELECT SUM(n) AS total FROM u | total numeric
WITH u AS (SELECT fixed FROM prices UNION ALL SELECT fixed FROM refunds) SELECT AVG(fixed) AS mean FROM u | mean numeric
WITH u AS (SELECT fixed FROM prices UNION ALL SELECT coarse FROM prices) SELECT AVG(fixed) AS mean FROM u | rejected
WITH u AS (SELECT fixed FROM prices UNION ALL SELECT id FROM refunds) SELECT AVG(fixed) AS mean FROM u | rejected
WITH u AS (SELECT id FROM prices UNION ALL SELECT fixed FROM prices) SELECT AVG(id) AS mean FROM u | rejected
SELECT id FROM prices WHERE id = (SELECT COUNT(*) AS n FROM orders UNION ALL SELECT COUNT(*) AS n FROM payments) | unsupported
SELECT note FROM orders UNION ALL SELECT NULL AS note FROM payments | note text
SELECT id FROM prices UNION ALL SELECT id FROM refunds | id int
SELECT tag FROM orders UNION SELECT tag FROM orders | tag opaque
WITH u AS (SELECT amount AS n FROM orders INTERSECT SELECT amount FROM payments) SELECT SUM(n) AS total FROM u | total int
WITH u AS (SELECT amount AS n FROM orders INTERSECT SELECT COUNT(*) AS n FROM payments) SELECT SUM(n) AS total FROM u | total numeric
WITH u AS (SELECT fixed FROM prices EXCEPT SELECT fixed FROM refunds) SELECT AVG(fixed) AS mean FROM u | mean numeric
WITH u AS (SELECT fixed FROM prices EXCEPT SELECT coarse FROM prices) SELECT AVG(fixed) AS mean FROM u | rejected
WITH u AS (SELECT fixed FROM prices EXCEPT SELECT id FROM refunds) SELECT AVG(fixed) AS mean FROM u | rejected
WITH u AS (SELECT id FROM prices EXCEPT SELECT fixed FROM prices) SELECT AVG(id) AS mean FROM u | rejected
SELECT id FROM prices WHERE id = (SELECT COUNT(*) AS n FROM orders INTERSECT SELECT COUNT(*) AS n FROM payments) | id int not null
SELECT id FROM prices WHERE id = (SELECT id FROM prices INTERSECT SELECT id FROM refunds) | unsupported
SELECT id FROM prices WHERE id IN (SELECT id FROM prices INTERSECT SELECT id FROM refunds) | unsupported
SELECT note FROM orders INTERSECT SELECT NULL AS note FROM payments | note text
SELECT tag FROM orders INTERSECT SELECT tag FROM orders | tag opaque
SELECT id FROM refunds INTERSECT SELECT id FROM prices | id int
## branches with casts, products, HAVING, FILTER, other joins, scalar subqueries or no FROM
WITH u AS (SELECT fixed::numeric(12,2) AS v FROM prices UNION ALL SELECT plain::numeric(12,2) AS w FROM refunds) SELECT AVG(v) AS mean FROM u | mean numeric
WITH u AS (SELECT fixed::numeric(12,2) AS v FROM prices UNION ALL SELECT fixed FROM refunds) SELECT AVG(v) AS mean FROM u | rejected
SELECT fixed::int AS v FROM prices UNION SELECT amount FROM orders | v int not null
SELECT amount * amount AS v FROM orders EXCEPT SELECT plain FROM refunds | v numeric not null
SELECT customer_id FROM orders GROUP BY customer_id HAVING COUNT(*) > 1 UNION SELECT order_id FROM payments | customer_id int
WITH u AS (SELECT COUNT(*) FILTER (WHERE amount > 0) AS n FROM orders UNION ALL SELECT SUM(amount) AS n FROM payments) SELECT SUM(n) AS total FROM u | total numeric
SELECT o.order_id FROM orders o FULL JOIN payments p ON o.order_id = p.order_id INTERSECT SELECT id FROM refunds | order_id int
SELECT order_id, (SELECT COUNT(*) FROM payments) AS n FROM orders UNION ALL SELECT id, 0 AS n FROM prices | order_id int not null, n int not null
SELECT 1 AS n UNION ALL SELECT order_id FROM orders | n int not null
SELECT (SELECT MAX(id) AS m FROM prices EXCEPT SELECT MAX(id) AS m FROM refunds) AS m | m int
## a CTE or FROM subquery column list renames the columns that the first branch names
WITH u (k) AS (SELECT order_id FROM orders INTERSECT SELECT order_id FROM payments) SELECT k FROM u | k int not null
SELECT u.k, u.note FROM (SELECT amount + 1, note FROM orders UNION ALL SELECT amount, note FROM payments) AS u (k) | k int not null, note text
";

const OUTCOMES: &str = "
## unsupported clauses, joins, statements and aggregate shapes
SELECT customer_id, COUNT(*) AS cnt FROM orders GROUP BY customer_id HAVING COUNT(*) > 1 | customer_id int, cnt int not null
WITH r AS (SELECT customer_id, COUNT(*) AS cnt FROM orders GROUP BY customer_id HAVING COUNT(*) > 1) SELECT customer_id FROM r | customer_id int
SELECT order_id FROM orders LIMIT 5 | unsupported
SELECT order_id FROM orders EXCEPT ALL SELECT order_id FROM payments | unsupported
DELETE FROM orders WHERE order_id = 1 | unsupported
SELECT o.order_id, p.payment_id FROM orders o FULL OUTER JOIN payments p ON o.order_id > p.order_id | unsupported
SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY order_id | unsupported
SELECT order_id, COUNT(*) AS cnt FROM orders | unsupported
SELECT SUM(COUNT(amount)) AS nested FROM orders | unsupported
SELECT SUM(amount + 1) AS compound FROM orders | compound int
SELECT COUNT(amount + 1) AS compound FROM orders | compound int not null
SELECT SUM(DISTINCT amount) AS total FROM orders | unsupported
SELECT SUM(DISTINCT amount) FROM orders | unsupported
SELECT COUNT(DISTINCT *) AS n FROM orders | unsupported
SELECT COUNT(ALL *) AS n FROM orders | unsupported
SELECT COUNT(DISTINCT amount, order_id) AS n FROM orders | unsupported
SELECT COUNT(DISTINCT amount + 1) AS n FROM orders | n int not null
SELECT COUNT(DISTINCT amount ORDER BY amount) AS n FROM orders | unsupported
SELECT COUNT(*) FILTER (WHERE amount > 0) AS positive_cnt FROM orders | positive_cnt int not null
SELECT COUNT(DISTINCT missing) AS n FROM orders | unknown column
SELECT AVG(*) AS mean FROM orders | unsupported
SELECT AVG(amount + 1) AS mean FROM orders | mean numeric
SELECT AVG(DISTINCT amount) AS mean FROM orders | unsupported
SELECT AVG(COUNT(*)) AS mean FROM orders | unsupported
SELECT customer_id, AVG(ALL amount) AS mean FROM orders GROUP BY customer_id ORDER BY AVG(amount) DESC LIMIT 2 | customer_id int, mean numeric
SELECT ORDER_ID, AMOUNT FROM ORDERS WHERE AMOUNT != 0 | order_id int not null, amount int not null
SELECT public.orders.order_id FROM public.orders | order_id int not null
## ORDER BY checks grouping and DISTINCT, and rejects invalid sort keys and LIMIT counts
SELECT order_id FROM orders ORDER BY COUNT(*) | unsupported
SELECT COUNT(*) AS n FROM orders ORDER BY amount | unsupported
SELECT customer_id FROM orders GROUP BY customer_id ORDER BY orders.amount | unsupported
SELECT order_id FROM orders ORDER BY amount, COUNT(*) | unsupported
SELECT DISTINCT order_id FROM orders ORDER BY amount | unsupported
SELECT DISTINCT COUNT(DISTINCT customer_id) AS n FROM orders | n int not null
SELECT DISTINCT COUNT(DISTINCT customer_id) AS n FROM orders ORDER BY COUNT(customer_id) | unsupported
SELECT order_id FROM orders ORDER BY 0 | unsupported
SELECT order_id FROM orders ORDER BY 2 | unsupported
SELECT order_id FROM orders ORDER BY 1.0 | unsupported
SELECT order_id FROM orders ORDER BY -1 | unsupported
SELECT order_id FROM orders ORDER BY random() | unsupported
SELECT order_id FROM orders ORDER BY generate_series(1,3) | unsupported
SELECT order_id FROM orders ORDER BY absent | unknown column
SELECT o.order_id FROM orders o JOIN payments p ON o.order_id=p.order_id ORDER BY amount | ambiguous column
SELECT order_id FROM orders ORDER BY note LIMIT 1 | unsupported
SELECT order_id FROM orders ORDER BY order_id OFFSET 1 | unsupported
SELECT order_id FROM orders ORDER BY order_id FETCH FIRST 1 ROW ONLY | unsupported
SELECT order_id FROM orders ORDER BY order_id LIMIT -1 | unsupported
SELECT order_id FROM orders ORDER BY order_id LIMIT 1.1 | unsupported
SELECT order_id FROM orders ORDER BY order_id LIMIT 9223372036854775808 | unsupported
SELECT order_id FROM orders ORDER BY order_id LIMIT 1 OFFSET 1 | unsupported
WITH r AS NOT MATERIALIZED (SELECT order_id FROM orders ORDER BY order_id LIMIT 1) SELECT order_id FROM r | unsupported
## a scalar subquery returns one column and at most one row
SELECT order_id FROM orders WHERE amount > (SELECT amount FROM payments) | unsupported
SELECT order_id FROM orders WHERE amount > (SELECT DISTINCT amount FROM payments) | unsupported
SELECT order_id FROM orders WHERE amount > (SELECT amount FROM payments ORDER BY amount LIMIT 2) | unsupported
SELECT order_id FROM orders WHERE amount > (SELECT SUM(amount) FROM payments GROUP BY order_id) | unsupported
SELECT order_id FROM orders WHERE amount > (SELECT order_id, amount FROM payments ORDER BY order_id LIMIT 1) | unsupported
SELECT o.order_id FROM orders o WHERE amount > (SELECT SUM(amount) AS total FROM payments) | order_id int not null
SELECT o.order_id FROM orders o WHERE amount < (SELECT AVG(amount) FROM payments WHERE amount > 1) | order_id int not null
SELECT o.order_id FROM orders o WHERE amount <= (SELECT MAX(amount) FROM orders o) AND o.note IS NULL | order_id int not null
SELECT o.order_id FROM orders o WHERE customer_id = (SELECT customer_id FROM orders ORDER BY amount LIMIT 1) | order_id int not null
SELECT o.order_id FROM orders o WHERE customer_id <> (SELECT customer_id FROM orders ORDER BY amount LIMIT 0) | order_id int not null
SELECT o.order_id FROM orders o WHERE amount = (SELECT COUNT(*) FROM payments GROUP BY order_id ORDER BY 1 LIMIT 1) | order_id int not null
WITH q AS (SELECT COUNT(*) AS n FROM payments) SELECT order_id FROM orders __sqlws_inner WHERE amount > (SELECT n FROM q) | order_id int not null
SELECT order_id FROM orders o WHERE amount < (SELECT MAX(o.amount) FROM payments) | unsupported
SELECT order_id FROM orders o WHERE amount < (SELECT MAX(amount) FROM payments WHERE order_id = o.order_id) | order_id int not null
SELECT order_id FROM orders o WHERE amount < (SELECT MAX(customer_id) FROM payments) | unsupported
SELECT order_id FROM orders o WHERE amount < (SELECT MAX(missing) FROM orders) | unknown column
SELECT order_id FROM orders o WHERE amount = (SELECT MAX(amount) FROM orders) OR amount = 0 | order_id int not null
SELECT order_id FROM orders o WHERE amount + 1 = (SELECT MAX(amount) FROM orders) | order_id int not null
SELECT order_id FROM orders o WHERE amount = (SELECT amount FROM payments ORDER BY amount LIMIT 1 OFFSET 1) | unsupported
SELECT order_id FROM orders o WHERE amount = (SELECT MAX(amount) FROM payments HAVING COUNT(*) > 1) | order_id int not null
SELECT order_id FROM orders o WHERE amount = (SELECT MAX(amount) FROM payments GROUP BY order_id HAVING COUNT(*) > 1) | unsupported
## scalar subqueries in SELECT and WHERE expressions
SELECT order_id, (SELECT COUNT(*) FROM payments) AS n FROM orders | order_id int not null, n int not null
SELECT order_id, (SELECT MAX(amount) FROM payments) AS top FROM orders | order_id int not null, top int
SELECT order_id, (SELECT amount FROM payments ORDER BY amount LIMIT 1) AS low FROM orders | order_id int not null, low int
SELECT order_id, amount - (SELECT AVG(amount) FROM payments) AS gap FROM orders | order_id int not null, gap numeric
SELECT COALESCE((SELECT MAX(amount) FROM payments), 0) AS top FROM orders | top int not null
SELECT (SELECT MIN(amount) FROM payments) IS NULL AS unpaid FROM orders | unpaid bool not null
SELECT (SELECT MIN(amount) FROM payments) + (SELECT MAX(amount) FROM payments) AS spread FROM orders | spread int
SELECT (SELECT (SELECT COUNT(*) FROM payments) + 1 FROM customers ORDER BY customer_id LIMIT 1) AS n FROM orders | n int
SELECT *, (SELECT COUNT(*) FROM customers) AS n FROM payments | payment_id int not null, order_id int not null, amount int not null, n int not null
SELECT DISTINCT (SELECT COUNT(*) FROM customers) AS n FROM payments ORDER BY n LIMIT 1 | n int not null
SELECT order_id FROM orders WHERE (SELECT COUNT(*) FROM payments) < 3 | order_id int not null
SELECT order_id FROM orders WHERE 3 > (SELECT COUNT(*) FROM payments) AND amount > 0 | order_id int not null
SELECT order_id FROM orders WHERE NOT ((SELECT COUNT(*) FROM payments) = (SELECT COUNT(*) FROM customers)) | order_id int not null
SELECT order_id FROM orders WHERE amount BETWEEN (SELECT MIN(amount) FROM payments) AND (SELECT MAX(amount) FROM payments) | order_id int not null
SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM customers) AND amount - 1 > (SELECT MIN(amount) FROM payments) | order_id int not null
SELECT order_id, (SELECT amount FROM payments) AS a FROM orders | unsupported
SELECT order_id, (SELECT order_id, amount FROM payments ORDER BY amount LIMIT 1) AS a FROM orders | unsupported
SELECT order_id, (SELECT COUNT(*) FROM payments) FROM orders | rejected
SELECT o.order_id FROM orders o JOIN payments p ON o.order_id = (SELECT MIN(order_id) FROM payments) | unsupported
SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM payments WHERE amount > (SELECT AVG(amount) FROM payments)) | unsupported
SELECT order_id FROM orders ORDER BY (SELECT COUNT(*) FROM payments) | unsupported
SELECT SUM((SELECT COUNT(*) FROM payments)) AS n FROM orders | unsupported
SELECT __sqlws_scalar_0.count AS leak, (SELECT COUNT(*) FROM payments) AS n FROM orders | unknown column
SELECT count AS leak, (SELECT COUNT(*) FROM payments) AS n FROM orders | unknown column
SELECT customer_id, (SELECT customer_id FROM customers ORDER BY customer_id LIMIT 1) AS c FROM orders | customer_id int, c int
WITH q AS (SELECT (SELECT COUNT(*) FROM payments) AS n FROM orders) SELECT SUM(n) AS total FROM q | total numeric
WITH q AS (SELECT (SELECT MAX(amount) FROM payments) AS n FROM orders) SELECT SUM(n) AS total FROM q | total int
## aggregate queries read a scalar subquery once for each group
SELECT customer_id, COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid FROM orders GROUP BY customer_id | customer_id int, n int not null, paid int not null
SELECT customer_id, COUNT(*) - (SELECT COUNT(*) FROM payments) AS gap FROM orders GROUP BY customer_id | customer_id int, gap int not null
SELECT customer_id, COALESCE(MAX(amount), (SELECT MAX(amount) FROM payments)) AS top FROM orders WHERE amount > 0 GROUP BY customer_id | customer_id int, top int
SELECT customer_id, (SELECT COUNT(*) AS count FROM payments) AS a, COUNT(*) AS count, (SELECT COUNT(*) FROM customers) AS b FROM orders GROUP BY customer_id | customer_id int, a int not null, count int not null, b int not null
SELECT o.customer_id, (SELECT COUNT(*) FROM customers c WHERE c.customer_id = o.customer_id) AS n, SUM(amount) AS total FROM orders o GROUP BY o.customer_id | customer_id int, n int not null, total int
SELECT o.customer_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS n, SUM(amount) AS total FROM orders o GROUP BY o.customer_id | unsupported
SELECT COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid FROM orders | n int not null, paid int not null
SELECT COALESCE(SUM(amount), (SELECT COUNT(*) FROM payments)) AS total FROM orders | total int not null
SELECT COALESCE((SELECT SUM(amount) FROM payments), 0) - COALESCE(SUM(amount), 0) AS gap FROM orders | gap int not null
SELECT COUNT(*) AS n FROM orders WHERE amount + 1 > (SELECT AVG(amount) FROM payments) | n int not null
SELECT COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid FROM orders WHERE amount > 0 | unsupported
SELECT COUNT(*) AS n, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS paid FROM orders o | unsupported
SELECT customer_id, (SELECT COUNT(*) FROM payments) AS paid, COUNT(*) AS n FROM orders | unsupported
SELECT customer_id, (SELECT COUNT(*) FROM payments) AS paid FROM orders GROUP BY customer_id HAVING COUNT(*) > 1 | customer_id int, paid int not null
SELECT (SELECT COUNT(*) FROM payments) AS paid FROM orders HAVING COUNT(*) > 1 | paid int not null
SELECT (SELECT COUNT(*) FROM payments) AS paid FROM orders WHERE amount > 0 HAVING COUNT(*) > 1 | unsupported
SELECT order_id, (SELECT MAX(amount) FROM payments HAVING COUNT(*) > 1) AS top FROM orders | order_id int not null, top int
## SELECT without FROM returns one row
SELECT 1 AS one, 'a' AS note, NULL AS nothing | one int not null, note text not null, nothing text
SELECT 1 AS one WHERE FALSE | one int not null
SELECT (SELECT COUNT(*) FROM orders) AS n | n int not null
SELECT (SELECT COUNT(*) FROM orders) - (SELECT COUNT(*) FROM payments) AS gap | gap int not null
SELECT (SELECT amount FROM orders ORDER BY amount LIMIT 1) AS low | low int
SELECT COUNT(*) AS n | n int not null
SELECT 1 AS one WHERE (SELECT COUNT(*) FROM orders) > 0 | one int not null
WITH paid AS (SELECT (SELECT SUM(amount) FROM payments) AS total) SELECT o.order_id, p.total FROM orders o JOIN paid p ON TRUE | order_id int not null, total int
SELECT order_id FROM orders WHERE amount > (SELECT 1) | order_id int not null
SELECT * | unsupported
SELECT orders.* | rejected
SELECT order_id | unknown column
SELECT orders.order_id, (SELECT COUNT(*) FROM orders) AS n | unknown column
SELECT __sqlws_row AS leak | unknown column
SELECT order_id FROM orders WHERE EXISTS (SELECT 1) | unsupported
SELECT order_id FROM orders WHERE order_id IN (SELECT 1) | unsupported
## correlated aggregates join on inner column = outer column
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS n FROM orders o | order_id int not null, n int not null
SELECT o.order_id, (SELECT MAX(p.amount) FROM payments p WHERE o.order_id = p.order_id AND p.amount > 0) AS top FROM orders o | order_id int not null, top int
SELECT o.order_id, (SELECT COALESCE(SUM(p.amount), 0) + COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS n FROM orders o | order_id int not null, n int not null
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id AND p.amount = o.amount) AS n FROM orders o | order_id int not null, n int not null
SELECT o.order_id, (SELECT COUNT(*) FROM payments WHERE (order_id = o.customer_id) AND order_id = o.order_id) AS n FROM orders o | order_id int not null, n int not null
SELECT o.order_id, (SELECT COUNT(*) FROM payments a JOIN payments b ON a.payment_id = b.payment_id WHERE a.order_id = o.order_id AND b.order_id = o.customer_id) AS n FROM orders o | order_id int not null, n int not null
SELECT o.order_id FROM orders o WHERE amount > (SELECT AVG(p.amount) FROM payments p WHERE p.order_id = o.order_id) | order_id int not null
SELECT o.order_id FROM orders o WHERE (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) < 3 OR amount = 0 | order_id int not null
WITH q AS (SELECT (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS n FROM orders o) SELECT SUM(n) AS total FROM q | total numeric
SELECT c.customer_id, (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id AND o.amount > (SELECT AVG(p.amount) FROM payments p WHERE p.order_id = o.order_id)) AS n FROM customers c | customer_id int not null, n int not null
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id AND p.amount < o.amount) AS n FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id < o.order_id) AS n FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id OR p.amount = 0) AS n FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id + 1) AS n FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*) FROM payments p JOIN customers c ON p.amount = o.amount) AS n FROM orders o | unsupported
SELECT o.order_id, (SELECT o.amount) AS a FROM orders o | unsupported
SELECT o.order_id, (SELECT p.amount FROM payments p WHERE p.order_id = o.order_id) AS a FROM orders o | unsupported
SELECT o.order_id, (SELECT p.amount FROM payments p WHERE p.order_id = o.order_id ORDER BY p.amount LIMIT 1) AS a FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*) + p.order_id FROM payments p WHERE p.order_id = o.order_id) AS a FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*) + o.amount FROM payments p WHERE p.order_id = o.order_id) AS a FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id GROUP BY p.order_id) AS a FROM orders o | unsupported
SELECT o.order_id, (SELECT DISTINCT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS a FROM orders o | unsupported
SELECT o.order_id, (SELECT COUNT(*), 1 FROM payments p WHERE p.order_id = o.order_id) AS a FROM orders o | unsupported
SELECT o.order_id, (WITH q AS (SELECT order_id FROM payments) SELECT COUNT(*) FROM q WHERE q.order_id = o.order_id) AS a FROM orders o | unsupported
SELECT c.customer_id, (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id AND o.amount > (SELECT AVG(p.amount) FROM payments p WHERE p.order_id = c.customer_id)) AS n FROM customers c | unsupported
SELECT o.order_id, (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.missing) AS n FROM orders o | unknown column
SELECT o.order_id, (SELECT COUNT(*) FROM payments o WHERE o.order_id = o.customer_id) AS n FROM orders o | unknown column
## semijoins bind names at the innermost query level and keep presence and multiplicity
SELECT o.order_id FROM orders o WHERE order_id IN (SELECT order_id FROM payments) | order_id int not null
SELECT o.order_id FROM orders o WHERE order_id NOT IN (SELECT DISTINCT p.order_id FROM payments p) | order_id int not null
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT * FROM payments p WHERE p.order_id = o.order_id) | order_id int not null
SELECT o.order_id FROM orders o WHERE NOT EXISTS (SELECT 1 FROM payments p WHERE p.order_id = o.order_id) | order_id int not null
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT 1 FROM payments WHERE customer_id IS NOT NULL) | order_id int not null
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = 2) | order_id int not null
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT 1 FROM orders a JOIN payments b USING (order_id) WHERE order_id = o.order_id) | order_id int not null
SELECT o.order_id FROM orders o WHERE order_id IN (SELECT o.order_id FROM customers) | order_id int not null
SELECT o.order_id FROM orders o WHERE order_id IN (SELECT customer_id FROM customers WHERE customer_id > 1) AND amount > 0 | order_id int not null
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT 1 FROM payments o WHERE o.customer_id IS NULL) | unknown column
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT missing FROM payments) | unknown column
SELECT o.order_id FROM orders o WHERE payment_id IN (SELECT payment_id FROM payments) | unknown column
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT 1 FROM payments WHERE __sqlws_inner.c0 = 0) | unknown column
SELECT o.order_id FROM orders o WHERE EXISTS (SELECT 1 FROM payments p) AND p.order_id > 0 | unknown column
SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM orders a JOIN payments b ON a.order_id = b.order_id WHERE amount > 0) | ambiguous column
SELECT order_id FROM orders WHERE EXISTS (SELECT COUNT(*) FROM payments) | unsupported
SELECT order_id FROM orders WHERE EXISTS (SELECT order_id FROM payments GROUP BY order_id) | unsupported
SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM payments ORDER BY order_id LIMIT 0) | unsupported
SELECT order_id FROM orders WHERE order_id IN (SELECT order_id, amount FROM payments) | unsupported
SELECT order_id FROM orders WHERE order_id IN (SELECT SUM(amount) FROM payments) | unsupported
SELECT order_id FROM orders WHERE order_id IN (SELECT order_id FROM payments) OR amount > 0 | unsupported
SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM payments WHERE EXISTS (SELECT 1 FROM customers)) | unsupported
WITH p AS (SELECT order_id FROM payments ORDER BY amount LIMIT 1) SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM p) | unsupported
## IN lists compare their items at the column type
SELECT note FROM orders WHERE note IN ('a', absent) | unknown column
SELECT order_id FROM orders WHERE amount IN (1, note) | rejected
SELECT order_id FROM orders WHERE order_id IN (1,'oops') | unsupported
SELECT order_id FROM orders WHERE (order_id, amount) IN ((1,2),(3,4)) | unsupported
SELECT order_id FROM orders WHERE note IN (NULL, DATE '2024-01-01') | unsupported
";

#[test]
fn queries_lower_to_their_output_columns_or_fail_as_listed() {
    assert_unsupported_rows(SAMPLE_SCHEMA_TOML, UNSUPPORTED_CONSTRUCTS);
    assert_outcomes(SAMPLE_SCHEMA_TOML, OUTCOMES);
}

const ROW_EXPRESSION_PLANS: &str = "
## an aggregate reads its computed argument from one projection of the rows
SELECT SUM(amount + 1) AS total, MAX(orders.amount + 1) AS top, COUNT(*) AS n FROM orders WHERE amount > 0
  Project [total AS total, top AS top, n AS n]
    Aggregate [aggs: SUM(__expr_0) AS total, MAX(__expr_0) AS top, COUNT(*) AS n]
      Project [public.orders.amount + 1 AS __expr_0]
        Filter [amount > 0]
          Scan public.orders
  columns: total int, top int, n int not null
SELECT o.order_id, p.order_id AS paid, MAX(o.amount - p.amount) AS due, SUM(p.amount) AS amount FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id, p.order_id
  Project [order_id AS order_id, __expr_1 AS paid, due AS due, amount AS amount]
    Aggregate [group_by: order_id, __expr_1; aggs: MAX(__expr_0) AS due, SUM(amount) AS amount]
      Project [o.amount - p.amount AS __expr_0, o.order_id AS order_id, p.order_id AS __expr_1, p.amount AS amount]
        Join [LEFT ON o.order_id = p.order_id]
          Scan public.orders AS o
          Scan public.payments AS p
  columns: order_id int not null, paid int, due int, amount int
## a grouping expression is one column, shared by the select list, arguments and sort keys
SELECT amount + 1 AS q, (orders.amount) + 1 - 5 AS low, AVG(amount + 1) AS mean FROM orders GROUP BY (amount + 1) ORDER BY q LIMIT 1
  Project [__expr_0 AS q, __expr_0 - 5 AS low, mean AS mean]
    Limit 1 [__expr_0 ASC NULLS LAST]
      Aggregate [group_by: __expr_0; aggs: AVG(__expr_0) AS mean]
        Project [public.orders.amount + 1 AS __expr_0]
          Scan public.orders
  columns: q int not null, low int not null, mean numeric
SELECT DISTINCT COALESCE(customer_id, 0) AS c, customer_id FROM orders GROUP BY COALESCE(customer_id, 0), customer_id, COALESCE(customer_id, 0) ORDER BY customer_id
  Distinct
    Project [__expr_0 AS c, customer_id AS customer_id]
      Aggregate [group_by: __expr_0, customer_id]
        Project [COALESCE(public.orders.customer_id, 0) AS __expr_0, customer_id AS customer_id]
          Scan public.orders
  columns: c int not null, customer_id int
## COUNT with FILTER counts the rows whose condition is TRUE
SELECT customer_id, COUNT(*) FILTER (WHERE amount > 1) AS n, COUNT(note) FILTER (WHERE amount > 1) AS notes, COUNT(*) AS every FROM orders GROUP BY customer_id
  Project [customer_id AS customer_id, n AS n, notes AS notes, every AS every]
    Aggregate [group_by: customer_id; aggs: COUNT(__expr_0) AS n, COUNT(__expr_1) AS notes, COUNT(*) AS every]
      Project [(public.orders.amount > 1) OR NULL AS __expr_0, ((public.orders.amount > 1) AND (public.orders.note IS NOT NULL)) OR NULL AS __expr_1, customer_id AS customer_id]
        Scan public.orders
  columns: customer_id int, n int not null, notes int not null, every int not null
## other aggregates with FILTER read NULL where the condition is not TRUE
SELECT customer_id, SUM(amount) FILTER (WHERE amount > 1) AS total, MAX(amount) FILTER (WHERE amount > 1) AS top,
COUNT(DISTINCT amount) FILTER (WHERE note IS NULL) AS kinds, SUM(amount) AS every FROM orders GROUP BY customer_id
  Project [customer_id AS customer_id, total AS total, top AS top, kinds AS kinds, every AS every]
    Aggregate [group_by: customer_id; aggs: SUM(__expr_0) AS total, MAX(__expr_0) AS top, COUNT(DISTINCT __expr_1) AS kinds, SUM(amount) AS every]
      Project [CASE WHEN public.orders.amount > 1 THEN public.orders.amount END AS __expr_0, CASE WHEN public.orders.note IS NULL THEN public.orders.amount END AS __expr_1, customer_id AS customer_id, amount AS amount]
        Scan public.orders
  columns: customer_id int, total int, top int, kinds int not null, every int
";

const ROW_EXPRESSION_ERRORS: &str = "
SELECT SUM(COUNT(amount)) AS x FROM orders | nested aggregate inside SUM | COUNT(amount
SELECT SUM(COALESCE(SUM(amount), 0)) AS x FROM orders | nested aggregate inside SUM | SUM(amount
SELECT MAX(amount + COUNT(*)) AS x FROM orders | nested aggregate inside MAX | COUNT
SELECT SUM(LOWER(note)) AS x FROM orders | function `LOWER` inside SUM | LOWER(note
SELECT SUM(COALESCE(note, 'x')) AS x FROM orders | SUM over an expression of type TEXT | COALESCE(note, 'x'
SELECT MIN(amount > 1) AS x FROM orders | MIN over an expression of type BOOL | amount > 1
SELECT AVG(amount + 0.5) AS x FROM orders | AVG over a numeric expression without a known scale | amount + 0.5
SELECT MAX(COALESCE(note, 'x')) AS x FROM orders | text ordering without a confirmed [session].text_collation | COALESCE(note, 'x'
SELECT SUM(COUNT(*)) FILTER (WHERE amount > 1) AS x FROM orders | nested aggregate inside SUM | COUNT
SELECT SUM(note) FILTER (WHERE amount > 1) AS x FROM orders | SUM over an expression of type TEXT | note
SELECT SUM(DISTINCT amount) FILTER (WHERE amount > 1) AS x FROM orders | aggregate DISTINCT/ALL modifier | SUM(DISTINCT amount) FILTER (WHERE amount > 1
SELECT MAX(note) FILTER (WHERE amount > 1) AS x FROM orders | text ordering without a confirmed [session].text_collation | note
SELECT COUNT(*) FILTER (WHERE COUNT(*) > 1) AS x FROM orders | aggregate inside FILTER | COUNT
SELECT COUNT(*) FILTER (WHERE LOWER(note) = 'x') AS x FROM orders | function `LOWER` inside FILTER | LOWER(note
SELECT COUNT(*) FILTER (WHERE amount > 1) OVER () AS x FROM orders | window function (OVER) | COUNT(*) FILTER (WHERE amount > 1
SELECT COUNT(SUM(amount) OVER ()) AS x FROM orders | window function (OVER) | SUM(amount
SELECT COUNT(*) AS n FROM orders GROUP BY 1 | GROUP BY position or constant | 1
SELECT COUNT(*) AS n FROM orders GROUP BY 1 + 1 | GROUP BY position or constant | 1 + 1
SELECT COUNT(*) AS n FROM orders GROUP BY COUNT(*) | aggregate inside GROUP BY | COUNT
SELECT amount, COUNT(*) AS n FROM orders GROUP BY amount + 1 | ungrouped column `amount` in aggregate query | amount
SELECT 1 + amount AS q, COUNT(*) AS n FROM orders GROUP BY amount + 1 | ungrouped column `amount` in aggregate query | amount
SELECT amount + NULL::bigint AS q, COUNT(*) AS n FROM orders GROUP BY amount + NULL::int | ungrouped column `amount` in aggregate query | amount
SELECT DISTINCT COUNT(*) FILTER (WHERE amount > 1) AS n FROM orders ORDER BY COUNT(*) | ORDER BY key missing from SELECT DISTINCT | COUNT
SELECT DISTINCT COUNT(*) FILTER (WHERE amount > 1) AS n FROM orders ORDER BY COUNT(amount > 1 OR NULL) | ORDER BY key missing from SELECT DISTINCT | COUNT(amount > 1 OR NULL
SELECT amount + 1.0 AS q, COUNT(*) AS n FROM orders GROUP BY amount + 1.00 | ungrouped column `amount` in aggregate query | amount
";

const ROW_EXPRESSION_OUTCOMES: &str = "
SELECT COUNT(1) AS n, COUNT(NULL) AS none, COUNT(amount > 1) AS flags FROM orders | n int not null, none int not null, flags int not null
SELECT SUM(COALESCE(amount, 0)) AS s, MIN(-amount) AS low, AVG(amount - 1) AS mean FROM orders | s int, low int, mean numeric
SELECT COALESCE(SUM(amount + 1), 0) - COUNT(*) FILTER (WHERE amount > 1) AS x FROM orders | x int not null
SELECT customer_id IS NULL AS missing, COUNT(*) AS n FROM orders GROUP BY customer_id IS NULL | missing bool not null, n int not null
SELECT customer_id + 1 AS __expr_0, SUM(customer_id + 1) AS __agg_0 FROM orders GROUP BY customer_id + 1 | __expr_0 int, __agg_0 int
SELECT customer_id AS c FROM orders GROUP BY customer_id ORDER BY COUNT(*) FILTER (WHERE amount > 1) DESC, SUM(amount + 1) LIMIT 1 | c int
SELECT DISTINCT COUNT(*) FILTER (WHERE amount > 1) AS n FROM orders ORDER BY COUNT(*) FILTER (WHERE orders.amount > 1) | n int not null
SELECT SUM(amount) FILTER (WHERE amount > 1) AS s, AVG(amount) FILTER (WHERE amount > 1) AS mean, MIN(DISTINCT amount) FILTER (WHERE amount > 1) AS low FROM orders | s int, mean numeric, low int
SELECT DISTINCT SUM(amount) FILTER (WHERE amount > 1) AS s FROM orders ORDER BY SUM(amount) | unsupported
SELECT COUNT(*) FILTER (WHERE amount) AS n FROM orders | rejected
SELECT COUNT(*) FILTER (WHERE missing > 1) AS n FROM orders | unknown column
SELECT SUM(missing + 1) AS s FROM orders | unknown column
SELECT COUNT(missing > 1) AS s FROM orders | unknown column
SELECT COUNT(*) AS n FROM orders GROUP BY missing + 1 | unknown column
SELECT COUNT(*) AS n FROM orders GROUP BY amount + 1, __expr_0 | unknown column
SELECT COUNT(*) AS n FROM orders GROUP BY amount + 1, __expr_0 + 1 | unknown column
SELECT amount + 1 AS q FROM orders GROUP BY amount + 1 ORDER BY __expr_0 | unknown column
SELECT __expr_0 IS NULL AS r FROM orders GROUP BY amount + 1 | unknown column
SELECT SUM(amount + 1) AS s, SUM(__expr_0) AS t FROM orders | unknown column
SELECT SUM(order_id + 1) AS s FROM orders o JOIN payments p ON o.order_id = p.order_id | ambiguous column
SELECT SUM(note + 1) AS s FROM orders | rejected
";

#[test]
fn aggregates_and_grouping_accept_expressions_computed_for_each_row() {
    assert_plan_report(SAMPLE_SCHEMA_TOML, ROW_EXPRESSION_PLANS);
    assert_unsupported_rows(SAMPLE_SCHEMA_TOML, ROW_EXPRESSION_ERRORS);
    assert_outcomes(SAMPLE_SCHEMA_TOML, ROW_EXPRESSION_OUTCOMES);
}

#[test]
fn a_grouping_expression_matches_only_the_same_relabel_of_a_merged_column() {
    assert_outcomes(
        "a(k int, v numeric(10,2))\nb(v numeric(12,4))",
        "
SELECT v + 1 AS x FROM a JOIN b USING (v) AS j GROUP BY j.v + 1 | x numeric
SELECT v + 1 AS x FROM a JOIN b USING (v) GROUP BY a.v + 1 | unsupported
SELECT a.v + 1 AS x FROM a JOIN b USING (v) GROUP BY v + 1 | unsupported
",
    );
}

#[test]
fn a_computed_column_never_takes_the_name_of_an_input_column_or_alias() {
    let schema = "t(__expr_0 int, __expr_2 int)";
    assert_plan_report(
        schema,
        "
SELECT __expr_0 + 1 AS q, SUM(__expr_0) AS __expr_1, SUM(__expr_2 - 1) AS s FROM t GROUP BY __expr_0 + 1
  Project [__expr_1 AS q, __agg_2 AS __expr_1, s AS s]
    Aggregate [group_by: __expr_1; aggs: SUM(__expr_0) AS __agg_2, SUM(__expr_3) AS s]
      Project [public.t.__expr_0 + 1 AS __expr_1, public.t.__expr_2 - 1 AS __expr_3, __expr_0 AS __expr_0]
        Scan public.t
  columns: q int, __expr_1 int, s int
",
    );
}

const INTERVAL_COLUMNS: &str = r#"
SELECT interval FROM candles | interval text not null
SELECT token, interval AS candle FROM candles | token text not null, candle text not null
SELECT token, interval FROM candles GROUP BY token, interval ORDER BY token | token text not null, interval text not null
SELECT token FROM candles ORDER BY interval DESC | token text not null
SELECT token FROM candles WHERE interval IN ('1h', '1d') | token text not null
SELECT token FROM candles WHERE interval IS NOT NULL | token text not null
SELECT token FROM candles WHERE interval LIKE '1%' | token text not null
SELECT token FROM candles WHERE interval BETWEEN '1d' AND '1h' | token text not null
SELECT token FROM candles WHERE '1h' = interval AND token = 'BTC' | token text not null
SELECT interval, token FROM candles | interval text not null, token text not null
SELECT token FROM candles WHERE interval = '1d' | token text not null
SELECT token FROM candles ORDER BY interval | token text not null
SELECT c.interval FROM candles c | interval text not null
SELECT "interval" FROM candles | interval text not null
SELECT token FROM candles WHERE volume > 0 GROUP BY token, interval | token text not null
SELECT InTeRvAl /* column */ AS period FROM candles | period text not null
SELECT interval ISNULL AS missing FROM candles | missing bool not null
"#;

const INTERVAL_ERRORS: &str = "
SELECT interval AS candle, INTERVAL '1 day' AS t FROM candles | INTERVAL outside date/time arithmetic | '1 day'
SELECT token FROM candles WHERE volume > INTERVAL (3) '1 day' | INTERVAL with a precision | INTERVAL
SELECT CAST(InTeRvAl AS interval) AS t FROM candles | cast to INTERVAL | InTeRvAl
SELECT token FROM candles WHERE interval LIKE '1%' | LIKE without a confirmed [session].text_collation | '1%'
SELECT token FROM candles WHERE interval BETWEEN '1d' AND '1h' | text ordering without a confirmed [session].text_collation | interval BETWEEN '1d' AND '1h'
SELECT token FROM candles ORDER BY interval DESC LIMIT 1 | text ordering without a confirmed [session].text_collation | interval
";

#[test]
fn interval_resolves_as_a_column_in_expressions_and_sort_keys() {
    let schema = "candles(token text not null, interval text not null, volume numeric not null)";
    assert_outcomes(&collated(schema), INTERVAL_COLUMNS);
    assert_outcome(
        schema,
        "SELECT volume AS interval FROM candles ORDER BY interval DESC LIMIT 1",
        "interval numeric not null",
    );
    assert_unsupported_rows(schema, INTERVAL_ERRORS);
    assert_ir_error_rows(
        schema,
        "SELECT /* durée */ InTeRvAl FROM candles a JOIN candles b ON a.token = b.token | ambiguous column interval | InTeRvAl",
    );
}

const HAVING_PLANS: &str = "
## an aggregate in both SELECT and HAVING is bound once
SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY customer_id HAVING SUM(orders.amount) > 0
  Project [customer_id AS customer_id, total AS total]
    Filter [total > 0]
      Aggregate [group_by: customer_id; aggs: SUM(amount) AS total]
        Scan public.orders
  columns: customer_id int, total int
## an aggregate only in HAVING stays hidden, and repeating it adds nothing
SELECT customer_id FROM orders GROUP BY customer_id HAVING COUNT(*) > 1 AND COUNT(*) < 9
  Project [customer_id AS customer_id]
    Filter [(__agg_0 > 1) AND (__agg_0 < 9)]
      Aggregate [group_by: customer_id; aggs: COUNT(*) AS __agg_0]
        Scan public.orders
  columns: customer_id int
## COUNT(note) and COUNT(DISTINCT note) are different aggregates
SELECT customer_id, COUNT(note) AS notes FROM orders GROUP BY customer_id HAVING COUNT(DISTINCT note) < COUNT(note)
  Project [customer_id AS customer_id, notes AS notes]
    Filter [__agg_0 < notes]
      Aggregate [group_by: customer_id; aggs: COUNT(note) AS notes, COUNT(DISTINCT note) AS __agg_0]
        Scan public.orders
  columns: customer_id int, notes int not null
## without GROUP BY the whole input is one group
SELECT SUM(amount) AS total FROM orders HAVING COUNT(*) > 0
  Project [total AS total]
    Filter [__agg_0 > 0]
      Aggregate [aggs: SUM(amount) AS total, COUNT(*) AS __agg_0]
        Scan public.orders
  columns: total int
SELECT 1 AS one FROM orders HAVING TRUE
  Project [1 AS one]
    Filter [TRUE]
      Aggregate [aggs: COUNT(*) AS __agg_0]
        Scan public.orders
  columns: one int not null
SELECT 1 AS one FROM orders HAVING 1 = 2
  Project [1 AS one]
    Filter [1 = 2]
      Aggregate [aggs: COUNT(*) AS __agg_0]
        Scan public.orders
  columns: one int not null
## a grouping column needs no aggregate
SELECT customer_id FROM orders GROUP BY customer_id HAVING orders.customer_id IS NOT NULL
  Project [customer_id AS customer_id]
    Filter [orders.customer_id IS NOT NULL]
      Aggregate [group_by: customer_id]
        Scan public.orders
  columns: customer_id int
## WHERE filters rows before grouping, and ORDER BY and LIMIT read the remaining groups
SELECT customer_id, COUNT(*) AS n FROM orders WHERE amount > 0 GROUP BY customer_id
HAVING SUM(amount) > 10 ORDER BY SUM(amount) DESC, customer_id LIMIT 2
  Project [customer_id AS customer_id, n AS n]
    Limit 2 [__agg_0 DESC NULLS FIRST, customer_id ASC NULLS LAST]
      Filter [__agg_0 > 10]
        Aggregate [group_by: customer_id; aggs: COUNT(*) AS n, SUM(amount) AS __agg_0]
          Filter [amount > 0]
            Scan public.orders
  columns: customer_id int, n int not null
SELECT DISTINCT COUNT(*) AS n FROM orders GROUP BY customer_id HAVING MAX(amount) > 5
  Distinct
    Project [n AS n]
      Filter [__agg_0 > 5]
        Aggregate [group_by: customer_id; aggs: COUNT(*) AS n, MAX(amount) AS __agg_0]
          Scan public.orders
  columns: n int not null
## a filtered aggregate in HAVING counts the rows that pass its condition
SELECT o.customer_id FROM orders o GROUP BY o.customer_id
HAVING COUNT(*) FILTER (WHERE o.amount > 0) > 1 AND o.customer_id IS NOT NULL
  Project [customer_id AS customer_id]
    Filter [(__agg_1 > 1) AND (customer_id IS NOT NULL)]
      Aggregate [group_by: customer_id; aggs: COUNT(__expr_0) AS __agg_1]
        Project [(o.amount > 0) OR NULL AS __expr_0, o.customer_id AS customer_id]
          Scan public.orders AS o
  columns: customer_id int
## an output alias does not hide the input column of the same name
SELECT customer_id, SUM(amount) AS note FROM orders GROUP BY customer_id, orders.note HAVING orders.note IS NULL
  Project [customer_id AS customer_id, __agg_0 AS note]
    Filter [orders.note IS NULL]
      Aggregate [group_by: customer_id, orders.note; aggs: SUM(amount) AS __agg_0]
        Scan public.orders
  columns: customer_id int, note int
";

#[test]
fn having_filters_the_groups_of_an_aggregate() {
    assert_plan_report(SAMPLE_SCHEMA_TOML, HAVING_PLANS);
}

const HAVING_SCHEMA: &str = "
sales(store_id int not null, day date, placed_at timestamptz, price numeric(10,2), name text, qty int, tag opaque)
[session]
time_zone = \"UTC\"
text_collation = \"builtin_c_utf8\"
";

const HAVING_PREDICATES: &str = "
## literals take the type of the aggregate, not of an input column named like its alias
MAX(placed_at) > '2026-01-01' | qty > TIMESTAMPTZ '2026-01-01 00:00:00+00'
MAX(placed_at) BETWEEN '2026-01-01' AND '2026-02-01' | (qty >= TIMESTAMPTZ '2026-01-01 00:00:00+00') AND (qty <= TIMESTAMPTZ '2026-02-01 00:00:00+00')
MAX(placed_at) IN ('2026-01-01', '2026-02-01') | (qty = TIMESTAMPTZ '2026-01-01 00:00:00+00') OR (qty = TIMESTAMPTZ '2026-02-01 00:00:00+00')
MAX(placed_at) > DATE '2026-01-01' | qty > TIMESTAMPTZ '2026-01-01 00:00:00+00'
## hidden aggregates
MIN(day) = '2026-01-01' | __agg_0 = DATE '2026-01-01'
MIN(day) <@ daterange('2026-01-01', '2026-02-01') | (__agg_0 >= DATE '2026-01-01') AND (__agg_0 < DATE '2026-02-01')
SUM(price) > '1.5' | __agg_0 > NUMERIC '1.5'
AVG(qty) >= 1.5 | __agg_0 >= NUMERIC '1.5'
SUM(price) + '1.5' > 0 | (__agg_0 + NUMERIC '1.5') > 0
-SUM(qty) < 0 | (-__agg_0) < 0
SUM(price) NOT BETWEEN 1 AND '2.5' | NOT ((__agg_0 >= 1) AND (__agg_0 <= NUMERIC '2.5'))
COUNT(*) IN (1, 2) | (__agg_0 = 1) OR (__agg_0 = 2)
SUM(price) IN (COUNT(*), 1.5) | (__agg_0 = __agg_1) OR (__agg_0 = NUMERIC '1.5')
store_id IN (COUNT(*), MIN(qty)) | (store_id = __agg_0) OR (store_id = __agg_1)
SUM(qty) IS NULL | __agg_0 IS NULL
COALESCE(SUM(price), 0) > 0 | (COALESCE(__agg_0, NUMERIC '0')) > 0
COALESCE(MAX(name), 'none') = 'none' | (COALESCE(__agg_0, 'none')) = 'none'
MAX(name) LIKE 'a%' | __agg_0 LIKE 'a%'
NOT (SUM(qty) > 0) OR store_id = 3 | (NOT (__agg_0 > 0)) OR (store_id = 3)
NULL | NULL
";

#[test]
fn having_types_its_operands_after_aggregation() {
    let query = "SELECT store_id, MAX(placed_at) AS qty FROM sales GROUP BY store_id HAVING";
    for [condition, expected] in rows(HAVING_PREDICATES) {
        let plan = common::lower_ok(HAVING_SCHEMA, &format!("{query} {condition}")).plan;
        let filters = plan.nodes().into_iter().filter_map(|node| {
            let RelationalExpression::Filter { input, predicate } = node else { return None };
            assert!(matches!(input.as_ref(), RelationalExpression::Aggregate { .. }), "{plan}");
            Some(predicate.to_string())
        });
        assert_eq!(filters.collect::<Vec<_>>(), [expected], "`{condition}`");
    }
}

const UNSUPPORTED_HAVING: &str = "
SELECT store_id FROM sales GROUP BY store_id HAVING qty > 0 | ungrouped column `qty` in aggregate query | qty
SELECT store_id FROM sales GROUP BY store_id HAVING placed_at > '2026-01-01' | ungrouped column `placed_at` in aggregate query | placed_at
SELECT store_id FROM sales GROUP BY store_id HAVING COALESCE(name, 'a') = 'a' | ungrouped column `name` in aggregate query | name
SELECT store_id FROM sales GROUP BY store_id HAVING day::date = '2026-01-01' | ungrouped column `day` in aggregate query | day
SELECT store_id, SUM(price) AS qty FROM sales GROUP BY store_id HAVING qty > 0 | ungrouped column `qty` in aggregate query | qty
SELECT COUNT(*) AS n FROM sales HAVING store_id > 0 | ungrouped column `store_id` in aggregate query | store_id
SELECT store_id FROM sales HAVING COUNT(*) > 0 | ungrouped column `store_id` in aggregate query | store_id
SELECT store_id FROM sales HAVING TRUE | ungrouped column `store_id` in aggregate query | store_id
SELECT * FROM sales HAVING TRUE | wildcard in aggregate query | *
SELECT * FROM sales GROUP BY store_id HAVING COUNT(*) > 0 | wildcard in aggregate query | *
SELECT store_id FROM sales GROUP BY store_id HAVING SUM(COUNT(*)) > 0 | nested aggregate inside SUM | COUNT
SELECT store_id FROM sales GROUP BY store_id HAVING SUM(qty) OVER () > 0 | window function (OVER) | SUM(qty
SELECT store_id FROM sales GROUP BY store_id HAVING COUNT(*) > (SELECT COUNT(*) FROM sales) | scalar subquery in this position (only SELECT items and top-level WHERE expressions, outside casts and aggregate arguments, are supported) | SELECT COUNT(*) FROM sales
SELECT store_id FROM sales GROUP BY store_id HAVING EXISTS (SELECT 1 FROM sales) | unsupported expression | SELECT 1 FROM sales
SELECT store_id FROM sales GROUP BY store_id HAVING store_id IN (SELECT qty FROM sales) | unsupported expression | store_id IN (SELECT qty FROM sales
SELECT store_id FROM sales GROUP BY store_id, tag HAVING tag IN ('a', 'b') | IN comparison on an opaque column | tag
SELECT store_id FROM sales WHERE EXISTS (SELECT 1 FROM sales s HAVING COUNT(*) > 5) | HAVING in a predicate subquery | COUNT(*) > 5
SELECT store_id FROM sales WHERE store_id IN (SELECT qty FROM sales s HAVING FALSE) | HAVING in a predicate subquery | FALSE
SELECT store_id FROM sales WHERE NOT EXISTS (SELECT 1 FROM sales s GROUP BY qty HAVING COUNT(*) > 5) | HAVING in a predicate subquery | COUNT(*) > 5
";

#[test]
fn having_rejects_what_a_group_cannot_supply() {
    assert_unsupported_rows(HAVING_SCHEMA, UNSUPPORTED_HAVING);
    assert_outcomes(
        HAVING_SCHEMA,
        "
SELECT store_id, SUM(price) AS total FROM sales GROUP BY store_id HAVING total > 0 | unknown column
SELECT a.store_id FROM sales a JOIN sales b ON a.qty = b.qty GROUP BY a.store_id HAVING qty > 0 | ambiguous column
SELECT store_id FROM sales GROUP BY store_id HAVING SUM(qty) > '1.5' | rejected
SELECT store_id FROM sales GROUP BY store_id HAVING MAX(day) = 1 | rejected
SELECT store_id FROM sales GROUP BY store_id HAVING MAX(tag) = 'a' | rejected
",
    );
    for (predicate, actual) in [("COUNT(*)", SqlType::Int), ("MAX(name)", SqlType::Text)] {
        let sql = format!("SELECT store_id FROM sales GROUP BY store_id HAVING {predicate}");
        let err = common::lower_err(HAVING_SCHEMA, &sql);
        assert_eq!(ir_source(&err), &IrError::PredicateNotBool { actual }, "`{sql}`");
        assert!(predicate.starts_with(span_text(&sql, &err)), "`{sql}`: {err:?}");
    }
}

/// Each `query | keys` row: an ORDER BY without LIMIT resolves its keys but keeps the bag of rows,
/// so `{query} ORDER BY {keys}` lowers like `query`.
const UNLIMITED_SORT_KEYS: &str = "
SELECT * FROM orders | 2 DESC NULLS LAST, 4 ASC NULLS FIRST
SELECT order_id FROM orders | orders.note, amount
SELECT DISTINCT amount AS note FROM orders | note, orders.amount
SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id | n, COUNT(*)
SELECT customer_id AS amount FROM orders GROUP BY customer_id | amount
SELECT DISTINCT customer_id, COUNT(amount) AS n FROM orders GROUP BY customer_id | COUNT(orders.amount)
SELECT DISTINCT COUNT(DISTINCT customer_id) AS n FROM orders | COUNT(DISTINCT orders.customer_id)
";

const EQUIVALENT_QUERIES: &str = "
SELECT COUNT(((amount))) AS v FROM orders | SELECT COUNT(amount) AS v FROM orders
SELECT SUM(((amount))) AS v FROM orders | SELECT SUM(amount) AS v FROM orders
SELECT AVG(((amount))) AS v FROM orders | SELECT AVG(amount) AS v FROM orders
SELECT MIN(((amount))) AS v FROM orders | SELECT MIN(amount) AS v FROM orders
SELECT MAX(((amount))) AS v FROM orders | SELECT MAX(amount) AS v FROM orders
SELECT COUNT(ALL amount) AS n FROM orders | SELECT COUNT(amount) AS n FROM orders
SELECT note IN ('one', 'two') AS test FROM orders | SELECT note = 'one' OR note = 'two' AS test FROM orders
SELECT customer_id NOT IN (NULL, amount) AS test FROM orders | SELECT NOT (customer_id = NULL OR customer_id = amount) AS test FROM orders
SELECT amount IN (1.25, '2.5') AS test FROM orders | SELECT amount = 1.25 OR amount = 2.5 AS test FROM orders
SELECT order_id IN (1) AS test FROM orders | SELECT order_id = 1 AS test FROM orders
SELECT amount IN (-5, 0) AS test FROM orders | SELECT amount = -5 OR amount = 0 AS test FROM orders
SELECT -5 NOT IN (amount, -1) AS test FROM orders | SELECT NOT (-5 = amount OR -5 = -1) AS test FROM orders
WITH r AS (SELECT order_id FROM orders ORDER BY order_id) SELECT order_id FROM r | WITH r AS (SELECT order_id FROM orders) SELECT order_id FROM r
WITH big AS MATERIALIZED (SELECT order_id FROM orders WHERE amount > 100) SELECT order_id FROM big
  => WITH big AS (SELECT order_id FROM orders WHERE amount > 100) SELECT order_id FROM big
WITH big AS NOT MATERIALIZED (SELECT order_id FROM orders WHERE amount > 100) SELECT order_id FROM big
  => WITH big AS (SELECT order_id FROM orders WHERE amount > 100) SELECT order_id FROM big
SELECT o.order_id FROM orders o JOIN payments p ON o.order_id IN (p.order_id, p.payment_id)
  => SELECT o.order_id FROM orders o JOIN payments p ON o.order_id = p.order_id OR o.order_id = p.payment_id
SELECT order_id FROM orders WHERE ((SELECT (COUNT(*)) FROM payments)) < 3 | SELECT order_id FROM orders WHERE (SELECT COUNT(*) FROM payments) < 3
";

#[test]
fn equivalent_spellings_and_unlimited_sort_keys_lower_identically() {
    for [sql, equivalent] in rows(&join_wrapped_cells(EQUIVALENT_QUERIES)) {
        assert_eq!(lower_ok(sql), lower_ok(equivalent), "`{sql}`");
    }
    for [sql, keys] in rows(UNLIMITED_SORT_KEYS) {
        assert_eq!(lower_ok(&format!("{sql} ORDER BY {keys}")), lower_ok(sql), "`{sql}`");
    }
}

const NAME_ERRORS: &str = "
WITH ghost AS (SELECT order_id FROM ghost) SELECT order_id FROM ghost | unknown table ghost | ghost
WITH a AS (SELECT order_id FROM b), b AS (SELECT order_id FROM orders) SELECT order_id FROM a | unknown table b | b
WITH s AS (WITH inner_cte AS (SELECT order_id FROM orders) SELECT order_id FROM inner_cte) SELECT order_id FROM inner_cte | unknown table inner_cte | inner_cte
SELECT ghost.* FROM orders | unknown table ghost | ghost
WITH r AS (SELECT order_id FROM orders), r AS (SELECT order_id FROM ghost) SELECT order_id FROM r | duplicate scope r | r
SELECT order_id FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id | ambiguous column order_id | order_id
SELECT order_id FROM orders LEFT JOIN orders ON orders.order_id = orders.order_id | duplicate scope public.orders | orders
";

#[test]
fn rejects_unknown_duplicate_and_ambiguous_names_with_spans() {
    assert_ir_error_rows(SAMPLE_SCHEMA_TOML, NAME_ERRORS);
    let duplicate = "WITH r AS (SELECT order_id FROM orders), r AS (SELECT order_id FROM ghost) \
                     SELECT order_id FROM r";
    let duplicate_offset = lower_err(duplicate).span().map(|span| span.offset);
    assert_eq!(duplicate_offset, duplicate.find("r AS (SELECT order_id FROM ghost"));
}

const MISSING_ALIASES: &str = "
SELECT SUM(amount) FROM orders | SUM(amount | expression `SUM(amount)` in SELECT list requires an explicit AS alias
SELECT amount + 1 FROM orders | amount + 1 | expression `amount + 1` in SELECT list requires an explicit AS alias
SELECT COUNT(DISTINCT customer_id) FROM orders | COUNT(DISTINCT customer_id | expression `COUNT(DISTINCT customer_id)` in SELECT list requires an explicit AS alias
";

#[test]
fn rejects_missing_aliases_multiple_statements_and_empty_queries() {
    let is_missing_alias = |err: &FrontendError| matches!(err, FrontendError::MissingAlias { .. });
    assert_error_rows(SAMPLE_SCHEMA_TOML, "", MISSING_ALIASES, is_missing_alias);
    let sql = "SELECT order_id FROM orders; SELECT payment_id FROM payments";
    let err = lower_err(sql);
    assert!(matches!(err, FrontendError::MultipleStatements { count: 2, .. }), "{err:?}");
    assert_eq!(span_text(sql, &err), "SELECT payment_id FROM payments");
    for sql in ["", "   \n\t  ", "-- comment only\n"] {
        assert_eq!(lower_err(sql), FrontendError::EmptyQuery);
    }
}

#[test]
fn order_by_distinct_matches_expressions_before_removing_casts() {
    let schema = "t(n numeric(10,2), ts timestamp)";
    for (expr, source) in [("n::numeric", "t.n"), ("ts::timestamp", "ts")] {
        let sql = format!("SELECT DISTINCT {expr} AS m FROM t ORDER BY ");
        let lower = |key: &str| common::lower(schema, &format!("{sql}{key}"));
        assert!(lower(source).is_err());
        assert!(lower("m").is_ok());
        assert!(lower("1").is_ok());
    }
}

#[test]
fn order_by_requires_quotes_around_reserved_output_names() {
    for name in ["all", "from", "join", "user", "limit"] {
        let sql = format!(r#"SELECT order_id AS "{name}" FROM orders ORDER BY "#);
        lower_err(&format!("{sql}{name}"));
        lower_ok(&format!(r#"{sql}"{name}""#));
    }
}

#[test]
fn scalar_comparison_reverses_the_operator_and_keeps_negation_inside_the_join() {
    let plan = |filter: &str| lower_ok(&format!("SELECT order_id FROM orders WHERE {filter}")).plan;
    let inner = "(SELECT AVG(amount) FROM payments)";
    for (op, reverse) in
        [("=", "="), ("<>", "!="), ("<", ">"), (">", "<"), (">=", "<="), ("<=", ">=")]
    {
        let direct = format!("amount {op} {inner}");
        assert_eq!(plan(&direct), plan(&format!("{inner} {reverse} amount")));
        assert_eq!(plan(&direct), plan(&format!("NOT NOT ({direct})")));
        assert_ne!(plan(&direct), plan(&format!("NOT ({direct})")));
    }
}

#[test]
fn scalar_comparison_rejects_opaque_operands_and_requires_matching_temporal_types() {
    let test = "x = (SELECT x FROM t ORDER BY id LIMIT 1)";
    for sql in [
        format!("SELECT id FROM t WHERE {test}"),
        format!("SELECT id FROM t WHERE {test} OR id = 1"),
        format!("SELECT {test} AS same FROM t"),
    ] {
        assert!(common::lower_err("t(x opaque, id int)", &sql).to_string().contains("opaque"));
    }
    let by_opaque_key = "SELECT (SELECT COUNT(*) FROM t i WHERE i.x = o.x) AS n FROM t o";
    common::lower_ok("t(x opaque, id int)", by_opaque_key);
    for (col, valid) in [("ts", true), ("d", false)] {
        let sql = format!("SELECT d FROM t WHERE ts < (SELECT MAX({col}) FROM t)");
        assert_eq!(common::lower("t(d date, ts timestamp)", &sql).is_ok(), valid);
        let sql = format!("SELECT (SELECT COUNT(*) FROM t i WHERE i.{col} = o.ts) AS n FROM t o");
        assert_eq!(common::lower("t(d date, ts timestamp)", &sql).is_ok(), valid);
    }
}

#[test]
fn semijoin_alias_shadowing_uses_the_postgresql_identifier_byte_limit() {
    let plan = |outer: &str, inner: &str| {
        lower_ok(&format!(
            "SELECT NULL AS marker FROM orders {outer} WHERE {outer}.amount = 1
             AND EXISTS (SELECT 1 FROM orders {inner} WHERE {outer}.amount = 2)"
        ))
        .plan
    };
    let bare = "z".repeat(63);
    assert_eq!(plan(&format!("{bare}a"), &format!("{bare}b")), plan(&bare, &bare));
    let prefix = "Z".repeat(62);
    let short = format!("\"{prefix}\"");
    let outer = format!("\"{prefix}é\"");
    let inner = format!("\"{prefix}東\"");
    assert_eq!(plan(&outer, &inner), plan(&short, &short));
}

#[test]
fn semijoin_system_columns_do_not_capture_an_outer_cte_column() {
    for system in ["ctid", "tableoid", "xmin", "xmax", "cmin", "cmax"] {
        let query = format!(
            "WITH q AS (SELECT customer_id AS {system} FROM orders)
             SELECT NULL AS marker FROM q WHERE {system} IS NULL
             AND EXISTS (SELECT 1 FROM payments p WHERE {system} IS NOT NULL)"
        );
        assert_outcome(SAMPLE_SCHEMA_TOML, &query, "unknown column");
    }
    for (source, column) in [
        ("payments p", "q.ctid"),
        ("r", "ctid"),
        ("payments p JOIN customers c ON p.order_id = c.customer_id", "ctid"),
    ] {
        lower_ok(&format!(
            "WITH q AS (SELECT customer_id AS ctid FROM orders), r AS (SELECT order_id FROM payments)
             SELECT NULL AS marker FROM q WHERE ctid IS NULL
             AND EXISTS (SELECT 1 FROM {source} WHERE {column} IS NOT NULL)"
        ));
    }
}

const PLAN_FRAGMENTS: &str = "
SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id ORDER BY 2 DESC, customer_id NULLS FIRST LIMIT 0 | Limit 0 [n DESC NULLS FIRST, customer_id ASC NULLS FIRST]
SELECT customer_id FROM orders GROUP BY customer_id ORDER BY SUM(amount) DESC NULLS LAST LIMIT 99 | Limit 99 [__agg_0 DESC NULLS LAST]
SELECT order_id AS amount FROM orders ORDER BY amount LIMIT 1 | Limit 1 [order_id ASC NULLS LAST]
SELECT active FROM customers ORDER BY 1 LIMIT 1 | Limit 1 [active ASC NULLS LAST]
SELECT DISTINCT COUNT(DISTINCT customer_id) AS n FROM orders | COUNT(DISTINCT customer_id)
SELECT order_id FROM orders __sqlws_inner WHERE EXISTS (SELECT 1 FROM payments WHERE order_id = __sqlws_inner.order_id) | __sqlws_inner_
SELECT (SELECT COUNT(*) FROM payments) AS n FROM orders __sqlws_scalar_0 | Rename AS __sqlws_scalar_0_
";

#[test]
fn plans_bind_limit_keys_and_null_ordering_count_distinct_and_fresh_semijoin_aliases() {
    for [sql, expected] in rows(PLAN_FRAGMENTS) {
        let plan = lower_ok(sql).plan.to_string();
        assert!(plan.contains(expected), "{plan}");
    }
}

#[test]
fn ordered_limit_rejects_transitive_inlining_of_tied_choices() {
    let a = "a AS (SELECT order_id FROM orders ORDER BY amount LIMIT 1)";
    for definition in [
        "b AS NOT MATERIALIZED (SELECT order_id FROM a)",
        "b AS NOT MATERIALIZED (WITH m AS (SELECT order_id FROM a) SELECT order_id FROM m)",
        "m AS (SELECT order_id FROM a), b AS NOT MATERIALIZED (SELECT order_id FROM m)",
    ] {
        let sql = format!(
            "WITH {a}, {definition} SELECT NULL AS marker FROM b x JOIN b y ON x.order_id <> y.order_id"
        );
        assert_outcome(SAMPLE_SCHEMA_TOML, &sql, "unsupported");
        lower_ok(&sql.replace("NOT MATERIALIZED", "MATERIALIZED"));
    }
}

#[test]
fn in_list_has_bounded_depth_for_long_lists() {
    let items = (0..4096).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    lower_ok(&format!("SELECT order_id FROM orders WHERE order_id IN ({items})"));
}

const TEXT_COLLATION_OUTCOMES: &str = r#"
SELECT note FROM orders WHERE note BETWEEN 'A' AND 'z' | unsupported | note text
SELECT note FROM orders WHERE NULL <= note OR note > 'a' | unsupported | note text
SELECT note AS n FROM orders ORDER BY n LIMIT 1 | unsupported | n text
SELECT DISTINCT note FROM orders ORDER BY 1 DESC LIMIT 1 | unsupported | note text
SELECT note, COUNT(*) AS n FROM orders GROUP BY note ORDER BY n, note LIMIT 2 | unsupported | note text, n int not null
SELECT note FROM orders ORDER BY note | note text | note text
SELECT note FROM orders WHERE note < amount | rejected | rejected
SELECT note FROM orders WHERE note < 'abc' COLLATE "C" | unsupported | unsupported
SELECT note FROM orders ORDER BY note COLLATE "C" LIMIT 1 | unsupported | unsupported
SELECT note FROM orders WHERE note LIKE '%é_' | unsupported | note text
SELECT note FROM orders WHERE note NOT ILIKE '%b%c%' | unsupported | note text
SELECT note FROM orders WHERE NULL ILIKE 'abc' | unsupported | note text
SELECT note FROM orders WHERE note LIKE 'A\_%' | unsupported | note text
SELECT note FROM orders WHERE note LIKE 'x%' AND note NOT LIKE '%z' | unsupported | note text
SELECT note FROM orders WHERE note LIKE note | unsupported | unsupported
SELECT note FROM orders WHERE amount ILIKE '1%' | unsupported | rejected
SELECT note FROM orders WHERE missing LIKE 'x%' | unsupported | unknown column
SELECT note FROM orders WHERE note ILIKE 'É%' | unsupported | unsupported
SELECT note FROM orders WHERE note LIKE 'x\' | unsupported | rejected
SELECT note FROM orders WHERE note LIKE 'x%' ESCAPE '!' | unsupported | unsupported
SELECT note FROM orders WHERE note LIKE ANY (ARRAY['A','B']) | unsupported | unsupported
"#;

#[test]
fn text_order_and_patterns_require_a_known_collation_when_row_membership_depends_on_it() {
    let collated_schema = collated(SAMPLE_SCHEMA_TOML);
    for [sql, outcome, collated_outcome] in rows(TEXT_COLLATION_OUTCOMES) {
        assert_outcome(SAMPLE_SCHEMA_TOML, sql, outcome);
        assert_outcome(&collated_schema, sql, collated_outcome);
    }
}

fn assert_avg_argument_refused(schema: &str, sql: &str) {
    let err = common::lower_err(schema, sql);
    let IrError::UnsupportedAggregateArgument { op, .. } = ir_source(&err) else {
        panic!("`{sql}` should refuse its AVG argument, got {err:?}");
    };
    assert_eq!(op.func, AggFunc::Avg, "`{sql}`");
    span_text(sql, &err);
}

#[test]
fn average_uses_postgresql_numeric_sources_for_nested_averages_and_merged_join_columns() {
    let nested = "WITH m AS (SELECT AVG(amount) AS a FROM orders) SELECT AVG(a) AS v FROM m";
    assert_avg_argument_refused(SAMPLE_SCHEMA_TOML, nested);
    let schema = "a(v numeric(10,2))\nb(v numeric)\nc(v numeric(30,24))";
    for query in [
        "SELECT AVG(v) AS m FROM a JOIN b USING (v)",
        "SELECT AVG(j.v) AS m FROM a JOIN b USING (v) AS j",
        "SELECT AVG(v) AS m FROM a JOIN b USING (v) JOIN c USING (v)",
        "WITH x AS (SELECT * FROM a JOIN b USING (v)) SELECT AVG(v) AS m FROM x",
        "WITH x AS (SELECT v AS n FROM a JOIN b USING (v)) SELECT AVG(n) AS m FROM x",
    ] {
        assert_avg_argument_refused(schema, query);
    }
    for (prefix, join, source) in [
        ("", "a LEFT JOIN b USING (v)", "public.a.v"),
        ("", "a JOIN c USING (v)", "public.a.v"),
        ("", "a JOIN c USING (v) JOIN b USING (v)", "public.a.v"),
        ("WITH x AS (SELECT v::numeric AS v FROM c)", "a JOIN x USING (v)", "x.v"),
        ("WITH x AS (SELECT * FROM c JOIN a USING (v))", "a JOIN x USING (v)", "x.v"),
        ("WITH x AS (SELECT c.* FROM c JOIN a USING (v))", "a JOIN x USING (v)", "public.a.v"),
        ("WITH x AS (SELECT v FROM a JOIN c USING (v))", "x JOIN b USING (v)", "x.v"),
    ] {
        let plan = |col: &str| {
            common::lower_ok(schema, &format!("{prefix} SELECT AVG({col}) AS m FROM {join}")).plan
        };
        assert_eq!(plan("v"), plan(source), "{prefix} {join}");
    }
    assert!(common::lower(schema, "SELECT AVG(a.v) AS m FROM a JOIN b USING (v)").is_ok());
}

#[test]
fn extrema_require_known_order_and_keep_a_known_numeric_scale() {
    let toml = "t(category text, price numeric(12,4), active bool, unknown opaque)";
    for op in ["MIN", "MAX"] {
        for sql in [
            format!("SELECT {op}(category) AS x FROM t"),
            format!("SELECT active FROM t GROUP BY active ORDER BY {op}(category) LIMIT 1"),
        ] {
            assert!(common::lower_err(toml, &sql).to_string().contains("text_collation"));
            common::lower_ok(&collated(toml), &sql);
        }
        for invalid in ["*", "active OR TRUE", "COUNT(*)", "active", "unknown", "missing", "t.*"] {
            let query = format!("SELECT {op}({invalid}) AS x FROM t");
            assert!(common::lower(toml, &query).is_err(), "{query}");
        }
        let query = format!(
            "WITH p AS (SELECT {op}((price)) AS x FROM t GROUP BY category)
             SELECT AVG(x) AS avg_price FROM p"
        );
        common::lower_ok(toml, &query);
    }
}

#[test]
fn extrema_distinct_sort_keys_match_duplicate_treatment_before_folding() {
    for op in ["MIN", "MAX"] {
        for (projected, sorted) in
            [("DISTINCT amount", "amount"), ("amount", "DISTINCT orders.amount")]
        {
            let sql = format!(
                "SELECT DISTINCT customer_id, {op}({projected}) AS n FROM orders GROUP BY customer_id ORDER BY {op}({sorted})"
            );
            assert_outcome(SAMPLE_SCHEMA_TOML, &sql, "unsupported");
            assert_outcome(SAMPLE_SCHEMA_TOML, &format!("{sql} LIMIT 1"), "unsupported");
            lower_ok(&sql.replacen("SELECT DISTINCT", "SELECT", 1));
        }
        for (projected, sorted) in [
            ("DISTINCT amount", "DISTINCT orders.amount"),
            ("ALL amount", "amount"),
            ("amount", "ALL orders.amount"),
        ] {
            lower_ok(&format!(
                "SELECT DISTINCT customer_id, {op}({projected}) AS n FROM orders GROUP BY customer_id ORDER BY {op}({sorted}) LIMIT 1"
            ));
        }
    }
}

#[test]
fn set_operations_lower_to_unions_semi_joins_and_anti_joins() {
    assert_plan_report(SET_OPERATION_SCHEMA, UNION_PLANS);
    assert_plan_report(SET_OPERATION_SCHEMA, INTERSECT_AND_EXCEPT_PLANS);
    assert_outcomes(SET_OPERATION_SCHEMA, SET_OPERATION_OUTCOMES);
}

#[test]
fn set_operations_report_unsupported_forms_and_mismatched_branches_at_their_source() {
    assert_unsupported_rows(SET_OPERATION_SCHEMA, SET_OPERATION_REJECTIONS);
    let is_ir = |err: &FrontendError| matches!(err, FrontendError::Ir { .. });
    let is_mismatch =
        |err: &FrontendError| matches!(err, FrontendError::InvalidSetOperation { .. });
    for (table, is_kind) in [
        (SET_OPERATION_NAME_ERRORS, is_ir as fn(&FrontendError) -> bool),
        (SET_OPERATION_MISMATCHES, is_mismatch),
    ] {
        for [sql, message, spanned] in rows(table) {
            let err = common::lower_err(SET_OPERATION_SCHEMA, sql);
            assert!(is_kind(&err), "`{sql}`: {err:?}");
            assert_eq!(err.to_string(), message, "`{sql}`");
            assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
        }
    }
}

const MERGED_NUMERIC_EXTREMA: &str = "
SELECT DISTINCT MIN(v) AS m FROM a JOIN b USING (v) AS j GROUP BY k ORDER BY MIN(a.v) | unsupported
SELECT DISTINCT MAX(a.v) AS m FROM a JOIN b USING (v) AS j GROUP BY k ORDER BY MAX(j.v) LIMIT 1 | unsupported
SELECT DISTINCT v AS m FROM a JOIN b USING (v) AS j ORDER BY a.v | unsupported
SELECT DISTINCT a.v AS m FROM a JOIN b USING (v) AS j ORDER BY v | unsupported
SELECT MIN(k) AS m, a.v FROM a JOIN b USING (v) AS j GROUP BY v | unsupported
SELECT MIN(k) AS m FROM a JOIN b USING (v) AS j GROUP BY j.v ORDER BY a.v | unsupported
SELECT DISTINCT MIN(j.v) AS m FROM a JOIN b USING (v) AS j GROUP BY k ORDER BY MIN(v) | m numeric
SELECT DISTINCT MAX(a.v) AS m FROM a JOIN b USING (v) AS j GROUP BY k ORDER BY MAX(a.v) | m numeric
SELECT DISTINCT v AS m FROM a JOIN b USING (v) AS j ORDER BY j.v | m numeric
SELECT MIN(k) AS m, v FROM a JOIN b USING (v) AS j GROUP BY a.v | m int, v numeric
SELECT MIN(k) AS m, j.v FROM a JOIN b USING (v) AS j GROUP BY v | m int, v numeric
";

#[test]
fn extrema_merged_numeric_columns_match_postgresql_relabels_before_simplification() {
    assert_outcomes("a(k int, v numeric(10,2))\nb(v numeric(12,4))", MERGED_NUMERIC_EXTREMA);
}

#[test]
fn extrema_do_not_capture_session_role_as_a_bare_column() {
    let schema = collated("t(current_role text, end int)");
    for name in ["current_role", "end"] {
        for template in
            ["SELECT @ AS v FROM t", "SELECT MIN(@) AS v FROM t", "SELECT MAX(@) AS v FROM t"]
        {
            let check = |arg: &str| common::lower(&schema, &template.replace('@', arg));
            assert!(check(name).is_err(), "{name} {template}");
            check(&format!("t.{name}")).unwrap();
            check(&format!("\"{name}\"")).unwrap();
        }
    }
}

#[test]
fn extrema_require_postgresql_null_test_syntax() {
    for arg in ["MIN(amount)", "order_id", "(MAX(amount))"] {
        let select = |suffix: &str| format!("SELECT {arg} {suffix} AS known FROM orders");
        assert_outcome(SAMPLE_SCHEMA_TOML, &select("NOT NULL"), "unsupported");
        assert_outcome(SAMPLE_SCHEMA_TOML, &select("NOT /* testing */ NULL"), "unsupported");
        lower_ok(&select("IS /* testing */ NOT NULL"));
        lower_ok(&select("NOTNULL"));
    }
    lower_ok("SELECT NOT NULL AS unknown_value FROM orders");
    lower_ok("SELECT 'x NOT NULL' AS literal FROM orders");
}

const RELATION_ALIAS_PLANS: &str = "
## subqueries in FROM and JOIN
SELECT sub.order_id FROM (SELECT order_id FROM orders) sub
  Project [sub.order_id AS order_id]
    Rename AS sub
      Project [order_id AS order_id]
        Scan public.orders
  columns: order_id int not null
SELECT c.name, t.n FROM customers c LEFT JOIN
(SELECT customer_id, COUNT(order_id) AS n FROM orders GROUP BY customer_id) AS t ON t.customer_id = c.customer_id
  Project [c.name AS name, t.n AS n]
    Join [LEFT ON t.customer_id = c.customer_id]
      Scan public.customers AS c
      Rename AS t
        Project [customer_id AS customer_id, n AS n]
          Aggregate [group_by: customer_id; aggs: COUNT(order_id) AS n]
            Scan public.orders
  columns: name text not null, n int
SELECT n FROM (SELECT COUNT(*) AS n FROM orders)
  Project [__sqlws_subquery_15.n AS n]
    Rename AS __sqlws_subquery_15
      Project [n AS n]
        Aggregate [aggs: COUNT(*) AS n]
          Scan public.orders
  columns: n int not null
## column lists on tables, CTEs and subqueries
WITH r(id) AS (SELECT order_id FROM orders) SELECT id FROM r
  Project [r.order_id AS id]
    Rename AS r
      Project [order_id AS order_id]
        Scan public.orders
  columns: id int not null
SELECT id, o.qty, note FROM orders AS o (id, cust, qty) WHERE cust > 1
  Project [o.order_id AS id, o.amount AS qty, o.note AS note]
    Filter [o.customer_id > 1]
      Scan public.orders AS o
  columns: id int not null, qty int not null, note text
SELECT x, y FROM (SELECT o.order_id, p.order_id FROM orders o JOIN payments p ON o.order_id = p.order_id) AS t (x, y)
  Project [t.__sqlws_output_0 AS x, t.__sqlws_output_1 AS y]
    Rename AS t
      Project [o.order_id AS __sqlws_output_0, p.order_id AS __sqlws_output_1]
        Join [INNER ON o.order_id = p.order_id]
          Scan public.orders AS o
          Scan public.payments AS p
  columns: x int not null, y int not null
";

#[test]
fn from_subqueries_and_column_lists_lower_to_renames_and_scans() {
    assert_plan_report(SAMPLE_SCHEMA_TOML, RELATION_ALIAS_PLANS);
    let user_alias = "SELECT n FROM (SELECT 1 AS n FROM orders) \
                      JOIN payments __SQLWS_subquery_15 ON n = payment_id";
    lower_ok(user_alias);
}

/// Each `query | alias | body` row reads `@` as the named subquery and as a CTE of that body.
const NAMED_BODIES: &str = "
SELECT t.n FROM @ | t | SELECT COUNT(*) AS n FROM orders
SELECT * FROM @ | t | SELECT * FROM orders WHERE note IS NOT NULL
SELECT c.name, t.n FROM customers c JOIN @ ON t.id = c.customer_id | t (id, n) | SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id
SELECT customer_id, n FROM customers JOIN @ USING (customer_id) | t (customer_id, n) | SELECT amount, order_id FROM orders
SELECT id FROM @ ORDER BY id | t (id) | SELECT DISTINCT customer_id FROM orders
SELECT id, amount FROM @ | t (id) | SELECT order_id, amount FROM orders ORDER BY amount DESC, order_id LIMIT 2
SELECT t.id FROM @ | t (id) | SELECT order_id FROM (SELECT order_id FROM orders WHERE amount > 1) q
SELECT t.id FROM @ | t (id) | WITH q AS (SELECT order_id FROM orders) SELECT order_id FROM q
";

#[test]
fn a_from_subquery_has_the_plan_of_the_cte_with_its_body() {
    for [query, alias, body] in rows(NAMED_BODIES) {
        let derived = lower_ok(&query.replace('@', &format!("({body}) AS {alias}")));
        let cte = lower_ok(&format!("WITH {alias} AS ({body}) {}", query.replace('@', "t")));
        assert_eq!(derived.plan.to_string(), cte.plan.to_string(), "`{query}` over `{body}`");
        assert_eq!(derived.output_schema, cte.output_schema, "`{query}` over `{body}`");
    }
}

const RELATION_ALIAS_OUTCOMES: &str = r#"
## a list renames the first columns in order and hides the names it replaces
SELECT * FROM orders o (id) | id int not null, customer_id int, amount int not null, note text
SELECT o.* FROM orders o (a, b, c, d) | a int not null, b int, c int not null, d text
SELECT customer_id, order_id FROM orders o (customer_id, order_id) | customer_id int not null, order_id int
SELECT order_id FROM orders o (id) | unknown column
SELECT o.order_id FROM orders o (id) | unknown column
SELECT orders.id FROM orders o (id) | unknown column
SELECT customer_id FROM (SELECT customer_id FROM orders) t (id) | unknown column
WITH t (id) AS (SELECT customer_id FROM orders) SELECT customer_id FROM t | unknown column
SELECT "Id", "from" FROM orders o ("Id", "from") | Id int not null, from int
SELECT Id FROM orders o ("Id") | unknown column
SELECT note FROM orders o (a, a) | note text
SELECT a FROM orders o (a, a) | ambiguous column
SELECT o.a FROM orders o (a, a) | ambiguous column
SELECT 1 AS one FROM (SELECT order_id, amount FROM orders) t (a, a) | one int not null
SELECT ctid FROM orders o (ctid) | ctid int not null
## a list on a CTE reference renames the columns of the list on its definition
WITH t (a, b) AS (SELECT order_id, note FROM orders) SELECT * FROM t x (c) | c int not null, b text
WITH t (a, b) AS (SELECT order_id, note FROM orders) SELECT a FROM t x (c) | unknown column
WITH t (a, b) AS (SELECT order_id, note FROM orders) SELECT x.b, y.a FROM t x JOIN t y (d, a) ON x.a = y.d | b text, a text
## renamed columns work in every clause
SELECT id, pid FROM orders o (id) JOIN payments p (pid, id) USING (id) | id int not null, pid int not null
SELECT * FROM customers c (id) JOIN payments p (pid, id) USING (id) | id int not null, name text not null, active bool not null, pid int not null, amount int not null
SELECT order_id FROM orders o (id) JOIN payments p USING (order_id) | rejected
SELECT cust, SUM(qty) AS customer_id FROM orders o (id, cust, qty) GROUP BY cust ORDER BY cust | cust int, customer_id int
SELECT DISTINCT cust FROM orders o (id, cust) ORDER BY o.cust | cust int
SELECT id FROM orders o (id) WHERE EXISTS (SELECT 1 FROM payments p (pid, oid) WHERE p.oid = o.id) | id int not null
SELECT id FROM orders o (id) WHERE EXISTS (SELECT 1 FROM (SELECT order_id FROM payments) WHERE order_id = o.id) | id int not null
SELECT id FROM orders o (id) WHERE id IN (SELECT x FROM (SELECT order_id FROM payments) p (x)) | id int not null
SELECT id FROM orders o (id) WHERE amount > (SELECT n FROM (SELECT COUNT(*) FROM payments) t (n)) | id int not null
## an unnamed subquery is reachable by its columns alone
SELECT a, b FROM (SELECT order_id AS a FROM orders) JOIN (SELECT order_id AS b FROM payments) ON a = b | a int not null, b int not null
SELECT * FROM (SELECT note FROM (SELECT note, amount FROM orders)) | note text
SELECT unnamed_subquery.n FROM (SELECT COUNT(*) AS n FROM orders) | unknown column
SELECT __sqlws_subquery_35.n FROM (SELECT COUNT(*) AS n FROM orders) | unknown column
SELECT order_id FROM (SELECT order_id FROM orders) JOIN (SELECT order_id FROM payments) ON true | ambiguous column
## PostgreSQL labels order the body, whose own names stay hidden from the list
SELECT id FROM (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id ORDER BY count LIMIT 1) t (id, n) | id int
SELECT v FROM (SELECT amount + 1 FROM orders ORDER BY "?column?") t (v) | v int not null
SELECT id FROM (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id ORDER BY n LIMIT 1) t (id, n) | unknown column
SELECT count FROM (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id) t (id, n) | unknown column
SELECT x, y, z FROM (SELECT COUNT(*), COUNT(note), amount IS NULL FROM orders GROUP BY amount) t (x, y, z) | x int not null, y int not null, z bool not null
SELECT c, n FROM (SELECT o.*, amount + 1 FROM orders o) t (a, b, c, d, n) | c int not null, n int not null
"#;

const RELATION_ALIAS_REFUSALS: &str = "
SELECT 1 AS one FROM LATERAL (SELECT order_id FROM orders) t | LATERAL subquery | SELECT order_id FROM orders
SELECT 1 AS one FROM customers c JOIN LATERAL (SELECT order_id FROM orders WHERE customer_id = c.customer_id) t ON true | LATERAL subquery | SELECT order_id FROM orders WHERE customer_id = c.customer_id
SELECT 1 AS one FROM customers c JOIN (SELECT order_id FROM orders WHERE customer_id = c.customer_id) t ON true | reference to `c.customer_id` from a subquery in FROM (requires LATERAL) | c.customer_id
SELECT 1 AS one FROM customers JOIN (SELECT order_id, name FROM orders) t ON true | reference to `name` from a subquery in FROM (requires LATERAL) | name
SELECT 1 AS one FROM customers c (id) JOIN (SELECT COUNT(id) AS n FROM orders) t ON true | reference to `id` from a subquery in FROM (requires LATERAL) | id
SELECT 1 AS one FROM customers c JOIN (SELECT c.* FROM orders) t ON true | reference to `c` from a subquery in FROM (requires LATERAL) | c
SELECT 1 AS one FROM customers c JOIN (SELECT order_id FROM (SELECT order_id FROM orders WHERE c.active) q) t ON true | reference to `c.active` from a subquery in FROM (requires LATERAL) | c.active
SELECT 1 AS one FROM customers c JOIN (SELECT order_id FROM orders o WHERE EXISTS (SELECT 1 FROM payments WHERE c.active)) t ON true | reference to `c.active` from a subquery in FROM (requires LATERAL) | c.active
SELECT 1 AS one FROM orders o (id, select) | unquoted reserved word in column alias | select
SELECT 1 AS one FROM orders o (id int) | typed column alias | id
SELECT 1 AS one FROM orders o JOIN (payments p JOIN customers c ON true) ON true | non-table FROM item | payments p JOIN customers c ON true
SELECT 1 AS one FROM (VALUES (1), (2)) t (v) | VALUES query | (1), (2)
SELECT 1 AS one FROM (SELECT note::text FROM orders) t (v) | cast of column `note` to TEXT | note
SELECT 1 AS one FROM orders WHERE EXISTS (SELECT 1 FROM (SELECT order_id FROM payments ORDER BY order_id LIMIT 1) p) | subquery depending on LIMIT | SELECT 1 FROM (SELECT order_id FROM payments ORDER BY order_id LIMIT 1) p
";

const RELATION_ALIAS_NAME_ERRORS: &str = "
SELECT 1 AS one FROM orders o JOIN (SELECT o.name FROM orders o) t ON true | unknown column o.name | o.name
SELECT 1 AS one FROM customers c JOIN (SELECT order_id FROM c) t ON true | unknown table c | c
SELECT 1 AS one FROM orders JOIN (SELECT p.missing FROM payments p) t (missing) ON true | unknown column p.missing | p.missing
SELECT 1 AS one FROM orders t JOIN (SELECT payment_id FROM payments) t ON true | duplicate scope t | t
SELECT 1 AS one FROM (SELECT order_id, order_id FROM orders) t | duplicate column order_id | SELECT order_id, order_id FROM orders
";

const LONG_COLUMN_LISTS: &str = "
SELECT 1 AS one FROM orders AS o (a, b, c, d, e, f) | e, f | relation `o` has 4 columns available but 6 columns specified
SELECT 1 AS one FROM (SELECT order_id, note FROM orders) AS t (a, b, c) | c | relation `t` has 2 columns available but 3 columns specified
WITH t (a, b, c) AS (SELECT order_id, note FROM orders) SELECT 1 AS one FROM orders | c | relation `t` has 2 columns available but 3 columns specified
WITH t (a, b) AS (SELECT order_id, note FROM orders) SELECT 1 AS one FROM t x (a, b, c) | c | relation `x` has 2 columns available but 3 columns specified
";

const UNLISTED_ALIASES: &str = "
SELECT 1 AS one FROM (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id) t | COUNT | expression `COUNT(*)` in SELECT list requires an explicit AS alias
SELECT 1 AS one FROM (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id) t (id) | COUNT | expression `COUNT(*)` in SELECT list requires an explicit AS alias
WITH t (id) AS (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id) SELECT id FROM t | COUNT | expression `COUNT(*)` in SELECT list requires an explicit AS alias
SELECT 1 AS one FROM (SELECT o.*, amount + 1 FROM orders o) t (a, b) | amount + 1 | expression `amount + 1` in SELECT list requires an explicit AS alias
SELECT 1 AS one FROM (SELECT 1::numeric FROM orders) t (a) | 1 | expression `1::NUMERIC` in SELECT list requires an explicit AS alias
";

#[test]
fn relation_aliases_follow_postgresql_name_rules() {
    assert_outcomes(SAMPLE_SCHEMA_TOML, RELATION_ALIAS_OUTCOMES);
    assert_unsupported_rows(SAMPLE_SCHEMA_TOML, RELATION_ALIAS_REFUSALS);
    assert_ir_error_rows(SAMPLE_SCHEMA_TOML, RELATION_ALIAS_NAME_ERRORS);
    let is_long_list = |err: &FrontendError| matches!(err, FrontendError::ColumnAliasCount { .. });
    assert_error_rows(SAMPLE_SCHEMA_TOML, "", LONG_COLUMN_LISTS, is_long_list);
    let is_missing_alias = |err: &FrontendError| matches!(err, FrontendError::MissingAlias { .. });
    assert_error_rows(SAMPLE_SCHEMA_TOML, "", UNLISTED_ALIASES, is_missing_alias);
}

#[test]
fn renamed_and_swapped_using_columns_keep_the_modifier_of_their_source() {
    let schema = "a(v numeric(10,2), w numeric(12,4))\nb(v numeric(12,4), w numeric(10,2))";
    let outcome = |[selected, sorted]: [&str; 2], join: &str, expected: &str| {
        let sql =
            format!("SELECT DISTINCT MIN({selected}) AS m FROM {join} ORDER BY MIN({sorted})");
        assert_outcome(schema, &sql, expected);
    };
    for (merged, source, join) in [
        ("n", "x.n", "a x (n) JOIN b y (n) USING (n)"),
        ("w", "x.w", "a x (w, v) JOIN b y (w, v) USING (w)"),
        ("n", "x.n", "(SELECT v FROM a) x (n) JOIN (SELECT v FROM b) y (n) USING (n)"),
    ] {
        outcome([merged, source], join, "unsupported");
        outcome([source, merged], join, "unsupported");
        outcome([merged, merged], join, "m numeric");
    }
    for (merged, source, join) in [
        ("n", "x.n", "a x (n) JOIN a y (n) USING (n)"),
        ("w", "x.w", "a x (w, v) JOIN a y (w, v) USING (w)"),
    ] {
        outcome([merged, source], join, "m numeric");
    }
}

#[test]
fn aggregate_errors_name_the_column_as_the_query_writes_it() {
    for [sql, written] in rows(
        "
SELECT AVG(n) AS a FROM (SELECT v AS n FROM t) | n
SELECT AVG(x) AS a FROM (SELECT v, v FROM t) s (x) | x
SELECT AVG(s.x) AS a FROM t AS s (x) | s.x
SELECT k, AVG(x) AS a FROM t AS s (x, k) GROUP BY k ORDER BY AVG(x) | x
SELECT k FROM t AS s (x, k) GROUP BY k ORDER BY AVG(x) | x
WITH s (x) AS (SELECT v FROM t) SELECT AVG(x) AS a FROM s | x
",
    ) {
        let error = common::lower_err("t(v numeric, k int)", sql).to_string();
        let expected = format!("AVG requires a known numeric scale for column `{written}`");
        assert_eq!(error, expected, "`{sql}`");
    }
}
