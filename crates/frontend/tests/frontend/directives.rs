use std::fmt::Display;

use sqlws_frontend::{
    FrontendError, PreparedQuery, QueryDirectives, SchemaSpec, TextSpan, directive_help,
    directive_laws, parse_sql_directives, prepare_query, scan_directives,
};
use sqlws_ir::{
    ColumnName, ColumnRef, ColumnType, IrError, NumericTypmod, Piece, SqlType, VerificationBound,
};
use sqlws_laws::{Call, Input, OutputContract, Value};

use crate::common::{
    cases, described_ir_error, ir_source, join_wrapped_cells, parse_schema, rows, span_slice,
    span_text,
};

const CATALOG: &str = "
orders(id int not null, amount int not null)
transactions(hash text not null, block_hash text, status int)
listed_tokens(symbol text not null, active int)
candles(token text, interval int, open_time int, close_time numeric, open_date date, close_at timestamp)
";

fn rendered(call: &Call) -> String {
    let fields = call.fields().map(|(field, value)| format!(" {field}={}", rendered_value(value)));
    call.law().to_string() + &fields.collect::<String>()
}

fn rendered_value(value: &Value) -> String {
    let name = |name: &ColumnName| quoted(name.as_str());
    let pair = |(from, to): &(ColumnName, ColumnName)| format!("{} -> {}", name(from), name(to));
    match value {
        Value::Table(table) => format!("Table({})", quoted(table.as_str())),
        Value::Schema(schema) => format!("Schema({})", quoted(schema.as_str())),
        Value::Column(column) => format!("Column({})", name(column)),
        Value::Columns(columns) => format!("Columns({})", joined(columns.iter().map(name))),
        Value::Output(output) => output.to_string(),
        Value::Reference(path) => format!("Reference({path})"),
        Value::Keyword(word) => (*word).to_owned(),
        Value::Flag(flag) => format!("Flag({flag})"),
        Value::Pairs(pairs) => format!("Pairs({})", joined(pairs.iter().map(pair))),
        Value::Inputs(inputs) => format!("Inputs({})", joined(inputs.iter().map(rendered_input))),
    }
}

fn rendered_input(input: &Input) -> String {
    let schema = input.table.schema.as_ref().map(|schema| quoted(schema.as_str()));
    let column = input.column.as_ref().map(|column| quoted(column.as_str()));
    let parts = [schema, Some(quoted(input.table.name.as_str())), column];
    parts.into_iter().flatten().collect::<Vec<_>>().join(".")
}

