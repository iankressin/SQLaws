#![cfg(test)]

use sqlws_frontend::{FrontendError, LoweredQuery, parse_and_lower_sql, parse_schema_toml};
use sqlws_ir::{IrError, OutputColumn, RelationalExpression, SqlType, TypeContext};

const SCHEMA_TOML: &str = r#"
[[tables]]
name = "accounts"
columns = [
  { name = "id", type = "opaque", nullable = false },
  { name = "other_id", type = "opaque" },
  { name = "label", type = "text" },
  { name = "v", type = "int" },
]

[[tables]]
name = "sessions"
columns = [
  { name = "session_id", type = "int", nullable = false },
  { name = "account_id", type = "opaque" },
]

[[axioms]]
kind = "unique"
table = "accounts"
columns = ["id"]

[[axioms]]
kind = "foreign_key"
child_table = "sessions"
child_column = "account_id"
parent_table = "accounts"
parent_column = "id"
"#;

const LITERAL_COMPARISON: &str = "unsupported SQL construct: comparing an opaque column with a \
     string literal (literal parsing and equivalence depend on the unmodelled PostgreSQL type)";

fn lower(sql: &str) -> Result<LoweredQuery, FrontendError> {
    let schema = parse_schema_toml(SCHEMA_TOML).expect("schema should parse");
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
}

fn lower_ok(sql: &str) -> LoweredQuery {
    lower(sql).unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

fn lower_err(sql: &str) -> FrontendError {
    lower(sql).expect_err("query should fail lowering")
}

fn span_text<'s>(sql: &'s str, err: &FrontendError) -> &'s str {
    let span = err.span().unwrap_or_else(|| panic!("expected a span on {err:?}"));
    &sql[span.offset..span.offset + span.len]
}

fn schema_summary(columns: &[OutputColumn]) -> Vec<(&str, SqlType, bool)> {
    columns.iter().map(|col| (col.name.as_str(), col.ty, col.nullable)).collect()
}

fn filter_predicate(plan: &RelationalExpression) -> String {
    match plan {
        RelationalExpression::Filter { predicate, .. } => predicate.to_string(),
        RelationalExpression::Project { input, .. }
        | RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Aggregate { input, .. }
        | RelationalExpression::Rename { input, .. } => filter_predicate(input),
        RelationalExpression::Scan { .. } | RelationalExpression::Join { .. } => {
            panic!("expected a Filter in {plan}")
        }
    }
}

fn assert_unsupported(sql: &str, message: &str, spanned: &str) {
    let err = lower_err(sql);
    assert!(matches!(err, FrontendError::UnsupportedConstruct { .. }), "`{sql}`: {err:?}");
    assert_eq!(err.to_string(), message, "`{sql}`");
    assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
}

#[test]
fn uuid_spellings_postgres_reads_as_one_value_are_rejected_instead_of_kept_distinct() {
    let sql = "SELECT v FROM accounts WHERE id = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11' \
               AND id = 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'";
    assert_unsupported(sql, LITERAL_COMPARISON, "'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'");
}

#[test]
fn string_literals_compared_with_opaque_operands_are_rejected_on_either_side() {
    let cases = [
        ("SELECT v FROM accounts WHERE 'abc' = id", "'abc'"),
        ("SELECT v FROM accounts WHERE id <> 'abc'", "'abc'"),
        ("SELECT v FROM accounts WHERE 'abc' != other_id", "'abc'"),
        ("SELECT v FROM accounts WHERE other_id = ('abc')", "'abc'"),
        ("SELECT v FROM accounts WHERE id = ''", "''"),
        ("SELECT v FROM accounts WHERE id < 'abc'", "'abc'"),
        ("SELECT v FROM accounts WHERE id BETWEEN 'a' AND 'b'", "'a'"),
        ("SELECT v FROM accounts WHERE id NOT BETWEEN other_id AND 'b'", "'b'"),
        ("SELECT v FROM accounts WHERE 'a' BETWEEN id AND other_id", "'a'"),
        ("SELECT v FROM accounts WHERE v = 1 OR NOT (id = 'abc')", "'abc'"),
        ("SELECT id = 'abc' AS same FROM accounts", "'abc'"),
        (
            "SELECT s.session_id FROM sessions s LEFT JOIN accounts a \
             ON a.id = s.account_id AND s.account_id = 'abc'",
            "'abc'",
        ),
        ("WITH c AS (SELECT id FROM accounts) SELECT id FROM c WHERE id = 'abc'", "'abc'"),
    ];
    for (sql, literal) in cases {
        assert_unsupported(sql, LITERAL_COMPARISON, literal);
    }
}

