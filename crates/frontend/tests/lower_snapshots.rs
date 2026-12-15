#![cfg(test)]

use sqlws_frontend::{
    FrontendError, LoweredQuery, PreparedQuery, QueryDirectives, SchemaSpec, SpannedLaw, TextSpan,
    parse_and_lower_sql, parse_schema_toml, parse_sql_directives, prepare_query,
};
use sqlws_ir::{
    AggOp, AggregateExpression, ColumnName, ColumnRef, IrError, JoinKind, OutputColumn,
    ProjectionItem, RelationName, RelationalExpression, ScalarExpression, SqlType, TableName,
    TableQualifier, VerificationBound,
};

const SAMPLE_SCHEMA_TOML: &str = r#"
max_bound = 3

[[tables]]
name = "orders"
columns = [
  { name = "order_id", type = "int", nullable = false },
  { name = "customer_id", type = "int", nullable = true },
  { name = "amount", type = "int", nullable = false },
  { name = "note", type = "text", nullable = true },
]

[[tables]]
name = "payments"
columns = [
  { name = "payment_id", type = "int", nullable = false },
  { name = "order_id", type = "int", nullable = false },
  { name = "amount", type = "int", nullable = false },
]

[[tables]]
name = "customers"
columns = [
  { name = "customer_id", type = "int", nullable = false },
  { name = "name", type = "text", nullable = false },
  { name = "active", type = "bool", nullable = false },
]

[[axioms]]
kind = "unique"
table = "orders"
columns = ["order_id"]

[[axioms]]
kind = "unique"
table = "payments"
columns = ["payment_id"]

[[axioms]]
kind = "unique"
table = "customers"
columns = ["customer_id"]

[[axioms]]
kind = "not_null"
table = "orders"
column = "amount"

[[axioms]]
kind = "foreign_key"
child_table = "payments"
child_column = "order_id"
parent_table = "orders"
parent_column = "order_id"

[[axioms]]
kind = "foreign_key"
child_table = "orders"
child_column = "customer_id"
parent_table = "customers"
parent_column = "customer_id"
"#;

fn sample_schema() -> SchemaSpec {
    parse_schema_toml(SAMPLE_SCHEMA_TOML).expect("sample schema should parse")
}

fn lower_ok(sql: &str) -> LoweredQuery {
    let schema = sample_schema();
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
        .expect("query should parse and lower")
}

fn lower_err(sql: &str) -> FrontendError {
    let schema = sample_schema();
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
        .expect_err("query should fail lowering")
}

fn schema_summary(columns: &[OutputColumn]) -> Vec<(&str, SqlType, bool)> {
    columns.iter().map(|col| (col.name.as_str(), col.ty, col.nullable)).collect()
}

fn assert_span_in_bounds(sql: &str, span: TextSpan) {
    let end = span.offset + span.len;
    assert!(end <= sql.len(), "span {span:?} exceeds sql len {}", sql.len());
    assert!(sql.is_char_boundary(span.offset), "span offset {span:?} not on char boundary");
    assert!(sql.is_char_boundary(end), "span end {span:?} not on char boundary");
}

fn assert_spanned_laws_in_bounds(sql: &str, laws: &[SpannedLaw]) {
    for entry in laws {
        assert!(entry.span.len > 0, "expected non-empty law directive span");
        assert_span_in_bounds(sql, entry.span);
    }
}

fn assert_unsupported_with_span(sql: &str) -> TextSpan {
    let err = lower_err(sql);
    let FrontendError::UnsupportedConstruct { span, .. } = err else {
        panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
    };
    let text_span = span.expect("expected non-empty span for unsupported construct");
    assert!(text_span.len > 0, "expected non-zero span length for `{sql}`");
    assert_span_in_bounds(sql, text_span);
    text_span
}

fn lower_ir_err(sql: &str) -> (IrError, TextSpan) {
    let err = lower_err(sql);
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir for `{sql}`, got {err:?}");
    };
    let text_span = span.expect("expected span on IR error");
    assert_span_in_bounds(sql, text_span);
    (source, text_span)
}

fn span_text(sql: &str, span: TextSpan) -> &str {
    &sql[span.offset..span.offset + span.len]
}

fn assert_missing_alias_with_span(sql: &str) {
    let err = lower_err(sql);
    let FrontendError::MissingAlias { span, .. } = err else {
        panic!("expected MissingAlias for `{sql}`, got {err:?}");
    };
    let text_span = span.expect("expected non-empty span for missing alias");
    assert!(text_span.len > 0, "expected non-zero span length for `{sql}`");
    assert_span_in_bounds(sql, text_span);
}

#[test]
fn snapshot_simple_select_where_with_aliases() {
    let lowered = lower_ok(
        "SELECT order_id AS id, amount AS order_amount, note AS order_note \
         FROM orders \
         WHERE amount > 100 AND note IS NOT NULL",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("id", SqlType::Int, false),
            ("order_amount", SqlType::Int, false),
            ("order_note", SqlType::Text, true),
        ]
    );
}

#[test]
fn snapshot_select_star_single_table() {
    let lowered = lower_ok("SELECT * FROM orders");
    insta::assert_snapshot!(format!("{}", lowered.plan));
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("order_id", SqlType::Int, false),
            ("customer_id", SqlType::Int, true),
            ("amount", SqlType::Int, false),
            ("note", SqlType::Text, true),
        ]
    );
}

#[test]
fn snapshot_qualified_wildcard_with_left_join() {
    let lowered = lower_ok(
        "SELECT o.*, p.amount AS payment_amount \
         FROM orders o \
         LEFT JOIN payments p ON o.order_id = p.order_id",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("order_id", SqlType::Int, false),
            ("customer_id", SqlType::Int, true),
            ("amount", SqlType::Int, false),
            ("note", SqlType::Text, true),
            ("payment_amount", SqlType::Int, true),
        ]
    );
}