fn joined(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(", ")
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

fn labels(prepared: &PreparedQuery) -> Vec<&str> {
    let laws = &prepared.spec.laws;
    for claim in laws {
        assert!(claim.label.on.is_none(), "{claim:?}");
        assert_eq!(claim.label.text.split('(').next(), Some(claim.label.law.as_str()), "{claim:?}");
    }
    laws.iter().map(|claim| claim.label.text.as_str()).collect()
}

const COLUMN_LAWS: &str = r#"
returns(columns = 2) | returns output=columns = 2
returns(player_id, score) | returns output=player_id, score
returns(player_id integer, score integer) | returns output=player_id integer, score integer
returns("ID" int, price DECIMAL(12,2)) | returns output="ID" integer, price numeric(12, 2)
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
no_overlap(open_time, close_time) | no_overlap end=Column(close_time) start=Column(open_time)
no_overlap(open_time, close_time, by = token) | no_overlap by=Columns(token) end=Column(close_time) start=Column(open_time)
no_overlap(open_time, close_time, by = (token, interval)) | no_overlap by=Columns(token, interval) end=Column(close_time) start=Column(open_time)
"#;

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
preserves_sum(orders.amount + Web.Orders."Net" + orders.tax -> total, by = id)
  preserves_sum by=Pairs(id -> id) input_column=Column(amount) input_table=Table(orders) more_inputs=Inputs(web.orders."Net", orders.tax) output_column=Column(total)
preserves_count(orders + web.orders)
  preserves_count input_table=Table(orders) more_inputs=Inputs(web.orders)
preserves_count(orders + web.orders -> n, filtered = true)
  preserves_count filtered=Flag(true) input_table=Table(orders) more_inputs=Inputs(web.orders) output_column=Column(n)
"#;

const LAW_HELP: &str = "
unique | unique(order_id) | order_id
not_null | not_null(amount) | amount
preserves_sum | preserves_sum(orders.amount -> total_amount) | orders, amount, total_amount
preserves_count | preserves_count(orders) | orders
no_overlap | no_overlap(open_time, close_time) | open_time, close_time
at_most_once | at_most_once(orders) | orders
at_least_once | at_least_once(orders) | orders
finite | finite(amount) | amount
returns | returns(order_id integer, amount numeric(12, 2)) | order_id, amount
same_as | same_as(\"prior.sql\") | \"prior.sql\"
on_empty | on_empty(zero) | zero
";

#[test]
fn directive_laws_are_the_law_forms_with_readme_help_whose_examples_parse() {
    let help = directive_help().unwrap();
    let laws: Vec<_> = sqlws_laws::names()
        .into_iter()
        .filter(|law| sqlws_laws::forms(law).unwrap().has(sqlws_laws::Form::Law))
        .collect();
    assert_eq!(directive_laws(), laws);
    assert_eq!(help.len(), laws.len());
    let readme = sqlws_laws::readme_table();
    for (item, law) in help.iter().zip(laws) {
        assert_eq!(item.name, law);
        let row = format!("| `-- @law {}` | {} |", item.signature, item.meaning);
        assert!(readme.lines().any(|line| line == row), "{law}");
        let parsed = parsed(&format!("-- @law {}", item.example));
        assert_eq!(parsed.laws.len(), 1);
        assert_eq!(parsed.laws[0].call.law(), &law);
        if sqlws_laws::params(&law).unwrap().positional.is_empty() {
            assert!(item.arguments.is_empty());
            if sqlws_laws::params(&law).unwrap().options.is_empty() {
                assert_eq!(item.signature, item.example);
            }
            assert_eq!(item.example, format!("{law}()"));
        }
    }
}

#[test]
fn directive_help_keeps_example_arguments_and_their_byte_spans() {
    let help = directive_help().unwrap();
    assert_eq!(help[0].signature, "unique(columns[, nulls_distinct = true])");
    for [law, example, required] in rows::<3>(LAW_HELP) {
        let item = help.iter().find(|item| item.name.as_str() == law).unwrap();
        assert_eq!(item.example, example);
        let identifiers: Vec<_> =
            item.arguments.iter().map(|span| span_slice(example, *span)).collect();
        assert_eq!(identifiers.join(", "), required, "{example}");
    }
}

#[test]
fn laws_parse_with_and_without_a_bound() {
    let laws = [rows(COLUMN_LAWS), cases(TABLE_LAWS)].concat();
    let without_bound = header(laws.iter().map(|[law, _]| law), "SELECT 1");
    assert_header(&without_bound, None, &laws);
    assert_header(&format!("-- @bound 4\n{without_bound}"), Some((4, "@bound 4")), &laws);
}

#[test]
fn default_dialect_folds_names_but_preserves_reference_paths_and_literal_boundaries() {
    let laws = [
        [r#"unique(ORDER_ID, "Order""Id")"#, r#"unique columns=Columns(order_id, "Order""Id")"#],
        [
            r#"same_as("History/Last ""Run"".SQL")"#,
            r#"same_as reference=Reference(History/Last "Run".SQL)"#,
        ],
    ];
    let body = r"SELECT $tag$ -- @bound 9 $tag$, E'it\'s -- @law unique(id)'";
    let sql = header(laws.iter().map(|[law, _]| law), body);
    assert_header(&sql, None, &laws);
    let dialect = catalog().dialect();
    for (query, count) in [(&sql, 2), (&format!("{sql}-- @bound 3"), 3)] {
        assert_eq!(dialect.parse_sql_directives(query), parse_sql_directives(query), "{query}");
        let lines = dialect.scan_directives(query);
        assert_eq!(lines.len(), count, "{query}");
        assert_eq!(lines, scan_directives(query), "{query}");
    }
}

#[test]
fn returns_keeps_width_or_ordered_names_with_optional_types() {
    let name = ColumnName::new;
    let numeric = |p, s| ColumnType::numeric(Some(NumericTypmod::new(p, s).unwrap()));
    let cases = [
        ("columns = 2", OutputContract::Width(2)),
        ("columns", OutputContract::Names(vec![name("columns")])),
        (
            r#"PLAYER_ID, "Score", "a,""b", player_id"#,
            OutputContract::Names(vec![
                name("player_id"),
                name("Score"),
                name("a,\"b"),
                name("player_id"),
            ]),
        ),
        (
            "player_id integer, score INT, score decimal(12, 2)",
            OutputContract::Typed(vec![
                (name("player_id"), SqlType::Int.into()),
                (name("score"), SqlType::Int.into()),
                (name("score"), numeric(12, 2)),
            ]),
        ),
        (
            "a boolean, b BOOL, c text, d date, e timestamp, f timestamptz",
            OutputContract::Typed(vec![
                (name("a"), SqlType::Bool.into()),
                (name("b"), SqlType::Bool.into()),
                (name("c"), SqlType::Text.into()),
                (name("d"), SqlType::Date.into()),
                (name("e"), SqlType::Timestamp.into()),
                (name("f"), SqlType::TimestampTz.into()),
            ]),
        ),
        (
            "\"é)\" NUMERIC (12,\n--   2), x numeric, y decimal(3),\n-- z numeric(2, -3)",
            OutputContract::Typed(vec![
                (name("é)"), numeric(12, 2)),
                (name("x"), ColumnType::numeric(None)),
                (name("y"), numeric(3, 0)),
                (name("z"), numeric(2, -3)),
            ]),
        ),
    ];
    for (args, expected) in cases {
        let directive = format!("@law returns({args})");
        let sql = format!("-- {directive}\nSELECT 1");
        let directives = parsed(&sql);
        let [law] = directives.laws.as_slice() else { panic!("{sql}") };
        assert_eq!(span_slice(&sql, law.span), directive);
        assert_eq!(law.call.get("output"), Some(&Value::Output(expected)), "{sql}");
    }
}

#[test]
fn returns_accepts_all_integer_names_for_count() {
    let schema = parse_schema("players(player_id int not null)");
    for ty in ["int", "integer", "bigint", "int8", "smallint", "int2", "int4", "BiGiNt", "InT8"] {
        let sql = header([format!("returns(n {ty})")], "SELECT COUNT(*) AS n FROM players");
        let prepared = prepare(&schema, &sql);
        assert_eq!(labels(&prepared), ["returns(n integer)"], "{sql}");
        assert!(prepared.spec.laws[0].probes[0].says.0.is_empty(), "{sql}");
    }
}

#[test]
fn returns_accepts_varchar_for_nullable_text() {
    let schema = parse_schema("players(name text)");
    for ty in ["varchar", "VaRcHaR"] {
        let sql = header([format!("returns(name {ty})")], "SELECT name FROM players");
        let prepared = prepare(&schema, &sql);
        assert!(prepared.output_schema.columns[0].nullable);
        assert_eq!(labels(&prepared), ["returns(name text)"], "{sql}");
        assert!(prepared.spec.laws[0].probes[0].says.0.is_empty(), "{sql}");
    }
}

#[test]
fn returns_reports_type_mismatches_using_canonical_names() {
    let schema = parse_schema("players(name text)");
    for (ty, expression, reason) in [
        ("varchar", "COUNT(*)", "column 1 (n) has type integer, expected text"),
        ("bigint", "name", "column 1 (n) has type text, expected integer"),
    ] {
        let query = format!("SELECT {expression} AS n FROM players WHERE FALSE");
        let sql = header([format!("returns(n {ty})")], &query);
        let prepared = prepare(&schema, &sql);
        assert_eq!(
            prepared.spec.laws[0].probes[0].says.0,
            [Piece::Text(reason.to_owned())],
            "{sql}"
        );
    }
}

#[test]
fn returns_lists_supported_types_and_preserves_the_unknown_spelling() {
    let supported = "`integer` (`int`, `bigint`, `int8`, `smallint`, `int2`, `int4`), \
                     `text` (`varchar`), `boolean` (`bool`), `date`, `timestamp`, `timestamptz`, \
                     and `numeric` (`decimal`)";
    for ty in ["uuid", "opaque", "UuId"] {
        let directive = format!("@law returns(id {ty})");
        let sql = format!("-- {directive}\nSELECT 1 AS id");
        assert_refused(&sql, &directive, |span| FrontendError::InvalidDirectiveSyntax {
            message: format!("unsupported output type `{ty}`. Supported types are {supported}"),
            span,
        });
    }
}

#[test]
fn returns_keeps_cte_labels_separate_from_their_column_positions() {
    let schema = parse_schema("players(player_id int, nickname text)");
    let cte = r#"WITH t AS (
        SELECT player_id AS "__sqlws_output_1", nickname AS x, player_id AS x
        FROM players
    )"#;
    let query = format!(r#"{cte} SELECT "__sqlws_output_1" AS value FROM t"#);
    let sql = header(["returns(value integer)", "returns(value text)"], &query);
    let checked = prepare(&schema, &sql);
    assert!(checked.spec.laws[0].probes[0].says.0.is_empty());
    assert!(!checked.spec.laws[1].probes[0].says.0.is_empty());
    for star in ["*", "t.*"] {
        let query = format!("{cte} SELECT {star} FROM t");
        let sql = header([r#"returns("__sqlws_output_1" integer, x text, x integer)"#], &query);
        let checked = prepare(&schema, &sql);
        assert!(checked.spec.laws[0].probes[0].says.0.is_empty());
    }
    for name in ["x", "t.x", "__sqlws_output_0", "t.__sqlws_output_2"] {
        let query = format!("{cte} SELECT {name} FROM t");
        let sql = header(["returns(columns = 1)"], &query);
        assert!(prepare_query(&sql, &schema, None).is_err(), "{query}");
    }
}

#[test]
fn returns_allows_repeated_sort_aliases_only_for_the_same_expression() {
    let schema = catalog();
    for select in ["id AS x, id AS x", "id AS x, (id) AS x", "id::text AS x, id::text AS x"] {
        let query = format!("SELECT {select} FROM orders ORDER BY x");
        let sql = header(["returns(x, x)"], &query);
        prepare(&schema, &sql);
    }
    for select in [
        "id AS x, amount AS x",
        "id::text AS x, amount::text AS x",
        "NULL::integer AS x, NULL::bigint AS x",
        "orders.*, id::text AS x, amount::text AS x",
    ] {
        let query = format!("SELECT {select} FROM orders ORDER BY x");
        let sql = header(["returns(x, x)"], &query);
        assert!(prepare_query(&sql, &schema, None).is_err(), "{query}");
    }
}

#[test]
fn returns_orders_repeated_labels_by_their_expanded_source_column() {
    let schema = parse_schema("t(id int, n int)\nu(id int)");
    for (projection, names) in [
        ("t.*, id AS id", "id, n, id"),
        ("id, *", "id, id, n"),
        ("id AS id, t.id", "id, id"),
        ("t.*, t.*", "id, n, id, n"),
        ("t.id, (id) AS id, t.*", "id, id, id, n"),
    ] {
        let body = format!("SELECT {projection} FROM t ORDER BY id");
        let sql = header([format!("returns({names})")], &body);
        let prepared = prepare(&schema, &sql);
        assert!(prepared.spec.laws[0].probes[0].says.0.is_empty(), "{body}");
    }
    for body in [
        "SELECT t.*, n AS id FROM t ORDER BY id",
        "SELECT t.*, u.id FROM t JOIN u ON t.id = u.id ORDER BY id",
        "SELECT t.id, u.id FROM t LEFT JOIN u USING (id) ORDER BY id",
        "SELECT t.*, id::text AS id FROM t ORDER BY id",
        "SELECT t.*, id::text AS x, n::text AS x FROM t ORDER BY x",
    ] {
        let err =
            prepare_query(&header(["returns(columns = 3)"], body), &schema, None).unwrap_err();
        assert!(err.to_string().contains("ambiguous ORDER BY alias"), "{body}: {err}");
    }
}

#[test]
fn returns_folds_only_literal_signs_at_the_bigint_boundary() {
    let schema = parse_schema("t(id int)");
    for (expression, expected) in [
        ("-9223372036854775808", SqlType::Int),
        ("-(-9223372036854775808)", SqlType::Numeric),
        ("-(-(-9223372036854775808))", SqlType::Int),
        ("-(-(-9_223_372_036_854_775_808))", SqlType::Int),
        ("-(-(-9223372036854775809))", SqlType::Numeric),
        ("-(-(-9223372036854775807))", SqlType::Int),
        ("-(-(-9223372036854775808.0))", SqlType::Numeric),
        ("-((-9223372036854775808.0)::bigint)", SqlType::Int),
    ] {
        let body = format!("SELECT {expression} AS n FROM t");
        let sql = header(["returns(n integer)", "returns(n numeric)"], &body);
        let prepared = prepare(&schema, &sql);
        let matches = |index: usize| prepared.spec.laws[index].probes[0].says.0.is_empty();
        assert_eq!(matches(0), expected == SqlType::Int, "{body}");
        assert_eq!(matches(1), expected == SqlType::Numeric, "{body}");
    }
}

#[test]
fn returns_checks_the_visible_descriptor_without_loosening_value_laws() {
    let schema = parse_schema("players(id int, score int, bonus numeric(12,2))");
    let query = "-- @law returns(id integer, id text, bonus numeric)\n\
                 SELECT id, score::text AS id, bonus::numeric AS bonus FROM players";
    let prepared = prepare(&schema, query);
    let columns = &prepared.output_schema.columns;
    assert_eq!(columns.len(), 3);
    assert_eq!(columns[0].name, columns[1].name);
    assert_eq!(columns[0].ty.sql, SqlType::Int);
    assert_eq!(columns[1].ty.sql, SqlType::Text);
    assert_eq!(columns[2].ty, ColumnType::numeric(None));

    for body in [
        "SELECT missing::text AS score FROM players",
        "SELECT score::date AS score FROM players",
        "SELECT score::text AS score, COUNT(*) AS n FROM players",
        "SELECT score::text AS score FROM players WHERE missing = 1",
        "SELECT id AS a, score AS a FROM players ORDER BY a",
        "-- @law not_null(score)\nSELECT score::text AS score FROM players",
    ] {
        let query = format!("-- @law returns(score text)\n{body}");
        assert!(prepare_query(&query, &schema, None).is_err(), "{query}");
    }
    let mixed = "-- @law returns(id integer)\n-- @law not_null(id)\nSELECT id FROM players";
    assert_eq!(labels(&prepare(&schema, mixed)), ["returns(id integer)", "not_null(id)"]);
}

#[test]
fn editor_distinguishes_output_names_width_and_signed_scale() {
    use sqlws_frontend::DirectiveTokenKind::{Identifier, Number, Operator, Option};

    let sql = "-- @law returns(columns = 2)\n-- @law returns(columns numeric(12, -2))";
    let lines = scan_directives(sql);
    let tokens: Vec<_> = lines
        .iter()
        .flat_map(|line| line.tokens.iter().skip(2))
        .map(|token| (token.kind, span_slice(sql, token.span)))
        .collect();
    assert_eq!(
        tokens,
        [
            (Option, "columns"),
            (Operator, "="),
            (Number, "2"),
            (Identifier, "columns"),
            (Identifier, "numeric"),
            (Number, "12"),
            (Number, "-2"),
        ]
    );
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
}

const MALFORMED_DIRECTIVES: &str = r#"
@law uniq(a) | unknown law `uniq`; expected <directive-laws>
@law (a) | expected law kind (<directive-laws>)
@law returns() | `returns` needs `output`
@law returns(columns = ) | expected a positive integer for `columns`
@law returns(columns = 0) | expected a positive integer for `columns`
@law returns(columns = -1) | expected a positive integer for `columns`
@law returns(columns = +2) | expected a positive integer for `columns`
@law returns(columns = 1.5) | expected a positive integer for `columns`
@law returns(columns = 18446744073709551616) | expected a positive integer for `columns`
@law returns(columns = 2, score) | expected `)`
@law returns(names = (id, score), types = (int, int)) | `returns` takes no option `names`
@law returns(columns = (id, score), types = (int, int)) | expected a positive integer for `columns`
@law returns(id, score, types = (int, int)) | expected `)`
@law returns(id integer, score) | give a type for every output column or omit all types
@law returns(id, score integer) | give a type for every output column or omit all types
@law returns(name varchar(32)) | `varchar(n)` is unsupported. Use `varchar` or `text`
@law returns(name VarChar (32)) | `varchar(n)` is unsupported. Use `varchar` or `text`
@law returns("id"integer) | expected `)`
@law returns(score numeric()) | expected an unsigned integer precision
@law returns(score numeric(-1)) | expected an unsigned integer precision
@law returns(score numeric(0)) | NUMERIC precision 0 must be between 1 and 1000
@law returns(score numeric(1001, 2)) | NUMERIC precision 1001 must be between 1 and 1000
@law returns(score decimal(1, -1001)) | NUMERIC scale -1001 must be between -1000 and 1000
@law returns(score numeric(12,)) | expected an integer scale
@law returns(score numeric(12, 2) | expected `)`
@law returns(score numeric(12, 2, 1)) | expected `)`
@law returns(score text(8)) | expected `)`
@law returns(id,) | expected identifier
@law returns(id) extra | unexpected trailing token `extra`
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
@law deterministic(id) | too many arguments for `deterministic`
@law deterministic(by = id) | `deterministic` takes no option `by`
@law on_empty() | expected `zero`, `null`, or `no_rows`
@law on_empty(none) | expected `zero`, `null`, or `no_rows`
@law on_empty(0) | expected `zero`, `null`, or `no_rows`
@law on_empty("zero") | expected `zero`, `null`, or `no_rows`
@law on_empty('null') | expected `zero`, `null`, or `no_rows`
@law on_empty(zero, null) | too many arguments for `on_empty`
@law on_empty(expected = zero) | `on_empty` takes no option `expected`
@law safe_division | expected `(`
@law safe_division(games) | too many arguments for `safe_division`
@law safe_division(by = games) | `safe_division` takes no option `by`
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
@law preserves_sum(orders.amount + -> total) | expected identifier
@law preserves_sum(orders.amount + web.total + -> total) | expected identifier
@law preserves_sum(+ orders.amount -> total) | expected identifier
@law preserves_sum(orders.amount + web -> total) | expected `.`
@law preserves_sum(orders.amount, web.total -> total) | expected `->`
@law preserves_sum(orders.amount - web.total -> total) | expected `->`
@law preserves_count(orders +) | expected identifier
@law preserves_count(orders, web) | too many arguments for `preserves_count`
@law unique(id + amount) | expected `)`
@law unique(id) extra | unexpected trailing token `extra`
@law same_as(prior) | expected a double-quoted query path such as "prior.sql"
@law same_as("") | expected a double-quoted query path such as "prior.sql"
@law same_as('prior.sql') | expected a double-quoted query path such as "prior.sql"
@law same_as("prior.sql", "other.sql") | too many arguments for `same_as`
"#;

#[test]
fn malformed_directives_are_refused_with_their_message_and_full_span() {
    let invalid = |message: &str, span| FrontendError::InvalidDirectiveSyntax {
        message: message.to_owned(),
        span,
    };
    let names: Vec<_> = directive_laws().into_iter().map(|law| format!("`{law}`")).collect();
    let (last, rest) = names.split_last().unwrap();
    let choices = format!("{}, or {last}", rest.join(", "));
    for [directive, message] in rows(MALFORMED_DIRECTIVES) {
        let message = message.replace("<directive-laws>", &choices);
        for sql in [
            format!("-- {directive}"),
            format!("-- {directive}\nSELECT 1\n"),
            format!("-- header\n-- {directive}\nSELECT 1\n"),
        ] {
            assert_refused(&sql, directive, |span| invalid(&message, span));
        }
    }
}

const REFUSED_DIRECTIVES: &str = r#"
after | SELECT id FROM orders\n-- @law unique(id)\n | @law unique(id)
after | SELECT id FROM orders -- @bound 4  \r\n | @bound 4
after | SELECT id FROM orders\n-- @law | @law
after | SELECT id FROM orders\n-- @bound | @bound
after | SELECT id FROM orders\n-- @law(id) | @law(id)
after | SELECT id FROM orders\n-- @law; foo | @law; foo
after | SELECT id FROM orders;\n-- @law not_null(\n--   id\n-- )\n | @law not_null(\n--   id\n-- )
after | SELECT E'trailing \\' -- @law unique(id)\nFROM orders | @law unique(id)
after | SELECT E'foo'\n-- @law unique(id)\n'bar' FROM orders | @law unique(id)
after | SELECT E'foo'\n-- @bound 4\n'bar' FROM orders | @bound 4
after | SELECT E'foo' 'it\' -- @law unique(id)\n' FROM orders | @law unique(id)
after | SELECT $$body$$ -- @law unique(id)\nFROM orders | @law unique(id)
after | SELECT $é$body$é$ -- @law unique(id) | @law unique(id)
after | SELECT id FROM orders WHERE id = $1 AND amount = $2 -- @bound 3 | @bound 3
after | SELECT fooE'it\' -- @law unique(id)\nFROM orders | @law unique(id)
after | SELECT a$b$ FROM orders -- @law unique(id) | @law unique(id)
after | SELECT café$tag$ FROM orders -- @law unique(id) | @law unique(id)
after | SELECT é$tag$ FROM orders -- @law unique(id) | @law unique(id)
block | /* @law */\nSELECT id FROM orders\n | /* @law */
block | /* @law unique(id) */\nSELECT id FROM orders\n | /* @law unique(id) */
block | /* @law unique(id) | /* @law unique(id)
block | SELECT id FROM orders\n/* @law */\n | /* @law */
block | SELECT id FROM orders /* @bound 4 */\n | /* @bound 4 */
block | SELECT id FROM orders /* @bound 4 | /* @bound 4
block | SELECT E'foo'\n/* @law unique(id) */\n'bar' FROM orders | /* @law unique(id) */
unknown laws | -- @laws unique(id)\nSELECT id FROM orders\n | @laws unique(id)
unknown not_null | -- @not_null\nSELECT id FROM orders\n | @not_null
unknown not_null | -- @not_null(id)\nSELECT id FROM orders\n | @not_null(id)
duplicate | -- @bound 4\n-- @bound 2\n-- @law unique(id)\nSELECT id FROM orders\n | @bound 2
zero | -- @bound 0\n-- @law unique(id)\nSELECT id FROM orders\n | @bound 0
syntax expected `)` | -- @law preserves_sum(\n--   orders.amount -> total\n-- @bound 5\nSELECT 1\n | @law preserves_sum(\n--   orders.amount -> total
syntax expected `)` | -- @law unique(\n--   id\n\n-- unrelated comment\nSELECT 1\n | @law unique(\n--   id
syntax unterminated quoted identifier | -- @law unique(\n--   "unterminated\n--   "other"\n-- )\nSELECT 1\n | @law unique(\n--   "unterminated
syntax unexpected trailing token `extra` | -- @law unique(\n--   id\n-- ) extra\n-- more\nSELECT 1\n | @law unique(\n--   id\n-- ) extra
syntax unexpected trailing token `(` | -- @law unique(id) (\n--   more\n-- )\nSELECT 1\n | @law unique(id) (
syntax expected whitespace and law specification after `@law` | -- @law(\n--   id\n-- )\nSELECT 1\n | @law(
syntax expected `(` | -- @law unique)(\n--   id\n-- )\nSELECT 1\n | @law unique)(
syntax expected `)` | -- @law unique(id\n--\nSELECT 1\n | @law unique(id
syntax give a type for every output column or omit all types | -- @law returns(\n--   "ID" integer,\n--   score\n-- )\nSELECT 1 | @law returns(\n--   "ID" integer,\n--   score\n-- )
"#;

#[test]
fn late_block_unknown_syntax_and_bad_bound_directives_are_refused_at_their_span() {
    for cells in rows(REFUSED_DIRECTIVES) {
        let [kind, sql, spanned] = cells.map(|cell| cell.replace("\\n", "\n").replace("\\r", "\r"));
        let (kind, detail) = kind.split_once(' ').unwrap_or((&kind, ""));
        let expected = |span| match (kind, detail) {
            ("after", "") => FrontendError::DirectiveAfterSql { span },
            ("block", "") => FrontendError::UnsupportedDirectiveStyle { span },
            ("unknown", name) => FrontendError::UnknownDirective { name: name.to_owned(), span },
            ("syntax", message) => {
                FrontendError::InvalidDirectiveSyntax { message: message.to_owned(), span }
            }
            ("duplicate", "") => FrontendError::DuplicateBoundDirective { span },
            ("zero", "") => FrontendError::InvalidBound { max_bound: 0, span: Some(span) },
            (other, detail) => panic!("unknown error kind `{other} {detail}`"),
        };
        assert_refused(&sql, &spanned, expected);
    }
}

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
    let schema_five = parse_schema(&format!("max_bound = 5\n{CATALOG}"));
    let without_bound = "-- @law unique(id)\nSELECT id, amount FROM orders\n";
    let with_bound = "-- @bound 7\n-- @law unique(id)\nSELECT id, amount FROM orders\n";
    let cli_bound = VerificationBound::new(9).expect("test bound must be non-zero");
    let cases = [
        (&catalog(), without_bound, None, 3),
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
fn cutoff_coverage_uses_the_resolved_bound_and_the_relevant_law_span() {
    let schema = parse_schema("max_bound = 5\nt(id int, score int)");
    let query = "SELECT id FROM t ORDER BY score LIMIT 3";
    for (file, cli, effective) in [
        ("", None, 5),
        ("-- @bound 3\n", None, 3),
        ("-- @bound 3\n", Some(4), 4),
        ("-- @bound 4\n", Some(2), 2),
    ] {
        let laws = ["on_empty(no_rows)", "deterministic()", "unique(id)"];
        let sql = format!("{file}{}", header(laws, query));
        let result = prepare_query(&sql, &schema, cli.and_then(VerificationBound::new));
        if effective > 3 {
            assert_eq!(result.unwrap().spec.max_bound.get(), effective);
        } else {
            let error = result.unwrap_err();
            assert_eq!(span_text(&sql, &error), "@law deterministic()");
            assert!(error.to_string().contains(&format!("bound {effective}")), "{error}");
            assert!(error.to_string().contains("--bound 4"), "{error}");
        }
    }
    let ordinary = header(["on_empty(no_rows)", "unique(id)", "safe_division()"], query);
    prepare_query(&ordinary, &schema, Some(VerificationBound::MIN)).unwrap();
    let mixed = header(["safe_division()", "deterministic()"], query);
    let error = prepare_query(&mixed, &schema, Some(VerificationBound::MIN)).unwrap_err();
    assert_eq!(span_text(&mixed, &error), "@law deterministic()");
    assert!(error.to_string().contains("--bound 4"), "{error}");
}

#[test]
fn cutoff_coverage_finds_the_first_sufficient_bound_for_each_plan() {
    let schema = parse_schema("t(id int, k int)\nu(id int)");
    let cases = [
        ("SELECT DISTINCT k FROM t WHERE k IS NULL ORDER BY k LIMIT 3", 4),
        ("SELECT k, SUM(id) AS n FROM t GROUP BY k ORDER BY n LIMIT 3", 4),
        ("SELECT k FROM t GROUP BY k ORDER BY k LIMIT 3", 4),
        ("SELECT t.id FROM t JOIN u ON TRUE ORDER BY t.id LIMIT 3", 2),
        ("SELECT t.id FROM t LEFT JOIN u ON TRUE ORDER BY t.id LIMIT 9", 4),
        ("SELECT id FROM t WHERE id IN (SELECT id FROM u) ORDER BY k LIMIT 5", 6),
        ("SELECT id FROM t WHERE NOT EXISTS (SELECT 1 FROM u) ORDER BY k LIMIT 5", 6),
        ("SELECT id FROM t WHERE id = (SELECT id FROM u ORDER BY id LIMIT 1)", 2),
        (
            "WITH c AS (SELECT id FROM t ORDER BY k LIMIT 5) \
             SELECT id FROM c ORDER BY id LIMIT 2",
            6,
        ),
        (
            "WITH c AS (SELECT id FROM t ORDER BY k LIMIT 3) \
             SELECT COUNT(*) AS n FROM c ORDER BY n LIMIT 1",
            4,
        ),
        (
            "WITH c AS MATERIALIZED (SELECT id FROM t ORDER BY k LIMIT 4) \
             SELECT a.id FROM c a JOIN c b ON a.id = b.id",
            5,
        ),
        (
            "WITH c AS (SELECT id FROM t ORDER BY id LIMIT 2) \
             SELECT c.id FROM c JOIN u ON TRUE ORDER BY c.id LIMIT 10",
            6,
        ),
        (
            "WITH c AS (SELECT id FROM u ORDER BY id LIMIT 0) \
             SELECT t.id FROM t LEFT JOIN c ON TRUE ORDER BY t.id LIMIT 3",
            4,
        ),
        (
            "WITH c AS (SELECT id FROM u WHERE id = (SELECT id FROM u ORDER BY id LIMIT 0)) \
             SELECT t.id FROM t LEFT JOIN c ON TRUE ORDER BY t.k LIMIT 3",
            4,
        ),
    ];
    for (query, required) in cases {
        let sql = header(["deterministic()"], query);
        let check = |n| prepare_query(&sql, &schema, VerificationBound::new(n));
        let error = check(required - 1).expect_err(query);
        assert!(error.to_string().contains(&format!("--bound {required}")), "{sql}: {error}");
        assert_eq!(check(required).unwrap().spec.max_bound.get(), required, "{sql}");
    }
}

#[test]
fn large_cutoffs_find_the_minimum_bound_without_overflow() {
    let schema = parse_schema("t(id int)");
    for (from, required) in [
        ("t", 9_223_372_036_854_775_808_u64),
        ("t JOIN t b ON TRUE", 3_037_000_500),
        ("t JOIN t b ON TRUE JOIN t c ON TRUE", 2_097_152),
    ] {
        let query = format!("SELECT t.id FROM {from} ORDER BY t.id LIMIT {}", i64::MAX);
        let sql = header(["deterministic()"], &query);
        let error = prepare_query(&sql, &schema, None).unwrap_err();
        let FrontendError::InsufficientCutoffBound { required: actual, .. } = error else {
            panic!("{error}");
        };
        assert_eq!(actual.map(VerificationBound::get), usize::try_from(required).ok(), "{sql}");
        if actual.is_none() {
            assert!(error.to_string().contains("platform maximum"), "{error}");
        }
    }
}

#[test]
fn redundant_cutoffs_and_queries_without_rows_do_not_require_a_larger_bound() {
    let schema = parse_schema("t(id int, k int)");
    for query in [
        "SELECT id FROM t ORDER BY k LIMIT 0",
        "SELECT COUNT(*) AS n FROM t WHERE FALSE ORDER BY n LIMIT 1",
        "WITH c AS (SELECT id FROM t ORDER BY k LIMIT 2) SELECT id FROM c ORDER BY id LIMIT 9",
        "WITH c AS (SELECT id FROM t ORDER BY k LIMIT 0) \
         SELECT t.id FROM t JOIN c ON TRUE ORDER BY t.id LIMIT 3",
        "WITH c AS (SELECT id FROM t WHERE id = (SELECT id FROM t ORDER BY id LIMIT 0)) \
         SELECT id FROM c ORDER BY id LIMIT 3",
        "SELECT k FROM t WHERE FALSE ORDER BY k LIMIT 2",
        "SELECT k FROM t WHERE k IS NULL ORDER BY k LIMIT 2",
    ] {
        let prepared = prepare(&schema, &header(["deterministic()"], query));
        assert_eq!(prepared.spec.max_bound.get(), 3);
    }
}

#[test]
fn same_as_reports_the_largest_required_bound_across_queries_and_references() {
    let schema = catalog();
    let query = "SELECT a.id FROM orders a JOIN orders b ON TRUE ORDER BY a.id LIMIT 9";
    let first = "same_as(\"first.sql\")";
    let second = "same_as(\"second.sql\")";
    let load = |path: &str| {
        let count = if path == "first.sql" { 6 } else { 5 };
        Ok(format!(
            "-- @bound 1\nWITH c AS (SELECT id FROM orders ORDER BY id LIMIT {count}) \
             SELECT id FROM c ORDER BY id LIMIT 2"
        ))
    };
    for laws in [[first, second], [second, first]] {
        let sql = header(laws, query);
        let check = |bound| sqlws_frontend::prepare_query_with_loader(&sql, &schema, bound, load);
        let error = check(None).unwrap_err();
        assert_eq!(span_text(&sql, &error), "@law same_as(\"first.sql\")");
        for detail in ["first.sql", "LIMIT 6", "bound 3", "--bound 7"] {
            assert!(error.to_string().contains(detail), "{error}");
        }
        let prepared = check(VerificationBound::new(7)).unwrap();
        assert_eq!(prepared.spec.max_bound.get(), 7);
        assert!(prepared.spec.laws.iter().all(|law| law.prerequisite.is_some()));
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

    let law = "preserves_sum(\n--   orders.amount -> total_amount,\n--   by = id\n-- )";
    let select = "SELECT id, SUM(amount) AS total_amount FROM orders GROUP BY id";
    let prepared = prepare(&catalog(), &format!("-- @law {law}\n-- @bound 4\n{select}\n"));
    assert_eq!(prepared.spec.max_bound.get(), 4);
    let label = "preserves_sum(public.orders.amount -> total_amount, by = id)";
    assert_eq!(labels(&prepared), [label]);
}

const RESOLVED_TABLES: &str = r#"
default | preserves_sum(orders.amount -> amount) | preserves_sum(public.orders.amount -> amount)
default | preserves_sum(public.orders.amount -> amount) | preserves_sum(public.orders.amount -> amount)
["billing", "public"] | preserves_sum(orders.amount -> amount) | preserves_sum(billing.orders.amount -> amount)
["nope", "billing", "public"] | preserves_sum(orders.amount -> amount) | preserves_sum(billing.orders.amount -> amount)
["nope", "public"] | preserves_sum(orders.amount -> amount) | preserves_sum(public.orders.amount -> amount)
["public"] | preserves_sum(billing.orders.amount -> amount) | preserves_sum(billing.orders.amount -> amount)
["billing", "public"] | preserves_sum(orders.amount + public.orders.amount -> amount) | preserves_sum(billing.orders.amount + public.orders.amount -> amount)
default | preserves_count(orders + billing.orders) | preserves_count(public.orders + billing.orders)
default | preserves_count(orders + orders) | preserves_count(public.orders + public.orders)
default | preserves_count(orders + nope.orders) | err: unknown table nope.orders
["nope"] | preserves_sum(orders.amount -> amount) | err: unknown table orders
["nope"] | preserves_sum(billing.orders.amount + orders.amount -> amount) | err: unknown table orders
["nope"] | preserves_sum(nope.orders.amount -> amount) | err: unknown table nope.orders
"#;

#[test]
fn directive_tables_resolve_through_the_search_path_unless_qualified() {
    for [search_path, law, expected] in rows(RESOLVED_TABLES) {
        let session = match search_path {
            "default" => String::new(),
            path => format!("[session]\nsearch_path = {path}\n"),
        };
        let schema =
            parse_schema(&format!("{session}billing.orders(amount int)\norders(amount int)"));
        let sql = header([law], "SELECT amount FROM public.orders");
        match (prepare_query(&sql, &schema, None), expected.strip_prefix("err: ")) {
            (Ok(prepared), None) => assert_eq!(labels(&prepared), [expected], "`{sql}`"),
            (Err(err), Some(error)) => {
                assert_eq!(span_text(&sql, &err), format!("@law {law}"), "`{sql}`");
                assert_eq!(ir_source(&err), &described_ir_error(error), "`{sql}`");
            }
            (prepared, _) => panic!("`{sql}` gave {prepared:?}, expected {expected}"),
        }
    }
}

const REFUSED_LAWS: &str = r"
Ir | not_null(ordr_id) | SELECT id FROM orders | unknown column `ordr_id`
Ir | preserves_sum(\n--   orders.amount -> missing_total,\n--   by = id\n-- ) | SELECT id, SUM(amount) AS total_amount FROM orders GROUP BY id | unknown column `missing_total`
Ir | preserves_sum(analytics.orders.amount -> total) | SELECT id, amount AS total FROM orders | unknown table `analytics.orders`
Ir | preserves_sum(o.amount -> total) | SELECT o.id, o.amount AS total FROM orders AS o | unknown table `o`
Ir | preserves_sum(staging.amount -> total) | WITH staging AS (SELECT id, amount FROM orders)\nSELECT id, amount AS total FROM staging | unknown table `staging`
Ir | preserves_sum(orders.amount -> label) | SELECT id, 'tag' AS label FROM orders | type mismatch in PreservesSum output column: expected INT, found TEXT
Ir | preserves_sum(orders.amount + missing.amount -> total) | SELECT amount AS total FROM orders | unknown table `missing`
Ir | preserves_sum(orders.amount + transactions.amount -> total) | SELECT amount AS total FROM orders | unknown column `public.transactions.amount`
Ir | preserves_sum(orders.amount + transactions.hash -> total) | SELECT amount AS total FROM orders | type mismatch in PreservesSum input column: expected INT, found TEXT
Ir | preserves_sum(orders.amount + transactions.status -> total, by = id) | SELECT id, amount AS total FROM orders | unknown column `public.transactions.id`
Ir | preserves_count(transactions + orders, by = hash) | SELECT hash FROM transactions | unknown column `public.orders.hash`
Ir | no_overlap(open_time, close_time, by = (token, token)) | SELECT * FROM candles | duplicate column name `token`
Law | finite(hash) | SELECT hash, status FROM transactions | `finite`: `hash` is TEXT, but the law needs INT or NUMERIC
Law | foreign_key(a -> t.b) | SELECT id FROM orders | `foreign_key` has no law form
Law | no_overlap(token, close_time) | SELECT * FROM candles | `no_overlap`: `token` is TEXT, which has no ordering
Law | no_overlap(open_date, close_at) | SELECT * FROM candles | `no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP
Law | preserves_count(transactions, by = (block_hash -> status)) | SELECT block_hash, status FROM transactions | `preserves_count`: key `block_hash` is TEXT, but `status` is INT
Law | at_most_once(listed_tokens, by = (symbol -> active)) | SELECT symbol, active FROM listed_tokens | `at_most_once`: key `symbol` is TEXT, but `active` is INT
Law | at_least_once(listed_tokens, by = (symbol -> active)) | SELECT symbol, active FROM listed_tokens | `at_least_once`: key `symbol` is TEXT, but `active` is INT
Law | preserves_sum(orders.amount -> amount, filtered = true) | SELECT a.amount FROM orders a JOIN orders b ON a.id = b.id WHERE a.amount > 0
  => `preserves_sum`: `filtered = true` needs a query that reads `public.orders` once, and this query reads it 2 times
Law | preserves_sum(orders.amount + transactions.status -> total, filtered = true) | SELECT COALESCE((SELECT SUM(amount) FROM orders), 0) + COALESCE((SELECT SUM(a.status) FROM transactions a JOIN transactions b ON a.hash = b.hash), 0) AS total
  => `preserves_sum`: `filtered = true` needs a query that reads `public.transactions` once, and this query reads it 2 times
Law | preserves_count(transactions, filtered = true) | SELECT a.hash FROM transactions a JOIN transactions b ON a.hash = b.hash WHERE a.status = 1
  => `preserves_count`: `filtered = true` needs a query that reads `public.transactions` once, and this query reads it 2 times
Law | at_most_once(transactions, filtered = true) | SELECT a.hash FROM transactions a JOIN transactions b ON a.hash = b.hash WHERE a.status = 1
  => `at_most_once`: `filtered = true` needs a query that reads `public.transactions` once, and this query reads it 2 times
Law | at_least_once(transactions, filtered = true) | SELECT a.hash FROM transactions a JOIN transactions b ON a.hash = b.hash WHERE a.status = 1
  => `at_least_once`: `filtered = true` needs a query that reads `public.transactions` once, and this query reads it 2 times
";

#[test]
fn unresolvable_refused_and_self_join_filtered_laws_are_errors_at_the_directive_line() {
    for cells in rows(&join_wrapped_cells(REFUSED_LAWS)) {
        let [kind, law, select, message] = cells.map(|cell| cell.replace("\\n", "\n"));
        let sql = format!("-- @law {law}\n{select}\n");
        let err = prepare_query(&sql, &catalog(), None).expect_err(&sql);
        assert_eq!(span_text(&sql, &err), format!("@law {law}"), "`{sql}`");
        assert_eq!(err.to_string(), message, "`{sql}`");
        let is_kind = match kind.as_str() {
            "Ir" => matches!(err, FrontendError::Ir { .. }),
            "Law" => matches!(err, FrontendError::Law { .. }),
            other => panic!("unknown error kind `{other}`"),
        };
        assert!(is_kind, "{err:?}");
    }
    assert_eq!(parsed("-- @law foreign_key(a -> t.b)\nSELECT id FROM orders\n").laws.len(), 1);

    let sql = "-- verify orders projection\n\
               -- @law unique(id)\n\
               -- @law not_null(missing_col)\n\
               SELECT id, amount FROM orders\n";
    let err = prepare_query(sql, &catalog(), None).expect_err("missing column should fail");
    assert_eq!(span_text(sql, &err), "@law not_null(missing_col)");
    let missing = ColumnRef::unqualified(ColumnName::new("missing_col"));
    assert_eq!(ir_source(&err), &IrError::UnknownColumn(missing));
}

#[test]
fn finite_binds_an_integer_output() {
    let sql = header(["finite(status)"], "SELECT status FROM transactions");
    assert_eq!(labels(&prepare(&catalog(), &sql)), ["finite(status)"]);
}

#[test]
fn no_overlap_directives_bind_with_the_law_as_their_label() {
    let column_laws = rows::<2>(COLUMN_LAWS).into_iter().map(|[law, _]| law);
    let laws: Vec<&str> = column_laws.filter(|law| law.starts_with("no_overlap")).collect();
    assert_eq!(laws.len(), 3, "the no_overlap rows of COLUMN_LAWS");
    let sql = header(&laws, "SELECT token, interval, open_time, close_time FROM candles");
    assert_eq!(labels(&prepare(&catalog(), &sql)), laws);
}

const BOUNDED_FORMS: &str = "
listed_tokens | public.listed_tokens
  => input_table=Table(listed_tokens)
listed_tokens -> match_count | public.listed_tokens -> match_count
  => input_table=Table(listed_tokens) output_column=Column(match_count)
listed_tokens -> match_count, by = (symbol -> token), filtered = true | public.listed_tokens -> match_count, by = (symbol -> token), filtered = true
  => by=Pairs(symbol -> token) filtered=Flag(true) input_table=Table(listed_tokens) output_column=Column(match_count)
listed_tokens, filtered = false | public.listed_tokens
  => filtered=Flag(false) input_table=Table(listed_tokens)
listed_tokens -> match_count, by = symbol, filtered = true | public.listed_tokens -> match_count, by = symbol, filtered = true
  => by=Pairs(symbol -> symbol) filtered=Flag(true) input_table=Table(listed_tokens) output_column=Column(match_count)
listed_tokens + orders + public.candles -> match_count | public.listed_tokens + public.orders + public.candles -> match_count
  => input_table=Table(listed_tokens) more_inputs=Inputs(orders, public.candles) output_column=Column(match_count)
";

#[test]
fn at_most_once_and_at_least_once_directives_parse_and_bind() {
    let select =
        "SELECT symbol, symbol AS token, active AS match_count FROM listed_tokens WHERE active = 1";
    let table = join_wrapped_cells(BOUNDED_FORMS);
    let forms = rows::<3>(&table);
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

#[test]
fn returns_requires_a_boundary_between_a_numeric_literal_and_an_unquoted_name() {
    let schema = catalog();
    for token in ["2foo", "2.0foo", "2e1foo", "2.5foo", "1_000foo", "2FROM"] {
        let query = format!("SELECT {token} FROM orders");
        let sql = header(["returns(columns = 1)"], &query);
        assert!(prepare_query(&sql, &schema, None).is_err(), "{query}");
    }
    for expr in ["2 foo", "2/**/foo", "2\"foo\"", "2e1 AS foo", "1_000 AS foo"] {
        let query = format!("SELECT {expr} FROM orders");
        let sql = header(["returns(foo)"], &query);
        let prepared = prepare(&schema, &sql);
        assert!(prepared.spec.laws[0].probes[0].says.0.is_empty(), "{query}");
    }
}

#[test]
fn returns_rejects_empty_identifiers_but_keeps_quotes_in_literals_comments_and_names() {
    let schema = catalog();
    for query in [
        r#"SELECT id AS "" FROM orders"#,
        r#"SELECT "" FROM orders"#,
        r#"SELECT id FROM orders AS """#,
        r#"SELECT id FROM "".orders"#,
        r#"WITH "" AS (SELECT id FROM orders) SELECT id FROM orders"#,
        r#"SELECT id FROM orders ORDER BY """#,
    ] {
        let sql = header(["returns(columns = 1)"], query);
        let error = prepare_query(&sql, &schema, None).expect_err(query);
        crate::common::assert_unsupported(&sql, &error, "zero-length delimited identifier", "\"\"");
    }
    let query = r#"SELECT '""' AS """" FROM orders /* "" */"#;
    let prepared = prepare(&schema, &header(["returns(columns = 1)"], query));
    assert_eq!(prepared.output_schema.columns[0].name.as_str(), "\"");
}

#[test]
fn returns_rejects_ambiguous_arithmetic_at_the_untyped_operands() {
    let schema = catalog();
    for expr in [
        "-NULL",
        "-((NULL))",
        "NULL + NULL",
        "NULL - NULL",
        "((NULL)) + (NULL)",
        "NULL - ((NULL))",
        "1 + (NULL + NULL)",
        "-('1')",
        "'1' + '2'",
        "('1') - NULL",
        "NULL + ('1')",
    ] {
        let query = format!("SELECT {expr} AS result FROM orders WHERE false");
        let sql = header(["returns(result integer)"], &query);
        let error = prepare_query(&sql, &schema, None).expect_err(expr);
        let spanned = span_text(&sql, &error);
        assert!(expr.contains(spanned), "{expr}: {spanned:?}");
        assert!(error.to_string().contains("ambiguous"), "{expr}: {error}");
    }
}

#[test]
fn returns_preserves_typed_arithmetic_and_logical_nulls() {
    let schema = catalog();
    for (expr, expected) in [
        ("-((NULL::integer))", SqlType::Int),
        ("NULL + 1", SqlType::Int),
        ("id - (NULL)", SqlType::Int),
        ("NULL + NULL::numeric", SqlType::Numeric),
        ("NULL::numeric - '2'", SqlType::Numeric),
        ("NULL AND NULL", SqlType::Bool),
        ("NULL OR NULL", SqlType::Bool),
        ("NOT NULL", SqlType::Bool),
        ("NULL = NULL", SqlType::Bool),
    ] {
        let query = format!("SELECT {expr} AS result FROM orders");
        let prepared = prepare(&schema, &header(["returns(result)"], &query));
        assert_eq!(prepared.output_schema.columns[0].ty.sql, expected, "{expr}");
    }
}

#[test]
fn value_and_returns_queries_reject_reserved_table_aliases_and_invalid_comparisons() {
    let schema = catalog();
    for (query, spanned) in [
        ("SELECT id FROM orders AS UsEr", "UsEr"),
        ("SELECT id FROM orders current_user", "current_user"),
        ("WITH user AS (SELECT id FROM orders) SELECT id FROM orders", "user"),
        ("SELECT id FROM orders a JOIN orders b USING (id) AS user", "user"),
        ("SELECT id FROM orders WHERE id == 1", "=="),
        ("SELECT id==1 AS id FROM orders", "=="),
        ("SELECT id FROM orders WHERE id=1=true", "id=1=true"),
        ("SELECT id < 1 <> false AS id FROM orders", "id < 1 <> false"),
        ("SELECT id FROM orders WHERE (id >= 1 = true)", "id >= 1 = true"),
    ] {
        for law in ["unique(id)", "returns(columns = 1)"] {
            let sql = header([law], query);
            let error = prepare_query(&sql, &schema, None).expect_err(query);
            assert_eq!(span_text(&sql, &error), spanned, "{query}");
        }
    }
}

#[test]
fn value_and_returns_queries_keep_quoted_aliases_grouped_comparisons_and_literal_operators() {
    let schema = catalog();
    for query in [
        r#"SELECT "user".id FROM orders AS "user""#,
        "SELECT value.id FROM orders AS value",
        "SELECT id FROM orders WHERE (id = 1) = true",
        "SELECT id FROM orders WHERE false <> (id <= 2)",
        "SELECT id FROM orders WHERE ((id != 1)) = (amount > 2)",
        "SELECT id FROM orders WHERE id = 1 AND amount = 2",
        "SELECT id FROM orders WHERE 'a==b' = 'a==b' /* == */",
        r#"SELECT "==".id FROM orders AS "==" -- =="#,
    ] {
        for law in ["unique(id)", "returns(id integer)"] {
            prepare(&schema, &header([law], query));
        }
    }
}

#[test]
fn postgres_postfix_isnull_is_a_null_test_even_in_a_select_list() {
    let schema = catalog();
    sqlws_frontend::check_sql_syntax("SELECT id FROM orders ORDER BY id IsNuLl").unwrap();
    for law in ["unique(isnull)", "returns(columns = 1)"] {
        let sql = header([law], "SELECT TRUE ISNULL FROM orders");
        let error = prepare_query(&sql, &schema, None).expect_err(&sql);
        assert!(matches!(error, FrontendError::MissingAlias { .. }), "{error:?}");
    }
    for query in [
        "SELECT TRUE ISNULL AS missing FROM orders ORDER BY missing",
        "SELECT (id) /* comment */ ISNULL AS missing FROM orders WHERE NULL ISNULL",
        "SELECT MAX(id) ISNULL AS missing FROM orders",
        "SELECT (id = 1) ISNULL AS missing FROM orders ORDER BY 1",
    ] {
        let sql = header(["returns(missing bool)"], query);
        let expected = prepare(&schema, &sql.replace("ISNULL", "IS NULL"));
        assert_eq!(prepare(&schema, &sql).plan, expected.plan, "{query}");
    }
}

#[test]
fn postgres_isnull_keeps_explicit_aliases_quoted_names_qualified_columns_and_strings() {
    let schema = catalog();
    for query in [
        r#"SELECT id AS /* comment */ isnull FROM orders ORDER BY "isnull""#,
        r#"SELECT id "isnull" FROM orders ORDER BY "isnull""#,
        "WITH t AS (SELECT id AS isnull FROM orders) SELECT t.isnull FROM t",
    ] {
        let prepared = prepare(&schema, &header(["returns(columns = 1)"], query));
        let column = &prepared.output_schema.columns[0];
        assert_eq!(column.name.as_str(), "isnull", "{query}");
        assert_eq!(column.ty.sql, SqlType::Int, "{query}");
    }
    let sql = header(["returns(id text)"], "SELECT 'ISNULL' AS id FROM orders");
    assert_eq!(prepare(&schema, &sql).output_schema.columns[0].ty.sql, SqlType::Text);
    let query = r#"SELECT id::text AS isnull FROM orders ORDER BY "isnull""#;
    let prepared = prepare(&schema, &header(["returns(isnull text)"], query));
    assert_eq!(prepared.output_schema.columns[0].name.as_str(), "isnull");
}

#[test]
fn returns_keeps_integer_width_through_nested_arithmetic_before_sum() {
    let schema = parse_schema("players(team_id int)");
    for (expr, expected) in [
        ("-(NULL::bigint)", SqlType::Numeric),
        ("team_id - (1 + -(NULL::int8))", SqlType::Numeric),
        ("-(2147483648.0::bigint)", SqlType::Numeric),
        ("-2147483648", SqlType::Int),
        ("-(-2147483648)", SqlType::Numeric),
        ("-(-(-2147483648))", SqlType::Int),
        ("-(-(-(-2147483648)))", SqlType::Numeric),
        ("-(-(2_147_483_648))", SqlType::Numeric),
        ("-(-2147483647)", SqlType::Int),
        ("-(-2147483649)", SqlType::Numeric),
        ("-(-2147483648.0::bigint)", SqlType::Numeric),
        ("-(-2147483648) + team_id", SqlType::Numeric),
        ("-(NULL::integer)", SqlType::Int),
        ("(NULL::bigint)::int + team_id", SqlType::Int),
        ("team_id * 2", SqlType::Int),
        ("2147483648 * team_id", SqlType::Numeric),
        ("team_id * (1 + -(NULL::int8))", SqlType::Numeric),
    ] {
        let query =
            format!("WITH c AS (SELECT {expr} AS n FROM players) SELECT SUM(n) AS s FROM c");
        let sql = header(["returns(s numeric)", "returns(s integer)"], &query);
        let prepared = prepare(&schema, &sql);
        assert_eq!(prepared.output_schema.columns[0].ty.sql, expected, "{expr}");
        let matches = |index: usize| prepared.spec.laws[index].probes[0].says.0.is_empty();
        assert_eq!(matches(0), expected == SqlType::Numeric, "{expr}");
        assert_eq!(matches(1), expected == SqlType::Int, "{expr}");
    }
}

#[test]
fn returns_uses_the_merged_width_only_for_the_using_key_and_its_alias() {
    let schema = parse_schema("players(team_id int)");
    for (from, key, expected) in [
        ("players JOIN counts USING (team_id)", "team_id", SqlType::Numeric),
        ("players JOIN counts USING (team_id) AS j", "j.team_id", SqlType::Numeric),
        ("players JOIN counts USING (team_id)", "players.team_id", SqlType::Int),
        ("players JOIN counts USING (team_id)", "counts.team_id", SqlType::Numeric),
        ("counts JOIN players USING (team_id)", "players.team_id", SqlType::Int),
        ("players LEFT JOIN counts USING (team_id)", "team_id", SqlType::Numeric),
    ] {
        let query = format!(
            "WITH counts AS (SELECT COUNT(*) AS team_id FROM players) \
             SELECT SUM({key}) AS total FROM {from}"
        );
        let prepared = prepare(&schema, &header(["returns(total numeric)"], &query));
        assert_eq!(prepared.output_schema.columns[0].ty.sql, expected, "{query}");
        let matches = prepared.spec.laws[0].probes[0].says.0.is_empty();
        assert_eq!(matches, expected == SqlType::Numeric, "{query}");
    }
}

#[test]
fn returns_preserves_grouped_and_merged_widths_across_ctes() {
    use SqlType::{Int, Numeric};

    let schema = parse_schema("players(team_id int, score int)");
    let query = "WITH counts AS (SELECT COUNT(*) AS team_id FROM players GROUP BY score), \
                 grouped AS (SELECT -(team_id + 1) AS k, MIN(team_id) AS lo, \
                 MAX(p.team_id) AS narrow, MAX(c.team_id) AS hi, SUM(team_id) + 1 AS amount \
                 FROM players p JOIN counts c USING (team_id) GROUP BY team_id) \
                 SELECT SUM(k) AS a, SUM(lo) AS b, SUM(narrow) AS c, SUM(hi) AS d, amount \
                 FROM grouped GROUP BY amount";
    let law = "returns(a numeric, b numeric, c integer, d numeric, amount numeric)";
    let prepared = prepare(&schema, &header([law], query));
    let types: Vec<_> = prepared.output_schema.columns.iter().map(|column| column.ty.sql).collect();
    assert_eq!(types, [Numeric, Numeric, Int, Numeric, Numeric]);
}

fn opaque_schema(settings: &str) -> SchemaSpec {
    parse_schema(&format!("{settings}t(id int, x opaque)\nr(id int)"))
}

fn require_opaque_confirmation(law: &str, query: &str) {
    let sql = header([law], query);
    let err = prepare_query(&sql, &opaque_schema(""), None).unwrap_err();
    assert!(err.to_string().contains("opaque_nulls"), "{sql}: {err}");
    prepare(&opaque_schema("[session]\nopaque_nulls = \"scalar\"\n"), &sql);
}

#[test]
fn deterministic_requires_confirmation_for_opaque_null_tests_at_a_cutoff() {
    let query = "SELECT x IS NULL AS a, x IS NOT NULL AS b FROM t ORDER BY 1 LIMIT 1";
    require_opaque_confirmation("deterministic()", query);
}

#[test]
fn on_empty_requires_confirmation_for_opaque_null_tests_in_filters() {
    let query = "SELECT COUNT(*) AS n FROM t WHERE x IS NOT NULL";
    require_opaque_confirmation("on_empty(zero)", query);
}

#[test]
fn safe_division_checks_opaque_null_tests_even_in_reduced_counts() {
    for query in [
        "SELECT id FROM t WHERE x IS NULL",
        "SELECT 1 / id AS rate FROM t WHERE x IS NOT NULL",
        "SELECT 1 / r.id AS rate FROM r JOIN t ON t.id = r.id AND t.x IS NULL",
        "SELECT COUNT(*) FILTER (WHERE x IS NULL) / COUNT(*) AS rate FROM t",
        "SELECT COUNT(CASE WHEN x IS NOT NULL THEN id END) / COUNT(*) AS rate FROM t",
    ] {
        require_opaque_confirmation("safe_division()", query);
    }
}

#[test]
fn same_as_checks_opaque_null_tests_in_both_statements() {
    let prior = "SELECT id FROM t";
    let compare = |schema: &SchemaSpec, query: &str, reference: &str| {
        let sql = header(["same_as(\"prior.sql\")"], query);
        sqlws_frontend::prepare_query_with_loader(&sql, schema, None, |_| Ok(reference.to_owned()))
    };
    let legacy = opaque_schema("");
    for query in [
        "SELECT id FROM t WHERE x IS NOT NULL",
        "SELECT id FROM t WHERE NOT (x IS NULL)",
        "SELECT id FROM t WHERE x ISNULL",
        "SELECT id FROM t WHERE x NOTNULL",
        "WITH c AS (SELECT id, x AS y FROM t) SELECT id FROM c WHERE y IS NULL",
        "SELECT r.id FROM r LEFT JOIN t ON t.id = r.id AND t.x IS NULL",
        "SELECT id FROM t WHERE EXISTS (SELECT 1 FROM r WHERE r.id = t.id AND t.x IS NULL)",
        "SELECT id FROM r WHERE EXISTS (SELECT 1 FROM t WHERE t.id = r.id AND t.x IS NULL)",
    ] {
        for (a, b) in [(query, prior), (prior, query)] {
            let err = compare(&legacy, a, b).unwrap_err();
            assert!(err.to_string().contains("opaque_nulls"), "{a} vs {b}: {err}");
            let scalar = opaque_schema("[session]\nopaque_nulls = \"scalar\"\n");
            compare(&scalar, a, b).unwrap_or_else(|e| panic!("{a} vs {b}: {e}"));
        }
    }
}

#[test]
fn same_as_resolves_aggregate_nulls_against_the_grouped_columns() {
    let schema = parse_schema("t(__agg_0 opaque, id int)");
    let prepare = |query| {
        let sql = header(["same_as(\"prior.sql\")"], query);
        sqlws_frontend::prepare_query_with_loader(&sql, &schema, None, |_| Ok(query.to_owned()))
    };
    prepare("SELECT COUNT(*) IS NULL AS x FROM t").unwrap();
    prepare("SELECT SUM(id) IS NOT NULL AS x FROM t").unwrap();
    let query = "SELECT COUNT(*) IS NULL AS x, __agg_0 IS NULL AS y FROM t GROUP BY __agg_0";
    let error = prepare(query).unwrap_err();
    assert!(error.to_string().contains("opaque_nulls"), "{error}");
    let sql = header(["same_as(\"prior.sql\")"], query);
    assert_eq!(span_text(&sql, &error), "__agg_0");
}

#[test]
fn opaque_null_tests_leave_other_operations_and_existing_laws_intact() {
    let schema = opaque_schema("[session]\n");
    let sql = header(["same_as(\"prior.sql\")"], "SELECT id FROM t WHERE x = x AND id IS NULL");
    sqlws_frontend::prepare_query_with_loader(&sql, &schema, None, |_| {
        Ok("SELECT id FROM t WHERE (x = x) IS NULL".to_owned())
    })
    .unwrap();
    let query = "SELECT id FROM t WHERE x IS NULL";
    prepare(&schema, &header(["unique(id)"], query));
    prepare(&schema, &header(["returns(id)"], query));
    let invalid = "[session]\nopaque_nulls = \"yes\"\n[[tables]]\nname = \"t\"\ncolumns = []";
    let error = sqlws_frontend::parse_schema_toml(invalid).unwrap_err();
    assert!(error.to_string().contains("scalar"), "{error}");
    assert_eq!(span_text(invalid, &error), "\"yes\"");
}

#[test]
fn deterministic_binds_without_arguments_only_as_a_query_law() {
    let sql = header(["deterministic()"], "SELECT id FROM orders ORDER BY amount LIMIT 1");
    assert_header(&sql, None, &[["deterministic()", "deterministic"]]);
    let prepared = prepare(&catalog(), &sql);
    assert_eq!(labels(&prepared), ["deterministic()"]);
    assert!(prepared.spec.laws[0].prerequisite.is_none());

    let schema = crate::common::schema_toml(
        "orders(id int)\n[[axioms]]\nkind = 'deterministic'\ntable = 'orders'",
    );
    let error = sqlws_frontend::parse_schema_toml(&schema).unwrap_err();
    assert!(error.to_string().contains("unknown variant `deterministic`"), "{error}");
}

#[test]
fn on_empty_binds_one_unquoted_expectation_only_as_a_query_law() {
    let schema = catalog();
    for (keyword, query) in [
        ("zero", "SELECT COUNT(*) AS n FROM orders"),
        ("null", "SELECT SUM(amount) AS total FROM orders"),
        ("no_rows", "SELECT id, amount FROM orders"),
    ] {
        let law = format!("on_empty({keyword})");
        let sql = header([&law], query);
        let directives = parsed(&sql);
        assert_eq!(directives.laws[0].call.get("expected"), Some(&Value::Keyword(keyword)));
        assert_eq!(labels(&prepare(&schema, &sql)), [law.as_str()]);
    }

    let schema = crate::common::schema_toml(
        "orders(id int)\n[[axioms]]\nkind = 'on_empty'\ntable = 'orders'\nexpected = 'zero'",
    );
    let error = sqlws_frontend::parse_schema_toml(&schema).unwrap_err();
    assert!(error.to_string().contains("unknown variant `on_empty`"), "{error}");
}

#[test]
fn safe_division_binds_without_arguments_only_as_a_query_law() {
    let sql = header(["safe_division()"], "SELECT amount / id AS rate FROM orders");
    assert_header(&sql, None, &[["safe_division()", "safe_division"]]);
    assert_eq!(labels(&prepare(&catalog(), &sql)), ["safe_division()"]);

    let schema = crate::common::schema_toml(
        "orders(id int)\n[[axioms]]\nkind = 'safe_division'\ntable = 'orders'",
    );
    assert!(sqlws_frontend::parse_schema_toml(&schema).is_err());
}

#[test]
fn same_as_loads_each_reference_once_and_scopes_reference_only_tables() {
    let schema = parse_schema("orders(id int)\nprior(id int)\nextra(id int)");
    let sql = "-- @law same_as(\"Case Sensitive.sql\")\n-- @law same_as(\"Case Sensitive.sql\")\n\
               SELECT id FROM orders";
    let mut reads = 0;
    let prepared = sqlws_frontend::prepare_query_with_loader(sql, &schema, None, |name| {
        assert_eq!(name, "Case Sensitive.sql");
        reads += 1;
        Ok("-- @bound 1\nSELECT id AS item FROM prior".into())
    })
    .unwrap();
    assert_eq!(reads, 1);
    assert_eq!(labels(&prepared), ["same_as(\"Case Sensitive.sql\")"; 2]);
    assert_eq!(prepared.spec.catalog.tables.len(), 2);
    assert_eq!(prepared.spec.max_bound, schema.default_max_bound());
    let error = prepare_query(sql, &schema, None).unwrap_err();
    assert!(error.to_string().contains("no reference loader"));
    assert!(span_text(sql, &error).contains("Case Sensitive.sql"));
}

#[test]
fn same_as_rejects_bad_statements_and_incompatible_shapes() {
    let sql = "-- @law same_as(\"prior.sql\")\nSELECT id FROM orders";
    for (source, message) in [
        ("SELECT missing FROM orders", "missing"),
        ("SELECT id FROM orders WHERE id == id", "=="),
        ("SELECT id FROM orders WHERE id = id = TRUE", "chained comparison"),
        ("SELECT id FROM orders AS user", "reserved word"),
        ("SELECT TRUE ISNULL FROM orders", "alias"),
        ("SELECT id FROM orders; SELECT id FROM orders", "single SQL"),
        ("SELECT * FROM orders", "2 columns"),
        ("SELECT hash FROM transactions", "column 1"),
    ] {
        let error =
            sqlws_frontend::prepare_query_with_loader(sql, &catalog(), None, |_| Ok(source.into()))
                .unwrap_err();
        assert!(error.to_string().contains(message), "{source}: {error}");
        assert!(span_text(sql, &error).contains("prior.sql"));
    }
}