#[test]
fn opaque_columns_compare_with_each_other_and_with_null() {
    let cases = [
        ("id = other_id", "id = other_id"),
        ("other_id <> id", "other_id != id"),
        ("id IS NULL", "id IS NULL"),
        ("other_id IS NOT NULL", "other_id IS NOT NULL"),
        ("id = NULL", "id = NULL"),
        ("NULL <> other_id", "NULL != other_id"),
        ("NOT (id = other_id) OR other_id IS NULL", "(NOT (id = other_id)) OR (other_id IS NULL)"),
        ("label = 'abc' AND id = other_id", "(label = 'abc') AND (id = other_id)"),
    ];
    for (condition, expected) in cases {
        let lowered = lower_ok(&format!("SELECT v FROM accounts WHERE {condition}"));
        assert_eq!(filter_predicate(&lowered.plan), expected, "`{condition}`");
    }
}

#[test]
fn opaque_columns_join_group_deduplicate_and_count() {
    let left_join = lower_ok(
        "SELECT a.id, s.account_id, s.session_id FROM accounts a \
         LEFT JOIN sessions s ON a.id = s.account_id",
    );
    assert_eq!(
        schema_summary(&left_join.output_schema.columns),
        vec![
            ("id", SqlType::Opaque, false),
            ("account_id", SqlType::Opaque, true),
            ("session_id", SqlType::Int, true),
        ]
    );
    let self_join =
        lower_ok("SELECT a.id FROM accounts a JOIN accounts b ON a.id <> b.id AND a.v = b.v");
    assert_eq!(
        schema_summary(&self_join.output_schema.columns),
        vec![("id", SqlType::Opaque, false)]
    );
    let grouped = lower_ok(
        "SELECT account_id, COUNT(account_id) AS n, COUNT(*) AS total FROM sessions \
         GROUP BY account_id",
    );
    assert_eq!(
        schema_summary(&grouped.output_schema.columns),
        vec![
            ("account_id", SqlType::Opaque, true),
            ("n", SqlType::Int, false),
            ("total", SqlType::Int, false),
        ]
    );
    let distinct = lower_ok("SELECT DISTINCT other_id FROM accounts");
    assert_eq!(
        schema_summary(&distinct.output_schema.columns),
        vec![("other_id", SqlType::Opaque, true)]
    );
}

