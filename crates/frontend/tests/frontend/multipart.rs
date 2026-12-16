use std::collections::BTreeMap;

use sqlws_frontend::{FrontendError, LoweredQuery, SessionSettings, TextSpan, parse_and_lower_sql};
use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, ColumnRef, IrError, OutputColumn, RelationName, SchemaName,
    SqlType, TableName, TableQualifier, TableSchema,
};

use crate::common::col;

fn table(columns: Vec<ColumnDef>) -> TableSchema {
    TableSchema { columns }
}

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
            .map(|(name, cols)| (name, table(cols)))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn session_with_search_path(schemas: &[&str]) -> SessionSettings {
    SessionSettings {
        search_path: schemas.iter().map(|name| SchemaName::new(*name)).collect(),
        ..SessionSettings::default()
    }
}

fn lower_with(sql: &str, session: &SessionSettings) -> LoweredQuery {
    let catalog = multi_schema_catalog();
    parse_and_lower_sql(sql, &catalog, session).expect("query should parse and lower")
}

fn lower_ok(sql: &str) -> LoweredQuery {
    lower_with(sql, &SessionSettings::default())
}

fn lower_err_with(sql: &str, session: &SessionSettings) -> FrontendError {
    let catalog = multi_schema_catalog();
    parse_and_lower_sql(sql, &catalog, session).expect_err("query should fail lowering")
}

fn lower_err(sql: &str) -> FrontendError {
    lower_err_with(sql, &SessionSettings::default())
}

fn span_text(sql: &str, span: TextSpan) -> &str {
    &sql[span.offset..span.offset + span.len]
}

fn assert_ir_error(sql: &str, session: &SessionSettings, expected: &IrError, expected_span: &str) {
    let err = lower_err_with(sql, session);
    let FrontendError::Ir { source, span } = err else {
        panic!("expected FrontendError::Ir for `{sql}`, got {err:?}");
    };
    assert_eq!(&source, expected, "{sql}");
    let text_span = span.expect("expected span on Ir error");
    assert_eq!(span_text(sql, text_span), expected_span, "{sql}");
}

fn assert_ir_source(sql: &str, session: &SessionSettings, expected: &IrError) {
    let err = lower_err_with(sql, session);
    let FrontendError::Ir { source, .. } = err else {
        panic!("expected FrontendError::Ir for `{sql}`, got {err:?}");
    };
    assert_eq!(&source, expected, "{sql}");
}

fn assert_unsupported(sql: &str, expected_construct: &str, expected_span: &str) {
    let err = lower_err(sql);
    let FrontendError::UnsupportedConstruct { construct, span } = err else {
        panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
    };
    assert_eq!(construct, expected_construct, "{sql}");
    let text_span = span.expect("expected span on UnsupportedConstruct");
    assert_eq!(span_text(sql, text_span), expected_span, "{sql}");
}

fn output_names(columns: &[OutputColumn]) -> Vec<&str> {
    columns.iter().map(|col| col.name.as_str()).collect()
}

fn qualified_col(schema: &str, table: &str, column: &str) -> ColumnRef {
    ColumnRef::qualified(TableName::qualified(schema, table), ColumnName::new(column))
}

#[test]
fn lowers_three_part_and_two_part_refs_to_schema_qualified_from() {
    let lowered = lower_ok("SELECT analytics.orders.id, orders.amount FROM analytics.orders");
    assert_eq!(output_names(&lowered.output_schema.columns), vec!["id", "amount"]);
    assert_eq!(
        format!("{}", lowered.plan),
        "Project [analytics.orders.id AS id, orders.amount AS amount]\n  Scan analytics.orders"
    );

    let star_three = lower_ok("SELECT analytics.orders.* FROM analytics.orders");
    assert_eq!(output_names(&star_three.output_schema.columns), vec!["id", "amount"]);

    let star_two = lower_ok("SELECT orders.* FROM analytics.orders");
    assert_eq!(output_names(&star_two.output_schema.columns), vec!["id", "amount"]);
}

