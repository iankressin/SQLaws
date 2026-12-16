use std::fmt::{Display, Write as _};

use sqlws_frontend::{
    FrontendError, PreparedQuery, QueryDirectives, SchemaSpec, TextSpan, directive_laws,
    parse_sql_directives, prepare_query,
};
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, LawName, RelationName, SchemaName, SqlType, TableName,
    TableQualifier, TypeContext, VerificationBound,
};
use sqlws_laws::{Call, FilterRefusal, Form, LawError, Value};

use crate::common::{ir_source, parse_schema, span_slice, span_text};

const CATALOG: &str = r#"
[[tables]]
name = "orders"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "amount", type = "int", nullable = false },
]

[[tables]]
name = "transactions"
columns = [
  { name = "hash", type = "text", nullable = false },
  { name = "block_hash", type = "text" },
  { name = "status", type = "int" },
]

[[tables]]
name = "listed_tokens"
columns = [
  { name = "symbol", type = "text", nullable = false },
  { name = "active", type = "int" },
]

[[tables]]
name = "candles"
columns = [
  { name = "token", type = "text" },
  { name = "interval", type = "int" },
  { name = "open_time", type = "int" },
  { name = "close_time", type = "numeric" },
  { name = "open_date", type = "date" },
  { name = "close_at", type = "timestamp" },
]
"#;

trait CallOptions {
    fn by(self, pairs: &[(&str, &str)]) -> Self;
    fn filtered(self, flag: bool) -> Self;
}

impl CallOptions for Call {
    fn by(self, pairs: &[(&str, &str)]) -> Self {
        self.with("by", Value::pairs(pairs))
    }

    fn filtered(self, flag: bool) -> Self {
        self.with("filtered", Value::Flag(flag))
    }
}

fn law_call(law: &str) -> Call {
    Call::new(LawName::new(law))
}

fn unique(columns: &[&str], nulls_distinct: Option<bool>) -> Call {
    let call = law_call("unique").with("columns", Value::columns(columns));
    match nulls_distinct {
        Some(flag) => call.with("nulls_distinct", Value::Flag(flag)),
        None => call,
    }
}

fn not_null(column: &str) -> Call {
    law_call("not_null").with("column", Value::column(column))
}

fn preserves_sum(schema: Option<&str>, table: &str, column: &str, output: &str) -> Call {
    let call = law_call("preserves_sum")
        .with("input_table", Value::table(table))
        .with("input_column", Value::column(column))
        .with("output_column", Value::column(output));
    match schema {
        Some(schema) => call.with("input_schema", Value::schema(schema)),
        None => call,
    }
}

fn counting(law: &str, table: &str, output: Option<&str>) -> Call {
    let call = law_call(law).with("input_table", Value::table(table));
    match output {
        Some(output) => call.with("output_column", Value::column(output)),
        None => call,
    }
}

fn no_overlap(by: Option<&[&str]>) -> Call {
    let call = law_call("no_overlap")
        .with("start", Value::column("open_time"))
        .with("end", Value::column("close_time"));
    match by {
        Some(by) => call.with("by", Value::columns(by)),
        None => call,
    }
}

fn header(laws: impl IntoIterator<Item = impl Display>, body: &str) -> String {
    let mut sql = String::new();
    for law in laws {
        writeln!(sql, "-- @law {law}").expect("writing to a String succeeds");
    }
    sql + body + "\n"
}

fn parsed(sql: &str) -> QueryDirectives {
    parse_sql_directives(sql).unwrap_or_else(|err| panic!("`{sql}` should parse, got {err:?}"))
}

fn calls(sql: &str) -> Vec<Call> {
    parsed(sql).laws.into_iter().map(|law| law.call).collect()
}

fn assert_header(sql: &str, bound: Option<(usize, &str)>, laws: &[(&str, Call)]) {
    let directives = parsed(sql);
    let actual =
        directives.bound_override.map(|(bound, span)| (bound.get(), span_slice(sql, span)));
    assert_eq!(actual, bound, "`{sql}`");
    let actual: Vec<(String, &Call)> = directives
        .laws
        .iter()
        .map(|law| (span_slice(sql, law.span).to_owned(), &law.call))
        .collect();
    let expected: Vec<(String, &Call)> =
        laws.iter().map(|(law, call)| (format!("@law {law}"), call)).collect();
    assert_eq!(actual, expected, "`{sql}`");
}

fn assert_refused(sql: &str, spanned: &str, expected: impl FnOnce(TextSpan) -> FrontendError) {
    let err =
        parse_sql_directives(sql).err().unwrap_or_else(|| panic!("`{sql}` should be refused"));
    let span = err.span().unwrap_or_else(|| panic!("expected a span on {err:?}"));
    assert_eq!(span_slice(sql, span), spanned, "`{sql}`");
    assert_eq!(err, expected(span), "`{sql}`");
}

fn invalid_syntax(message: &str, span: TextSpan) -> FrontendError {
    FrontendError::InvalidDirectiveSyntax { message: message.to_owned(), span }
}

