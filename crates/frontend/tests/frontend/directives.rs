use std::fmt::Display;

use sqlws_frontend::{
    FrontendError, PreparedQuery, QueryDirectives, SchemaSpec, TextSpan, directive_laws,
    parse_sql_directives, prepare_query, scan_directives,
};
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, LawName, RelationName, TableQualifier, VerificationBound,
};
use sqlws_laws::{Call, Value};

use crate::common::{ir_source, parse_schema, rows, span_slice, span_text};

const CATALOG: &str = "
orders(id int not null, amount int not null)
transactions(hash text not null, block_hash text, status int)
listed_tokens(symbol text not null, active int)
candles(token text, interval int, open_time int, close_time numeric, open_date date, close_at timestamp)
";

/// Splits `text` into cases of `N` consecutive non-empty lines.
fn cases<const N: usize>(text: &str) -> Vec<[&str; N]> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    lines.chunks(N).map(|case| case.try_into().expect("cases of N lines")).collect()
}

/// Renders a parsed call as its law and `field=Kind(value)` items, quoting names as SQL does.
fn rendered(call: &Call) -> String {
    let fields = call.fields().map(|(field, value)| format!(" {field}={}", rendered_value(value)));
    call.law().to_string() + &fields.collect::<String>()
}

fn rendered_value(value: &Value) -> String {
    let names = |names: &[ColumnName]| {
        names.iter().map(|name| quoted(name.as_str())).collect::<Vec<_>>().join(", ")
    };
    let pair = |(from, to): &(ColumnName, ColumnName)| {
        format!("{} -> {}", quoted(from.as_str()), quoted(to.as_str()))
    };
    match value {
        Value::Table(table) => format!("Table({})", quoted(table.as_str())),
        Value::Schema(schema) => format!("Schema({})", quoted(schema.as_str())),
        Value::Column(column) => format!("Column({})", quoted(column.as_str())),
        Value::Columns(columns) => format!("Columns({})", names(columns)),
        Value::Flag(flag) => format!("Flag({flag})"),
        Value::Pairs(pairs) => {
            format!("Pairs({})", pairs.iter().map(pair).collect::<Vec<_>>().join(", "))
        }
    }
}