#[test]
fn exposes_resolved_schema_qualifier_for_default_search_path_table() {
    let col_and_star = lower_ok("SELECT public.orders.id AS oid, public.orders.* FROM orders");
    assert_eq!(
        output_names(&col_and_star.output_schema.columns),
        vec!["oid", "id", "amount", "only_public"]
    );
    assert_eq!(
        format!("{}", col_and_star.plan),
        "Project [public.orders.id AS oid, public.orders.id AS id, \
         public.orders.amount AS amount, public.orders.only_public AS only_public]\n  \
         Scan public.orders"
    );

    let col_only = lower_ok("SELECT public.orders.id FROM orders");
    assert_eq!(output_names(&col_only.output_schema.columns), vec!["id"]);

    let star_only = lower_ok("SELECT public.orders.* FROM orders");
    assert_eq!(output_names(&star_only.output_schema.columns), vec!["id", "amount", "only_public"]);
}

#[test]
fn rejects_wrong_schema_column_and_wildcard_qualifier() {
    let default = SessionSettings::default();
    assert_ir_source(
        "SELECT s2.orders.id FROM s1.orders",
        &default,
        &IrError::UnknownColumn(qualified_col("s2", "orders", "id")),
    );
    assert_ir_error(
        "SELECT s2.orders.* FROM s1.orders",
        &default,
        &IrError::UnknownTable(TableName::qualified("s2", "orders").qualifier()),
        "s2.orders",
    );
}

#[test]
fn aliased_table_exposes_only_unqualified_alias() {
    let default = SessionSettings::default();
    assert_ir_source(
        "SELECT s1.o.id FROM s1.orders AS o",
        &default,
        &IrError::UnknownColumn(qualified_col("s1", "o", "id")),
    );
    assert_ir_source(
        "SELECT s1.orders.id FROM s1.orders AS o",
        &default,
        &IrError::UnknownColumn(qualified_col("s1", "orders", "id")),
    );
    assert_ir_source(
        "SELECT s1.orders.id FROM s1.orders AS orders",
        &default,
        &IrError::UnknownColumn(qualified_col("s1", "orders", "id")),
    );
    assert_ir_error(
        "SELECT s1.o.* FROM s1.orders AS o",
        &default,
        &IrError::UnknownTable(TableName::qualified("s1", "o").qualifier()),
        "s1.o",
    );
    assert_ir_error(
        "SELECT s1.orders.* FROM s1.orders AS orders",
        &default,
        &IrError::UnknownTable(TableName::qualified("s1", "orders").qualifier()),
        "s1.orders",
    );

    let aliased_o = lower_ok("SELECT o.id FROM s1.orders AS o");
    assert_eq!(output_names(&aliased_o.output_schema.columns), vec!["id"]);
    let aliased_o_star = lower_ok("SELECT o.* FROM s1.orders AS o");
    assert_eq!(
        output_names(&aliased_o_star.output_schema.columns),
        vec!["id", "amount", "only_s1"]
    );
    let aliased_orders = lower_ok("SELECT orders.id FROM s1.orders AS orders");
    assert_eq!(output_names(&aliased_orders.output_schema.columns), vec!["id"]);
    let aliased_orders_star = lower_ok("SELECT orders.* FROM s1.orders AS orders");
    assert_eq!(
        output_names(&aliased_orders_star.output_schema.columns),
        vec!["id", "amount", "only_s1"]
    );
}

#[test]
fn cross_schema_same_name_join_allows_disambiguated_refs_and_rejects_ambiguous_table() {
    let valid = lower_ok(
        "SELECT s1.orders.id, s2.orders.id AS s2_id, only_s1 \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id",
    );
    assert_eq!(output_names(&valid.output_schema.columns), vec!["id", "s2_id", "only_s1"]);

    let valid_star = lower_ok(
        "SELECT s1.orders.*, s2.orders.id AS s2_id \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id",
    );
    assert_eq!(
        output_names(&valid_star.output_schema.columns),
        vec!["id", "amount", "only_s1", "s2_id"]
    );

    let default = SessionSettings::default();
    let ambiguous = IrError::AmbiguousTable(RelationName::new("orders"));
    let cases = [
        (
            "SELECT orders.id FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id",
            "orders.id",
        ),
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
    ];
    for (sql, expected_span) in cases {
        assert_ir_error(sql, &default, &ambiguous, expected_span);
    }
}

