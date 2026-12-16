use sqlws_ir::{IrError, SqlType, TypeContext};

use crate::common::{
    ColumnSummary, assert_unsupported, assert_where_predicates, ir_source, lower_err, lower_ok,
    schema_summary, span_text,
};

const ACCOUNTS: &str = r#"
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

const LITERAL_COMPARISON: &str = "comparing an opaque column with a string literal (literal \
     parsing and equivalence depend on the unmodelled PostgreSQL type)";

#[test]
fn uuid_spellings_postgres_reads_as_one_value_are_rejected_instead_of_kept_distinct() {
    let sql = "SELECT v FROM accounts WHERE id = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11' \
               AND id = 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'";
    assert_unsupported(
        sql,
        &lower_err(ACCOUNTS, sql),
        LITERAL_COMPARISON,
        "'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'",
    );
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
        assert_unsupported(sql, &lower_err(ACCOUNTS, sql), LITERAL_COMPARISON, literal);
    }
}

#[test]
fn opaque_columns_compare_with_each_other_and_with_null() {
    assert_where_predicates(
        ACCOUNTS,
        "SELECT v FROM accounts",
        &[
            ("id = other_id", "id = other_id"),
            ("other_id <> id", "other_id != id"),
            ("id IS NULL", "id IS NULL"),
            ("other_id IS NOT NULL", "other_id IS NOT NULL"),
            ("id = NULL", "id = NULL"),
            ("NULL <> other_id", "NULL != other_id"),
            (
                "NOT (id = other_id) OR other_id IS NULL",
                "(NOT (id = other_id)) OR (other_id IS NULL)",
            ),
            ("label = 'abc' AND id = other_id", "(label = 'abc') AND (id = other_id)"),
        ],
    );
}

#[test]
fn opaque_columns_join_group_deduplicate_and_count() {
    use SqlType::{Int, Opaque};
    let cases: [(&str, &[ColumnSummary]); 4] = [
        (
            "SELECT a.id, s.account_id, s.session_id FROM accounts a \
             LEFT JOIN sessions s ON a.id = s.account_id",
            &[("id", Opaque, false), ("account_id", Opaque, true), ("session_id", Int, true)],
        ),
        (
            "SELECT a.id FROM accounts a JOIN accounts b ON a.id <> b.id AND a.v = b.v",
            &[("id", Opaque, false)],
        ),
        (
            "SELECT account_id, COUNT(account_id) AS n, COUNT(*) AS total FROM sessions \
             GROUP BY account_id",
            &[("account_id", Opaque, true), ("n", Int, false), ("total", Int, false)],
        ),
        ("SELECT DISTINCT other_id FROM accounts", &[("other_id", Opaque, true)]),
    ];
    for (sql, expected) in cases {
        let lowered = lower_ok(ACCOUNTS, sql);
        assert_eq!(schema_summary(&lowered.output_schema.columns), expected, "`{sql}`");
    }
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
        assert_eq!(ir_source(&lower_err(ACCOUNTS, sql)), &expected, "`{sql}`");
    }
}

#[test]
fn casts_from_opaque_columns_and_to_unmodelled_types_are_rejected() {
    let cases = [
        ("SELECT v FROM accounts WHERE id::text = label", "cast of column `id` to TEXT", "id"),
        ("SELECT id::int AS n FROM accounts", "cast of column `id` to INT", "id"),
        (
            "SELECT CAST(other_id AS numeric) AS n FROM accounts",
            "cast of column `other_id` to NUMERIC",
            "other_id",
        ),
        ("SELECT v FROM accounts WHERE id = NULL::opaque", "cast to opaque", "NULL"),
        ("SELECT v FROM accounts WHERE id = 'abc'::uuid", "cast to UUID", "'abc'"),
    ];
    for (sql, message, spanned) in cases {
        assert_unsupported(sql, &lower_err(ACCOUNTS, sql), message, spanned);
    }
}

#[test]
fn count_distinct_requires_known_equality_even_when_used_only_for_sorting() {
    for sql in [
        "SELECT COUNT(DISTINCT id) AS n FROM accounts",
        "SELECT COUNT(*) AS n FROM accounts ORDER BY COUNT(DISTINCT id)",
        "WITH a AS (SELECT id FROM accounts) SELECT COUNT(DISTINCT id) AS n FROM a",
    ] {
        let err = lower_err(ACCOUNTS, sql);
        assert!(err.to_string().contains("COUNT(DISTINCT"), "{err}");
        assert!(!span_text(sql, &err).is_empty());
    }
    lower_ok(ACCOUNTS, "SELECT COUNT(ALL id) AS n FROM accounts");
}

#[test]
fn in_list_requires_known_equality_for_all_columns() {
    for expr in ["id IN (id)", "id NOT IN (NULL)", "NULL IN (NULL, other_id)"] {
        let sql = format!("SELECT v FROM accounts WHERE {expr}");
        let err = lower_err(ACCOUNTS, &sql);
        assert!(err.to_string().contains("opaque"), "{err}");
        assert!(!span_text(&sql, &err).is_empty());
    }
}

#[test]
fn text_patterns_reject_opaque_operands() {
    let sql = "SELECT v FROM accounts WHERE id LIKE 'a%'";
    let collated = format!("{ACCOUNTS}\n[session]\ntext_collation = \"builtin_c_utf8\"");
    let err = lower_err(&collated, sql);
    assert!(err.to_string().contains("OPAQUE"), "{err}");
    assert!(!span_text(sql, &err).is_empty());
}