#[test]
fn snapshot_left_join_with_aliases_and_on_predicate() {
    let lowered = lower_ok(
        "SELECT o.order_id, o.amount, p.payment_id, p.amount AS paid_amount \
         FROM orders AS o \
         LEFT JOIN payments AS p ON o.order_id = p.order_id AND p.amount > 0",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
}

#[test]
fn snapshot_chained_three_table_join() {
    let lowered = lower_ok(
        "SELECT c.name AS customer_name, o.order_id, o.amount, p.payment_id \
         FROM orders o \
         INNER JOIN customers c ON o.customer_id = c.customer_id \
         LEFT JOIN payments p ON o.order_id = p.order_id",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
}

#[test]
fn snapshot_self_join() {
    let lowered = lower_ok(
        "SELECT o1.order_id AS primary_order_id, o2.order_id AS related_order_id, \
         o2.amount AS related_amount \
         FROM orders o1 \
         LEFT JOIN orders o2 ON o1.customer_id = o2.customer_id AND o1.order_id <> o2.order_id",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
}

#[test]
fn snapshot_where_boolean_arithmetic_and_i64_min() {
    let lowered = lower_ok(
        "SELECT order_id, amount \
         FROM orders \
         WHERE (note IS NULL OR (note IS NOT NULL AND NOT (amount <> 0))) \
         AND (amount + 10 - 5) > -9223372036854775808",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
}

#[test]
fn snapshot_group_by_with_sum_and_counts() {
    let lowered = lower_ok(
        "SELECT o.order_id, SUM(p.amount) AS total, COUNT(*) AS cnt, \
         COUNT(p.payment_id) AS non_null_cnt \
         FROM orders o \
         LEFT JOIN payments p ON o.order_id = p.order_id \
         GROUP BY o.order_id",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("order_id", SqlType::Int, false),
            ("total", SqlType::Int, true),
            ("cnt", SqlType::Int, false),
            ("non_null_cnt", SqlType::Int, false),
        ]
    );
}

#[test]
fn snapshot_ungrouped_global_aggregate() {
    let lowered = lower_ok("SELECT SUM(amount) AS total, COUNT(*) AS cnt FROM orders");
    insta::assert_snapshot!(format!("{}", lowered.plan));
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![("total", SqlType::Int, true), ("cnt", SqlType::Int, false)]
    );
}

#[test]
fn snapshot_compound_aggregate_expression() {
    let lowered = lower_ok(
        "SELECT o.order_id, SUM(p.amount) + 1 AS adjusted \
         FROM orders o \
         LEFT JOIN payments p ON o.order_id = p.order_id \
         GROUP BY o.order_id",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
}

#[test]
fn snapshot_select_distinct_with_where_and_left_join() {
    let lowered = lower_ok(
        "SELECT DISTINCT o.customer_id, p.order_id \
         FROM orders o \
         LEFT JOIN payments p ON o.order_id = p.order_id \
         WHERE o.amount >= 50",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
}

#[test]
fn snapshot_literals_negation_and_bool_predicate() {
    let lowered = lower_ok(
        "SELECT o.order_id, -o.amount AS negated_amount, NULL AS empty_tag \
         FROM orders o \
         INNER JOIN customers c ON o.customer_id = c.customer_id \
         WHERE c.active AND c.name = 'vip'",
    );
    insta::assert_snapshot!(format!("{}", lowered.plan));
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("order_id", SqlType::Int, false),
            ("negated_amount", SqlType::Int, false),
            ("empty_tag", SqlType::Text, true),
        ]
    );
}

#[test]
fn preparation_follows_foreign_keys_from_children_to_parents() {
    let schema = sample_schema();
    let sql = "-- @law not_null(order_id)\n\
               WITH recent AS (SELECT order_id FROM orders WHERE amount > 0)\n\
               SELECT DISTINCT order_id FROM recent";
    let prepared = prepare_query(sql, &schema, None).unwrap();
    let names: Vec<_> = prepared.spec.catalog.tables.keys().cloned().collect();
    assert_eq!(names, [TableName::public("customers"), TableName::public("orders")]);
    let labels: Vec<_> = prepared.spec.axioms.iter().map(|a| a.label.text.as_str()).collect();
    assert_eq!(
        labels,
        [
            "unique(public.orders.order_id)",
            "unique(public.customers.customer_id)",
            "not_null(public.orders.amount)",
            "foreign_key(public.orders.customer_id -> public.customers.customer_id)",
        ]
    );
    let sql = "-- @law unique(payment_id)\nSELECT payment_id FROM payments";
    let prepared = prepare_query(sql, &schema, None).unwrap();
    assert_eq!(prepared.spec.catalog, *schema.catalog());
    assert_eq!(prepared.spec.axioms, schema.axioms());
}

#[test]
fn totals_connect_both_sides_even_when_only_one_side_is_queried() {
    let keyed = "by = [['order_id', 'order_id']]";
    let original = sample_schema();
    for (input, output, by) in [
        ("orders", "payments", ""),
        ("payments", "orders", ""),
        ("orders", "payments", keyed),
        ("payments", "orders", keyed),
    ] {
        let schema = parse_schema_toml(&format!(
            "{SAMPLE_SCHEMA_TOML}
             [[axioms]]
             kind = 'preserves_count'
             input_table = '{input}'
             output_table = '{output}'
             {by}
             [[tables]]
             schema = 'archive'
             name = 'orders'
             columns = [{{ name = 'id', type = 'int' }}]"
        ))
        .unwrap();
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
fn snapshot_prepare_query_end_to_end_with_directives() {
    let schema = sample_schema();
    let sql = concat!(
        "-- @bound 4\n",
        "-- @law unique(order_id)\n",
        "-- @law not_null(order_id)\n",
        "-- @law preserves_sum(orders.amount -> total_amount)\n",
        "SELECT o.order_id, o.amount AS total_amount, COUNT(p.payment_id) AS payment_count\n",
        "FROM orders o\n",
        "LEFT JOIN payments p ON o.order_id = p.order_id\n",
        "GROUP BY o.order_id, o.amount",
    );

    let directives: QueryDirectives = parse_sql_directives(sql).expect("directives should parse");
    assert_eq!(directives.bound_override.map(|(bound, _)| bound.get()), Some(4));
    assert_eq!(directives.laws.len(), 3);
    assert_spanned_laws_in_bounds(sql, &directives.laws);

    let prepared: PreparedQuery = prepare_query(sql, &schema, None).expect("query should prepare");
    insta::assert_snapshot!(format!("{}", prepared.plan));
    assert_eq!(prepared.spec.max_bound.get(), 4);
    assert_eq!(&prepared.spec.catalog, schema.catalog());
    assert_eq!(prepared.spec.axioms.as_slice(), schema.axioms());
    let labels: Vec<&str> =
        prepared.spec.laws.iter().map(|claim| claim.label.text.as_str()).collect();
    assert_eq!(
        labels,
        [
            "unique(order_id)",
            "not_null(order_id)",
            "preserves_sum(public.orders.amount -> total_amount)",
        ]
    );
    assert_eq!(
        schema_summary(&prepared.output_schema.columns),
        vec![
            ("order_id", SqlType::Int, false),
            ("total_amount", SqlType::Int, false),
            ("payment_count", SqlType::Int, false),
        ]
    );

    let cli_bound = VerificationBound::new(6).expect("non-zero bound");
    let overridden =
        prepare_query(sql, &schema, Some(cli_bound)).expect("cli override should prepare");
    assert_eq!(overridden.spec.max_bound.get(), 6);
}

#[test]
fn parenthesized_aliased_aggregate_uses_explicit_item_alias() {
    let lowered = lower_ok("SELECT (SUM(amount)) AS total FROM orders");
    assert_eq!(
        format!("{}", lowered.plan),
        "Project [total AS total]\n  Aggregate [aggs: SUM(amount) AS total]\n    Scan public.orders"
    );
    assert_eq!(schema_summary(&lowered.output_schema.columns), vec![("total", SqlType::Int, true)]);
}

const CTE_PLAN_CASES: [(&str, &str); 12] = [
    (
        "snapshot_cte_single",
        "WITH big AS (SELECT order_id, amount FROM orders WHERE amount > 100) \
         SELECT order_id, amount FROM big WHERE amount < 500",
    ),
    (
        "snapshot_cte_chained_second_reads_first",
        "WITH big AS (SELECT order_id, customer_id, amount FROM orders WHERE amount > 100), \
         big_known AS (SELECT order_id, customer_id FROM big WHERE customer_id IS NOT NULL) \
         SELECT order_id, customer_id FROM big_known",
    ),
    (
        "snapshot_left_join_onto_cte_with_null_literal_and_nullable_columns",
        "WITH open_orders AS (SELECT order_id, customer_id, note, NULL AS memo FROM orders) \
         SELECT c.name, oo.order_id, oo.note, oo.memo \
         FROM customers c LEFT JOIN open_orders oo ON c.customer_id = oo.customer_id",
    ),
    (
        "snapshot_cte_self_join_with_two_aliases",
        "WITH big AS (SELECT order_id, customer_id FROM orders WHERE amount > 100) \
         SELECT a.order_id AS first_id, b.order_id AS second_id \
         FROM big a INNER JOIN big b \
         ON a.customer_id = b.customer_id AND a.order_id <> b.order_id",
    ),
    (
        "snapshot_cte_with_group_by_aggregate_body",
        "WITH totals AS (SELECT order_id, SUM(amount) AS total, COUNT(*) AS cnt \
         FROM payments GROUP BY order_id) \
         SELECT o.order_id, t.total, t.cnt \
         FROM orders o LEFT JOIN totals t ON o.order_id = t.order_id",
    ),
    (
        "snapshot_cte_with_distinct_body",
        "WITH buyers AS (SELECT DISTINCT customer_id FROM orders) \
         SELECT c.name FROM customers c INNER JOIN buyers b ON c.customer_id = b.customer_id",
    ),
    (
        "snapshot_cte_star_wildcard",
        "WITH paid AS (SELECT order_id, amount AS paid_amount FROM payments) \
         SELECT * FROM paid",
    ),
    (
        "snapshot_cte_qualified_wildcard_with_left_join",
        "WITH paid AS (SELECT order_id, amount AS paid_amount FROM payments) \
         SELECT o.note, p.* FROM orders o LEFT JOIN paid p ON o.order_id = p.order_id",
    ),
    (
        "snapshot_cte_shadows_catalog_table",
        "WITH orders AS (SELECT payment_id, amount FROM payments) SELECT * FROM orders",
    ),
    (
        "snapshot_cte_body_naming_itself_reads_the_catalog_table",
        "WITH orders AS (SELECT order_id FROM orders WHERE amount > 0) \
         SELECT order_id FROM orders",
    ),
    (
        "snapshot_nested_with_inside_cte_body_sees_outer_cte",
        "WITH big AS (SELECT order_id FROM orders WHERE amount > 100), \
         summary AS (\
           WITH big_paid AS (SELECT b.order_id, p.payment_id FROM big b \
             INNER JOIN payments p ON b.order_id = p.order_id) \
           SELECT order_id, COUNT(payment_id) AS paid_cnt FROM big_paid GROUP BY order_id) \
         SELECT order_id, paid_cnt FROM summary",
    ),
    (
        "snapshot_nested_with_may_shadow_an_outer_cte",
        "WITH r AS (SELECT order_id FROM orders), \
         s AS (WITH r AS (SELECT payment_id FROM payments) SELECT payment_id FROM r) \
         SELECT payment_id FROM s",
    ),
];

#[test]
fn snapshot_cte_plans_and_output_schemas() {
    for (name, sql) in CTE_PLAN_CASES {
        let lowered = lower_ok(sql);
        let schema = schema_summary(&lowered.output_schema.columns);
        insta::assert_snapshot!(name, format!("{sql}\n\n{}\n\n{schema:?}", lowered.plan));
    }
}

#[test]
fn cte_materialized_hints_do_not_change_the_plan() {
    let sql_with_hint = |hint: &str| {
        format!(
            "WITH big AS {hint} (SELECT order_id FROM orders WHERE amount > 100) \
             SELECT order_id FROM big"
        )
    };
    let plain = lower_ok(&sql_with_hint(""));
    assert_eq!(lower_ok(&sql_with_hint("MATERIALIZED")), plain);
    assert_eq!(lower_ok(&sql_with_hint("NOT MATERIALIZED")), plain);
}

#[test]
fn snapshot_cte_joined_to_base_table_sharing_column_name() {
    let schema = parse_schema_toml(SHARED_ID_SCHEMA_TOML).expect("shared-id schema should parse");
    let sql = "WITH r AS (SELECT id, customer_id FROM orders WHERE amount > 0) \
               SELECT r.id AS cte_id, o.id AS base_id, o.amount \
               FROM r INNER JOIN orders o ON r.id = o.id";
    let lowered =
        parse_and_lower_sql(sql, schema.catalog(), schema.session()).expect("query should lower");
    insta::assert_snapshot!(format!("{}", lowered.plan));
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("cte_id", SqlType::Int, false),
            ("base_id", SqlType::Int, false),
            ("amount", SqlType::Int, false),
        ]
    );

    let ambiguous =
        "WITH r AS (SELECT id FROM orders) SELECT id FROM r INNER JOIN orders o ON r.id = o.id";
    let err = parse_and_lower_sql(ambiguous, schema.catalog(), schema.session())
        .expect_err("bare id is ambiguous");
    let FrontendError::Ir { source, .. } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::AmbiguousColumn(ColumnName::new("id")));
}

#[test]
fn snapshot_prepare_query_with_laws_over_cte_output_columns() {
    let sql = concat!(
        "-- @law unique(order_id)\n",
        "-- @law not_null(order_id)\n",
        "-- @law preserves_sum(payments.amount -> total)\n",
        "WITH totals AS (\n",
        "  SELECT order_id, SUM(amount) AS total FROM payments GROUP BY order_id\n",
        ")\n",
        "SELECT t.order_id, t.total FROM totals t",
    );
    let prepared = prepare_query(sql, &sample_schema(), None).expect("query should prepare");
    insta::assert_snapshot!(format!("{}", prepared.plan));
    assert_eq!(prepared.spec.laws.len(), 3);
    assert_eq!(
        schema_summary(&prepared.output_schema.columns),
        vec![("order_id", SqlType::Int, false), ("total", SqlType::Int, true)]
    );
}

#[test]
fn rejects_recursive_and_column_list_ctes_at_their_declaration() {
    let recursive = "WITH RECURSIVE r AS (SELECT order_id FROM orders) SELECT order_id FROM r";
    let span = assert_unsupported_with_span(recursive);
    assert!(span_text(recursive, span).starts_with("WITH RECURSIVE"));

    let column_list = "WITH r(id) AS (SELECT order_id FROM orders) SELECT id FROM r";
    let span = assert_unsupported_with_span(column_list);
    assert!(span_text(column_list, span).starts_with("r(id"));
}

#[test]
fn rejects_out_of_scope_and_duplicate_cte_names() {
    let duplicate = "WITH r AS (SELECT order_id FROM orders), r AS (SELECT order_id FROM ghost) \
                     SELECT order_id FROM r";
    let (source, span) = lower_ir_err(duplicate);
    assert_eq!(
        source,
        IrError::DuplicateTableScope(TableQualifier::unqualified(RelationName::new("r")))
    );
    assert_eq!(Some(span.offset), duplicate.find("r AS (SELECT order_id FROM ghost"));

    let unknown_tables = [
        ("ghost", "WITH ghost AS (SELECT order_id FROM ghost) SELECT order_id FROM ghost"),
        (
            "b",
            "WITH a AS (SELECT order_id FROM b), b AS (SELECT order_id FROM orders) \
             SELECT order_id FROM a",
        ),
        (
            "inner_cte",
            "WITH s AS (WITH inner_cte AS (SELECT order_id FROM orders) \
             SELECT order_id FROM inner_cte) SELECT order_id FROM inner_cte",
        ),
    ];
    for (table, sql) in unknown_tables {
        let (source, span) = lower_ir_err(sql);
        assert_eq!(
            source,
            IrError::UnknownTable(TableQualifier::unqualified(RelationName::new(table))),
            "{sql}"
        );
        assert_eq!(span_text(sql, span), table, "{sql}");
    }
}

#[test]
fn rejects_unsupported_clause_inside_cte_body_with_span() {
    let cases = [
        "WITH r AS (SELECT order_id FROM orders ORDER BY random()) SELECT order_id FROM r",
        "WITH r AS (SELECT customer_id, COUNT(*) AS cnt FROM orders GROUP BY customer_id \
         HAVING COUNT(*) > 1) SELECT customer_id FROM r",
        "WITH r AS (SELECT order_id FROM orders UNION SELECT order_id FROM payments) \
         SELECT order_id FROM r",
        "WITH r AS (SELECT o.order_id FROM orders o, payments p) SELECT order_id FROM r",
    ];
    for sql in cases {
        let span = assert_unsupported_with_span(sql);
        let body_start = sql.find('(').expect("CTE body opens a parenthesis");
        let body_end = sql.find(") SELECT").expect("CTE body closes before outer SELECT");
        assert!(
            span.offset > body_start && span.offset + span.len <= body_end,
            "span {span:?} outside CTE body for `{sql}`"
        );
    }
}

#[test]
fn rejects_having_clause() {
    assert_unsupported_with_span(
        "SELECT customer_id, COUNT(*) AS cnt FROM orders GROUP BY customer_id HAVING COUNT(*) > 1",
    );
}

#[test]
fn order_by_resolves_output_names_and_positions_without_changing_the_bag() {
    for (sql, keys) in [
        ("SELECT * FROM orders", "2 DESC NULLS LAST, 4 ASC NULLS FIRST"),
        ("SELECT order_id FROM orders", "orders.note, amount"),
        ("SELECT DISTINCT amount AS note FROM orders", "note, orders.amount"),
        ("SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id", "n, COUNT(*)"),
        ("SELECT customer_id AS amount FROM orders GROUP BY customer_id", "amount"),
    ] {
        assert_eq!(lower_ok(&format!("{sql} ORDER BY {keys}")), lower_ok(sql));
    }
    let ordered =
        "WITH r AS (SELECT order_id FROM orders ORDER BY order_id) SELECT order_id FROM r";
    assert_eq!(lower_ok(ordered), lower_ok(&ordered.replace(" ORDER BY order_id", "")));
}

#[test]
fn order_by_binds_hidden_aggregates_and_checks_grouping() {
    let lowered =
        lower_ok("SELECT customer_id FROM orders GROUP BY customer_id ORDER BY SUM(amount)");
    assert_eq!(lowered.output_schema.columns.len(), 1);
    let RelationalExpression::Project { input, .. } = lowered.plan else { panic!() };
    assert!(
        matches!(*input, RelationalExpression::Aggregate { aggregates, .. } if aggregates.len() == 1)
    );
    for sql in [
        "SELECT order_id FROM orders ORDER BY COUNT(*)",
        "SELECT COUNT(*) AS n FROM orders ORDER BY amount",
        "SELECT customer_id FROM orders GROUP BY customer_id ORDER BY orders.amount",
        "SELECT order_id FROM orders ORDER BY amount, COUNT(*)",
    ] {
        assert_unsupported_with_span(sql);
    }
}

#[test]
fn rejects_invalid_or_unsupported_sort_keys() {
    for key in [
        "0",
        "2",
        "1.0",
        "-1",
        "random()",
        "generate_series(1,3)",
        "note LIMIT 1",
        "order_id OFFSET 1",
        "order_id FETCH FIRST 1 ROW ONLY",
    ] {
        assert_unsupported_with_span(&format!("SELECT order_id FROM orders ORDER BY {key}"));
    }
    assert_unsupported_with_span("SELECT DISTINCT order_id FROM orders ORDER BY amount");
    let (err, _) = lower_ir_err("SELECT order_id FROM orders ORDER BY absent");
    assert!(matches!(err, IrError::UnknownColumn(_)));
    let (err, _) = lower_ir_err(
        "SELECT o.order_id FROM orders o JOIN payments p ON o.order_id=p.order_id ORDER BY amount",
    );
    assert!(matches!(err, IrError::AmbiguousColumn(_)));
}

#[test]
fn rejects_limit_clause() {
    assert_unsupported_with_span("SELECT order_id FROM orders LIMIT 5");
}

#[test]
fn rejects_unsupported_join_kinds() {
    assert_unsupported_with_span(
        "SELECT o.order_id, p.payment_id FROM orders o RIGHT JOIN payments p ON o.order_id = p.order_id",
    );
    assert_unsupported_with_span(
        "SELECT o.order_id, p.payment_id FROM orders o FULL OUTER JOIN payments p ON o.order_id = p.order_id",
    );
    assert_unsupported_with_span(
        "SELECT o.order_id, p.payment_id FROM orders o CROSS JOIN payments p",
    );
}

#[test]
fn rejects_natural_and_implicit_comma_join() {
    assert_unsupported_with_span(
        "SELECT o.order_id, p.payment_id FROM orders o NATURAL JOIN payments p",
    );
    assert_unsupported_with_span("SELECT o.order_id, p.payment_id FROM orders o, payments p");
}

#[test]
fn rejects_window_function_over() {
    let cases = [
        "SELECT order_id, SUM(amount) OVER () AS running_total FROM orders",
        "SELECT *, SUM(amount) OVER () AS running_total FROM orders",
        "SELECT SUM(amount) OVER () FROM orders",
    ];
    for sql in cases {
        let err = lower_err(sql);
        let FrontendError::UnsupportedConstruct { construct, span } = err else {
            panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
        };
        assert!(construct.contains("window function"), "unexpected construct `{construct}`");
        let text_span = span.expect("expected non-empty span for window function");
        assert_span_in_bounds(sql, text_span);
        assert!(
            sql[text_span.offset..text_span.offset + text_span.len].starts_with("SUM(amount"),
            "expected span to point at window function, got `{}`",
            &sql[text_span.offset..text_span.offset + text_span.len]
        );
    }
}

#[test]
fn rejects_unsupported_functions_uniformly_in_select_and_row_clauses() {
    let select_cases = [
        "SELECT order_id, LOWER(note) AS lower_note FROM orders",
        "SELECT order_id, LOWER(note) AS lower_note FROM orders GROUP BY order_id",
    ];
    for sql in select_cases {
        let err = lower_err(sql);
        let FrontendError::UnsupportedConstruct { construct, span } = err else {
            panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
        };
        assert_eq!(construct, "function `LOWER` (only COUNT, SUM, AVG, MIN and MAX are supported)");
        let text_span = span.expect("expected non-empty span for unsupported function");
        assert_span_in_bounds(sql, text_span);
        assert!(
            sql[text_span.offset..text_span.offset + text_span.len].starts_with("LOWER(note"),
            "expected span to point at LOWER(note), got `{}`",
            &sql[text_span.offset..text_span.offset + text_span.len]
        );
    }

    let row_cases = [
        "SELECT order_id FROM orders WHERE LOWER(note) = 'x'",
        "SELECT o.order_id FROM orders o LEFT JOIN payments p ON COUNT(*) > 0",
    ];
    for sql in row_cases {
        let err = lower_err(sql);
        let FrontendError::UnsupportedConstruct { construct, span } = err else {
            panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
        };
        assert!(construct.contains("outside SELECT"), "unexpected construct `{construct}`");
        let text_span = span.expect("expected non-empty span for function outside SELECT");
        assert_span_in_bounds(sql, text_span);
    }
}

#[test]
fn rejects_unsupported_aggregate_modifiers_and_filter_clause() {
    assert_unsupported_with_span("SELECT SUM(DISTINCT amount) AS total FROM orders");
    assert_unsupported_with_span("SELECT SUM(DISTINCT amount) FROM orders");
    for arg in [
        "DISTINCT *",
        "ALL *",
        "DISTINCT amount, order_id",
        "DISTINCT amount + 1",
        "DISTINCT amount ORDER BY amount",
    ] {
        assert_unsupported_with_span(&format!("SELECT COUNT({arg}) AS n FROM orders"));
    }
    assert_unsupported_with_span(
        "SELECT COUNT(*) FILTER (WHERE amount > 0) AS positive_cnt FROM orders",
    );
}

#[test]
fn rejects_nested_and_compound_aggregate_arguments() {
    assert_unsupported_with_span("SELECT SUM(COUNT(amount)) AS nested FROM orders");
    assert_unsupported_with_span("SELECT SUM(amount + 1) AS compound FROM orders");
    assert_unsupported_with_span("SELECT COUNT(amount + 1) AS compound FROM orders");
}

#[test]
fn rejects_union_query() {
    assert_unsupported_with_span("SELECT order_id FROM orders UNION SELECT order_id FROM payments");
}

#[test]
fn rejects_derived_tables_and_potentially_multirow_scalar_subqueries() {
    assert_unsupported_with_span("SELECT sub.order_id FROM (SELECT order_id FROM orders) sub");
    for query in [
        "SELECT amount FROM payments",
        "SELECT DISTINCT amount FROM payments",
        "SELECT amount FROM payments ORDER BY amount LIMIT 2",
        "SELECT SUM(amount) FROM payments GROUP BY order_id",
        "SELECT order_id, amount FROM payments ORDER BY order_id LIMIT 1",
    ] {
        assert_unsupported_with_span(&format!(
            "SELECT order_id FROM orders WHERE amount > ({query})"
        ));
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
fn scalar_comparison_allows_singletons_and_resolves_names_locally() {
    for predicate in [
        "amount > (SELECT SUM(amount) AS total FROM payments)",
        "amount < (SELECT AVG(amount) FROM payments WHERE amount > 1)",
        "amount <= (SELECT MAX(amount) FROM orders o) AND o.note IS NULL",
        "customer_id = (SELECT customer_id FROM orders ORDER BY amount LIMIT 1)",
        "customer_id <> (SELECT customer_id FROM orders ORDER BY amount LIMIT 0)",
        "amount = (SELECT COUNT(*) FROM payments GROUP BY order_id ORDER BY 1 LIMIT 1)",
    ] {
        lower_ok(&format!("SELECT o.order_id FROM orders o WHERE {predicate}"));
    }
    lower_ok(
        "WITH q AS (SELECT COUNT(*) AS n FROM payments)
         SELECT order_id FROM orders __sqlws_inner WHERE amount > (SELECT n FROM q)",
    );
}

#[test]
fn scalar_comparison_rejects_outer_references_and_other_expression_contexts() {
    for predicate in [
        "amount < (SELECT MAX(o.amount) FROM payments)",
        "amount < (SELECT MAX(amount) FROM payments WHERE order_id = o.order_id)",
        "amount < (SELECT MAX(customer_id) FROM payments)",
        "amount < (SELECT MAX(missing) FROM orders)",
        "amount = (SELECT MAX(amount) FROM orders) OR amount = 0",
        "amount + 1 = (SELECT MAX(amount) FROM orders)",
        "amount = (SELECT amount FROM payments ORDER BY amount LIMIT 1 OFFSET 1)",
        "amount = (SELECT MAX(amount) FROM payments HAVING COUNT(*) > 1)",
    ] {
        lower_err(&format!("SELECT order_id FROM orders o WHERE {predicate}"));
    }
}

#[test]
fn scalar_comparison_rejects_opaque_operands() {
    let schema = parse_schema_toml(
        r#"[[tables]]
           name = "t"
           columns = [{name="x", type="opaque"}, {name="id", type="int"}]"#,
    )
    .unwrap();
    let sql = "SELECT id FROM t WHERE x = (SELECT x FROM t ORDER BY id LIMIT 1)";
    assert!(
        parse_and_lower_sql(sql, schema.catalog(), schema.session())
            .unwrap_err()
            .to_string()
            .contains("opaque")
    );
}

#[test]
fn scalar_comparison_requires_matching_temporal_column_types() {
    let schema = parse_schema_toml(
        r#"[[tables]]
           name = "t"
           columns = [{name="d", type="date"}, {name="ts", type="timestamp"}]"#,
    )
    .unwrap();
    for (col, valid) in [("ts", true), ("d", false)] {
        let sql = format!("SELECT d FROM t WHERE ts < (SELECT MAX({col}) FROM t)");
        assert_eq!(parse_and_lower_sql(&sql, schema.catalog(), schema.session()).is_ok(), valid);
    }
}

#[test]
fn semijoin_binds_names_at_the_innermost_matching_query_level() {
    for predicate in [
        "order_id IN (SELECT order_id FROM payments)",
        "order_id NOT IN (SELECT DISTINCT p.order_id FROM payments p)",
        "EXISTS (SELECT * FROM payments p WHERE p.order_id = o.order_id)",
        "NOT EXISTS (SELECT 1 FROM payments p WHERE p.order_id = o.order_id)",
        "EXISTS (SELECT 1 FROM payments WHERE customer_id IS NOT NULL)",
        "EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = 2)",
        "EXISTS (SELECT 1 FROM orders a JOIN payments b USING (order_id) WHERE order_id = o.order_id)",
        "order_id IN (SELECT o.order_id FROM customers)",
        "order_id IN (SELECT customer_id FROM customers WHERE customer_id > 1) AND amount > 0",
    ] {
        let sql = format!("SELECT o.order_id FROM orders o WHERE {predicate}");
        let lowered = lower_ok(&sql);
        assert_eq!(
            schema_summary(&lowered.output_schema.columns),
            [("order_id", SqlType::Int, false)]
        );
    }
    let query = lower_ok(
        "SELECT order_id FROM orders __sqlws_inner WHERE EXISTS (SELECT 1 FROM payments WHERE order_id = __sqlws_inner.order_id)",
    );
    assert!(query.plan.to_string().contains("__sqlws_inner_"));
}

#[test]
fn semijoin_rejects_ambiguous_missing_shadowed_and_leaked_columns() {
    for predicate in [
        "EXISTS (SELECT 1 FROM payments o WHERE o.customer_id IS NULL)",
        "EXISTS (SELECT missing FROM payments)",
        "payment_id IN (SELECT payment_id FROM payments)",
        "EXISTS (SELECT 1 FROM payments WHERE __sqlws_inner.c0 = 0)",
        "EXISTS (SELECT 1 FROM payments p) AND p.order_id > 0",
    ] {
        let sql = format!("SELECT o.order_id FROM orders o WHERE {predicate}");
        assert!(matches!(lower_ir_err(&sql).0, IrError::UnknownColumn(_)));
    }
    let sql = "SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM orders a JOIN payments b ON a.order_id = b.order_id WHERE amount > 0)";
    assert!(matches!(lower_ir_err(sql).0, IrError::AmbiguousColumn(_)));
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
        assert!(matches!(lower_ir_err(&query).0, IrError::UnknownColumn(_)));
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

#[test]
fn semijoin_rejects_shapes_that_would_change_presence_or_multiplicity() {
    for predicate in [
        "EXISTS (SELECT COUNT(*) FROM payments)",
        "EXISTS (SELECT order_id FROM payments GROUP BY order_id)",
        "EXISTS (SELECT 1 FROM payments ORDER BY order_id LIMIT 0)",
        "order_id IN (SELECT order_id, amount FROM payments)",
        "order_id IN (SELECT SUM(amount) FROM payments)",
        "order_id IN (SELECT order_id FROM payments) OR amount > 0",
        "EXISTS (SELECT 1 FROM payments WHERE EXISTS (SELECT 1 FROM customers))",
    ] {
        let sql = format!("SELECT order_id FROM orders WHERE {predicate}");
        assert_unsupported_with_span(&sql);
    }
    assert_unsupported_with_span(
        "WITH p AS (SELECT order_id FROM payments ORDER BY amount LIMIT 1) SELECT order_id FROM orders WHERE EXISTS (SELECT 1 FROM p)",
    );
}

#[test]
fn rejects_missing_alias_for_aggregate_and_expression() {
    assert_missing_alias_with_span("SELECT SUM(amount) FROM orders");
    assert_missing_alias_with_span("SELECT amount + 1 FROM orders");
}

#[test]
fn rejects_ambiguous_unqualified_column() {
    let sql = "SELECT order_id FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id";
    let err = lower_err(sql);
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::AmbiguousColumn(ColumnName::new("order_id")));
    if let Some(text_span) = span {
        assert_span_in_bounds(sql, text_span);
    }
}

#[test]
fn rejects_multiple_statements() {
    let sql = "SELECT order_id FROM orders; SELECT payment_id FROM payments";
    let err = lower_err(sql);
    let FrontendError::MultipleStatements { count, span } = err else {
        panic!("expected MultipleStatements, got {err:?}");
    };
    assert_eq!(count, 2);
    let text_span = span.expect("expected non-empty span for extra statement");
    assert!(text_span.len > 0);
    assert_span_in_bounds(sql, text_span);
}

#[test]
fn rejects_empty_query() {
    for sql in ["", "   \n\t  ", "-- comment only\n"] {
        let err = lower_err(sql);
        assert_eq!(err, FrontendError::EmptyQuery);
    }
}

#[test]
fn rejects_non_select_delete_statement() {
    assert_unsupported_with_span("DELETE FROM orders WHERE order_id = 1");
}

#[test]
fn rejects_ungrouped_column_in_aggregate_select() {
    assert_unsupported_with_span(
        "SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY order_id",
    );
    assert_unsupported_with_span("SELECT order_id, COUNT(*) AS cnt FROM orders");
}

#[test]
fn lowers_decimal_literals_as_numeric() {
    let compared = lower_ok("SELECT order_id FROM orders WHERE amount > 1.5");
    assert_eq!(
        format!("{}", compared.plan),
        "Project [order_id AS order_id]\n  Filter [amount > NUMERIC '1.5']\n    Scan public.orders"
    );

    let projected = lower_ok("SELECT 1.5 AS ratio FROM orders");
    assert_eq!(
        format!("{}", projected.plan),
        "Project [NUMERIC '1.5' AS ratio]\n  Scan public.orders"
    );
    assert_eq!(
        schema_summary(&projected.output_schema.columns),
        vec![("ratio", SqlType::Numeric, false)]
    );

    let scientific = lower_ok("SELECT 1e5 AS sci FROM orders");
    assert_eq!(
        format!("{}", scientific.plan),
        "Project [NUMERIC '100000' AS sci]\n  Scan public.orders"
    );
}

#[test]
fn rejects_long_suffix_and_non_decimal_literals() {
    assert_unsupported_with_span("SELECT 1L AS long_lit FROM orders");

    let hex_sql = "SELECT 0x1E AS hex_val FROM orders";
    let FrontendError::UnsupportedConstruct { construct, .. } = lower_err(hex_sql) else {
        panic!("expected UnsupportedConstruct for hex literal");
    };
    assert!(construct.contains("non-decimal"), "unexpected construct `{construct}`");
}

#[test]
fn lowers_identifier_casing_group_by_without_aggs_and_alias_collision() {
    let folded = lower_ok("SELECT ORDER_ID, AMOUNT FROM ORDERS WHERE AMOUNT != 0");
    assert_eq!(
        schema_summary(&folded.output_schema.columns),
        vec![("order_id", SqlType::Int, false), ("amount", SqlType::Int, false)]
    );

    let grouped_only = lower_ok("SELECT customer_id FROM orders GROUP BY customer_id");
    assert_eq!(
        format!("{}", grouped_only.plan),
        "Project [customer_id AS customer_id]\n  Aggregate [group_by: customer_id]\n    Scan public.orders"
    );

    let colliding = lower_ok(
        "SELECT o.order_id AS oid, SUM(p.amount) AS order_id \
         FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id \
         GROUP BY o.order_id",
    );
    assert_eq!(
        format!("{}", colliding.plan),
        "Project [o.order_id AS oid, __agg_0 AS order_id]\n  \
         Aggregate [group_by: o.order_id; aggs: SUM(p.amount) AS __agg_0]\n    \
         Join [LEFT ON o.order_id = p.order_id]\n      Scan public.orders AS o\n      Scan public.payments AS p"
    );

    let cased_schema = parse_schema_toml(
        "[[tables]]\nname = \"Orders\"\ncolumns = [{ name = \"OrderId\", type = \"int\", nullable = false }]\n",
    )
    .expect("cased schema should parse");
    let quoted = parse_and_lower_sql(
        r#"SELECT "OrderId" FROM "Orders""#,
        cased_schema.catalog(),
        cased_schema.session(),
    )
    .expect("quoted identifiers should preserve exact case");
    assert_eq!(
        schema_summary(&quoted.output_schema.columns),
        vec![("OrderId", SqlType::Int, false)]
    );

    let qualified = lower_ok("SELECT public.orders.order_id FROM public.orders");
    assert_eq!(
        schema_summary(&qualified.output_schema.columns),
        vec![("order_id", SqlType::Int, false)]
    );

    let four_part = "SELECT a.b.c.d FROM orders";
    assert_eq!(span_text(four_part, assert_unsupported_with_span(four_part)), "a.b.c.d");

    let catalog_qualified = "SELECT order_id FROM db.public.orders";
    assert_eq!(
        span_text(catalog_qualified, assert_unsupported_with_span(catalog_qualified)),
        "db.public.orders"
    );
}

#[test]
fn rejects_unaliased_self_join_duplicate_table_scope() {
    let sql = "SELECT order_id FROM orders LEFT JOIN orders ON orders.order_id = orders.order_id";
    let err = lower_err(sql);
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::DuplicateTableScope(TableName::public("orders").qualifier()));
    let text_span = span.expect("expected span on duplicate table scope");
    assert_span_in_bounds(sql, text_span);
}

#[test]
fn lowers_integer_literals_beyond_bigint_as_numeric() {
    let cases = [
        ("SELECT order_id FROM orders WHERE amount > 9223372036854775808", "9223372036854775808"),
        ("SELECT order_id FROM orders WHERE amount > -9223372036854775809", "-9223372036854775809"),
    ];
    for (sql, value) in cases {
        let lowered = lower_ok(sql);
        assert_eq!(
            format!("{}", lowered.plan),
            format!(
                "Project [order_id AS order_id]\n  Filter [amount > NUMERIC '{value}']\n    \
                 Scan public.orders"
            ),
            "`{sql}`"
        );
    }
}

#[test]
fn rejects_wildcard_in_aggregate_query() {
    assert_unsupported_with_span("SELECT *, COUNT(*) AS cnt FROM orders");
    assert_unsupported_with_span(
        "SELECT o.*, SUM(p.amount) AS total FROM orders o \
         LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id",
    );

    let ghost_sql = "SELECT ghost.*, COUNT(*) AS cnt FROM orders";
    let FrontendError::UnsupportedConstruct { construct, span } = lower_err(ghost_sql) else {
        panic!("expected UnsupportedConstruct for `{ghost_sql}`");
    };
    assert_eq!(construct, "wildcard in aggregate query");
    let text_span = span.expect("expected span on wildcard in aggregate query");
    assert_eq!(&ghost_sql[text_span.offset..text_span.offset + text_span.len], "ghost.*");
}

#[test]
fn rejects_unknown_table_in_qualified_wildcard() {
    let sql = "SELECT ghost.* FROM orders";
    let err = lower_err(sql);
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(
        source,
        IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("ghost")))
    );
    let text_span = span.expect("expected non-empty span for unknown table wildcard");
    assert!(text_span.len > 0);
    assert_span_in_bounds(sql, text_span);
}
const SHARED_ID_SCHEMA_TOML: &str = r#"
[[tables]]
name = "orders"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "customer_id", type = "int", nullable = true },
  { name = "amount", type = "int", nullable = false },
]