/// Writes `name` bare when it is a lowercase identifier and in SQL double quotes otherwise.
fn quoted(name: &str) -> String {
    let is_bare = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if !name.is_empty() && name.chars().all(is_bare) {
        return name.to_owned();
    }
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn header(laws: impl IntoIterator<Item = impl Display>, body: &str) -> String {
    let laws: Vec<String> = laws.into_iter().map(|law| format!("-- @law {law}\n")).collect();
    laws.concat() + body + "\n"
}

fn parsed(sql: &str) -> QueryDirectives {
    parse_sql_directives(sql).unwrap_or_else(|err| panic!("`{sql}` should parse, got {err:?}"))
}

fn rendered_calls(sql: &str) -> Vec<String> {
    parsed(sql).laws.iter().map(|law| rendered(&law.call)).collect()
}

/// Checks the bound and, per law, the text its span covers after `@law ` and its rendered call.
fn assert_header(sql: &str, bound: Option<(usize, &str)>, laws: &[[impl AsRef<str>; 2]]) {
    let directives = parsed(sql);
    let actual =
        directives.bound_override.map(|(bound, span)| (bound.get(), span_slice(sql, span)));
    assert_eq!(actual, bound, "`{sql}`");
    let parsed_laws = directives.laws.iter();
    let actual: Vec<_> = parsed_laws
        .map(|law| (span_slice(sql, law.span).strip_prefix("@law "), rendered(&law.call)))
        .collect();
    let expected: Vec<_> =
        laws.iter().map(|[law, call]| (Some(law.as_ref()), call.as_ref().to_owned())).collect();
    assert_eq!(actual, expected, "`{sql}`");
}

fn assert_refused(sql: &str, spanned: &str, expected: impl FnOnce(TextSpan) -> FrontendError) {
    let err =
        parse_sql_directives(sql).err().unwrap_or_else(|| panic!("`{sql}` should be refused"));
    let span = err.span().unwrap_or_else(|| panic!("expected a span on {err:?}"));
    assert_eq!(span_slice(sql, span), spanned, "`{sql}`");
    assert_eq!(err, expected(span), "`{sql}`");
}

fn catalog() -> SchemaSpec {
    parse_schema(CATALOG)
}

fn prepare(schema: &SchemaSpec, sql: &str) -> PreparedQuery {
    prepare_query(sql, schema, None)
        .unwrap_or_else(|err| panic!("`{sql}` should prepare, got {err:?}"))
}

/// The label texts of the prepared laws, after checking that each names its law and no table.
fn labels(prepared: &PreparedQuery) -> Vec<&str> {
    let laws = &prepared.spec.laws;
    for claim in laws {
        assert!(claim.label.on.is_none(), "{claim:?}");
        assert_eq!(claim.label.text.split('(').next(), Some(claim.label.law.as_str()), "{claim:?}");
    }
    laws.iter().map(|claim| claim.label.text.as_str()).collect()
}

/// Prepares `law` over `select` against [`CATALOG`] and checks the refusal spans the directive
/// and reads `message`.
fn refused_law(law: &str, select: &str, message: &str) -> FrontendError {
    let sql = format!("-- @law {law}\n{select}\n");
    let err = prepare_query(&sql, &catalog(), None)
        .err()
        .unwrap_or_else(|| panic!("`{sql}` should be refused"));
    assert_eq!(span_text(&sql, &err), format!("@law {law}"), "`{sql}`");
    assert_eq!(err.to_string(), message, "`{sql}`");
    err
}

/// Column laws and their parsed calls.
const COLUMN_LAWS: &str = r#"
unique(id) | unique columns=Columns(id)
unique(id, amount, nulls_distinct = true) | unique columns=Columns(id, amount) nulls_distinct=Flag(true)
unique(id, nulls_distinct = false) | unique columns=Columns(id) nulls_distinct=Flag(false)
not_null(id) | not_null column=Column(id)
unique(ORDER_ID, "Order""ID") | unique columns=Columns(order_id, "Order""ID")
not_null(CUSTOMER_Name) | not_null column=Column(customer_name)
unique(nulls_distinct) | unique columns=Columns(nulls_distinct)
unique("nulls_distinct", nulls_distinct = true) | unique columns=Columns(nulls_distinct) nulls_distinct=Flag(true)
unique(nulls_distinct, nulls_distinct = true) | unique columns=Columns(nulls_distinct) nulls_distinct=Flag(true)
not_null("a.b->c") | not_null column=Column("a.b->c")
"#;

/// Table laws and their parsed calls: each law line is followed by its indented call.
const TABLE_LAWS: &str = r#"
preserves_count(transactions)
  preserves_count input_table=Table(transactions)
preserves_count(billing.transactions -> tx_count, filtered = true)
  preserves_count filtered=Flag(true) input_schema=Schema(billing) input_table=Table(transactions) output_column=Column(tx_count)
preserves_count(transactions -> tx_count, by = (block_hash -> hash))
  preserves_count by=Pairs(block_hash -> hash) input_table=Table(transactions) output_column=Column(tx_count)
preserves_count(transactions, by = token, filtered = true)
  preserves_count by=Pairs(token -> token) filtered=Flag(true) input_table=Table(transactions)
preserves_sum(orders.amount -> total_amount)
  preserves_sum input_column=Column(amount) input_table=Table(orders) output_column=Column(total_amount)
preserves_sum(Orders."Line""Amt" -> "Total""Amt")
  preserves_sum input_column=Column("Line""Amt") input_table=Table(orders) output_column=Column("Total""Amt")
preserves_sum("my.tbl"."a->b" -> "out.col")
  preserves_sum input_column=Column("a->b") input_table=Table("my.tbl") output_column=Column("out.col")
preserves_sum(orders.amount -> total)
  preserves_sum input_column=Column(amount) input_table=Table(orders) output_column=Column(total)
preserves_sum(analytics.orders.amount -> total)
  preserves_sum input_column=Column(amount) input_schema=Schema(analytics) input_table=Table(orders) output_column=Column(total)
preserves_sum(Analytics.Orders.Amount -> Total)
  preserves_sum input_column=Column(amount) input_schema=Schema(analytics) input_table=Table(orders) output_column=Column(total)
preserves_sum("MySchema"."Orders"."Amount" -> "Total")
  preserves_sum input_column=Column("Amount") input_schema=Schema("MySchema") input_table=Table("Orders") output_column=Column("Total")
preserves_sum(public."a.b".amount -> total)
  preserves_sum input_column=Column(amount) input_schema=Schema(public) input_table=Table("a.b") output_column=Column(total)
preserves_sum("a.b".amount -> total)
  preserves_sum input_column=Column(amount) input_table=Table("a.b") output_column=Column(total)
preserves_sum(orders.amount -> total, by = (a -> x, b))
  preserves_sum by=Pairs(a -> x, b -> b) input_column=Column(amount) input_table=Table(orders) output_column=Column(total)
preserves_sum(orders.amount -> total, filtered = true)
  preserves_sum filtered=Flag(true) input_column=Column(amount) input_table=Table(orders) output_column=Column(total)
preserves_sum(billing.orders.amount -> total, by = customer_id, filtered = true)
  preserves_sum by=Pairs(customer_id -> customer_id) filtered=Flag(true) input_column=Column(amount) input_schema=Schema(billing) input_table=Table(orders) output_column=Column(total)
"#;

#[test]
fn directive_laws_are_the_law_forms_and_parse_with_and_without_a_bound() {
    let expected = "unique not_null preserves_sum preserves_count no_overlap at_most_once \
                    at_least_once finite";
    assert_eq!(directive_laws(), expected.split(' ').map(LawName::new).collect::<Vec<_>>());

    let laws = [rows(COLUMN_LAWS), cases(TABLE_LAWS)].concat();
    let without_bound = header(laws.iter().map(|[law, _]| law), "SELECT 1");
    assert_header(&without_bound, None, &laws);
    assert_header(&format!("-- @bound 4\n{without_bound}"), Some((4, "@bound 4")), &laws);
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

const NO_LAWS: [[&str; 2]; 0] = [];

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
    "SELECT $$-- @law unique(x)$$",
    "/* outer /* @law unique(x) */ -- @bound 2 */ SELECT 1",
    "-- ordinary comment with -- @law unique(x)\nSELECT 1",
    "SELECT '-- @law unique(x)', \"-- @bound 2\"",
    "SELECT E'it\\'s -- @law unique(x)'",
    "SELECT 1 -- @la\n/* @author */",
];

#[test]
fn header_and_editor_scan_skip_comments_and_literals_and_keep_utf8_byte_spans() {
    let unique_id = ["unique(id)", "unique columns=Columns(id)"];
    let not_null_id = ["not_null(id)", "not_null column=Column(id)"];
    let crlf = "-- plain comment\r\n\
                --\t@bound 4  \t\r\n\
                --   @law not_null(id)  \r\n\
                SELECT id FROM orders\r\n";
    let utf8 = "-- café\n-- @bound 2\n-- @law not_null(id)\nSELECT id FROM orders\n";
    assert_header(INTERLEAVED_COMMENTS, Some((4, "@bound 4")), &[unique_id, not_null_id]);
    assert_header(crlf, Some((4, "@bound 4")), &[not_null_id]);
    assert_header(utf8, Some((2, "@bound 2")), &[not_null_id]);
    assert_header(LITERALS_AND_BODY_COMMENTS, None, &[unique_id]);
    for sql in LITERALS_WITHOUT_DIRECTIVES {
        assert_header(sql, None, &NO_LAWS);
        assert!(scan_directives(sql).is_empty(), "{sql}");
    }

    let directives = parsed(utf8);
    let bound_span = directives.bound_override.map(|(_, span)| span);
    assert_eq!(bound_span, Some(TextSpan { offset: 12, len: 8 }));
    assert_eq!(directives.laws[0].span, TextSpan { offset: 24, len: 17 });
}

/// Malformed directives, each refused with its message.
const MALFORMED_DIRECTIVES: &str = r#"
@law uniq(a) | unknown law `uniq`; expected `unique`, `not_null`, `preserves_sum`, `preserves_count`, `no_overlap`, `at_most_once`, `at_least_once`, or `finite`
@law (a) | expected law kind (`unique`, `not_null`, `preserves_sum`, `preserves_count`, `no_overlap`, `at_most_once`, `at_least_once`, or `finite`)
@law | expected whitespace and law specification after `@law`
@law(id) | expected whitespace and law specification after `@law`
@law; foo | expected whitespace and law specification after `@law`
@bound | expected whitespace and positive integer after `@bound`
@bound 4 extra | invalid `@bound` value `4 extra`; expected a positive integer
@bound -1 | invalid `@bound` value `-1`; expected a positive integer
@bound +4 | invalid `@bound` value `+4`; expected a positive integer
@law no_overlap() | `no_overlap` needs `start`
@law no_overlap(open_time) | `no_overlap` needs `end`
@law no_overlap(a, b, c) | too many arguments for `no_overlap`
@law no_overlap(a, b, by = ()) | expected identifier
@law no_overlap(a, b, by = (x -> y)) | expected `)`
@law unique(id,) | expected identifier
@law unique("") | quoted identifier cannot be empty
@law unique("x | unterminated quoted identifier
@law unique("unterminated) | unterminated quoted identifier
@law unique(id | expected `)`
@law unique("nulls_distinct" = true) | expected `)`
@law unique(id, nulls_distinct = maybe) | invalid `nulls_distinct` value `maybe`; expected `true` or `false`
@law unique(id, nulls_distinct =) | expected `true` or `false` for `nulls_distinct`
@law unique() | `unique` needs `columns`
@law unique(nulls_distinct = true) | `unique` needs `columns`
@law not_null() | `not_null` needs `column`
@law not_null(a, b) | too many arguments for `not_null`
@law unique(id, nulls_distinct = true, amount) | positional argument after an option
@law unique(id, nulls_distinct = true,) | expected identifier
@law unique(id, nulls_distinct = true, nulls_distinct = false) | `nulls_distinct` is given twice
@law unique(id, sorted = true) | `unique` takes no option `sorted`
@law preserves_sum(amount -> total) | expected `.`
@law preserves_sum(orders. -> total) | expected identifier
@law preserves_sum(analytics.orders. -> total) | expected identifier
@law preserves_sum(a.b.c. -> out) | expected identifier
@law preserves_sum(a.b.c. d -> out) | expected identifier
@law preserves_sum(orders.amount total) | expected `->`
@law preserves_sum(db.s.t.c -> total) | catalog-qualified table name is not supported; expected table.column or schema.table.column
@law preserves_sum(db.analytics.orders.amount -> total) | catalog-qualified table name is not supported; expected table.column or schema.table.column
@law preserves_sum("db"."analytics"."orders"."amount" -> total) | catalog-qualified table name is not supported; expected table.column or schema.table.column
@law unique(id) extra | unexpected trailing token `extra`
"#;

/// Multi-line directives refused with a message at a span; `\n` stands for a newline.
const MULTILINE_DIRECTIVE_ERRORS: &str = r#"
-- @law preserves_sum(\n--   orders.amount -> total\n-- @bound 5\nSELECT 1\n | expected `)` | @law preserves_sum(\n--   orders.amount -> total
-- @law unique(\n--   id\n\n-- unrelated comment\nSELECT 1\n | expected `)` | @law unique(\n--   id
-- @law unique(\n--   "unterminated\n--   "other"\n-- )\nSELECT 1\n | unterminated quoted identifier | @law unique(\n--   "unterminated
-- @law unique(\n--   id\n-- ) extra\n-- more\nSELECT 1\n | unexpected trailing token `extra` | @law unique(\n--   id\n-- ) extra
-- @law unique(id) (\n--   more\n-- )\nSELECT 1\n | unexpected trailing token `(` | @law unique(id) (
-- @law(\n--   id\n-- )\nSELECT 1\n | expected whitespace and law specification after `@law` | @law(
-- @law unique)(\n--   id\n-- )\nSELECT 1\n | expected `(` | @law unique)(
-- @law unique(id\n--\nSELECT 1\n | expected `)` | @law unique(id
"#;

#[test]
fn malformed_directives_are_refused_with_their_message_and_full_span() {
    let invalid = |message: &str, span| FrontendError::InvalidDirectiveSyntax {
        message: message.to_owned(),
        span,
    };
    for [directive, message] in rows(MALFORMED_DIRECTIVES) {
        for sql in [
            format!("-- {directive}"),
            format!("-- {directive}\nSELECT 1\n"),
            format!("-- header\n-- {directive}\nSELECT 1\n"),
        ] {
            assert_refused(&sql, directive, |span| invalid(message, span));
        }
    }
    for cells in rows(MULTILINE_DIRECTIVE_ERRORS) {
        let [sql, message, spanned] = cells.map(|cell| cell.replace("\\n", "\n"));
        assert_refused(&sql, &spanned, |span| invalid(&message, span));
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
fn late_block_comment_unknown_and_repeated_or_zero_bound_directives_are_refused_at_their_span() {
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
    let duplicate = "-- @bound 4\n-- @bound 2\n-- @law unique(id)\nSELECT id FROM orders\n";
    assert_refused(duplicate, "@bound 2", |span| FrontendError::DuplicateBoundDirective { span });
    let zero = "-- @bound 0\n-- @law unique(id)\nSELECT id FROM orders\n";
    let expected = |span| FrontendError::InvalidBound { max_bound: 0, span: Some(span) };
    assert_refused(zero, "@bound 0", expected);
}

/// Multi-line laws and their parsed calls: each law line is followed by its indented call; `\n`
/// stands for a newline.
const MULTILINE_LAWS: &str = r"
preserves_sum(\n--    orders.amount -> total_amount,\n--    by = token,\n--    filtered = true\n-- )
  preserves_sum by=Pairs(token -> token) filtered=Flag(true) input_column=Column(amount) input_table=Table(orders) output_column=Column(total_amount)
preserves_sum(\n--   analytics.orders.amount -> total_amount,\n--\n--   by = (\n--     a -> x,\n--     b\n--   )\n-- )
  preserves_sum by=Pairs(a -> x, b -> b) input_column=Column(amount) input_schema=Schema(analytics) input_table=Table(orders) output_column=Column(total_amount)
";

#[test]
fn multiline_laws_span_every_continuation_line() {
    let laws: Vec<[String; 2]> = cases(MULTILINE_LAWS)
        .iter()
        .map(|case| case.map(|line| line.replace("\\n", "\n")))
        .collect();
    let [[filtered, _], [nested, _]] = laws.as_slice() else { panic!("{laws:?}") };
    let sql = format!("-- @law {filtered}\n-- @bound 5\n--   @law {nested}\nSELECT 1\n");
    assert_header(&sql, Some((5, "@bound 5")), &laws);

    let crlf_law = "unique(   \r\n--   \"a)b\"\"(c\",   \r\n--   \"é\"  \r\n-- )";
    let crlf = format!("-- café\r\n-- @law {crlf_law}   ");
    assert_header(&crlf, None, &[[crlf_law, "unique columns=Columns(\"a)b\"\"(c\", \"é\")"]]);
    let quoted_open = "-- @law unique(\"a(b\")\n-- plain comment\nSELECT 1\n";
    assert_header(quoted_open, None, &[["unique(\"a(b\")", "unique columns=Columns(\"a(b\")"]]);
}

#[test]
fn prepare_query_rejects_zero_laws_and_applies_bound_precedence() {
    let prepared = prepare_query("SELECT id, amount FROM orders\n", &catalog(), None);
    assert_eq!(prepared, Err(FrontendError::NoLawsDeclared));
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
fn prepare_query_binds_one_claim_per_directive_in_order_and_across_lines() {
    let laws = [
        "unique(id, nulls_distinct = false)",
        "unique(id, amount, nulls_distinct = true)",
        "not_null(amount)",
        "unique(id)",
    ];
    let prepared = prepare(&catalog(), &header(laws, "SELECT id, amount FROM orders"));
    assert_eq!(labels(&prepared), ["unique(id)", laws[1], laws[2], laws[3]]);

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
    assert_eq!(labels(&prepared), [label]);
}

#[test]
fn directive_tables_resolve_through_the_catalog_and_search_path() {
    let tables = "billing.orders(amount int)\norders(amount int)";
    let search_path_schema = |search_path: &str| {
        parse_schema(&format!("[session]\nsearch_path = {search_path}\n{tables}"))
    };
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
        assert_eq!(labels(&prepare(schema, sql)), [label], "`{sql}`");
    }

    let err = prepare_query(on_path, &search_path_schema(r#"["nope"]"#), None)
        .expect_err("no search_path schema holds orders");
    assert_eq!(span_text(on_path, &err), "@law preserves_sum(orders.amount -> amount)");
    let orders = TableQualifier::unqualified(RelationName::new("orders"));
    assert_eq!(ir_source(&err), &IrError::UnknownTable(orders));
}

/// Laws over [`CATALOG`] refused at their directive: the error kind (an unresolvable argument
/// or the law's own refusal), the law, the query and the message; `\n` stands for a newline.
const REFUSED_LAWS: &str = r"
Ir | not_null(ordr_id) | SELECT id FROM orders | unknown column `ordr_id`
Ir | preserves_sum(\n--   orders.amount -> missing_total,\n--   by = id\n-- ) | SELECT id, SUM(amount) AS total_amount FROM orders GROUP BY id | unknown column `missing_total`
Ir | preserves_sum(analytics.orders.amount -> total) | SELECT id, amount AS total FROM orders | unknown table `analytics.orders`
Ir | preserves_sum(o.amount -> total) | SELECT o.id, o.amount AS total FROM orders AS o | unknown table `o`
Ir | preserves_sum(staging.amount -> total) | WITH staging AS (SELECT id, amount FROM orders)\nSELECT id, amount AS total FROM staging | unknown table `staging`
Ir | preserves_sum(orders.amount -> label) | SELECT id, 'tag' AS label FROM orders | type mismatch in PreservesSum output column: expected INT, found TEXT
Ir | no_overlap(open_time, close_time, by = (token, token)) | SELECT * FROM candles | duplicate column name `token`
Law | finite(status) | SELECT hash, status FROM transactions | `finite`: `status` is INT, but the law needs NUMERIC
Law | foreign_key(a -> t.b) | SELECT id FROM orders | `foreign_key` has no law form
Law | no_overlap(token, close_time) | SELECT * FROM candles | `no_overlap`: `token` is TEXT, which has no ordering
Law | no_overlap(open_date, close_at) | SELECT * FROM candles | `no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP
Law | preserves_count(transactions, by = (block_hash -> status)) | SELECT block_hash, status FROM transactions | `preserves_count`: key `block_hash` is TEXT, but `status` is INT
Law | at_most_once(listed_tokens, by = (symbol -> active)) | SELECT symbol, active FROM listed_tokens | `at_most_once`: key `symbol` is TEXT, but `active` is INT
Law | at_least_once(listed_tokens, by = (symbol -> active)) | SELECT symbol, active FROM listed_tokens | `at_least_once`: key `symbol` is TEXT, but `active` is INT
";

#[test]
fn unresolvable_refused_and_self_join_filtered_laws_are_errors_at_the_directive_line() {
    for cells in rows(REFUSED_LAWS) {
        let [kind, law, select, message] = cells.map(|cell| cell.replace("\\n", "\n"));
        let err = refused_law(&law, &select, &message);
        let is_kind = match kind.as_str() {
            "Ir" => matches!(err, FrontendError::Ir { .. }),
            "Law" => matches!(err, FrontendError::Law { .. }),
            other => panic!("unknown error kind `{other}`"),
        };
        assert!(is_kind, "{err:?}");
    }
    assert_eq!(parsed("-- @law foreign_key(a -> t.b)\nSELECT id FROM orders\n").laws.len(), 1);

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
        let message = format!(
            "`{law}`: `filtered = true` needs a query that reads `public.{table}` once, and this query reads it 2 times"
        );
        let err = refused_law(&format!("{law}({args}, filtered = true)"), select, &message);
        assert!(matches!(err, FrontendError::Law { .. }), "{err:?}");
    }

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

/// No-overlap laws and their parsed calls; each binds with the law as its label.
const NO_OVERLAP_FORMS: &str = "
no_overlap(open_time, close_time) | no_overlap end=Column(close_time) start=Column(open_time)
no_overlap(open_time, close_time, by = token) | no_overlap by=Columns(token) end=Column(close_time) start=Column(open_time)
no_overlap(open_time, close_time, by = (token, interval)) | no_overlap by=Columns(token, interval) end=Column(close_time) start=Column(open_time)
";

#[test]
fn no_overlap_directives_parse_and_bind() {
    let forms = rows::<2>(NO_OVERLAP_FORMS);
    let (laws, calls): (Vec<&str>, Vec<&str>) =
        forms.into_iter().map(|[law, call]| (law, call)).unzip();
    let sql = header(&laws, "SELECT token, interval, open_time, close_time FROM candles");
    assert_eq!(rendered_calls(&sql), calls);
    assert_eq!(labels(&prepare(&catalog(), &sql)), laws);
}

/// Arguments of the bounded laws, each followed by its indented label and parsed fields.
const BOUNDED_FORMS: &str = "
listed_tokens
  public.listed_tokens
  input_table=Table(listed_tokens)
listed_tokens -> match_count
  public.listed_tokens -> match_count
  input_table=Table(listed_tokens) output_column=Column(match_count)
listed_tokens -> match_count, by = (symbol -> token), filtered = true
  public.listed_tokens -> match_count, by = (symbol -> token), filtered = true
  by=Pairs(symbol -> token) filtered=Flag(true) input_table=Table(listed_tokens) output_column=Column(match_count)
listed_tokens, filtered = false
  public.listed_tokens
  filtered=Flag(false) input_table=Table(listed_tokens)
listed_tokens -> match_count, by = symbol, filtered = true
  public.listed_tokens -> match_count, by = symbol, filtered = true
  by=Pairs(symbol -> symbol) filtered=Flag(true) input_table=Table(listed_tokens) output_column=Column(match_count)
";

#[test]
fn at_most_once_and_at_least_once_directives_parse_and_bind() {
    let select =
        "SELECT symbol, symbol AS token, active AS match_count FROM listed_tokens WHERE active = 1";
    let forms = cases::<3>(BOUNDED_FORMS);
    for law in ["at_most_once", "at_least_once"] {
        let sql = header(forms.iter().map(|[args, ..]| format!("{law}({args})")), select);
        let calls: Vec<String> =
            forms.iter().map(|[.., fields]| format!("{law} {fields}")).collect();
        assert_eq!(rendered_calls(&sql), calls);
        let expected: Vec<String> =
            forms.iter().map(|[_, label, _]| format!("{law}({label})")).collect();
        assert_eq!(labels(&prepare(&catalog(), &sql)), expected);
    }
}
