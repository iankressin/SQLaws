use sqlws_ir::{IrError, SqlType, TypeContext};

use crate::common::{
    assert_unsupported, assert_where_predicates, columns, ir_source, lower_err, lower_ok, rows,
    span_text,
};

const ACCOUNTS: &str = r#"
accounts(id opaque not null, other_id opaque, label text, v int)
sessions(session_id int not null, account_id opaque)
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

fn assert_rejected_mentioning(schema: &str, sql: &str, needle: &str) {
    let err = lower_err(schema, sql);
    assert!(err.to_string().contains(needle), "{err}");
    assert!(!span_text(sql, &err).is_empty());
}

const OPAQUE_LITERAL_COMPARISONS: &str = "
SELECT v FROM accounts WHERE id = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11' AND id = 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11' | 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'
SELECT v FROM accounts WHERE 'abc' = id | 'abc'
SELECT v FROM accounts WHERE id <> 'abc' | 'abc'
SELECT v FROM accounts WHERE 'abc' != other_id | 'abc'
SELECT v FROM accounts WHERE other_id = ('abc') | 'abc'
SELECT v FROM accounts WHERE id = '' | ''
SELECT v FROM accounts WHERE id < 'abc' | 'abc'
SELECT v FROM accounts WHERE id BETWEEN 'a' AND 'b' | 'a'
SELECT v FROM accounts WHERE id NOT BETWEEN other_id AND 'b' | 'b'
SELECT v FROM accounts WHERE 'a' BETWEEN id AND other_id | 'a'
SELECT v FROM accounts WHERE v = 1 OR NOT (id = 'abc') | 'abc'
SELECT id = 'abc' AS same FROM accounts | 'abc'
SELECT s.session_id FROM sessions s LEFT JOIN accounts a ON a.id = s.account_id AND s.account_id = 'abc' | 'abc'
WITH c AS (SELECT id FROM accounts) SELECT id FROM c WHERE id = 'abc' | 'abc'
";

