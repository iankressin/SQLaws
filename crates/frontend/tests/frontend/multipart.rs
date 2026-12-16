use sqlws_frontend::LoweredQuery;
use sqlws_ir::{ColumnName, ColumnRef, IrError, RelationName, TableName, TableQualifier};

use crate::common::{
    assert_unsupported, columns, ir_source, lower_err, lower_ok, plan_report, rows,
};
use crate::join_using::assert_ir_error;

const SCHEMA: &str = r#"
orders(id int not null, amount int not null, only_public int)
analytics.orders(id int not null, amount int not null)
s1.orders(id int not null, amount int not null, only_s1 int not null)
s2.orders(id int not null, amount int not null, only_s2 int not null)
MySchema.Orders(OrderId int not null)
a.b(id int not null)
[[tables]]
schema = "a.b"
name = "c.d"
columns = [{ name = "id", type = "int", nullable = false }]
[[tables]]
name = "a.b"
columns = [{ name = "id", type = "int", nullable = false }]
"#;

fn output_names(lowered: &LoweredQuery) -> String {
    lowered.output_schema.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn table_qualifier(qualifier: &str) -> TableQualifier {
    match qualifier.split_once('.') {
        Some((schema, table)) => TableName::qualified(schema, table).qualifier(),
        None => TableQualifier::unqualified(RelationName::new(qualifier)),
    }
}

fn unknown_column(reference: &str) -> IrError {
    let (table, column) = reference.rsplit_once('.').expect("a qualified column reference");
    IrError::UnknownColumn(ColumnRef::qualified(table_qualifier(table), ColumnName::new(column)))
}

const OUTPUT_NAMES: &str = r#"
SELECT analytics.orders.* FROM analytics.orders | id, amount
SELECT orders.* FROM analytics.orders | id, amount
SELECT public.orders.id FROM orders | id
SELECT public.orders.* FROM orders | id, amount, only_public
SELECT o.id FROM s1.orders AS o | id
SELECT o.* FROM s1.orders AS o | id, amount, only_s1
SELECT orders.id FROM s1.orders AS orders | id
SELECT orders.* FROM s1.orders AS orders | id, amount, only_s1
SELECT s1.orders.id, s2.orders.id AS s2_id, only_s1 FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id | id, s2_id, only_s1
SELECT s1.orders.*, s2.orders.id AS s2_id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id | id, amount, only_s1, s2_id
WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) SELECT orders.cte_col, o2.amount FROM orders JOIN public.orders AS o2 ON orders.cte_col = o2.id | cte_col, amount
WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) SELECT public.orders.id FROM public.orders | id
WITH s1 AS (SELECT 1 AS id FROM public.orders) SELECT s1.id, s1.orders.id AS oid FROM s1 JOIN s1.orders ON s1.id = s1.orders.id | id, oid
SELECT s1.id, s1.orders.id AS oid FROM s1.orders JOIN s2.orders AS s1 ON s1.id = s1.orders.id | id, oid
SELECT orders.id, SUM(s1.orders.amount) AS total FROM s1.orders GROUP BY s1.orders.id | id, total
SELECT s1.orders.id, s2.orders.id AS id2 FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id GROUP BY s1.orders.id, s2.orders.id | id, id2
SELECT S1.ORDERS.ID, ORDERS.AMOUNT FROM S1.ORDERS | id, amount
SELECT "MySchema"."Orders"."OrderId", "Orders"."OrderId" AS oid2 FROM "MySchema"."Orders" | OrderId, oid2
SELECT s1.orders.amount, s2.orders.amount AS a2, id FROM s1.orders JOIN s2.orders USING (id) | amount, a2, id
SELECT j.id FROM s1.orders JOIN s2.orders USING (id) AS j | id
SELECT s1.orders.* FROM s1.orders JOIN s2.orders USING (id) | id, amount, only_s1
"#;

#[test]
fn schema_qualified_alias_cte_and_quoted_references_resolve_to_the_expected_columns() {
    for [sql, expected] in rows(OUTPUT_NAMES) {
        assert_eq!(output_names(&lower_ok(SCHEMA, sql)), expected, "`{sql}`");
    }
}

const PLANS: &str = r#"
SELECT analytics.orders.id, orders.amount FROM analytics.orders
  Project [analytics.orders.id AS id, orders.amount AS amount]
    Scan analytics.orders
  columns: id int not null, amount int not null