fn catalog() -> SchemaSpec {
    parse_schema(CATALOG)
}

fn prepare(schema: &SchemaSpec, sql: &str) -> PreparedQuery {
    prepare_query(sql, schema, None)
        .unwrap_or_else(|err| panic!("`{sql}` should prepare, got {err:?}"))
}

fn labels(prepared: &PreparedQuery) -> Vec<(&str, &str)> {
    let laws = &prepared.spec.laws;
    assert!(laws.iter().all(|claim| claim.label.on.is_none()), "{laws:?}");
    laws.iter().map(|claim| (claim.label.law.as_str(), claim.label.text.as_str())).collect()
}

fn refused_law(law: &str, select: &str) -> FrontendError {
    let sql = format!("-- @law {law}\n{select}\n");
    let err = prepare_query(&sql, &catalog(), None)
        .err()
        .unwrap_or_else(|| panic!("`{sql}` should be refused"));
    assert_eq!(span_text(&sql, &err), format!("@law {law}"), "`{sql}`");
    err
}

fn law_source(err: &FrontendError) -> &LawError {
    let FrontendError::Law { source, .. } = err else {
        panic!("expected a law error, got {err:?}");
    };
    source
}

#[test]
fn unique_not_null_and_preserves_count_directives_parse_after_a_bound() {
    let count = |output| counting("preserves_count", "transactions", output);
    let laws = [
        ("unique(id)", unique(&["id"], None)),
        ("unique(id, amount, nulls_distinct = true)", unique(&["id", "amount"], Some(true))),
        ("unique(id, nulls_distinct = false)", unique(&["id"], Some(false))),
        ("not_null(id)", not_null("id")),
        ("unique(ORDER_ID, \"Order\"\"ID\")", unique(&["order_id", "Order\"ID"], None)),
        ("not_null(CUSTOMER_Name)", not_null("customer_name")),
        ("unique(nulls_distinct)", unique(&["nulls_distinct"], None)),
        (
            "unique(\"nulls_distinct\", nulls_distinct = true)",
            unique(&["nulls_distinct"], Some(true)),
        ),
        ("unique(nulls_distinct, nulls_distinct = true)", unique(&["nulls_distinct"], Some(true))),
        ("not_null(\"a.b->c\")", not_null("a.b->c")),
        ("preserves_count(transactions)", count(None)),
        (
            "preserves_count(billing.transactions -> tx_count, filtered = true)",
            count(Some("tx_count")).with("input_schema", Value::schema("billing")).filtered(true),
        ),
        (
            "preserves_count(transactions -> tx_count, by = (block_hash -> hash))",
            count(Some("tx_count")).by(&[("block_hash", "hash")]),
        ),
        (
            "preserves_count(transactions, by = token, filtered = true)",
            count(None).by(&[("token", "token")]).filtered(true),
        ),
    ];
    let sql = format!("-- @bound 4\n{}", header(laws.iter().map(|(law, _)| law), "SELECT 1"));
    assert_header(&sql, Some((4, "@bound 4")), &laws);
}

#[test]
fn preserves_sum_directives_parse_unqualified_schema_qualified_and_quoted() {
    let sum = |table, column, output| preserves_sum(None, table, column, output);
    let laws = [
        ("preserves_sum(orders.amount -> total_amount)", sum("orders", "amount", "total_amount")),
        (
            "preserves_sum(Orders.\"Line\"\"Amt\" -> \"Total\"\"Amt\")",
            sum("orders", "Line\"Amt", "Total\"Amt"),
        ),
        ("preserves_sum(\"my.tbl\".\"a->b\" -> \"out.col\")", sum("my.tbl", "a->b", "out.col")),
        ("preserves_sum(orders.amount -> total)", sum("orders", "amount", "total")),
        (
            "preserves_sum(analytics.orders.amount -> total)",
            preserves_sum(Some("analytics"), "orders", "amount", "total"),
        ),
        (
            "preserves_sum(Analytics.Orders.Amount -> Total)",
            preserves_sum(Some("analytics"), "orders", "amount", "total"),
        ),
        (
            "preserves_sum(\"MySchema\".\"Orders\".\"Amount\" -> \"Total\")",
            preserves_sum(Some("MySchema"), "Orders", "Amount", "Total"),
        ),
        (
            "preserves_sum(public.\"a.b\".amount -> total)",
            preserves_sum(Some("public"), "a.b", "amount", "total"),
        ),
        ("preserves_sum(\"a.b\".amount -> total)", sum("a.b", "amount", "total")),
        (
            "preserves_sum(orders.amount -> total, by = (a -> x, b))",
            sum("orders", "amount", "total").by(&[("a", "x"), ("b", "b")]),
        ),
        (
            "preserves_sum(orders.amount -> total, filtered = true)",
            sum("orders", "amount", "total").filtered(true),
        ),
        (
            "preserves_sum(billing.orders.amount -> total, by = customer_id, filtered = true)",
            preserves_sum(Some("billing"), "orders", "amount", "total")
                .by(&[("customer_id", "customer_id")])
                .filtered(true),
        ),
    ];
    assert_header(&header(laws.iter().map(|(law, _)| law), "SELECT 1"), None, &laws);
}

