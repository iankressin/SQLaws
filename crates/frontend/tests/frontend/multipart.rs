use sqlws_frontend::{FrontendError, LoweredQuery, SessionSettings, parse_and_lower_sql};
use sqlws_ir::{
    Catalog, ColumnName, ColumnRef, IrError, RelationName, SchemaName, SqlType, TableName,
    TableQualifier, TableSchema,
};

use crate::common::{ColumnSummary, assert_unsupported, col, ir_source, schema_summary, span_text};

fn multi_schema_catalog() -> Catalog {
    let id = col("id", SqlType::Int, false);
    let amount = col("amount", SqlType::Int, false);
    let entries = [
        (
            TableName::public("orders"),
            vec![id.clone(), amount.clone(), col("only_public", SqlType::Int, true)],
        ),
        (TableName::qualified("analytics", "orders"), vec![id.clone(), amount.clone()]),
        (
            TableName::qualified("s1", "orders"),
            vec![id.clone(), amount.clone(), col("only_s1", SqlType::Int, false)],
        ),
        (
            TableName::qualified("s2", "orders"),
            vec![id.clone(), amount, col("only_s2", SqlType::Int, false)],
        ),
        (TableName::qualified("MySchema", "Orders"), vec![col("OrderId", SqlType::Int, false)]),
        (TableName::qualified("a.b", "c.d"), vec![id.clone()]),
        (TableName::qualified("a", "b"), vec![id.clone()]),
        (TableName::public("a.b"), vec![id]),
        (
            TableName::qualified("analytics", "int_binance_token_prices"),
            vec![
                col("token", SqlType::Text, false),
                col("open_time", SqlType::TimestampTz, false),
                col("close_time", SqlType::TimestampTz, false),
                col("open", SqlType::Int, false),
                col("high", SqlType::Int, false),
                col("low", SqlType::Int, false),
                col("close", SqlType::Int, false),
            ],
        ),
    ];
    Catalog {
        tables: entries
            .into_iter()
            .map(|(name, columns)| (name, TableSchema { columns }))
            .collect(),
    }
}

fn session_with_search_path(schemas: &[&str]) -> SessionSettings {
    SessionSettings {
        search_path: schemas.iter().map(|name| SchemaName::new(*name)).collect(),
        ..SessionSettings::default()
    }
}

fn lower_in(session: &SessionSettings, sql: &str) -> Result<LoweredQuery, FrontendError> {
    parse_and_lower_sql(sql, &multi_schema_catalog(), session)
}