#[test]
fn opaque_operands_reject_ordering_arithmetic_sum_and_other_types() {
    let mismatch = |expected, actual, context| IrError::TypeMismatch { expected, actual, context };
    let opaque_as_int = |context| mismatch(SqlType::Int, SqlType::Opaque, context);
    let cases = [
        (
            "SELECT v FROM accounts WHERE id < other_id",
            opaque_as_int(TypeContext::OrderingComparison),
        ),
        ("SELECT v FROM accounts WHERE id >= v", opaque_as_int(TypeContext::OrderingComparison)),
        ("SELECT id + 1 AS next FROM accounts", opaque_as_int(TypeContext::ArithmeticOperand)),
        ("SELECT id + 'a' AS next FROM accounts", opaque_as_int(TypeContext::ArithmeticOperand)),
        ("SELECT -id AS neg FROM accounts", opaque_as_int(TypeContext::UnaryNegationOperand)),
        ("SELECT SUM(other_id) AS total FROM accounts", opaque_as_int(TypeContext::SumArgument)),
        (
            "SELECT v FROM accounts WHERE id = label",
            mismatch(SqlType::Opaque, SqlType::Text, TypeContext::EqualityComparison),
        ),
        (
            "SELECT v FROM accounts WHERE label <> id",
            mismatch(SqlType::Text, SqlType::Opaque, TypeContext::EqualityComparison),
        ),
        (
            "SELECT v FROM accounts WHERE id = NULL::text",
            mismatch(SqlType::Opaque, SqlType::Text, TypeContext::EqualityComparison),
        ),
        (
            "SELECT v FROM accounts WHERE id = 1",
            mismatch(SqlType::Opaque, SqlType::Int, TypeContext::EqualityComparison),
        ),
        (
            "SELECT v FROM accounts WHERE id = 1.5",
            mismatch(SqlType::Opaque, SqlType::Numeric, TypeContext::EqualityComparison),
        ),
        (
            "SELECT v FROM accounts WHERE NOT id",
            mismatch(SqlType::Bool, SqlType::Opaque, TypeContext::NotOperand),
        ),
        ("SELECT v FROM accounts WHERE id", IrError::PredicateNotBool { actual: SqlType::Opaque }),
    ];
    for (sql, expected) in cases {
        let err = lower_err(sql);
        let FrontendError::Ir { source, .. } = &err else {
            panic!("expected an IR error for `{sql}`, got {err:?}");
        };
        assert_eq!(source, &expected, "`{sql}`");
    }
}

#[test]
fn casts_from_opaque_columns_and_to_unmodelled_types_are_rejected() {
    let cases = [
        (
            "SELECT v FROM accounts WHERE id::text = label",
            "unsupported SQL construct: cast of column `id` to TEXT",
            "id",
        ),
        (
            "SELECT id::int AS n FROM accounts",
            "unsupported SQL construct: cast of column `id` to INT",
            "id",
        ),
        (
            "SELECT CAST(other_id AS numeric) AS n FROM accounts",
            "unsupported SQL construct: cast of column `other_id` to NUMERIC",
            "other_id",
        ),
        (
            "SELECT v FROM accounts WHERE id = NULL::opaque",
            "unsupported SQL construct: cast to opaque",
            "NULL",
        ),
        (
            "SELECT v FROM accounts WHERE id = 'abc'::uuid",
            "unsupported SQL construct: cast to UUID",
            "'abc'",
        ),
    ];
    for (sql, message, spanned) in cases {
        assert_unsupported(sql, message, spanned);
    }
}

#[test]
fn count_distinct_requires_known_equality_even_when_used_only_for_sorting() {
    for sql in [
        "SELECT COUNT(DISTINCT id) AS n FROM accounts",
        "SELECT COUNT(*) AS n FROM accounts ORDER BY COUNT(DISTINCT id)",
        "WITH a AS (SELECT id FROM accounts) SELECT COUNT(DISTINCT id) AS n FROM a",
    ] {
        let err = lower_err(sql);
        assert!(err.to_string().contains("COUNT(DISTINCT"), "{err}");
        assert!(!span_text(sql, &err).is_empty());
    }
    lower_ok("SELECT COUNT(ALL id) AS n FROM accounts");
}

#[test]
fn in_list_requires_known_equality_for_all_columns() {
    for expr in ["id IN (id)", "id NOT IN (NULL)", "NULL IN (NULL, other_id)"] {
        let sql = format!("SELECT v FROM accounts WHERE {expr}");
        let err = lower_err(&sql);
        assert!(err.to_string().contains("opaque"), "{err}");
        assert!(!span_text(&sql, &err).is_empty());
    }
}

#[test]
fn text_patterns_reject_opaque_operands() {
    let sql = "SELECT v FROM accounts WHERE id LIKE 'a%'";
    let schema = parse_schema_toml(&format!(
        "{SCHEMA_TOML}\n[session]\ntext_collation = \"builtin_c_utf8\""
    ))
    .unwrap();
    let err = parse_and_lower_sql(sql, schema.catalog(), schema.session()).unwrap_err();
    assert!(err.to_string().contains("OPAQUE"), "{err}");
    assert!(!span_text(sql, &err).is_empty());
}