SELECT public.orders.id AS oid, public.orders.* FROM orders
  Project [public.orders.id AS oid, public.orders.id AS id, public.orders.amount AS amount, public.orders.only_public AS only_public]
    Scan public.orders
  columns: oid int not null, id int not null, amount int not null, only_public int
SELECT public.orders.id, s1.orders.id AS s1_id FROM orders JOIN s1.orders ON public.orders.id = s1.orders.id
  Project [public.orders.id AS id, s1.orders.id AS s1_id]
    Join [INNER ON public.orders.id = s1.orders.id]
      Scan public.orders
      Scan s1.orders
  columns: id int not null, s1_id int not null
SELECT "a.b"."c.d".id, "c.d".id AS id2 FROM "a.b"."c.d"
  Project ["a.b"."c.d".id AS id, "c.d".id AS id2]
    Scan "a.b"."c.d"
  columns: id int not null, id2 int not null
SELECT a.b.id FROM a.b
  Project [a.b.id AS id]
    Scan a.b
  columns: id int not null
SELECT public."a.b".id FROM "a.b"
  Project [public."a.b".id AS id]
    Scan public."a.b"
  columns: id int not null
"#;

#[test]
fn multi_part_references_lower_to_schema_qualified_plans() {
    let queries: Vec<&str> =
        PLANS.lines().filter(|line| !line.is_empty() && !line.starts_with(' ')).collect();
    assert_eq!(plan_report(SCHEMA, &queries), PLANS.trim_start());
}

const UNKNOWN_COLUMNS: &str = r#"
SELECT s2.orders.id FROM s1.orders | s2.orders.id
SELECT s1.o.id FROM s1.orders AS o | s1.o.id
SELECT s1.orders.id FROM s1.orders AS o | s1.orders.id
SELECT s1.orders.id FROM s1.orders AS orders | s1.orders.id
WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) SELECT public.orders.cte_col FROM orders | public.orders.cte_col
SELECT a.b.id FROM "a.b"."c.d" | a.b.id
"#;

#[test]
fn wrong_schema_aliased_and_cte_qualifiers_reject_column_references() {
    for [sql, reference] in rows(UNKNOWN_COLUMNS) {
        assert_eq!(ir_source(&lower_err(SCHEMA, sql)), &unknown_column(reference), "`{sql}`");
    }
}

const UNKNOWN_TABLES: &str = "
SELECT s2.orders.* FROM s1.orders | s2.orders | s2.orders
SELECT s1.o.* FROM s1.orders AS o | s1.o | s1.o
SELECT s1.orders.* FROM s1.orders AS orders | s1.orders | s1.orders
WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) SELECT public.orders.* FROM orders | public.orders | public.orders
SELECT MySchema.Orders.OrderId FROM MySchema.Orders | myschema.orders | MySchema.Orders
";

#[test]
fn wrong_schema_aliased_cte_and_case_folded_qualifiers_reject_table_references() {
    for [sql, qualifier, spanned] in rows(UNKNOWN_TABLES) {
        let expected = IrError::UnknownTable(table_qualifier(qualifier));
        assert_ir_error(sql, &lower_err(SCHEMA, sql), &expected, spanned);
    }
}

const AMBIGUOUS_ORDERS: &str = "
SELECT orders.id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id | orders.id
SELECT orders.only_s1 FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id | orders.only_s1
SELECT orders.* FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id | orders
SELECT s1.orders.id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id WHERE orders.nonexistent = 1 | orders.nonexistent
SELECT s1.orders.id FROM s1.orders JOIN s2.orders ON orders.id = 1 | orders.id
SELECT SUM(orders.amount) AS total FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id | orders.amount
SELECT orders.id FROM orders JOIN s1.orders ON public.orders.id = s1.orders.id | orders.id
SELECT orders.id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id GROUP BY s1.orders.id | orders.id
SELECT s1.orders.id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id GROUP BY orders.id | orders.id
SELECT orders.id FROM s1.orders JOIN s2.orders USING (id) | orders.id
";

#[test]
fn bare_table_name_shared_by_two_joined_schemas_is_ambiguous_in_every_clause() {
    let expected = IrError::AmbiguousTable(RelationName::new("orders"));
    for [sql, spanned] in rows(AMBIGUOUS_ORDERS) {
        assert_ir_error(sql, &lower_err(SCHEMA, sql), &expected, spanned);
    }
}