#[test]
fn string_literals_and_uuid_spellings_compared_with_opaque_operands_are_rejected_on_either_side() {
    for [sql, literal] in rows(OPAQUE_LITERAL_COMPARISONS) {
        assert_unsupported(sql, &lower_err(ACCOUNTS, sql), LITERAL_COMPARISON, literal);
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
    assert_where_predicates(ACCOUNTS, "SELECT v FROM accounts", &cases);
}

const OPAQUE_OUTPUT_COLUMNS: &str = "
SELECT a.id, s.account_id, s.session_id FROM accounts a LEFT JOIN sessions s ON a.id = s.account_id | id opaque not null, account_id opaque, session_id int
SELECT a.id FROM accounts a JOIN accounts b ON a.id <> b.id AND a.v = b.v | id opaque not null
SELECT account_id, COUNT(account_id) AS n, COUNT(*) AS total FROM sessions GROUP BY account_id | account_id opaque, n int not null, total int not null
SELECT DISTINCT other_id FROM accounts | other_id opaque
";

#[test]
fn opaque_columns_join_group_deduplicate_and_count() {
    for [sql, expected] in rows(OPAQUE_OUTPUT_COLUMNS) {
        assert_eq!(columns(&lower_ok(ACCOUNTS, sql).output_schema.columns), expected, "`{sql}`");
    }
}

#[test]
fn opaque_operands_reject_ordering_arithmetic_sum_and_other_types() {
    use SqlType::{Bool, Int, Numeric, Opaque, Text};
    use TypeContext::{ArithmeticOperand, EqualityComparison, OrderingComparison};
    let mismatch = |expected, actual, context| IrError::TypeMismatch { expected, actual, context };
    let opaque_as_int = |context| mismatch(Int, Opaque, context);
    let opaque_equals = |actual| mismatch(Opaque, actual, EqualityComparison);
    let cases = [
        ("SELECT v FROM accounts WHERE id < other_id", opaque_as_int(OrderingComparison)),
        ("SELECT v FROM accounts WHERE id >= v", opaque_as_int(OrderingComparison)),
        ("SELECT id + 1 AS next FROM accounts", opaque_as_int(ArithmeticOperand)),
        ("SELECT id + 'a' AS next FROM accounts", opaque_as_int(ArithmeticOperand)),
        ("SELECT -id AS neg FROM accounts", opaque_as_int(TypeContext::UnaryNegationOperand)),
        ("SELECT v FROM accounts WHERE id = label", opaque_equals(Text)),
        ("SELECT v FROM accounts WHERE label <> id", mismatch(Text, Opaque, EqualityComparison)),
        ("SELECT v FROM accounts WHERE id = NULL::text", opaque_equals(Text)),
        ("SELECT v FROM accounts WHERE id = 1", opaque_equals(Int)),
        ("SELECT v FROM accounts WHERE id = 1.5", opaque_equals(Numeric)),
        ("SELECT v FROM accounts WHERE NOT id", mismatch(Bool, Opaque, TypeContext::NotOperand)),
        ("SELECT v FROM accounts WHERE id", IrError::PredicateNotBool { actual: Opaque }),
    ];
    for (sql, expected) in cases {
        assert_eq!(ir_source(&lower_err(ACCOUNTS, sql)), &expected, "`{sql}`");
    }
    let error = lower_err(ACCOUNTS, "SELECT SUM(other_id) AS total FROM accounts");
    let sum = ir_source(&error);
    assert!(matches!(sum, IrError::UnsupportedAggregateArgument { .. }), "{sum:?}");
    assert_eq!(sum.to_string(), "type mismatch in SUM argument: expected INT, found OPAQUE");
}

const UNSUPPORTED_CASTS: &str = "
SELECT v FROM accounts WHERE id::text = label | cast of column `id` to TEXT | id
SELECT id::int AS n FROM accounts | cast of column `id` to INT | id
SELECT CAST(other_id AS numeric) AS n FROM accounts | cast of column `other_id` to NUMERIC | other_id
SELECT v FROM accounts WHERE id = NULL::opaque | cast to opaque | NULL
SELECT v FROM accounts WHERE id = 'abc'::uuid | cast to UUID | 'abc'
";

#[test]
fn casts_from_opaque_columns_and_to_unmodelled_types_are_rejected() {
    for [sql, construct, spanned] in rows(UNSUPPORTED_CASTS) {
        assert_unsupported(sql, &lower_err(ACCOUNTS, sql), construct, spanned);
    }
}

#[test]
fn count_distinct_requires_known_equality_even_when_used_only_for_sorting() {
    for sql in [
        "SELECT COUNT(DISTINCT id) AS n FROM accounts",
        "SELECT COUNT(*) AS n FROM accounts ORDER BY COUNT(DISTINCT id)",
        "WITH a AS (SELECT id FROM accounts) SELECT COUNT(DISTINCT id) AS n FROM a",
    ] {
        assert_rejected_mentioning(ACCOUNTS, sql, "COUNT(DISTINCT");
    }
    lower_ok(ACCOUNTS, "SELECT COUNT(ALL id) AS n FROM accounts");
}

#[test]
fn in_list_requires_known_equality_for_all_columns() {
    for expr in ["id IN (id)", "id NOT IN (NULL)", "NULL IN (NULL, other_id)"] {
        let sql = format!("SELECT v FROM accounts WHERE {expr}");
        assert_rejected_mentioning(ACCOUNTS, &sql, "opaque");
    }
}

#[test]
fn text_patterns_reject_opaque_operands() {
    let collated = format!("{ACCOUNTS}\n[session]\ntext_collation = \"builtin_c_utf8\"");
    assert_rejected_mentioning(&collated, "SELECT v FROM accounts WHERE id LIKE 'a%'", "OPAQUE");
}