#[test]
fn search_path_table_and_other_schema_same_name_join_coexist() {
    let lowered = lower_ok(
        "SELECT public.orders.id, s1.orders.id AS s1_id \
         FROM orders JOIN s1.orders ON public.orders.id = s1.orders.id",
    );
    assert_eq!(output_names(&lowered.output_schema.columns), vec!["id", "s1_id"]);
    assert_eq!(
        format!("{}", lowered.plan),
        "Project [public.orders.id AS id, s1.orders.id AS s1_id]\n  \
         Join [INNER ON public.orders.id = s1.orders.id]\n    \
         Scan public.orders\n    \
         Scan s1.orders"
    );

    assert_ir_error(
        "SELECT orders.id FROM orders JOIN s1.orders ON public.orders.id = s1.orders.id",
        &SessionSettings::default(),
        &IrError::AmbiguousTable(RelationName::new("orders")),
        "orders.id",
    );
}

#[test]
fn rejects_conflicting_from_scopes_with_duplicate_table_scope() {
    let default = SessionSettings::default();
    let cases = [
        (
            "SELECT s1.orders.id FROM s1.orders JOIN s1.orders ON s1.orders.id = s1.orders.id",
            TableName::qualified("s1", "orders").qualifier(),
            "s1.orders",
        ),
        (
            "SELECT orders.id FROM orders JOIN public.orders ON orders.id = public.orders.id",
            TableName::public("orders").qualifier(),
            "public.orders",
        ),
        (
            "SELECT orders.id FROM s1.orders AS orders JOIN s2.orders ON orders.id = s2.orders.id",
            TableName::qualified("s2", "orders").qualifier(),
            "s2.orders",
        ),
        (
            "SELECT s1.orders.id FROM s1.orders JOIN s2.orders AS orders ON s1.orders.id = orders.id",
            TableQualifier::unqualified(RelationName::new("orders")),
            "orders",
        ),
        (
            "WITH orders AS (SELECT id FROM s1.orders) \
             SELECT orders.id FROM orders JOIN public.orders ON orders.id = public.orders.id",
            TableName::public("orders").qualifier(),
            "public.orders",
        ),
    ];
    for (sql, expected_scope, expected_span) in cases {
        assert_ir_error(
            sql,
            &default,
            &IrError::DuplicateTableScope(expected_scope),
            expected_span,
        );
    }
}

#[test]
fn cte_and_schema_qualified_resolution_follow_postgresql_precedence() {
    let cte_and_base = lower_ok(
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT orders.cte_col, o2.amount \
         FROM orders JOIN public.orders AS o2 ON orders.cte_col = o2.id",
    );
    assert_eq!(output_names(&cte_and_base.output_schema.columns), vec!["cte_col", "amount"]);

    let bypass_cte = lower_ok(
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT public.orders.id FROM public.orders",
    );
    assert_eq!(output_names(&bypass_cte.output_schema.columns), vec!["id"]);

    let default = SessionSettings::default();
    assert_ir_source(
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT public.orders.cte_col FROM orders",
        &default,
        &IrError::UnknownColumn(qualified_col("public", "orders", "cte_col")),
    );
    assert_ir_error(
        "WITH orders AS (SELECT 1 AS cte_col FROM s1.orders) \
         SELECT public.orders.* FROM orders",
        &default,
        &IrError::UnknownTable(TableName::public("orders").qualifier()),
        "public.orders",
    );

    let cte_named_like_schema = lower_ok(
        "WITH s1 AS (SELECT 1 AS id FROM public.orders) \
         SELECT s1.id, s1.orders.id AS oid \
         FROM s1 JOIN s1.orders ON s1.id = s1.orders.id",
    );
    assert_eq!(output_names(&cte_named_like_schema.output_schema.columns), vec!["id", "oid"]);

    let alias_named_like_schema = lower_ok(
        "SELECT s1.id, s1.orders.id AS oid \
         FROM s1.orders JOIN s2.orders AS s1 ON s1.id = s1.orders.id",
    );
    assert_eq!(output_names(&alias_named_like_schema.output_schema.columns), vec!["id", "oid"]);
}