[[tables]]
name = "customers"
columns = [
  { name = "id", type = "int", nullable = false },
]
"#;

#[test]
fn lowers_group_by_qualified_columns_sharing_bare_name_with_distinct_aliases() {
    let schema = parse_schema_toml(SHARED_ID_SCHEMA_TOML).expect("shared-id schema should parse");
    let sql = "SELECT o.id AS order_id, c.id AS customer_id, \
               COUNT(*) AS row_count, SUM(o.amount) AS total_amount \
               FROM orders o \
               LEFT JOIN customers c ON o.customer_id = c.id \
               GROUP BY o.id, c.id";
    let lowered = parse_and_lower_sql(sql, schema.catalog(), schema.session())
        .expect("query should parse and lower");

    let qref = |t: &str, c: &str| ColumnRef::qualified(RelationName::new(t), ColumnName::new(c));
    let uref = |c: &str| ColumnRef::unqualified(ColumnName::new(c));
    let item = |col_ref: ColumnRef, alias: &str| ProjectionItem {
        expr: ScalarExpression::Column(col_ref),
        alias: ColumnName::new(alias),
    };

    let RelationalExpression::Project { input, items } = &lowered.plan else {
        panic!("expected Project root, got {:?}", lowered.plan);
    };
    let RelationalExpression::Aggregate { input: agg_input, group_by, aggregates } = input.as_ref()
    else {
        panic!("expected Aggregate under Project, got {input:?}");
    };
    assert!(matches!(agg_input.as_ref(), RelationalExpression::Join { kind: JoinKind::Left, .. }));
    assert_eq!(group_by, &[qref("o", "id"), qref("c", "id")]);
    assert_eq!(
        aggregates,
        &[
            AggregateExpression { op: AggOp::CountStar, alias: ColumnName::new("row_count") },
            AggregateExpression {
                op: AggOp::Sum(qref("o", "amount")),
                alias: ColumnName::new("total_amount"),
            },
        ]
    );
    assert_eq!(
        items,
        &[
            item(qref("o", "id"), "order_id"),
            item(qref("c", "id"), "customer_id"),
            item(uref("row_count"), "row_count"),
            item(uref("total_amount"), "total_amount"),
        ]
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("order_id", SqlType::Int, false),
            ("customer_id", SqlType::Int, true),
            ("row_count", SqlType::Int, false),
            ("total_amount", SqlType::Int, true),
        ]
    );
}