const INTERLEAVED_COMMENTS: &str = "\n\
    /* outer /* nested */ header comment */\n\
    \n\
    -- plain line comment\n\
    -- @bound 4\n\
    \n\
    /* another\n\
       block comment */\n\
    -- @law unique(id)\n\
    -- another plain comment\n\
    -- @law not_null(id)\n\
    \n\
    SELECT id FROM orders\n";

const LITERALS_AND_BODY_COMMENTS: &str = "-- @law unique(id)\n\
    SELECT id, \"-- @law unique(id)\", \"a\"\"-- @bound 4\"\n\
    FROM orders\n\
    WHERE note = '-- @law unique(id)'\n\
      AND escaped = 'it''s -- @bound 9'\n\
      AND block = '/* @law not_null(id) */'\n\
    -- @note plain comment in body\n\
    -- @lawyer not a directive\n\
    -- @boundary not a directive\n\
    /* @author reviewer */\n\
    /* @lawyer not a directive */\n\
    /* @boundary not a directive */\n";

const LITERALS_WITHOUT_DIRECTIVES: &[&str] = &[
    "SELECT E'it\\'s -- @law unique(id)' FROM orders",
    "SELECT e'it''s \\' -- @bound 4' FROM orders",
    "SELECT E'foo'\n'it\\'s -- @law unique(id)' FROM orders",
    "SELECT E'foo'\r\n'it\\'s -- @law unique(id)' FROM orders",
    "SELECT E'foo'\n'bar\\'baz'\n'qux\\' -- @bound 4' FROM orders",
    "SELECT E'foo'\n-- plain comment\n'it\\'s -- @law unique(id)' FROM orders",
    "SELECT E'foo' -- plain comment\n'it\\'s -- @law unique(id)' FROM orders",
    "SELECT E'foo'\n-- @note plain body comment\n'it\\'s -- @law unique(id)' FROM orders",
    "SELECT $$ -- @law unique(id) $$ FROM orders",
    "SELECT $tag$ -- @law unique(id) $other$ -- @bound 2 $tag$ FROM orders",
    "SELECT $é$ -- @law unique(id) $é$ FROM orders",
    "SELECT $tág_1$ -- @bound 2 $tág_1$ FROM orders",
    "SELECT E FROM orders",
];

#[test]
fn header_skips_comments_and_literals_and_keeps_utf8_byte_spans() {
    let unique_id = || ("unique(id)", unique(&["id"], None));
    let not_null_id = || ("not_null(id)", not_null("id"));
    let crlf = "-- plain comment\r\n\
                --\t@bound 4  \t\r\n\
                --   @law not_null(id)  \r\n\
                SELECT id FROM orders\r\n";
    let utf8 = "-- café\n-- @bound 2\n-- @law not_null(id)\nSELECT id FROM orders\n";
    assert_header(INTERLEAVED_COMMENTS, Some((4, "@bound 4")), &[unique_id(), not_null_id()]);
    assert_header(crlf, Some((4, "@bound 4")), &[not_null_id()]);
    assert_header(utf8, Some((2, "@bound 2")), &[not_null_id()]);
    assert_header(LITERALS_AND_BODY_COMMENTS, None, &[unique_id()]);
    for sql in LITERALS_WITHOUT_DIRECTIVES {
        assert_header(sql, None, &[]);
    }

    let directives = parsed(utf8);
    let bound_span = directives.bound_override.map(|(_, span)| span);
    assert_eq!(bound_span, Some(TextSpan { offset: 12, len: 8 }));
    assert_eq!(directives.laws[0].span, TextSpan { offset: 24, len: 17 });
}