fn lower_ok(sql: &str) -> LoweredQuery {
    lower_in(&SessionSettings::default(), sql)
        .unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

fn lower_err(sql: &str) -> FrontendError {
    lower_in(&SessionSettings::default(), sql)
        .err()
        .unwrap_or_else(|| panic!("`{sql}` should fail lowering"))
}

fn output_names(lowered: &LoweredQuery) -> Vec<&str> {
    lowered.output_schema.columns.iter().map(|col| col.name.as_str()).collect()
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

const OUTPUT_NAMES: [(&str, &[&str]); 25] = [
    ("SELECT analytics.orders.id, orders.amount FROM analytics.orders", &["id", "amount"]),
    ("SELECT analytics.orders.* FROM analytics.orders", &["id", "amount"]),
    ("SELECT orders.* FROM analytics.orders", &["id", "amount"]),
    (
        "SELECT public.orders.id AS oid, public.orders.* FROM orders",
        &["oid", "id", "amount", "only_public"],
    ),
    ("SELECT public.orders.id FROM orders", &["id"]),
    ("SELECT public.orders.* FROM orders", &["id", "amount", "only_public"]),
    ("SELECT o.id FROM s1.orders AS o", &["id"]),
    ("SELECT o.* FROM s1.orders AS o", &["id", "amount", "only_s1"]),
    ("SELECT orders.id FROM s1.orders AS orders", &["id"]),
    ("SELECT orders.* FROM s1.orders AS orders", &["id", "amount", "only_s1"]),
    (
        "SELECT s1.orders.id, s2.orders.id AS s2_id, only_s1 \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id",
        &["id", "s2_id", "only_s1"],
    ),
    (
        "SELECT s1.orders.*, s2.orders.id AS s2_id \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id",
        &["id", "amount", "only_s1", "s2_id"],
    ),
    (
        "SELECT public.orders.id, s1.orders.id AS s1_id \
         FROM orders JOIN s1.orders ON public.orders.id = s1.orders.id",
        &["id", "s1_id"],
    ),
    (
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT orders.cte_col, o2.amount \
         FROM orders JOIN public.orders AS o2 ON orders.cte_col = o2.id",
        &["cte_col", "amount"],
    ),
    (
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT public.orders.id FROM public.orders",
        &["id"],
    ),
    (
        "WITH s1 AS (SELECT 1 AS id FROM public.orders) \
         SELECT s1.id, s1.orders.id AS oid \
         FROM s1 JOIN s1.orders ON s1.id = s1.orders.id",
        &["id", "oid"],
    ),
    (
        "SELECT s1.id, s1.orders.id AS oid \
         FROM s1.orders JOIN s2.orders AS s1 ON s1.id = s1.orders.id",
        &["id", "oid"],
    ),
    (
        "SELECT orders.id, SUM(s1.orders.amount) AS total \
         FROM s1.orders GROUP BY s1.orders.id",
        &["id", "total"],
    ),
    (
        "SELECT s1.orders.id, s2.orders.id AS id2 \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id \
         GROUP BY s1.orders.id, s2.orders.id",
        &["id", "id2"],
    ),
    ("SELECT S1.ORDERS.ID, ORDERS.AMOUNT FROM S1.ORDERS", &["id", "amount"]),
    (
        r#"SELECT "MySchema"."Orders"."OrderId", "Orders"."OrderId" AS oid2 FROM "MySchema"."Orders""#,
        &["OrderId", "oid2"],
    ),
    (r#"SELECT "a.b"."c.d".id, "c.d".id AS id2 FROM "a.b"."c.d""#, &["id", "id2"]),
    (
        "SELECT s1.orders.amount, s2.orders.amount AS a2, id \
         FROM s1.orders JOIN s2.orders USING (id)",
        &["amount", "a2", "id"],
    ),
    ("SELECT j.id FROM s1.orders JOIN s2.orders USING (id) AS j", &["id"]),
    ("SELECT s1.orders.* FROM s1.orders JOIN s2.orders USING (id)", &["id", "amount", "only_s1"]),
];

#[test]
fn schema_qualified_alias_cte_and_quoted_references_resolve_to_the_expected_columns() {
    for (sql, expected) in OUTPUT_NAMES {
        assert_eq!(output_names(&lower_ok(sql)), expected, "`{sql}`");
    }
}

const PLANS: [(&str, &[&str]); 6] = [
    (
        "SELECT analytics.orders.id, orders.amount FROM analytics.orders",
        &[
            "Project [analytics.orders.id AS id, orders.amount AS amount]",
            "  Scan analytics.orders",
        ],
    ),
    (
        "SELECT public.orders.id AS oid, public.orders.* FROM orders",
        &[
            "Project [public.orders.id AS oid, public.orders.id AS id, \
             public.orders.amount AS amount, public.orders.only_public AS only_public]",
            "  Scan public.orders",
        ],
    ),
    (
        "SELECT public.orders.id, s1.orders.id AS s1_id \
         FROM orders JOIN s1.orders ON public.orders.id = s1.orders.id",
        &[
            "Project [public.orders.id AS id, s1.orders.id AS s1_id]",
            "  Join [INNER ON public.orders.id = s1.orders.id]",
            "    Scan public.orders",
            "    Scan s1.orders",
        ],
    ),
    (
        r#"SELECT "a.b"."c.d".id, "c.d".id AS id2 FROM "a.b"."c.d""#,
        &[r#"Project ["a.b"."c.d".id AS id, "c.d".id AS id2]"#, r#"  Scan "a.b"."c.d""#],
    ),
    ("SELECT a.b.id FROM a.b", &["Project [a.b.id AS id]", "  Scan a.b"]),
    (
        r#"SELECT public."a.b".id FROM "a.b""#,
        &[r#"Project [public."a.b".id AS id]"#, r#"  Scan public."a.b""#],
    ),
];

#[test]
fn multi_part_references_lower_to_schema_qualified_plans() {
    for (sql, expected) in PLANS {
        assert_eq!(lower_ok(sql).plan.to_string(), expected.join("\n"), "`{sql}`");
    }
}

const UNKNOWN_COLUMNS: [(&str, &str); 6] = [
    ("SELECT s2.orders.id FROM s1.orders", "s2.orders.id"),
    ("SELECT s1.o.id FROM s1.orders AS o", "s1.o.id"),
    ("SELECT s1.orders.id FROM s1.orders AS o", "s1.orders.id"),
    ("SELECT s1.orders.id FROM s1.orders AS orders", "s1.orders.id"),
    (
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT public.orders.cte_col FROM orders",
        "public.orders.cte_col",
    ),
    (r#"SELECT a.b.id FROM "a.b"."c.d""#, "a.b.id"),
];

#[test]
fn wrong_schema_aliased_and_cte_qualifiers_reject_column_references() {
    for (sql, reference) in UNKNOWN_COLUMNS {
        assert_eq!(ir_source(&lower_err(sql)), &unknown_column(reference), "`{sql}`");
    }
}

const UNKNOWN_TABLES: [(&str, &str, &str); 5] = [
    ("SELECT s2.orders.* FROM s1.orders", "s2.orders", "s2.orders"),
    ("SELECT s1.o.* FROM s1.orders AS o", "s1.o", "s1.o"),
    ("SELECT s1.orders.* FROM s1.orders AS orders", "s1.orders", "s1.orders"),
    (
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT public.orders.* FROM orders",
        "public.orders",
        "public.orders",
    ),
    ("SELECT MySchema.Orders.OrderId FROM MySchema.Orders", "myschema.orders", "MySchema.Orders"),
];

#[test]
fn wrong_schema_aliased_cte_and_case_folded_qualifiers_reject_table_references() {
    for (sql, qualifier, spanned) in UNKNOWN_TABLES {
        let err = lower_err(sql);
        let expected = IrError::UnknownTable(table_qualifier(qualifier));
        assert_eq!(ir_source(&err), &expected, "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

const AMBIGUOUS_ORDERS: [(&str, &str); 10] = [
    ("SELECT orders.id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id", "orders.id"),
    (
        "SELECT orders.only_s1 FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id",
        "orders.only_s1",
    ),
    ("SELECT orders.* FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id", "orders"),
    (
        "SELECT s1.orders.id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id \
         WHERE orders.nonexistent = 1",
        "orders.nonexistent",
    ),
    ("SELECT s1.orders.id FROM s1.orders JOIN s2.orders ON orders.id = 1", "orders.id"),
    (
        "SELECT SUM(orders.amount) AS total \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id",
        "orders.amount",
    ),
    ("SELECT orders.id FROM orders JOIN s1.orders ON public.orders.id = s1.orders.id", "orders.id"),
    (
        "SELECT orders.id \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id \
         GROUP BY s1.orders.id",
        "orders.id",
    ),
    (
        "SELECT s1.orders.id \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id \
         GROUP BY orders.id",
        "orders.id",
    ),
    ("SELECT orders.id FROM s1.orders JOIN s2.orders USING (id)", "orders.id"),
];

#[test]
fn bare_table_name_shared_by_two_joined_schemas_is_ambiguous_in_every_clause() {
    let expected = IrError::AmbiguousTable(RelationName::new("orders"));
    for (sql, spanned) in AMBIGUOUS_ORDERS {
        let err = lower_err(sql);
        assert_eq!(ir_source(&err), &expected, "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

const DUPLICATE_SCOPES: [(&str, &str); 6] = [
    (
        "SELECT s1.orders.id FROM s1.orders JOIN s1.orders ON s1.orders.id = s1.orders.id",
        "s1.orders",
    ),
    (
        "SELECT orders.id FROM orders JOIN public.orders ON orders.id = public.orders.id",
        "public.orders",
    ),
    (
        "SELECT orders.id FROM s1.orders AS orders JOIN s2.orders ON orders.id = s2.orders.id",
        "s2.orders",
    ),
    (
        "SELECT s1.orders.id FROM s1.orders JOIN s2.orders AS orders ON s1.orders.id = orders.id",
        "orders",
    ),
    (
        "WITH orders AS (SELECT id FROM s1.orders) \
         SELECT orders.id FROM orders JOIN public.orders ON orders.id = public.orders.id",
        "public.orders",
    ),
    ("SELECT 1 AS one FROM s1.orders JOIN s2.orders USING (id) AS orders", "orders"),
];

#[test]
fn conflicting_from_scopes_are_rejected_at_the_repeated_qualifier() {
    for (sql, qualifier) in DUPLICATE_SCOPES {
        let err = lower_err(sql);
        let expected = IrError::DuplicateTableScope(table_qualifier(qualifier));
        assert_eq!(ir_source(&err), &expected, "`{sql}`");
        assert_eq!(span_text(sql, &err), qualifier, "`{sql}`");
    }
}

#[test]
fn search_path_orders_resolution_and_empty_search_path_requires_qualification() {
    let custom = session_with_search_path(&["nonexistent", "s2", "s1", "public"]);
    let resolved = lower_in(&custom, "SELECT s2.orders.id, only_s2 FROM orders")
        .expect("the first matching search path schema wins");
    assert_eq!(output_names(&resolved), ["id", "only_s2"]);
    assert_eq!(
        resolved.plan.to_string(),
        "Project [s2.orders.id AS id, only_s2 AS only_s2]\n  Scan s2.orders"
    );
    let shadowed = lower_in(&custom, "SELECT s1.orders.id FROM orders")
        .expect_err("orders resolved to s2.orders");
    assert_eq!(ir_source(&shadowed), &unknown_column("s1.orders.id"));

    let empty = session_with_search_path(&[]);
    let unqualified = "SELECT id FROM orders";
    let err = lower_in(&empty, unqualified).expect_err("no schema to search");
    assert_eq!(ir_source(&err), &IrError::UnknownTable(table_qualifier("orders")));
    assert_eq!(span_text(unqualified, &err), "orders");
    let qualified = lower_in(&empty, "SELECT id FROM s1.orders").expect("qualified table resolves");
    assert_eq!(output_names(&qualified), ["id"]);
}

const UNSUPPORTED: [(&str, &str, &str); 6] = [
    ("SELECT id FROM db.s1.orders", "catalog-qualified table name", "db.s1.orders"),
    ("SELECT id FROM a.b.c.d", "table name with more than two parts", "a.b.c.d"),
    ("SELECT db.s1.orders.* FROM s1.orders", "catalog-qualified wildcard", "db.s1.orders"),
    ("SELECT a.b.c.d.* FROM s1.orders", "wildcard qualifier with more than two parts", "a.b.c.d"),
    (
        "SELECT db.s1.orders.id FROM s1.orders",
        "multi-part identifier with more than three parts",
        "db.s1.orders.id",
    ),
    ("SELECT pg_catalog.sum(id) AS s FROM s1.orders", "qualified function name", "pg_catalog.sum"),
];

#[test]
fn rejects_unsupported_multi_part_constructs_with_exact_spans() {
    for (sql, construct, spanned) in UNSUPPORTED {
        assert_unsupported(sql, &lower_err(sql), construct, spanned);
    }
}

#[test]
fn lowers_adr_0004_motivating_analytics_query_verbatim() {
    use SqlType::{Int, Text, TimestampTz};
    let sql = "SELECT token, open_time, close_time, open, high, low, close\n\
               FROM analytics.int_binance_token_prices\n\
               WHERE token = 'BTC'\n\
                 AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')";
    let lowered = lower_ok(sql);
    let expected: &[ColumnSummary] = &[
        ("token", Text, false),
        ("open_time", TimestampTz, false),
        ("close_time", TimestampTz, false),
        ("open", Int, false),
        ("high", Int, false),
        ("low", Int, false),
        ("close", Int, false),
    ];
    assert_eq!(schema_summary(&lowered.output_schema.columns), expected);
    assert!(
        lowered.plan.to_string().contains("Scan analytics.int_binance_token_prices"),
        "unexpected plan:\n{}",
        lowered.plan
    );
}