#[test]
fn order_by_distinct_matches_expressions_before_removing_casts() {
    let schema = parse_schema_toml(
        r#"
        [[tables]]
        name = "t"
        columns = [
          { name = "n", type = "numeric(10,2)" },
          { name = "ts", type = "timestamp" },
        ]
    "#,
    )
    .unwrap();
    for (expr, source) in [("n::numeric", "t.n"), ("ts::timestamp", "ts")] {
        let sql = format!("SELECT DISTINCT {expr} AS m FROM t ORDER BY ");
        let lower = |key: &str| {
            parse_and_lower_sql(&format!("{sql}{key}"), schema.catalog(), schema.session())
        };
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
fn order_by_distinct_matches_resolved_aggregate_arguments() {
    let sql = "SELECT DISTINCT customer_id, COUNT(amount) AS n FROM orders GROUP BY customer_id";
    assert_eq!(lower_ok(&format!("{sql} ORDER BY COUNT(orders.amount)")), lower_ok(sql));
}

#[test]
fn ordered_limit_places_hidden_keys_before_projection_and_distinct_keys_after() {
    let hidden = lower_ok("SELECT amount FROM orders ORDER BY order_id DESC LIMIT 1");
    let distinct =
        lower_ok("SELECT DISTINCT amount AS a FROM orders ORDER BY orders.amount LIMIT 2");
    assert_eq!(hidden.output_schema.columns.len(), 1);
    assert_eq!(distinct.output_schema.columns.len(), 1);
    assert!(hidden.plan.to_string().contains("\n  Limit 1 [order_id DESC NULLS FIRST]"));
    assert!(distinct.plan.to_string().starts_with("Limit 2 [a ASC NULLS LAST]\n  Distinct"));
}

#[test]
fn ordered_limit_binds_positions_aggregates_aliased_expressions_and_null_ordering() {
    for (sql, expected) in [
        (
            "SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id ORDER BY 2 DESC, customer_id NULLS FIRST LIMIT 0",
            "Limit 0 [n DESC NULLS FIRST, customer_id ASC NULLS FIRST]",
        ),
        (
            "SELECT customer_id FROM orders GROUP BY customer_id ORDER BY SUM(amount) DESC NULLS LAST LIMIT 99",
            "Limit 99 [__agg_0 DESC NULLS LAST]",
        ),
        (
            "SELECT order_id AS amount FROM orders ORDER BY amount LIMIT 1",
            "Limit 1 [order_id ASC NULLS LAST]",
        ),
        ("SELECT active FROM customers ORDER BY 1 LIMIT 1", "Limit 1 [active ASC NULLS LAST]"),
    ] {
        let plan = lower_ok(sql).plan.to_string();
        assert!(plan.contains(expected), "{plan}");
    }
}

#[test]
fn ordered_limit_rejects_unsupported_counts_collations_and_inlined_choices() {
    for sql in [
        "SELECT order_id FROM orders ORDER BY order_id LIMIT -1",
        "SELECT order_id FROM orders ORDER BY order_id LIMIT 1.1",
        "SELECT order_id FROM orders ORDER BY order_id LIMIT 9223372036854775808",
        "SELECT order_id FROM orders ORDER BY order_id LIMIT 1 OFFSET 1",
        "SELECT order_id FROM orders ORDER BY note LIMIT 1",
        "WITH r AS NOT MATERIALIZED (SELECT order_id FROM orders ORDER BY order_id LIMIT 1) SELECT order_id FROM r",
    ] {
        assert_unsupported_with_span(sql);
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
        assert_unsupported_with_span(&sql);
        lower_ok(&sql.replace("NOT MATERIALIZED", "MATERIALIZED"));
    }
}

#[test]
fn count_distinct_resolves_qualified_sort_keys_without_conflating_plain_counts() {
    let sql = "SELECT DISTINCT COUNT(DISTINCT customer_id) AS n FROM orders";
    let lowered = lower_ok(sql);
    assert_eq!(schema_summary(&lowered.output_schema.columns), [("n", SqlType::Int, false)]);
    assert!(lowered.plan.to_string().contains("COUNT(DISTINCT customer_id)"));
    assert_eq!(lowered, lower_ok(&format!("{sql} ORDER BY COUNT(DISTINCT orders.customer_id)")));
    assert_unsupported_with_span(&format!("{sql} ORDER BY COUNT(customer_id)"));
    assert_eq!(
        lower_ok("SELECT COUNT(ALL amount) AS n FROM orders"),
        lower_ok("SELECT COUNT(amount) AS n FROM orders")
    );
    assert_missing_alias_with_span("SELECT COUNT(DISTINCT customer_id) FROM orders");
    let (err, _) = lower_ir_err("SELECT COUNT(DISTINCT missing) AS n FROM orders");
    assert!(matches!(err, IrError::UnknownColumn(_)));
}

#[test]
fn in_list_compares_columns_at_their_own_types_and_resolves_numeric_constants() {
    for (membership, expanded) in [
        ("note IN ('one', 'two')", "note = 'one' OR note = 'two'"),
        ("customer_id NOT IN (NULL, amount)", "NOT (customer_id = NULL OR customer_id = amount)"),
        ("amount IN (1.25, '2.5')", "amount = 1.25 OR amount = 2.5"),
        ("order_id IN (1)", "order_id = 1"),
        ("amount IN (-5, 0)", "amount = -5 OR amount = 0"),
        ("-5 NOT IN (amount, -1)", "NOT (-5 = amount OR -5 = -1)"),
    ] {
        let query = |expr: &str| lower_ok(&format!("SELECT {expr} AS test FROM orders"));
        assert_eq!(query(membership), query(expanded));
    }
    let sql = "SELECT o.order_id FROM orders o JOIN payments p ON ";
    assert_eq!(
        lower_ok(&format!("{sql}o.order_id IN (p.order_id, p.payment_id)")),
        lower_ok(&format!("{sql}o.order_id = p.order_id OR o.order_id = p.payment_id"))
    );
}

#[test]
fn in_list_rejects_invalid_columns_types_and_row_values() {
    let (err, _) = lower_ir_err("SELECT note FROM orders WHERE note IN ('a', absent)");
    assert!(matches!(err, IrError::UnknownColumn(_)));
    for expr in [
        "amount IN (1, note)",
        "order_id IN (1,'oops')",
        "(order_id, amount) IN ((1,2),(3,4))",
        "note IN (NULL, DATE '2024-01-01')",
    ] {
        lower_err(&format!("SELECT order_id FROM orders WHERE {expr}"));
    }
}

#[test]
fn in_list_has_bounded_expression_depth_for_long_lists() {
    let items = (0..4096).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    lower_ok(&format!("SELECT order_id FROM orders WHERE order_id IN ({items})"));
}

#[test]
fn text_order_requires_a_known_collation_when_row_membership_depends_on_it() {
    let toml = format!("{SAMPLE_SCHEMA_TOML}\n[session]\ntext_collation = \"builtin_c_utf8\"");
    let schema = parse_schema_toml(&toml).expect("text collation");
    let check = |sql| parse_and_lower_sql(sql, schema.catalog(), schema.session());
    for sql in [
        "SELECT note FROM orders WHERE note BETWEEN 'A' AND 'z'",
        "SELECT note FROM orders WHERE NULL <= note OR note > 'a'",
        "SELECT note AS n FROM orders ORDER BY n LIMIT 1",
        "SELECT DISTINCT note FROM orders ORDER BY 1 DESC LIMIT 1",
        "SELECT note, COUNT(*) AS n FROM orders GROUP BY note ORDER BY n, note LIMIT 2",
    ] {
        lower_err(sql);
        check(sql).unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    lower_ok("SELECT note FROM orders ORDER BY note");
    for sql in [
        "SELECT note FROM orders WHERE note < amount",
        "SELECT note FROM orders WHERE note < 'abc' COLLATE \"C\"",
        "SELECT note FROM orders ORDER BY note COLLATE \"C\" LIMIT 1",
    ] {
        assert!(check(sql).is_err(), "{sql}");
    }
}

#[test]
fn text_order_rejects_nul_input_and_identifies_a_missing_collation() {
    let sql = "SELECT note FROM orders WHERE note > 'é' AND note < 'é\0'";
    let err = lower_err(sql);
    assert!(err.to_string().contains("NUL"), "{err}");
    let span = err.span().unwrap();
    assert_eq!(span.offset, sql.find('\0').unwrap());
    assert_eq!(span.len, 1);
    for sql in [
        "SELECT note FROM orders WHERE note <= 'z'",
        "SELECT note FROM orders ORDER BY note LIMIT 1",
    ] {
        let err = lower_err(sql);
        assert!(err.to_string().contains("text_collation"), "{err}");
    }
}

#[test]
fn text_patterns_require_supported_literal_patterns_and_inputs() {
    let toml = format!("{SAMPLE_SCHEMA_TOML}\n[session]\ntext_collation = \"builtin_c_utf8\"");
    let schema = parse_schema_toml(&toml).unwrap();
    let check = |sql: &str| parse_and_lower_sql(sql, schema.catalog(), schema.session());
    for predicate in [
        "note LIKE '%é_'",
        "note NOT ILIKE '%b%c%'",
        "NULL ILIKE 'abc'",
        "note LIKE 'A\\_%'",
        "note LIKE 'x%' AND note NOT LIKE '%z'",
    ] {
        let sql = format!("SELECT note FROM orders WHERE {predicate}");
        lower_err(&sql);
        check(&sql).unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    for predicate in [
        "note LIKE note",
        "amount ILIKE '1%'",
        "missing LIKE 'x%'",
        "note ILIKE 'É%'",
        "note LIKE 'x\\'",
        "note LIKE 'x%' ESCAPE '!'",
        "note LIKE ANY (ARRAY['A','B'])",
    ] {
        let sql = format!("SELECT note FROM orders WHERE {predicate}");
        assert!(check(&sql).is_err(), "{sql}");
    }
}

#[test]
fn average_supports_all_grouping_and_ordering_but_rejects_unsupported_arguments() {
    let query = lower_ok(
        "SELECT customer_id, AVG(ALL amount) AS mean FROM orders GROUP BY customer_id ORDER BY AVG(amount) DESC LIMIT 2",
    );
    assert_eq!(
        schema_summary(&query.output_schema.columns),
        [("customer_id", SqlType::Int, true), ("mean", SqlType::Numeric, true),]
    );
    for arg in ["*", "amount + 1", "DISTINCT amount", "COUNT(*)"] {
        assert_unsupported_with_span(&format!("SELECT AVG({arg}) AS mean FROM orders"));
    }
    assert!(matches!(
        lower_ir_err("WITH m AS (SELECT AVG(amount) AS a FROM orders) SELECT AVG(a) AS v FROM m").0,
        IrError::UnknownAverageScale(_)
    ));
}

#[test]
fn average_uses_postgresql_numeric_sources_for_merged_join_columns() {
    let schema = parse_schema_toml(
        r#"
        [[tables]]
        name = "a"
        columns = [{ name = "v", type = "numeric(10,2)" }]
        [[tables]]
        name = "b"
        columns = [{ name = "v", type = "numeric" }]
        [[tables]]
        name = "c"
        columns = [{ name = "v", type = "numeric(30,24)" }]
        "#,
    )
    .unwrap();
    let lower = |sql: &str| parse_and_lower_sql(sql, schema.catalog(), schema.session());
    for query in [
        "SELECT AVG(v) AS m FROM a JOIN b USING (v)",
        "SELECT AVG(j.v) AS m FROM a JOIN b USING (v) AS j",
        "SELECT AVG(v) AS m FROM a JOIN b USING (v) JOIN c USING (v)",
        "WITH x AS (SELECT * FROM a JOIN b USING (v)) SELECT AVG(v) AS m FROM x",
        "WITH x AS (SELECT v AS n FROM a JOIN b USING (v)) SELECT AVG(n) AS m FROM x",
    ] {
        assert!(
            matches!(
                lower(query),
                Err(FrontendError::Ir { source: IrError::UnknownAverageScale(_), .. })
            ),
            "{query}"
        );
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
            lower(&format!("{prefix} SELECT AVG({col}) AS m FROM {join}")).unwrap().plan
        };
        assert_eq!(plan("v"), plan(source), "{prefix} {join}");
    }
    assert!(lower("SELECT AVG(a.v) AS m FROM a JOIN b USING (v)").is_ok());
}

#[test]
fn extrema_require_known_order_and_keep_a_known_numeric_scale() {
    let toml = r#"
        [[tables]]
        name = "t"
        columns = [
            {name="category", type="text"},
            {name="price", type="numeric(12,4)"},
            {name="active", type="bool"},
            {name="unknown", type="opaque"},
        ]
    "#;
    let schema = parse_schema_toml(toml).unwrap();
    let lower = |sql: &str| parse_and_lower_sql(sql, schema.catalog(), schema.session());
    let ordered =
        parse_schema_toml(&format!("{toml}\n[session]\ntext_collation = \"builtin_c_utf8\""))
            .unwrap();
    for op in ["MIN", "MAX"] {
        for sql in [
            format!("SELECT {op}(category) AS x FROM t"),
            format!("SELECT active FROM t GROUP BY active ORDER BY {op}(category) LIMIT 1"),
        ] {
            assert!(lower(&sql).unwrap_err().to_string().contains("text_collation"));
            parse_and_lower_sql(&sql, ordered.catalog(), ordered.session()).unwrap();
        }
        for invalid in ["*", "price + 1", "COUNT(*)", "active", "unknown", "missing", "t.*"] {
            let query = format!("SELECT {op}({invalid}) AS x FROM t");
            assert!(lower(&query).is_err(), "{query}");
        }
        let query = format!(
            "WITH p AS (SELECT {op}((price)) AS x FROM t GROUP BY category)
             SELECT AVG(x) AS avg_price FROM p"
        );
        lower(&query).unwrap();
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
            assert_unsupported_with_span(&sql);
            assert_unsupported_with_span(&format!("{sql} LIMIT 1"));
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
fn extrema_merged_numeric_columns_match_postgresql_relabels_before_simplification() {
    let schema = parse_schema_toml(
        r#"
        [[tables]]
        name = "a"
        columns = [{name="k",type="int"}, {name="v",type="numeric(10,2)"}]
        [[tables]]
        name = "b"
        columns = [{name="v",type="numeric(12,4)"}]
    "#,
    )
    .unwrap();
    let check = |select: &str, tail: &str| {
        parse_and_lower_sql(
            &format!("SELECT {select} FROM a JOIN b USING (v) AS j {tail}"),
            schema.catalog(),
            schema.session(),
        )
    };
    for (select, tail) in [
        ("DISTINCT MIN(v) AS m", "GROUP BY k ORDER BY MIN(a.v)"),
        ("DISTINCT MAX(a.v) AS m", "GROUP BY k ORDER BY MAX(j.v) LIMIT 1"),
        ("DISTINCT v AS m", "ORDER BY a.v"),
        ("DISTINCT a.v AS m", "ORDER BY v"),
        ("MIN(k) AS m, a.v", "GROUP BY v"),
        ("MIN(k) AS m", "GROUP BY j.v ORDER BY a.v"),
    ] {
        assert!(check(select, tail).is_err(), "{select} {tail}");
    }
    for (select, tail) in [
        ("DISTINCT MIN(j.v) AS m", "GROUP BY k ORDER BY MIN(v)"),
        ("DISTINCT MAX(a.v) AS m", "GROUP BY k ORDER BY MAX(a.v)"),
        ("DISTINCT v AS m", "ORDER BY j.v"),
        ("MIN(k) AS m, v", "GROUP BY a.v"),
        ("MIN(k) AS m, j.v", "GROUP BY v"),
    ] {
        check(select, tail).unwrap();
    }
}

#[test]
fn extrema_do_not_capture_session_role_as_a_bare_column() {
    let schema = parse_schema_toml(
        r#"
        [session]
        text_collation = "builtin_c_utf8"
        [[tables]]
        name = "t"
        columns = [{name="current_role",type="text"},{name="end",type="int"}]
    "#,
    )
    .unwrap();
    for name in ["current_role", "end"] {
        for template in
            ["SELECT @ AS v FROM t", "SELECT MIN(@) AS v FROM t", "SELECT MAX(@) AS v FROM t"]
        {
            let check = |arg: &str| {
                parse_and_lower_sql(&template.replace('@', arg), schema.catalog(), schema.session())
            };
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
        assert_unsupported_with_span(&select("NOT NULL"));
        assert_unsupported_with_span(&select("NOT /* testing */ NULL"));
        lower_ok(&select("IS /* testing */ NOT NULL"));
        lower_ok(&select("NOTNULL"));
    }
    lower_ok("SELECT NOT NULL AS unknown_value FROM orders");
    lower_ok("SELECT 'x NOT NULL' AS literal FROM orders");
}