const MALFORMED_DIRECTIVES: &[(&str, &str)] = &[
    (
        "@law uniq(a)",
        "unknown law `uniq`; expected `unique`, `not_null`, `preserves_sum`, `preserves_count`, `no_overlap`, `at_most_once`, `at_least_once`, or `finite`",
    ),
    (
        "@law (a)",
        "expected law kind (`unique`, `not_null`, `preserves_sum`, `preserves_count`, `no_overlap`, `at_most_once`, `at_least_once`, or `finite`)",
    ),
    ("@law", "expected whitespace and law specification after `@law`"),
    ("@law(id)", "expected whitespace and law specification after `@law`"),
    ("@law; foo", "expected whitespace and law specification after `@law`"),
    ("@bound", "expected whitespace and positive integer after `@bound`"),
    ("@bound 4 extra", "invalid `@bound` value `4 extra`; expected a positive integer"),
    ("@bound -1", "invalid `@bound` value `-1`; expected a positive integer"),
    ("@bound +4", "invalid `@bound` value `+4`; expected a positive integer"),
    ("@law no_overlap()", "`no_overlap` needs `start`"),
    ("@law no_overlap(open_time)", "`no_overlap` needs `end`"),
    ("@law no_overlap(a, b, c)", "too many arguments for `no_overlap`"),
    ("@law no_overlap(a, b, by = ())", "expected identifier"),
    ("@law no_overlap(a, b, by = (x -> y))", "expected `)`"),
    ("@law unique(id,)", "expected identifier"),
    ("@law unique(\"\")", "quoted identifier cannot be empty"),
    ("@law unique(\"x", "unterminated quoted identifier"),
    ("@law unique(\"unterminated)", "unterminated quoted identifier"),
    ("@law unique(id", "expected `)`"),
    ("@law unique(\"nulls_distinct\" = true)", "expected `)`"),
    (
        "@law unique(id, nulls_distinct = maybe)",
        "invalid `nulls_distinct` value `maybe`; expected `true` or `false`",
    ),
    ("@law unique(id, nulls_distinct =)", "expected `true` or `false` for `nulls_distinct`"),
    ("@law unique()", "`unique` needs `columns`"),
    ("@law unique(nulls_distinct = true)", "`unique` needs `columns`"),
    ("@law not_null()", "`not_null` needs `column`"),
    ("@law not_null(a, b)", "too many arguments for `not_null`"),
    ("@law unique(id, nulls_distinct = true, amount)", "positional argument after an option"),
    ("@law unique(id, nulls_distinct = true,)", "expected identifier"),
    (
        "@law unique(id, nulls_distinct = true, nulls_distinct = false)",
        "`nulls_distinct` is given twice",
    ),
    ("@law unique(id, sorted = true)", "`unique` takes no option `sorted`"),
    ("@law preserves_sum(amount -> total)", "expected `.`"),
    ("@law preserves_sum(orders. -> total)", "expected identifier"),
    ("@law preserves_sum(analytics.orders. -> total)", "expected identifier"),
    ("@law preserves_sum(a.b.c. -> out)", "expected identifier"),
    ("@law preserves_sum(a.b.c. d -> out)", "expected identifier"),
    ("@law preserves_sum(orders.amount total)", "expected `->`"),
    ("@law preserves_sum(db.s.t.c -> total)", CATALOG_QUALIFIED),
    ("@law preserves_sum(db.analytics.orders.amount -> total)", CATALOG_QUALIFIED),
    ("@law preserves_sum(\"db\".\"analytics\".\"orders\".\"amount\" -> total)", CATALOG_QUALIFIED),
    ("@law unique(id) extra", "unexpected trailing token `extra`"),
];

const CATALOG_QUALIFIED: &str =
    "catalog-qualified table name is not supported; expected table.column or schema.table.column";

const MULTILINE_DIRECTIVE_ERRORS: &[(&str, &str, &str)] = &[
    (
        "-- @law preserves_sum(\n--   orders.amount -> total\n-- @bound 5\nSELECT 1\n",
        "expected `)`",
        "@law preserves_sum(\n--   orders.amount -> total",
    ),
    (
        "-- @law unique(\n--   id\n\n-- unrelated comment\nSELECT 1\n",
        "expected `)`",
        "@law unique(\n--   id",
    ),
    (
        "-- @law unique(\n--   \"unterminated\n--   \"other\"\n-- )\nSELECT 1\n",
        "unterminated quoted identifier",
        "@law unique(\n--   \"unterminated",
    ),
    (
        "-- @law unique(\n--   id\n-- ) extra\n-- more\nSELECT 1\n",
        "unexpected trailing token `extra`",
        "@law unique(\n--   id\n-- ) extra",
    ),
    (
        "-- @law unique(id) (\n--   more\n-- )\nSELECT 1\n",
        "unexpected trailing token `(`",
        "@law unique(id) (",
    ),
    (
        "-- @law(\n--   id\n-- )\nSELECT 1\n",
        "expected whitespace and law specification after `@law`",
        "@law(",
    ),
    ("-- @law unique)(\n--   id\n-- )\nSELECT 1\n", "expected `(`", "@law unique)("),
    ("-- @law unique(id\n--\nSELECT 1\n", "expected `)`", "@law unique(id"),
];

#[test]
fn malformed_directives_are_refused_with_their_message_and_full_span() {
    for (directive, message) in MALFORMED_DIRECTIVES {
        for sql in [
            format!("-- {directive}"),
            format!("-- {directive}\nSELECT 1\n"),
            format!("-- header\n-- {directive}\nSELECT 1\n"),
        ] {
            assert_refused(&sql, directive, |span| invalid_syntax(message, span));
        }
    }
    for (sql, message, spanned) in MULTILINE_DIRECTIVE_ERRORS {
        assert_refused(sql, spanned, |span| invalid_syntax(message, span));
    }
}