#[test]
fn group_by_and_aggregates_handle_three_part_refs_and_table_ambiguity() {
    let mixed = lower_ok(
        "SELECT orders.id, SUM(s1.orders.amount) AS total \
         FROM s1.orders GROUP BY s1.orders.id",
    );
    assert_eq!(output_names(&mixed.output_schema.columns), vec!["id", "total"]);

    let default = SessionSettings::default();
    let ambiguous = IrError::AmbiguousTable(RelationName::new("orders"));
    assert_ir_error(
        "SELECT orders.id \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id \
         GROUP BY s1.orders.id",
        &default,
        &ambiguous,
        "orders.id",
    );
    assert_ir_error(
        "SELECT s1.orders.id \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id \
         GROUP BY orders.id",
        &default,
        &ambiguous,
        "orders.id",
    );

    let both_grouped = lower_ok(
        "SELECT s1.orders.id, s2.orders.id AS id2 \
         FROM s1.orders JOIN s2.orders ON s1.orders.id = s2.orders.id \
         GROUP BY s1.orders.id, s2.orders.id",
    );
    assert_eq!(output_names(&both_grouped.output_schema.columns), vec!["id", "id2"]);
}

#[test]
fn search_path_orders_resolution_and_empty_search_path_requires_qualification() {
    let custom = session_with_search_path(&["nonexistent", "s2", "s1", "public"]);
    let resolved = lower_with("SELECT s2.orders.id, only_s2 FROM orders", &custom);
    assert_eq!(output_names(&resolved.output_schema.columns), vec!["id", "only_s2"]);
    assert_eq!(
        format!("{}", resolved.plan),
        "Project [s2.orders.id AS id, only_s2 AS only_s2]\n  Scan s2.orders"
    );
    assert_ir_source(
        "SELECT s1.orders.id FROM orders",
        &custom,
        &IrError::UnknownColumn(qualified_col("s1", "orders", "id")),
    );

    let empty = session_with_search_path(&[]);
    assert_ir_error(
        "SELECT id FROM orders",
        &empty,
        &IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("orders"))),
        "orders",
    );
    let qualified = lower_with("SELECT id FROM s1.orders", &empty);
    assert_eq!(output_names(&qualified.output_schema.columns), vec!["id"]);
}