const DUPLICATE_SCOPES: &str = "
SELECT s1.orders.id FROM s1.orders JOIN s1.orders ON s1.orders.id = s1.orders.id | s1.orders
SELECT orders.id FROM orders JOIN public.orders ON orders.id = public.orders.id | public.orders
SELECT orders.id FROM s1.orders AS orders JOIN s2.orders ON orders.id = s2.orders.id | s2.orders
SELECT s1.orders.id FROM s1.orders JOIN s2.orders AS orders ON s1.orders.id = orders.id | orders
WITH orders AS (SELECT id FROM s1.orders) SELECT orders.id FROM orders JOIN public.orders ON orders.id = public.orders.id | public.orders
SELECT 1 AS one FROM s1.orders JOIN s2.orders USING (id) AS orders | orders
";

#[test]
fn conflicting_from_scopes_are_rejected_at_the_repeated_qualifier() {
    for [sql, qualifier] in rows(DUPLICATE_SCOPES) {
        let expected = IrError::DuplicateTableScope(table_qualifier(qualifier));
        assert_ir_error(sql, &lower_err(SCHEMA, sql), &expected, qualifier);
    }
}

#[test]
fn search_path_orders_resolution_and_empty_search_path_requires_qualification() {
    let search_path = |schemas: &str| format!("{SCHEMA}[session]\nsearch_path = [{schemas}]");
    let custom = search_path(r#""nonexistent", "s2", "s1", "public""#);
    let resolved = lower_ok(&custom, "SELECT s2.orders.id, only_s2 FROM orders");
    assert_eq!(output_names(&resolved), "id, only_s2");
    let plan = "Project [s2.orders.id AS id, only_s2 AS only_s2]\n  Scan s2.orders";
    assert_eq!(resolved.plan.to_string(), plan);
    let shadowed = lower_err(&custom, "SELECT s1.orders.id FROM orders");
    assert_eq!(ir_source(&shadowed), &unknown_column("s1.orders.id"));

    let empty = search_path("");
    let unqualified = "SELECT id FROM orders";
    let expected = IrError::UnknownTable(table_qualifier("orders"));
    assert_ir_error(unqualified, &lower_err(&empty, unqualified), &expected, "orders");
    assert_eq!(output_names(&lower_ok(&empty, "SELECT id FROM s1.orders")), "id");
}

const UNSUPPORTED: &str = "
SELECT id FROM db.s1.orders | catalog-qualified table name | db.s1.orders
SELECT id FROM a.b.c.d | table name with more than two parts | a.b.c.d
SELECT db.s1.orders.* FROM s1.orders | catalog-qualified wildcard | db.s1.orders
SELECT a.b.c.d.* FROM s1.orders | wildcard qualifier with more than two parts | a.b.c.d
SELECT db.s1.orders.id FROM s1.orders | multi-part identifier with more than three parts | db.s1.orders.id
SELECT pg_catalog.sum(id) AS s FROM s1.orders | qualified function name | pg_catalog.sum
";

#[test]
fn rejects_unsupported_multi_part_constructs_with_exact_spans() {
    for [sql, construct, spanned] in rows(UNSUPPORTED) {
        assert_unsupported(sql, &lower_err(SCHEMA, sql), construct, spanned);
    }
}

const PRICE_COLUMNS: &str = "token text not null, open_time timestamptz not null, \
                             close_time timestamptz not null, open int not null, \
                             high int not null, low int not null, close int not null";

#[test]
fn lowers_adr_0004_motivating_analytics_query_verbatim() {
    let schema = format!("{SCHEMA}analytics.int_binance_token_prices({PRICE_COLUMNS})");
    let sql = "SELECT token, open_time, close_time, open, high, low, close\n\
               FROM analytics.int_binance_token_prices\n\
               WHERE token = 'BTC'\n\
                 AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')";
    let lowered = lower_ok(&schema, sql);
    assert_eq!(columns(&lowered.output_schema.columns), PRICE_COLUMNS);
    let plan = lowered.plan.to_string();
    assert!(plan.contains("Scan analytics.int_binance_token_prices"), "unexpected plan:\n{plan}");
}