const DIRECTIVES_AFTER_SQL: &[(&str, &str)] = &[
    ("SELECT id FROM orders\n-- @law unique(id)\n", "@law unique(id)"),
    ("SELECT id FROM orders -- @bound 4  \r\n", "@bound 4"),
    ("SELECT id FROM orders\n-- @law", "@law"),
    ("SELECT id FROM orders\n-- @bound", "@bound"),
    ("SELECT id FROM orders\n-- @law(id)", "@law(id)"),
    ("SELECT id FROM orders\n-- @law; foo", "@law; foo"),
    ("SELECT id FROM orders;\n-- @law not_null(\n--   id\n-- )\n", "@law not_null(\n--   id\n-- )"),
    ("SELECT E'trailing \\\\' -- @law unique(id)\nFROM orders", "@law unique(id)"),
    ("SELECT E'foo'\n-- @law unique(id)\n'bar' FROM orders", "@law unique(id)"),
    ("SELECT E'foo'\n-- @bound 4\n'bar' FROM orders", "@bound 4"),
    ("SELECT E'foo' 'it\\' -- @law unique(id)\n' FROM orders", "@law unique(id)"),
    ("SELECT $$body$$ -- @law unique(id)\nFROM orders", "@law unique(id)"),
    ("SELECT $é$body$é$ -- @law unique(id)", "@law unique(id)"),
    ("SELECT id FROM orders WHERE id = $1 AND amount = $2 -- @bound 3", "@bound 3"),
    ("SELECT fooE'it\\' -- @law unique(id)\nFROM orders", "@law unique(id)"),
    ("SELECT a$b$ FROM orders -- @law unique(id)", "@law unique(id)"),
    ("SELECT café$tag$ FROM orders -- @law unique(id)", "@law unique(id)"),
    ("SELECT é$tag$ FROM orders -- @law unique(id)", "@law unique(id)"),
];

const BLOCK_COMMENT_DIRECTIVES: &[(&str, &str)] = &[
    ("/* @law */\nSELECT id FROM orders\n", "/* @law */"),
    ("/* @law unique(id) */\nSELECT id FROM orders\n", "/* @law unique(id) */"),
    ("/* @law unique(id)", "/* @law unique(id)"),
    ("SELECT id FROM orders\n/* @law */\n", "/* @law */"),
    ("SELECT id FROM orders /* @bound 4 */\n", "/* @bound 4 */"),
    ("SELECT id FROM orders /* @bound 4", "/* @bound 4"),
    ("SELECT E'foo'\n/* @law unique(id) */\n'bar' FROM orders", "/* @law unique(id) */"),
];

const UNKNOWN_DIRECTIVES: &[(&str, &str, &str)] = &[
    ("-- @laws unique(id)\nSELECT id FROM orders\n", "laws", "@laws unique(id)"),
    ("-- @not_null\nSELECT id FROM orders\n", "not_null", "@not_null"),
    ("-- @not_null(id)\nSELECT id FROM orders\n", "not_null", "@not_null(id)"),
];

#[test]
fn late_block_comment_and_unknown_directives_are_refused_at_their_span() {
    for (sql, spanned) in DIRECTIVES_AFTER_SQL {
        assert_refused(sql, spanned, |span| FrontendError::DirectiveAfterSql { span });
    }
    for (sql, spanned) in BLOCK_COMMENT_DIRECTIVES {
        assert_refused(sql, spanned, |span| FrontendError::UnsupportedDirectiveStyle { span });
    }
    for (sql, name, spanned) in UNKNOWN_DIRECTIVES {
        let name = (*name).to_owned();
        assert_refused(sql, spanned, |span| FrontendError::UnknownDirective { name, span });
    }
}

#[test]
fn duplicate_and_zero_bounds_are_refused_at_exact_spans() {
    let duplicate = "-- @bound 4\n-- @bound 2\n-- @law unique(id)\nSELECT id FROM orders\n";
    let span = TextSpan { offset: 15, len: 8 };
    let expected = FrontendError::DuplicateBoundDirective { span };
    assert_eq!(parse_sql_directives(duplicate), Err(expected));
    assert_eq!(span_slice(duplicate, span), "@bound 2");

    let zero = "-- @bound 0\n-- @law unique(id)\nSELECT id FROM orders\n";
    let span = TextSpan { offset: 3, len: 8 };
    let expected = FrontendError::InvalidBound { max_bound: 0, span: Some(span) };
    assert_eq!(parse_sql_directives(zero), Err(expected));
    assert_eq!(span_slice(zero, span), "@bound 0");
}

const MULTILINE_HEADER: &str = "\
    -- @law preserves_sum(\n\
    --    orders.amount -> total_amount,\n\
    --    by = token,\n\
    --    filtered = true\n\
    -- )\n\
    -- @bound 5\n\
    --   @law preserves_sum(\n\
      --   analytics.orders.amount -> total_amount,\n\
    --\n\
    --   by = (\n\
    --     a -> x,\n\
    --     b\n\
    --   )\n\
    -- )\n\
    SELECT 1\n";