#[test]
fn quoting_case_folding_and_literal_dots_stay_distinct() {
    let folded = lower_ok("SELECT S1.ORDERS.ID, ORDERS.AMOUNT FROM S1.ORDERS");
    assert_eq!(output_names(&folded.output_schema.columns), vec!["id", "amount"]);

    let quoted = lower_ok(
        r#"SELECT "MySchema"."Orders"."OrderId", "Orders"."OrderId" AS oid2 FROM "MySchema"."Orders""#,
    );
    assert_eq!(output_names(&quoted.output_schema.columns), vec!["OrderId", "oid2"]);

    let default = SessionSettings::default();
    assert_ir_error(
        "SELECT MySchema.Orders.OrderId FROM MySchema.Orders",
        &default,
        &IrError::UnknownTable(TableName::qualified("myschema", "orders").qualifier()),
        "MySchema.Orders",
    );

    let dotted = lower_ok(r#"SELECT "a.b"."c.d".id, "c.d".id AS id2 FROM "a.b"."c.d""#);
    assert_eq!(output_names(&dotted.output_schema.columns), vec!["id", "id2"]);
    assert_eq!(
        format!("{}", dotted.plan),
        r#"Project ["a.b"."c.d".id AS id, "c.d".id AS id2]"#.to_owned()
            + "\n  "
            + r#"Scan "a.b"."c.d""#
    );

    let schema_a_table_b = lower_ok("SELECT a.b.id FROM a.b");
    assert_eq!(format!("{}", schema_a_table_b.plan), "Project [a.b.id AS id]\n  Scan a.b");

    let public_dotted = lower_ok(r#"SELECT public."a.b".id FROM "a.b""#);
    assert_eq!(
        format!("{}", public_dotted.plan),
        r#"Project [public."a.b".id AS id]"#.to_owned() + "\n  " + r#"Scan public."a.b""#
    );

    assert_ir_source(
        r#"SELECT a.b.id FROM "a.b"."c.d""#,
        &default,
        &IrError::UnknownColumn(qualified_col("a", "b", "id")),
    );
}

#[test]
fn rejects_unsupported_multi_part_constructs_with_exact_spans() {
    assert_unsupported(
        "SELECT id FROM db.s1.orders",
        "catalog-qualified table name",
        "db.s1.orders",
    );
    assert_unsupported("SELECT id FROM a.b.c.d", "table name with more than two parts", "a.b.c.d");
    assert_unsupported(
        "SELECT db.s1.orders.* FROM s1.orders",
        "catalog-qualified wildcard",
        "db.s1.orders",
    );
    assert_unsupported(
        "SELECT a.b.c.d.* FROM s1.orders",
        "wildcard qualifier with more than two parts",
        "a.b.c.d",
    );
    assert_unsupported(
        "SELECT db.s1.orders.id FROM s1.orders",
        "multi-part identifier with more than three parts",
        "db.s1.orders.id",
    );
    assert_unsupported(
        "SELECT pg_catalog.sum(id) AS s FROM s1.orders",
        "qualified function name",
        "pg_catalog.sum",
    );
}

#[test]
fn lowers_adr_0004_motivating_analytics_query_verbatim() {
    let sql = "SELECT token, open_time, close_time, open, high, low, close\n\
               FROM analytics.int_binance_token_prices\n\
               WHERE token = 'BTC'\n\
                 AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')";
    let lowered = lower_ok(sql);
    let summary: Vec<(&str, SqlType, bool)> = lowered
        .output_schema
        .columns
        .iter()
        .map(|col| (col.name.as_str(), col.ty, col.nullable))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("token", SqlType::Text, false),
            ("open_time", SqlType::TimestampTz, false),
            ("close_time", SqlType::TimestampTz, false),
            ("open", SqlType::Int, false),
            ("high", SqlType::Int, false),
            ("low", SqlType::Int, false),
            ("close", SqlType::Int, false),
        ]
    );
    assert!(
        format!("{}", lowered.plan).contains("Scan analytics.int_binance_token_prices"),
        "unexpected plan:\n{}",
        lowered.plan
    );
}

#[test]
fn join_using_across_schemas_follows_postgresql_table_reference_rules() {
    let session = SessionSettings::default();
    let merged = lower_ok(
        "SELECT s1.orders.amount, s2.orders.amount AS a2, id \
         FROM s1.orders JOIN s2.orders USING (id)",
    );
    assert_eq!(output_names(&merged.output_schema.columns), vec!["amount", "a2", "id"]);

    let alias = lower_ok("SELECT j.id FROM s1.orders JOIN s2.orders USING (id) AS j");
    assert_eq!(output_names(&alias.output_schema.columns), vec!["id"]);

    let left_star = lower_ok("SELECT s1.orders.* FROM s1.orders JOIN s2.orders USING (id)");
    assert_eq!(output_names(&left_star.output_schema.columns), vec!["id", "amount", "only_s1"]);

    let ambiguous = "SELECT orders.id FROM s1.orders JOIN s2.orders USING (id)";
    assert_ir_error(
        ambiguous,
        &session,
        &IrError::AmbiguousTable(RelationName::new("orders")),
        "orders.id",
    );

    let alias_conflict = "SELECT 1 AS one FROM s1.orders JOIN s2.orders USING (id) AS orders";
    assert_ir_source(
        alias_conflict,
        &session,
        &IrError::DuplicateTableScope(TableQualifier::unqualified(RelationName::new("orders"))),
    );
}