#[test]
fn multiline_laws_span_every_continuation_line() {
    let filtered = "preserves_sum(\n\
                    --    orders.amount -> total_amount,\n\
                    --    by = token,\n\
                    --    filtered = true\n\
                    -- )";
    let nested = "preserves_sum(\n\
                  --   analytics.orders.amount -> total_amount,\n\
                  --\n\
                  --   by = (\n\
                  --     a -> x,\n\
                  --     b\n\
                  --   )\n\
                  -- )";
    let laws = [
        (
            filtered,
            preserves_sum(None, "orders", "amount", "total_amount")
                .by(&[("token", "token")])
                .filtered(true),
        ),
        (
            nested,
            preserves_sum(Some("analytics"), "orders", "amount", "total_amount")
                .by(&[("a", "x"), ("b", "b")]),
        ),
    ];
    assert_header(MULTILINE_HEADER, Some((5, "@bound 5")), &laws);

    let crlf = "-- café\r\n\
                -- @law unique(   \r\n\
                --   \"a)b\"\"(c\",   \r\n\
                --   \"é\"  \r\n\
                -- )   ";
    let crlf_law = "unique(   \r\n--   \"a)b\"\"(c\",   \r\n--   \"é\"  \r\n-- )";
    assert_header(crlf, None, &[(crlf_law, unique(&["a)b\"(c", "é"], None))]);
    let quoted_open = "-- @law unique(\"a(b\")\n-- plain comment\nSELECT 1\n";
    assert_header(quoted_open, None, &[("unique(\"a(b\")", unique(&["a(b"], None))]);
}

#[test]
fn directive_laws_are_the_law_forms() {
    let expected = [
        "unique",
        "not_null",
        "preserves_sum",
        "preserves_count",
        "no_overlap",
        "at_most_once",
        "at_least_once",
        "finite",
    ];
    assert_eq!(directive_laws(), expected.map(LawName::new));
}

#[test]
fn prepare_query_rejects_zero_laws() {
    let prepared = prepare_query("SELECT id, amount FROM orders\n", &catalog(), None);
    assert_eq!(prepared, Err(FrontendError::NoLawsDeclared));
}

#[test]
fn prepare_query_applies_bound_precedence() {
    let default_schema = catalog();
    let schema_five = parse_schema(&format!("max_bound = 5\n{CATALOG}"));
    let without_bound = "-- @law unique(id)\nSELECT id, amount FROM orders\n";
    let with_bound = "-- @bound 7\n-- @law unique(id)\nSELECT id, amount FROM orders\n";
    let cli_bound = VerificationBound::new(9).expect("test bound must be non-zero");
    let cases = [
        (&default_schema, without_bound, None, 3),
        (&schema_five, without_bound, None, 5),
        (&schema_five, with_bound, None, 7),
        (&schema_five, with_bound, Some(cli_bound), 9),
    ];
    for (schema, sql, cli, expected) in cases {
        let prepared = prepare_query(sql, schema, cli).expect("bound precedence cases bind");
        assert_eq!(prepared.spec.max_bound.get(), expected, "`{sql}` with {cli:?}");
    }
}

#[test]
fn prepare_query_binds_one_claim_per_directive_in_order() {
    let laws = [
        "unique(id, nulls_distinct = false)",
        "unique(id, amount, nulls_distinct = true)",
        "not_null(amount)",
        "unique(id)",
    ];
    let prepared = prepare(&catalog(), &header(laws, "SELECT id, amount FROM orders"));
    assert_eq!(
        labels(&prepared),
        [
            ("unique", "unique(id)"),
            ("unique", "unique(id, amount, nulls_distinct = true)"),
            ("not_null", "not_null(amount)"),
            ("unique", "unique(id)"),
        ]
    );
}

#[test]
fn multiline_law_binds_with_a_following_bound() {
    let sql = "\
        -- @law preserves_sum(\n\
        --   orders.amount -> total_amount,\n\
        --   by = id\n\
        -- )\n\
        -- @bound 4\n\
        SELECT id, SUM(amount) AS total_amount FROM orders GROUP BY id\n";
    let prepared = prepare(&catalog(), sql);
    assert_eq!(prepared.spec.max_bound.get(), 4);
    let label = "preserves_sum(public.orders.amount -> total_amount, by = id)";
    assert_eq!(labels(&prepared), [("preserves_sum", label)]);
}

fn search_path_schema(search_path: &str) -> SchemaSpec {
    parse_schema(&format!(
        "[session]\n\
         search_path = {search_path}\n\
         [[tables]]\n\
         schema = \"billing\"\n\
         name = \"orders\"\n\
         columns = [{{ name = \"amount\", type = \"int\" }}]\n\
         [[tables]]\n\
         name = \"orders\"\n\
         columns = [{{ name = \"amount\", type = \"int\" }}]\n"
    ))
}

#[test]
fn directive_tables_resolve_through_the_catalog_and_search_path() {
    let qualified = "-- @law preserves_sum(public.orders.amount -> total)\n\
                     SELECT id, amount AS total FROM orders\n";
    let unqualified = "-- @law preserves_sum(orders.amount -> total)\n\
                       SELECT id, amount AS total FROM orders\n";
    let on_path =
        "-- @law preserves_sum(orders.amount -> amount)\nSELECT amount FROM public.orders\n";
    let default = catalog();
    let billing_first = search_path_schema(r#"["billing", "public"]"#);
    let missing_first = search_path_schema(r#"["nope", "public"]"#);
    let public_total = "preserves_sum(public.orders.amount -> total)";
    let cases = [
        (&default, qualified, public_total),
        (&default, unqualified, public_total),
        (&billing_first, on_path, "preserves_sum(billing.orders.amount -> amount)"),
        (&missing_first, on_path, "preserves_sum(public.orders.amount -> amount)"),
    ];
    for (schema, sql, label) in cases {
        assert_eq!(labels(&prepare(schema, sql)), [("preserves_sum", label)], "`{sql}`");
    }

    let err = prepare_query(on_path, &search_path_schema(r#"["nope"]"#), None)
        .expect_err("no search_path schema holds orders");
    assert_eq!(span_text(on_path, &err), "@law preserves_sum(orders.amount -> amount)");
    let orders = TableQualifier::unqualified(RelationName::new("orders"));
    assert_eq!(ir_source(&err), &IrError::UnknownTable(orders));
}

#[test]
fn prepare_query_reports_line_three_spanned_ir() {
    let sql = "-- verify orders projection\n\
               -- @law unique(id)\n\
               -- @law not_null(missing_col)\n\
               SELECT id, amount FROM orders\n";
    let err = prepare_query(sql, &catalog(), None).expect_err("missing column should fail");
    assert_eq!(span_text(sql, &err), "@law not_null(missing_col)");
    let span = err.span().expect("expected span on Ir error");
    assert_eq!(sql[..span.offset].matches('\n').count() + 1, 3);
    let missing = ColumnRef::unqualified(ColumnName::new("missing_col"));
    assert_eq!(ir_source(&err), &IrError::UnknownColumn(missing));
}

const MULTILINE_MISSING_TOTAL: &str = "preserves_sum(\n\
                                       --   orders.amount -> missing_total,\n\
                                       --   by = id\n\
                                       -- )";

#[test]
fn unresolvable_law_arguments_are_ir_errors_at_the_directive() {
    let column = |name: &str| IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new(name)));
    let table =
        |name: &str| IrError::UnknownTable(TableQualifier::unqualified(RelationName::new(name)));
    let analytics = IrError::UnknownTable(TableQualifier::qualified(
        SchemaName::new("analytics"),
        RelationName::new("orders"),
    ));
    let text_total = IrError::TypeMismatch {
        expected: SqlType::Int,
        actual: SqlType::Text,
        context: TypeContext::PreservesSumOutputColumn,
    };
    let duplicate_token = IrError::DuplicateColumnName(ColumnName::new("token"));
    let totals = "SELECT id, amount AS total FROM orders";
    let grouped = "SELECT id, SUM(amount) AS total_amount FROM orders GROUP BY id";
    let aliased = "SELECT o.id, o.amount AS total FROM orders AS o";
    let staging =
        "WITH staging AS (SELECT id, amount FROM orders)\nSELECT id, amount AS total FROM staging";
    let labelled = "SELECT id, 'tag' AS label FROM orders";
    let duplicate_by = "no_overlap(open_time, close_time, by = (token, token))";
    let cases = [
        ("not_null(ordr_id)", "SELECT id FROM orders", column("ordr_id")),
        (MULTILINE_MISSING_TOTAL, grouped, column("missing_total")),
        ("preserves_sum(analytics.orders.amount -> total)", totals, analytics),
        ("preserves_sum(o.amount -> total)", aliased, table("o")),
        ("preserves_sum(staging.amount -> total)", staging, table("staging")),
        ("preserves_sum(orders.amount -> label)", labelled, text_total),
        (duplicate_by, "SELECT * FROM candles", duplicate_token),
    ];
    for (law, select, expected) in cases {
        assert_eq!(ir_source(&refused_law(law, select)), &expected, "`{law}`");
    }
    let err = refused_law(duplicate_by, "SELECT * FROM candles");
    assert_eq!(err.to_string(), "duplicate column name `token`");
}

#[test]
fn law_refusals_name_the_law_at_the_directive() {
    use SqlType::{Date, Int, Text, Timestamp};
    let law = |name: &str| LawName::new(name);
    let column = |name: &str| ColumnName::new(name);
    let candles = "SELECT * FROM candles";
    let cases = [
        (
            "finite(status)",
            "SELECT hash, status FROM transactions",
            "`finite`: `status` is INT, but the law needs NUMERIC",
            LawError::NotNumeric { law: law("finite"), column: column("status"), actual: Int },
        ),
        (
            "foreign_key(a -> t.b)",
            "SELECT id FROM orders",
            "`foreign_key` has no law form",
            LawError::FormNotOpen { law: law("foreign_key"), form: Form::Law },
        ),
        (
            "no_overlap(token, close_time)",
            candles,
            "`no_overlap`: `token` is TEXT, which has no ordering",
            LawError::NotOrderable {
                law: law("no_overlap"),
                column: column("token"),
                actual: Text,
            },
        ),
        (
            "no_overlap(open_date, close_at)",
            candles,
            "`no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP",
            LawError::BoundTypeMismatch {
                law: law("no_overlap"),
                start: column("open_date"),
                start_type: Date,
                end: column("close_at"),
                end_type: Timestamp,
            },
        ),
    ];
    for (directive, select, message, expected) in cases {
        let err = refused_law(directive, select);
        assert_eq!(err.to_string(), message, "`{directive}`");
        assert_eq!(law_source(&err), &expected, "`{directive}`");
    }
    assert_eq!(parsed("-- @law foreign_key(a -> t.b)\nSELECT id FROM orders\n").laws.len(), 1);
}

#[test]
fn filtered_laws_on_a_self_join_are_refused_at_the_directive() {
    let transactions = "SELECT a.hash FROM transactions a JOIN transactions b ON a.hash = b.hash \
                        WHERE a.status = 1";
    let orders = "SELECT a.amount FROM orders a JOIN orders b ON a.id = b.id WHERE a.amount > 0";
    let cases = [
        ("preserves_sum", "orders.amount -> amount", "orders", orders),
        ("preserves_count", "transactions", "transactions", transactions),
        ("at_most_once", "transactions", "transactions", transactions),
        ("at_least_once", "transactions", "transactions", transactions),
    ];
    for (law, args, table, select) in cases {
        let err = refused_law(&format!("{law}({args}, filtered = true)"), select);
        let message = format!(
            "`{law}`: `filtered = true` needs a query that reads `public.{table}` once, and this query reads it 2 times"
        );
        assert_eq!(err.to_string(), message);
        let reason = FilterRefusal::ReadsTableTwice { table: TableName::public(table), scans: 2 };
        assert_eq!(law_source(&err), &LawError::FilteredRefused { law: LawName::new(law), reason });
    }
}

#[test]
fn by_key_type_mismatches_are_refused_at_the_directive() {
    let cases = [
        ("preserves_count", "transactions", "block_hash", "status"),
        ("at_most_once", "listed_tokens", "symbol", "active"),
        ("at_least_once", "listed_tokens", "symbol", "active"),
    ];
    for (law, table, input, output) in cases {
        let directive = format!("{law}({table}, by = ({input} -> {output}))");
        let err = refused_law(&directive, &format!("SELECT {input}, {output} FROM {table}"));
        let message = format!("`{law}`: key `{input}` is TEXT, but `{output}` is INT");
        assert_eq!(err.to_string(), message);
        let expected = LawError::KeyTypeMismatch {
            law: LawName::new(law),
            input: ColumnName::new(input),
            input_type: SqlType::Text,
            output: ColumnName::new(output),
            output_type: SqlType::Int,
        };
        assert_eq!(law_source(&err), &expected);
    }
}

#[test]
fn no_overlap_directives_parse_and_bind() {
    let forms = [
        "no_overlap(open_time, close_time)",
        "no_overlap(open_time, close_time, by = token)",
        "no_overlap(open_time, close_time, by = (token, interval))",
    ];
    let sql = header(forms, "SELECT token, interval, open_time, close_time FROM candles");
    let expected =
        [no_overlap(None), no_overlap(Some(&["token"])), no_overlap(Some(&["token", "interval"]))];
    assert_eq!(calls(&sql), expected);
    assert_eq!(labels(&prepare(&catalog(), &sql)), forms.map(|form| ("no_overlap", form)));
}

const BOUNDED_FORMS: &[(&str, &str)] = &[
    ("listed_tokens", "public.listed_tokens"),
    ("listed_tokens -> match_count", "public.listed_tokens -> match_count"),
    (
        "listed_tokens -> match_count, by = (symbol -> token), filtered = true",
        "public.listed_tokens -> match_count, by = (symbol -> token), filtered = true",
    ),
    ("listed_tokens, filtered = false", "public.listed_tokens"),
    (
        "listed_tokens -> match_count, by = symbol, filtered = true",
        "public.listed_tokens -> match_count, by = symbol, filtered = true",
    ),
];

fn bounded_calls(law: &str) -> Vec<Call> {
    let plain = counting(law, "listed_tokens", None);
    let summing = counting(law, "listed_tokens", Some("match_count"));
    vec![
        plain.clone(),
        summing.clone(),
        summing.clone().by(&[("symbol", "token")]).filtered(true),
        plain.filtered(false),
        summing.by(&[("symbol", "symbol")]).filtered(true),
    ]
}

#[test]
fn at_most_once_and_at_least_once_directives_parse_and_bind() {
    let select =
        "SELECT symbol, symbol AS token, active AS match_count FROM listed_tokens WHERE active = 1";
    for law in ["at_most_once", "at_least_once"] {
        let sql = header(BOUNDED_FORMS.iter().map(|(args, _)| format!("{law}({args})")), select);
        assert_eq!(calls(&sql), bounded_calls(law));
        let expected: Vec<String> =
            BOUNDED_FORMS.iter().map(|(_, label)| format!("{law}({label})")).collect();
        let expected: Vec<(&str, &str)> =
            expected.iter().map(|label| (law, label.as_str())).collect();
        assert_eq!(labels(&prepare(&catalog(), &sql)), expected);
    }
}
