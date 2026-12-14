#![cfg(test)]

use sqlws_frontend::{
    FrontendError, PreparedQuery, QueryDirectives, SchemaSpec, SpannedLaw, TextSpan,
    directive_laws, parse_schema_toml, parse_sql_directives, prepare_query,
};
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, LawName, RelationName, SchemaName, SqlType, TableName,
    TableQualifier, TypeContext, VerificationBound,
};
use sqlws_laws::{Call, FilterRefusal, Form, LawError, Value};

fn span_slice(source: &str, offset: usize, len: usize) -> Option<&str> {
    source.get(offset..(offset + len))
}

fn unique(columns: &[&str], nulls_distinct: Option<bool>) -> Call {
    let call = Call::new(LawName::new("unique")).with("columns", Value::columns(columns));
    match nulls_distinct {
        Some(flag) => call.with("nulls_distinct", Value::Flag(flag)),
        None => call,
    }
}

fn not_null(column: &str) -> Call {
    Call::new(LawName::new("not_null")).with("column", Value::column(column))
}

fn preserves_sum(input: (Option<&str>, &str, &str), output_column: &str) -> Call {
    let (schema, table, column) = input;
    let call = Call::new(LawName::new("preserves_sum"))
        .with("input_table", Value::table(table))
        .with("input_column", Value::column(column))
        .with("output_column", Value::column(output_column));
    match schema {
        Some(schema) => call.with("input_schema", Value::schema(schema)),
        None => call,
    }
}

fn calls(directives: QueryDirectives) -> Vec<Call> {
    directives.laws.into_iter().map(|entry| entry.call).collect()
}

fn orders_schema_toml(max_bound: Option<usize>) -> String {
    let header = match max_bound {
        Some(bound) => format!("max_bound = {bound}\n\n"),
        None => String::new(),
    };
    format!(
        "{header}[[tables]]\n\
         name = \"orders\"\n\
         columns = [\n\
           {{ name = \"id\", type = \"int\", nullable = false }},\n\
           {{ name = \"amount\", type = \"int\", nullable = false }},\n\
         ]\n"
    )
}

#[test]
fn parses_all_three_laws_nulls_distinct_options_and_bound() {
    let sql = "\
        -- @bound 4\n\
        -- @law unique(id)\n\
        -- @law unique(id, amount, nulls_distinct = true)\n\
        -- @law unique(id, nulls_distinct = false)\n\
        -- @law not_null(id)\n\
        -- @law preserves_sum(orders.amount -> total_amount)\n\
        SELECT id, amount AS total_amount FROM orders\n";

    let directives: QueryDirectives = parse_sql_directives(sql).expect("valid directives");
    let Some((bound, bound_span)) = directives.bound_override else {
        panic!("expected @bound override");
    };
    assert_eq!(bound.get(), 4);
    assert_eq!(span_slice(sql, bound_span.offset, bound_span.len), Some("@bound 4"));

    let expected = [
        (unique(&["id"], None), "@law unique(id)"),
        (unique(&["id", "amount"], Some(true)), "@law unique(id, amount, nulls_distinct = true)"),
        (unique(&["id"], Some(false)), "@law unique(id, nulls_distinct = false)"),
        (not_null("id"), "@law not_null(id)"),
        (
            preserves_sum((None, "orders", "amount"), "total_amount"),
            "@law preserves_sum(orders.amount -> total_amount)",
        ),
    ];
    assert_eq!(directives.laws.len(), expected.len());
    for (actual, (expected_call, expected_slice)) in directives.laws.iter().zip(expected) {
        let spanned: &SpannedLaw = actual;
        assert_eq!(spanned.call, expected_call);
        assert_eq!(span_slice(sql, spanned.span.offset, spanned.span.len), Some(expected_slice));
    }
}

#[test]
fn skips_interleaved_plain_comments_nested_block_comments_and_blank_lines() {
    let sql = "\n\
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

    let directives = parse_sql_directives(sql).expect("interleaved comments should parse");
    let Some((bound, bound_span)) = directives.bound_override else {
        panic!("expected @bound override");
    };
    assert_eq!(bound.get(), 4);
    assert_eq!(span_slice(sql, bound_span.offset, bound_span.len), Some("@bound 4"));
    assert_eq!(directives.laws.len(), 2);
}

#[test]
fn handles_crlf_line_endings_and_trims_trailing_horizontal_whitespace() {
    let sql = "-- plain comment\r\n\
               --\t@bound 4  \t\r\n\
               --   @law not_null(id)  \r\n\
               SELECT id FROM orders\r\n";

    let directives = parse_sql_directives(sql).expect("CRLF directives should parse");
    let Some((bound, bound_span)) = directives.bound_override else {
        panic!("expected @bound override");
    };
    assert_eq!(bound.get(), 4);
    assert_eq!(span_slice(sql, bound_span.offset, bound_span.len), Some("@bound 4"));
    let [law] = directives.laws.as_slice() else {
        panic!("expected one law");
    };
    assert_eq!(law.call, not_null("id"));
    assert_eq!(span_slice(sql, law.span.offset, law.span.len), Some("@law not_null(id)"));
}

#[test]
fn preserves_exact_utf8_byte_spans_after_multibyte_comments() {
    let sql = "-- café\n-- @bound 2\n-- @law not_null(id)\nSELECT id FROM orders\n";
    let directives = parse_sql_directives(sql).expect("UTF-8 comments should parse");

    let Some((bound, bound_span)) = directives.bound_override else {
        panic!("expected @bound override");
    };
    assert_eq!(bound.get(), 2);
    assert_eq!(bound_span, TextSpan { offset: 12, len: 8 });
    assert_eq!(span_slice(sql, bound_span.offset, bound_span.len), Some("@bound 2"));

    let [law] = directives.laws.as_slice() else {
        panic!("expected one law");
    };
    assert_eq!(law.span, TextSpan { offset: 24, len: 17 });
    assert_eq!(span_slice(sql, law.span.offset, law.span.len), Some("@law not_null(id)"));
}

#[test]
fn folds_unquoted_identifiers_and_unescapes_quoted_identifiers() {
    let sql = "-- @law unique(ORDER_ID, \"Order\"\"ID\")\n\
               -- @law not_null(CUSTOMER_Name)\n\
               -- @law preserves_sum(Orders.\"Line\"\"Amt\" -> \"Total\"\"Amt\")\n\
               SELECT 1\n";

    let directives = parse_sql_directives(sql).expect("identifier folding and quoting");
    assert_eq!(
        calls(directives),
        vec![
            unique(&["order_id", "Order\"ID"], None),
            not_null("customer_name"),
            preserves_sum((None, "orders", "Line\"Amt"), "Total\"Amt"),
        ]
    );
}

#[test]
fn treats_nulls_distinct_as_column_unless_unquoted_option() {
    let sql = "-- @law unique(nulls_distinct)\n\
               -- @law unique(\"nulls_distinct\", nulls_distinct = true)\n\
               -- @law unique(nulls_distinct, nulls_distinct = true)\n\
               SELECT nulls_distinct FROM t\n";

    let directives = parse_sql_directives(sql).expect("nulls_distinct column names");
    assert_eq!(
        calls(directives),
        vec![
            unique(&["nulls_distinct"], None),
            unique(&["nulls_distinct"], Some(true)),
            unique(&["nulls_distinct"], Some(true)),
        ]
    );
}

#[test]
fn ignores_directive_like_text_in_sql_string_literals_and_plain_body_comments() {
    let sql = "-- @law unique(id)\n\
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

    let directives = parse_sql_directives(sql).expect("string literals should not fail");
    assert_eq!(directives.bound_override, None);
    let [law] = directives.laws.as_slice() else {
        panic!("expected only the header law");
    };
    assert_eq!(law.call, unique(&["id"], None));
}

#[test]
fn handles_postgresql_escape_and_dollar_quoted_strings_without_false_directives() {
    let cases = [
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
    for sql in cases {
        let directives = parse_sql_directives(sql)
            .unwrap_or_else(|err| panic!("PostgreSQL literal `{sql}` should not fail: {err:?}"));
        assert!(directives.laws.is_empty());
        assert_eq!(directives.bound_override, None);
    }

    let trailing_directives = [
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
    for (sql, expected_slice) in trailing_directives {
        let err = parse_sql_directives(sql).expect_err("directive after literal should fail");
        let FrontendError::DirectiveAfterSql { span } = err else {
            panic!("expected DirectiveAfterSql for `{sql}`, got {err:?}");
        };
        assert_eq!(span_slice(sql, span.offset, span.len), Some(expected_slice));
    }

    let block_between_fragments = "SELECT E'foo'\n/* @law unique(id) */\n'bar' FROM orders";
    let err = parse_sql_directives(block_between_fragments)
        .expect_err("block directive between escape fragments should fail");
    let FrontendError::UnsupportedDirectiveStyle { span } = err else {
        panic!("expected UnsupportedDirectiveStyle, got {err:?}");
    };
    assert_eq!(
        span_slice(block_between_fragments, span.offset, span.len),
        Some("/* @law unique(id) */")
    );
}

#[test]
fn parses_quoted_identifiers_containing_delimiters_in_laws() {
    let sql = "-- @law not_null(\"a.b->c\")\n\
               -- @law preserves_sum(\"my.tbl\".\"a->b\" -> \"out.col\")\n\
               SELECT 1\n";

    let directives = parse_sql_directives(sql).expect("quoted identifiers with delimiters");
    assert_eq!(
        calls(directives),
        vec![not_null("a.b->c"), preserves_sum((None, "my.tbl", "a->b"), "out.col")]
    );
}

#[test]
fn parses_preserves_sum_unqualified_schema_qualified_and_quoted_segments() {
    let sql = "\
        -- @law preserves_sum(orders.amount -> total)\n\
        -- @law preserves_sum(analytics.orders.amount -> total)\n\
        -- @law preserves_sum(Analytics.Orders.Amount -> Total)\n\
        -- @law preserves_sum(\"MySchema\".\"Orders\".\"Amount\" -> \"Total\")\n\
        -- @law preserves_sum(public.\"a.b\".amount -> total)\n\
        -- @law preserves_sum(\"a.b\".amount -> total)\n\
        SELECT 1\n";

    let directives = parse_sql_directives(sql).expect("preserves_sum forms should parse");
    assert_eq!(
        calls(directives),
        vec![
            preserves_sum((None, "orders", "amount"), "total"),
            preserves_sum((Some("analytics"), "orders", "amount"), "total"),
            preserves_sum((Some("analytics"), "orders", "amount"), "total"),
            preserves_sum((Some("MySchema"), "Orders", "Amount"), "Total"),
            preserves_sum((Some("public"), "a.b", "amount"), "total"),
            preserves_sum((None, "a.b", "amount"), "total"),
        ]
    );
}

#[test]
fn rejects_four_part_and_one_part_preserves_sum_with_exact_spans() {
    let four_part_sql =
        "-- header\n-- @law preserves_sum(db.analytics.orders.amount -> total)\nSELECT 1\n";
    let err = parse_sql_directives(four_part_sql).expect_err("4-part preserves_sum should fail");
    let FrontendError::InvalidDirectiveSyntax { message, span } = err else {
        panic!("expected InvalidDirectiveSyntax, got {err:?}");
    };
    assert_eq!(
        message,
        "catalog-qualified table name is not supported; expected table.column or schema.table.column"
    );
    assert_eq!(
        span_slice(four_part_sql, span.offset, span.len),
        Some("@law preserves_sum(db.analytics.orders.amount -> total)")
    );

    let quoted_four_part =
        "-- @law preserves_sum(\"db\".\"analytics\".\"orders\".\"amount\" -> total)\nSELECT 1\n";
    let err = parse_sql_directives(quoted_four_part)
        .expect_err("quoted 4-part preserves_sum should fail");
    let FrontendError::InvalidDirectiveSyntax { message, span } = err else {
        panic!("expected InvalidDirectiveSyntax, got {err:?}");
    };
    assert_eq!(
        message,
        "catalog-qualified table name is not supported; expected table.column or schema.table.column"
    );
    assert_eq!(
        span_slice(quoted_four_part, span.offset, span.len),
        Some("@law preserves_sum(\"db\".\"analytics\".\"orders\".\"amount\" -> total)")
    );

    let one_part_sql = "-- header\n-- @law preserves_sum(amount -> total)\nSELECT 1\n";
    let err = parse_sql_directives(one_part_sql).expect_err("1-part preserves_sum should fail");
    let FrontendError::InvalidDirectiveSyntax { span, .. } = err else {
        panic!("expected InvalidDirectiveSyntax, got {err:?}");
    };
    assert_eq!(
        span_slice(one_part_sql, span.offset, span.len),
        Some("@law preserves_sum(amount -> total)")
    );
}

#[test]
fn rejects_trailing_dot_after_three_part_preserves_sum_as_expected_identifier() {
    let trailing_dot_sql = "-- header\n-- @law preserves_sum(a.b.c. -> out)\nSELECT 1\n";
    let err = parse_sql_directives(trailing_dot_sql)
        .expect_err("trailing dot after 3-part preserves_sum should fail");
    let FrontendError::InvalidDirectiveSyntax { message, span } = err else {
        panic!("expected InvalidDirectiveSyntax, got {err:?}");
    };
    assert_eq!(message, "expected identifier");
    assert_eq!(
        span_slice(trailing_dot_sql, span.offset, span.len),
        Some("@law preserves_sum(a.b.c. -> out)")
    );

    let spaced_fourth_sql = "-- @law preserves_sum(a.b.c. d -> out)\nSELECT 1\n";
    let err = parse_sql_directives(spaced_fourth_sql)
        .expect_err("whitespace after dot in preserves_sum should fail");
    let FrontendError::InvalidDirectiveSyntax { message, span } = err else {
        panic!("expected InvalidDirectiveSyntax, got {err:?}");
    };
    assert_eq!(message, "expected identifier");
    assert_eq!(
        span_slice(spaced_fourth_sql, span.offset, span.len),
        Some("@law preserves_sum(a.b.c. d -> out)")
    );
}

#[test]
fn rejects_unknown_directives() {
    let cases = [
        ("-- @laws unique(id)\nSELECT id FROM orders\n", "laws", "@laws unique(id)"),
        ("-- @not_null\nSELECT id FROM orders\n", "not_null", "@not_null"),
        ("-- @not_null(id)\nSELECT id FROM orders\n", "not_null", "@not_null(id)"),
    ];
    for (sql, expected_name, expected_slice) in cases {
        let err = parse_sql_directives(sql).expect_err("unknown directive should fail");
        let FrontendError::UnknownDirective { name, span } = err else {
            panic!("expected UnknownDirective for `{sql}`, got {err:?}");
        };
        assert_eq!(name, expected_name);
        assert_eq!(span_slice(sql, span.offset, span.len), Some(expected_slice));
    }
}

#[test]
fn rejects_block_comment_directives_in_header_and_body() {
    let cases = [
        ("/* @law */\nSELECT id FROM orders\n", "/* @law */"),
        ("/* @law unique(id) */\nSELECT id FROM orders\n", "/* @law unique(id) */"),
        ("/* @law unique(id)", "/* @law unique(id)"),
        ("SELECT id FROM orders\n/* @law */\n", "/* @law */"),
        ("SELECT id FROM orders /* @bound 4 */\n", "/* @bound 4 */"),
        ("SELECT id FROM orders /* @bound 4", "/* @bound 4"),
    ];
    for (sql, expected_slice) in cases {
        let err = parse_sql_directives(sql).expect_err("block-comment directive should fail");
        let FrontendError::UnsupportedDirectiveStyle { span } = err else {
            panic!("expected UnsupportedDirectiveStyle for `{sql}`, got {err:?}");
        };
        assert_eq!(span_slice(sql, span.offset, span.len), Some(expected_slice));
    }
}

#[test]
fn rejects_misplaced_directives_after_sql() {
    let cases = [
        ("SELECT id FROM orders\n-- @law unique(id)\n", "@law unique(id)"),
        ("SELECT id FROM orders -- @bound 4  \r\n", "@bound 4"),
        ("SELECT id FROM orders\n-- @law", "@law"),
        ("SELECT id FROM orders\n-- @bound", "@bound"),
        ("SELECT id FROM orders\n-- @law(id)", "@law(id)"),
        ("SELECT id FROM orders\n-- @law; foo", "@law; foo"),
    ];
    for (sql, expected_slice) in cases {
        let err = parse_sql_directives(sql).expect_err("directive after SQL should fail");
        let FrontendError::DirectiveAfterSql { span } = err else {
            panic!("expected DirectiveAfterSql for `{sql}`, got {err:?}");
        };
        assert_eq!(span_slice(sql, span.offset, span.len), Some(expected_slice));
    }
}

#[test]
fn rejects_duplicate_bound_directive() {
    let sql = "-- @bound 4\n-- @bound 2\n-- @law unique(id)\nSELECT id FROM orders\n";
    let err = parse_sql_directives(sql).expect_err("duplicate @bound should fail");
    let FrontendError::DuplicateBoundDirective { span } = err else {
        panic!("expected DuplicateBoundDirective, got {err:?}");
    };
    assert_eq!(span, TextSpan { offset: 15, len: 8 });
    assert_eq!(span_slice(sql, span.offset, span.len), Some("@bound 2"));
}

#[test]
fn rejects_zero_bound_directive() {
    let sql = "-- @bound 0\n-- @law unique(id)\nSELECT id FROM orders\n";
    let err = parse_sql_directives(sql).expect_err("@bound 0 should fail");
    let FrontendError::InvalidBound { max_bound, span } = err else {
        panic!("expected InvalidBound, got {err:?}");
    };
    assert_eq!(max_bound, 0);
    let Some(span) = span else {
        panic!("expected span on @bound 0 error");
    };
    assert_eq!(span, TextSpan { offset: 3, len: 8 });
    assert_eq!(span_slice(sql, span.offset, span.len), Some("@bound 0"));
}

#[test]
fn rejects_trailing_tokens_and_invalid_directive_syntax() {
    let cases = [
        ("-- @law unique(id) extra", "@law unique(id) extra"),
        ("-- @bound 4 extra", "@bound 4 extra"),
        ("-- @law", "@law"),
        ("-- @law(id)", "@law(id)"),
        ("-- @law; foo", "@law; foo"),
        ("-- @bound", "@bound"),
        ("-- @bound -1", "@bound -1"),
        ("-- @bound +4", "@bound +4"),
        ("-- @law unique()", "@law unique()"),
        ("-- @law unique(nulls_distinct = true)", "@law unique(nulls_distinct = true)"),
        (
            "-- @law unique(id, nulls_distinct = true, nulls_distinct = false)",
            "@law unique(id, nulls_distinct = true, nulls_distinct = false)",
        ),
        (
            "-- @law unique(id, nulls_distinct = true, amount)",
            "@law unique(id, nulls_distinct = true, amount)",
        ),
        ("-- @law unique(id,)", "@law unique(id,)"),
        ("-- @law unique(\"\")", "@law unique(\"\")"),
        ("-- @law unique(\"unterminated)", "@law unique(\"unterminated)"),
        ("-- @law unique(\"nulls_distinct\" = true)", "@law unique(\"nulls_distinct\" = true)"),
        ("-- @law not_null()", "@law not_null()"),
        ("-- @law preserves_sum(amount -> total)", "@law preserves_sum(amount -> total)"),
        ("-- @law preserves_sum(orders. -> total)", "@law preserves_sum(orders. -> total)"),
        (
            "-- @law preserves_sum(analytics.orders. -> total)",
            "@law preserves_sum(analytics.orders. -> total)",
        ),
        (
            "-- @law preserves_sum(db.analytics.orders.amount -> total)",
            "@law preserves_sum(db.analytics.orders.amount -> total)",
        ),
    ];
    for (sql, expected_slice) in cases {
        let err = parse_sql_directives(sql).expect_err("invalid directive syntax should fail");
        let FrontendError::InvalidDirectiveSyntax { span, .. } = err else {
            panic!("expected InvalidDirectiveSyntax for `{sql}`, got {err:?}");
        };
        assert_eq!(span_slice(sql, span.offset, span.len), Some(expected_slice));
    }
}

#[test]
fn prepare_query_rejects_zero_laws() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");
    let err =
        prepare_query("SELECT id, amount FROM orders\n", &schema, None).expect_err("zero laws");
    let FrontendError::NoLawsDeclared = err else {
        panic!("expected NoLawsDeclared, got {err:?}");
    };
}

#[test]
fn prepare_query_reports_line_three_spanned_ir() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");
    let sql = "-- verify orders projection\n\
               -- @law unique(id)\n\
               -- @law not_null(missing_col)\n\
               SELECT id, amount FROM orders\n";

    let err = prepare_query(sql, &schema, None).expect_err("missing column should fail");
    let Some(expected_span) = err.span() else {
        panic!("expected span on Ir error");
    };
    assert_eq!(
        span_slice(sql, expected_span.offset, expected_span.len),
        Some("@law not_null(missing_col)")
    );
    let line_number =
        sql.get(..expected_span.offset).map_or(0, |prefix| prefix.matches('\n').count() + 1);
    assert_eq!(line_number, 3);

    let FrontendError::Ir { source, span } = &err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(
        source,
        &IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new("missing_col")))
    );
    assert_eq!(span.as_ref(), Some(&expected_span));
}

#[test]
fn prepare_query_applies_bound_precedence() {
    let default_schema: SchemaSpec =
        parse_schema_toml(&orders_schema_toml(None)).expect("valid default schema");
    let schema_five: SchemaSpec =
        parse_schema_toml(&orders_schema_toml(Some(5))).expect("valid schema with max_bound");
    let query_without_bound = "-- @law unique(id)\nSELECT id, amount FROM orders\n";
    let query_with_bound = "-- @bound 7\n-- @law unique(id)\nSELECT id, amount FROM orders\n";

    let from_default =
        prepare_query(query_without_bound, &default_schema, None).expect("default bound");
    assert_eq!(from_default.spec.max_bound.get(), 3);

    let from_schema = prepare_query(query_without_bound, &schema_five, None).expect("schema bound");
    assert_eq!(from_schema.spec.max_bound.get(), 5);

    let from_directive =
        prepare_query(query_with_bound, &schema_five, None).expect("directive bound");
    assert_eq!(from_directive.spec.max_bound.get(), 7);

    let cli_bound = VerificationBound::new(9).expect("test bound must be non-zero");
    let from_cli =
        prepare_query(query_with_bound, &schema_five, Some(cli_bound)).expect("cli bound");
    assert_eq!(from_cli.spec.max_bound.get(), 9);
}

#[test]
fn prepare_query_reports_type_context_for_spanned_law_type_mismatch() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");
    let sql = "-- @law preserves_sum(orders.amount -> label)\n\
               SELECT id, 'tag' AS label FROM orders\n";
    let err = prepare_query(sql, &schema, None).expect_err("text output column should fail");
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(
        source,
        IrError::TypeMismatch {
            expected: SqlType::Int,
            actual: SqlType::Text,
            context: TypeContext::PreservesSumOutputColumn,
        }
    );
    let span = span.expect("expected span on law type mismatch");
    assert_eq!(
        span_slice(sql, span.offset, span.len),
        Some("@law preserves_sum(orders.amount -> label)")
    );
}

#[test]
fn prepare_query_resolves_preserves_sum_table_via_catalog_and_search_path() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");

    let qualified_sql = "-- @law preserves_sum(public.orders.amount -> total)\n\
                         SELECT id, amount AS total FROM orders\n";
    let prepared =
        prepare_query(qualified_sql, &schema, None).expect("public.orders should resolve");
    assert_one_label(&prepared, "preserves_sum", "preserves_sum(public.orders.amount -> total)");

    let unqualified_sql = "-- @law preserves_sum(orders.amount -> total)\n\
                           SELECT id, amount AS total FROM orders\n";
    let prepared =
        prepare_query(unqualified_sql, &schema, None).expect("orders should resolve via public");
    assert_one_label(&prepared, "preserves_sum", "preserves_sum(public.orders.amount -> total)");
}

fn assert_one_label(prepared: &PreparedQuery, law: &str, text: &str) {
    let [claim] = prepared.spec.laws.as_slice() else {
        panic!("expected one law claim, got {:?}", prepared.spec.laws);
    };
    assert_eq!(claim.label.law, LawName::new(law));
    assert_eq!(claim.label.text, text);
    assert_eq!(claim.label.on, None);
}

#[test]
fn prepare_query_rejects_unknown_schema_and_ignores_aliases_and_ctes_in_preserves_sum() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");

    let unknown_schema_sql = "-- @law preserves_sum(analytics.orders.amount -> total)\n\
                              SELECT id, amount AS total FROM orders\n";
    let err = prepare_query(unknown_schema_sql, &schema, None)
        .expect_err("unknown schema table should fail");
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(
        source,
        IrError::UnknownTable(TableQualifier::qualified(
            SchemaName::new("analytics"),
            RelationName::new("orders"),
        ))
    );
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(unknown_schema_sql, span.offset, span.len),
        Some("@law preserves_sum(analytics.orders.amount -> total)")
    );

    let alias_sql = "-- @law preserves_sum(o.amount -> total)\n\
                     SELECT o.id, o.amount AS total FROM orders AS o\n";
    let err = prepare_query(alias_sql, &schema, None)
        .expect_err("table alias must not resolve in preserves_sum");
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("o"))));
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(alias_sql, span.offset, span.len),
        Some("@law preserves_sum(o.amount -> total)")
    );

    let cte_sql = "-- @law preserves_sum(staging.amount -> total)\n\
                   WITH staging AS (SELECT id, amount FROM orders)\n\
                   SELECT id, amount AS total FROM staging\n";
    let err =
        prepare_query(cte_sql, &schema, None).expect_err("CTE must not resolve in preserves_sum");
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(
        source,
        IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("staging")))
    );
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(cte_sql, span.offset, span.len),
        Some("@law preserves_sum(staging.amount -> total)")
    );
}

const DIRECTIVE_ERRORS: &[(&str, &str)] = &[
    (
        "uniq(a)",
        "unknown law `uniq`; expected `unique`, `not_null`, `preserves_sum`, `preserves_count`, `no_overlap`, `at_most_once`, `at_least_once`, or `finite`",
    ),
    (
        "(a)",
        "expected law kind (`unique`, `not_null`, `preserves_sum`, `preserves_count`, `no_overlap`, `at_most_once`, `at_least_once`, or `finite`)",
    ),
    ("no_overlap()", "`no_overlap` needs `start`"),
    ("no_overlap(open_time)", "`no_overlap` needs `end`"),
    ("no_overlap(a, b, c)", "too many arguments for `no_overlap`"),
    ("no_overlap(a, b, by = ())", "expected identifier"),
    ("no_overlap(a, b, by = (x -> y))", "expected `)`"),
    ("unique(id,)", "expected identifier"),
    ("unique(\"\")", "quoted identifier cannot be empty"),
    ("unique(\"x", "unterminated quoted identifier"),
    ("unique(id", "expected `)`"),
    ("unique(\"nulls_distinct\" = true)", "expected `)`"),
    (
        "unique(id, nulls_distinct = maybe)",
        "invalid `nulls_distinct` value `maybe`; expected `true` or `false`",
    ),
    ("unique(id, nulls_distinct =)", "expected `true` or `false` for `nulls_distinct`"),
    ("unique()", "`unique` needs `columns`"),
    ("unique(nulls_distinct = true)", "`unique` needs `columns`"),
    ("not_null(a, b)", "too many arguments for `not_null`"),
    ("unique(id, nulls_distinct = true, amount)", "positional argument after an option"),
    ("unique(id, nulls_distinct = true,)", "expected identifier"),
    (
        "unique(id, nulls_distinct = true, nulls_distinct = false)",
        "`nulls_distinct` is given twice",
    ),
    ("unique(id, sorted = true)", "`unique` takes no option `sorted`"),
    ("preserves_sum(amount -> total)", "expected `.`"),
    ("preserves_sum(orders.amount total)", "expected `->`"),
    (
        "preserves_sum(db.s.t.c -> total)",
        "catalog-qualified table name is not supported; expected table.column or schema.table.column",
    ),
    ("unique(id) extra", "unexpected trailing token `extra`"),
];

#[test]
fn directive_errors_have_their_texts() {
    for (law, expected_message) in DIRECTIVE_ERRORS {
        let sql = format!("-- header\n-- @law {law}\nSELECT 1\n");
        let err = parse_sql_directives(&sql).expect_err("malformed directive should fail");
        let FrontendError::InvalidDirectiveSyntax { message, span } = err else {
            panic!("expected InvalidDirectiveSyntax for `{law}`, got {err:?}");
        };
        assert_eq!(message, *expected_message, "for `{law}`");
        let directive = format!("@law {law}");
        assert_eq!(span_slice(&sql, span.offset, span.len), Some(directive.as_str()));
    }
}

#[test]
fn directive_laws_are_the_law_forms() {
    let expected: Vec<LawName> = [
        "unique",
        "not_null",
        "preserves_sum",
        "preserves_count",
        "no_overlap",
        "at_most_once",
        "at_least_once",
        "finite",
    ]
    .into_iter()
    .map(LawName::new)
    .collect();
    assert_eq!(directive_laws(), expected);
}

#[test]
fn preserves_count_directives_parse() {
    let sql = "\
        -- @law preserves_count(transactions)\n\
        -- @law preserves_count(billing.transactions -> tx_count, filtered = true)\n\
        SELECT 1\n";

    let directives = parse_sql_directives(sql).expect("preserves_count forms should parse");
    let rows = Call::new(LawName::new("preserves_count"))
        .with("input_table", Value::table("transactions"));
    let filtered_total = rows
        .clone()
        .with("input_schema", Value::schema("billing"))
        .with("output_column", Value::column("tx_count"))
        .with("filtered", Value::Flag(true));
    assert_eq!(calls(directives), vec![rows, filtered_total]);
}

#[test]
fn by_directives_parse() {
    let sql = "\
        -- @law preserves_count(transactions -> tx_count, by = (block_hash -> hash))\n\
        -- @law preserves_count(transactions, by = token, filtered = true)\n\
        -- @law preserves_sum(orders.amount -> total, by = (a -> x, b))\n\
        SELECT 1\n";

    let directives = parse_sql_directives(sql).expect("by forms should parse");
    let counting = Call::new(LawName::new("preserves_count"))
        .with("input_table", Value::table("transactions"));
    let per_block = counting
        .clone()
        .with("output_column", Value::column("tx_count"))
        .with("by", Value::pairs(&[("block_hash", "hash")]));
    let per_token = counting
        .with("by", Value::pairs(&[("token", "token")]))
        .with("filtered", Value::Flag(true));
    let per_key_sum = preserves_sum((None, "orders", "amount"), "total")
        .with("by", Value::pairs(&[("a", "x"), ("b", "b")]));
    assert_eq!(calls(directives), vec![per_block, per_token, per_key_sum]);
}

#[test]
fn preserves_sum_filtered_directives_parse() {
    let sql = "\
        -- @law preserves_sum(orders.amount -> total, filtered = true)\n\
        -- @law preserves_sum(billing.orders.amount -> total, by = customer_id, filtered = true)\n\
        SELECT 1\n";

    let directives = parse_sql_directives(sql).expect("filtered preserves_sum forms should parse");
    let filtered_sum =
        preserves_sum((None, "orders", "amount"), "total").with("filtered", Value::Flag(true));
    let filtered_per_customer = preserves_sum((Some("billing"), "orders", "amount"), "total")
        .with("by", Value::pairs(&[("customer_id", "customer_id")]))
        .with("filtered", Value::Flag(true));
    assert_eq!(calls(directives), vec![filtered_sum, filtered_per_customer]);
}

#[test]
fn by_key_type_mismatch_is_reported_at_the_directive() {
    let sql = "-- @law preserves_count(transactions, by = (block_hash -> status))\n\
               SELECT block_hash, status FROM transactions\n";
    let schema = parse_schema_toml(
        "[[tables]]\n\
         name = \"transactions\"\n\
         columns = [\n\
           { name = \"block_hash\", type = \"text\" },\n\
           { name = \"status\", type = \"int\" },\n\
         ]\n",
    )
    .expect("valid keyed transactions schema");
    let err = prepare_query(sql, &schema, None).expect_err("text and int keys cannot be compared");
    assert_eq!(err.to_string(), "`preserves_count`: key `block_hash` is TEXT, but `status` is INT");
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert!(matches!(source, LawError::KeyTypeMismatch { .. }), "{source:?}");
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(sql, span.offset, span.len),
        Some("@law preserves_count(transactions, by = (block_hash -> status))")
    );
}

fn candles_schema() -> SchemaSpec {
    parse_schema_toml(
        "[[tables]]\n\
         name = \"candles\"\n\
         columns = [\n\
           { name = \"token\", type = \"text\" },\n\
           { name = \"interval\", type = \"int\" },\n\
           { name = \"open_time\", type = \"int\" },\n\
           { name = \"close_time\", type = \"numeric\" },\n\
           { name = \"open_date\", type = \"date\" },\n\
           { name = \"close_at\", type = \"timestamp\" },\n\
         ]\n",
    )
    .expect("valid candles schema")
}

fn no_overlap_call(by: Option<&[&str]>) -> Call {
    let call = Call::new(LawName::new("no_overlap"))
        .with("start", Value::column("open_time"))
        .with("end", Value::column("close_time"));
    match by {
        Some(by) => call.with("by", Value::columns(by)),
        None => call,
    }
}

fn assert_spanned_law_error(directive: &str, expected_message: &str) -> FrontendError {
    let sql = format!("-- @law {directive}\nSELECT * FROM candles\n");
    let err = prepare_query(&sql, &candles_schema(), None).expect_err("the directive must fail");
    assert_eq!(err.to_string(), expected_message, "for `{directive}`");
    let span = err.span().expect("expected directive span");
    let expected_slice = format!("@law {directive}");
    assert_eq!(span_slice(&sql, span.offset, span.len), Some(expected_slice.as_str()));
    err
}

#[test]
fn no_overlap_directives_parse_and_report_spanned_errors() {
    let sql = "\
        -- @law no_overlap(open_time, close_time)\n\
        -- @law no_overlap(open_time, close_time, by = token)\n\
        -- @law no_overlap(open_time, close_time, by = (token, interval))\n\
        SELECT token, interval, open_time, close_time FROM candles\n";
    let directives = parse_sql_directives(sql).expect("no_overlap forms should parse");
    assert_eq!(
        calls(directives),
        vec![
            no_overlap_call(None),
            no_overlap_call(Some(&["token"])),
            no_overlap_call(Some(&["token", "interval"])),
        ]
    );
    let prepared = prepare_query(sql, &candles_schema(), None).expect("no_overlap laws bind");
    let labels: Vec<&str> =
        prepared.spec.laws.iter().map(|claim| claim.label.text.as_str()).collect();
    assert_eq!(
        labels,
        [
            "no_overlap(open_time, close_time)",
            "no_overlap(open_time, close_time, by = token)",
            "no_overlap(open_time, close_time, by = (token, interval))",
        ]
    );

    let err = assert_spanned_law_error(
        "no_overlap(token, close_time)",
        "`no_overlap`: `token` is TEXT, which has no ordering",
    );
    assert!(matches!(err, FrontendError::Law { source: LawError::NotOrderable { .. }, .. }));
    let err = assert_spanned_law_error(
        "no_overlap(open_date, close_at)",
        "`no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP",
    );
    assert!(matches!(err, FrontendError::Law { source: LawError::BoundTypeMismatch { .. }, .. }));
    let err = assert_spanned_law_error(
        "no_overlap(open_time, close_time, by = (token, token))",
        "duplicate column name `token`",
    );
    let FrontendError::Ir { source, .. } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::DuplicateColumnName(ColumnName::new("token")));
}

fn transactions_schema() -> SchemaSpec {
    let toml = "[[tables]]\n\
                name = \"transactions\"\n\
                columns = [\n\
                  { name = \"hash\", type = \"text\", nullable = false },\n\
                  { name = \"status\", type = \"int\", nullable = true },\n\
                ]\n";
    parse_schema_toml(toml).expect("valid transactions schema")
}

#[test]
fn finite_on_an_int_column_is_refused_at_the_directive() {
    let sql = "-- @law finite(status)\nSELECT hash, status FROM transactions\n";
    let err = prepare_query(sql, &transactions_schema(), None)
        .expect_err("finite needs a numeric column");
    assert_eq!(err.to_string(), "`finite`: `status` is INT, but the law needs NUMERIC");
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert_eq!(
        source,
        LawError::NotNumeric {
            law: LawName::new("finite"),
            column: ColumnName::new("status"),
            actual: SqlType::Int,
        }
    );
    let span = span.expect("expected directive span");
    assert_eq!(span_slice(sql, span.offset, span.len), Some("@law finite(status)"));
}

#[test]
fn filtered_on_a_self_join_is_refused_at_the_directive() {
    let sql = "-- @law preserves_count(transactions, filtered = true)\n\
               SELECT a.hash FROM transactions a JOIN transactions b ON a.hash = b.hash \
               WHERE a.status = 1\n";
    let err = prepare_query(sql, &transactions_schema(), None)
        .expect_err("filtered on a self-join should be refused");
    assert_eq!(
        err.to_string(),
        "`preserves_count`: `filtered = true` needs a query that reads `public.transactions` once, and this query reads it 2 times"
    );
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert_eq!(
        source,
        LawError::FilteredRefused {
            law: LawName::new("preserves_count"),
            reason: FilterRefusal::ReadsTableTwice {
                table: TableName::public("transactions"),
                scans: 2,
            },
        }
    );
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(sql, span.offset, span.len),
        Some("@law preserves_count(transactions, filtered = true)")
    );
}

#[test]
fn filtered_preserves_sum_on_a_self_join_is_refused_at_the_directive() {
    let schema = parse_schema_toml(&orders_schema_toml(None)).expect("valid orders schema");
    let sql = "-- @law preserves_sum(orders.amount -> amount, filtered = true)\n\
               SELECT a.amount FROM orders a JOIN orders b ON a.id = b.id WHERE a.amount > 0\n";
    let err = prepare_query(sql, &schema, None)
        .expect_err("filtered preserves_sum on a self-join should be refused");
    assert_eq!(
        err.to_string(),
        "`preserves_sum`: `filtered = true` needs a query that reads `public.orders` once, and this query reads it 2 times"
    );
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert_eq!(
        source,
        LawError::FilteredRefused {
            law: LawName::new("preserves_sum"),
            reason: FilterRefusal::ReadsTableTwice { table: TableName::public("orders"), scans: 2 },
        }
    );
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(sql, span.offset, span.len),
        Some("@law preserves_sum(orders.amount -> amount, filtered = true)")
    );
}

fn listed_tokens_schema() -> SchemaSpec {
    let toml = "[[tables]]\n\
                name = \"listed_tokens\"\n\
                columns = [\n\
                  { name = \"symbol\", type = \"text\", nullable = false },\n\
                  { name = \"active\", type = \"int\", nullable = true },\n\
                ]\n";
    parse_schema_toml(toml).expect("valid listed_tokens schema")
}

fn bounded_calls(law: &str) -> Vec<Call> {
    let plain = Call::new(LawName::new(law)).with("input_table", Value::table("listed_tokens"));
    let summing = plain.clone().with("output_column", Value::column("match_count"));
    let keyed = summing
        .clone()
        .with("by", Value::pairs(&[("symbol", "token")]))
        .with("filtered", Value::Flag(true));
    let unfiltered = plain.clone().with("filtered", Value::Flag(false));
    let by_symbol = summing
        .clone()
        .with("by", Value::pairs(&[("symbol", "symbol")]))
        .with("filtered", Value::Flag(true));
    vec![plain, summing, keyed, unfiltered, by_symbol]
}

fn bounded_labels(law: &str) -> Vec<String> {
    vec![
        format!("{law}(public.listed_tokens)"),
        format!("{law}(public.listed_tokens -> match_count)"),
        format!(
            "{law}(public.listed_tokens -> match_count, by = (symbol -> token), filtered = true)"
        ),
        format!("{law}(public.listed_tokens)"),
        format!("{law}(public.listed_tokens -> match_count, by = symbol, filtered = true)"),
    ]
}

fn assert_bounded_directives_bind(law: &str) {
    let sql = format!(
        "-- @law {law}(listed_tokens)\n\
         -- @law {law}(listed_tokens -> match_count)\n\
         -- @law {law}(listed_tokens -> match_count, by = (symbol -> token), filtered = true)\n\
         -- @law {law}(listed_tokens, filtered = false)\n\
         -- @law {law}(listed_tokens -> match_count, by = symbol, filtered = true)\n\
         SELECT symbol, symbol AS token, active AS match_count FROM listed_tokens WHERE active = 1\n"
    );
    let directives = parse_sql_directives(&sql).expect("bound forms should parse");
    assert_eq!(calls(directives), bounded_calls(law));

    let prepared = prepare_query(&sql, &listed_tokens_schema(), None).expect("bound forms bind");
    let labels: Vec<(&str, &str)> = prepared
        .spec
        .laws
        .iter()
        .map(|claim| (claim.label.law.as_str(), claim.label.text.as_str()))
        .collect();
    let expected = bounded_labels(law);
    let expected: Vec<(&str, &str)> = expected.iter().map(|text| (law, text.as_str())).collect();
    assert_eq!(labels, expected);
    assert!(prepared.spec.laws.iter().all(|claim| claim.label.on.is_none()));
}

fn assert_spanned_bound_error(sql: &str, schema: &SchemaSpec, expected: &LawError, message: &str) {
    let err = prepare_query(sql, schema, None).expect_err("the directive should be refused");
    assert_eq!(err.to_string(), message);
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert_eq!(&source, expected);
    let span = span.expect("expected directive span");
    let directive = sql.lines().next().and_then(|line| line.strip_prefix("-- "));
    assert_eq!(span_slice(sql, span.offset, span.len), directive);
}

fn assert_bounded_errors_name_the_law(law: &str) {
    let self_join = format!(
        "-- @law {law}(transactions, filtered = true)\n\
         SELECT a.hash FROM transactions a JOIN transactions b ON a.hash = b.hash \
         WHERE a.status = 1\n"
    );
    let refused = LawError::FilteredRefused {
        law: LawName::new(law),
        reason: FilterRefusal::ReadsTableTwice {
            table: TableName::public("transactions"),
            scans: 2,
        },
    };
    let message = format!(
        "`{law}`: `filtered = true` needs a query that reads `public.transactions` once, and this query reads it 2 times"
    );
    assert_spanned_bound_error(&self_join, &transactions_schema(), &refused, &message);

    let mismatched = format!(
        "-- @law {law}(listed_tokens, by = (symbol -> active))\n\
         SELECT symbol, active FROM listed_tokens\n"
    );
    let mismatch = LawError::KeyTypeMismatch {
        law: LawName::new(law),
        input: ColumnName::new("symbol"),
        input_type: SqlType::Text,
        output: ColumnName::new("active"),
        output_type: SqlType::Int,
    };
    let message = format!("`{law}`: key `symbol` is TEXT, but `active` is INT");
    assert_spanned_bound_error(&mismatched, &listed_tokens_schema(), &mismatch, &message);
}

#[test]
fn at_most_once_and_at_least_once_directives_parse_and_bind() {
    for law in ["at_most_once", "at_least_once"] {
        assert_bounded_directives_bind(law);
        assert_bounded_errors_name_the_law(law);
    }
}

fn search_path_schema(search_path: &str) -> SchemaSpec {
    let toml = format!(
        "[session]\n\
         search_path = {search_path}\n\
         [[tables]]\n\
         schema = \"billing\"\n\
         name = \"orders\"\n\
         columns = [{{ name = \"amount\", type = \"int\" }}]\n\
         [[tables]]\n\
         name = \"orders\"\n\
         columns = [{{ name = \"amount\", type = \"int\" }}]\n"
    );
    parse_schema_toml(&toml).expect("valid search_path schema")
}

#[test]
fn directive_table_resolves_through_search_path() {
    let sql = "-- @law preserves_sum(orders.amount -> amount)\nSELECT amount FROM public.orders\n";

    let billing = prepare_query(sql, &search_path_schema("[\"billing\", \"public\"]"), None)
        .expect("billing.orders comes first on the search_path");
    assert_one_label(&billing, "preserves_sum", "preserves_sum(billing.orders.amount -> amount)");

    let public = prepare_query(sql, &search_path_schema("[\"nope\", \"public\"]"), None)
        .expect("a missing schema on the search_path is skipped");
    assert_one_label(&public, "preserves_sum", "preserves_sum(public.orders.amount -> amount)");

    let err = prepare_query(sql, &search_path_schema("[\"nope\"]"), None)
        .expect_err("no search_path schema holds orders");
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(
        source,
        IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("orders")))
    );
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(sql, span.offset, span.len),
        Some("@law preserves_sum(orders.amount -> amount)")
    );
}

#[test]
fn law_without_a_law_form_fails_to_bind() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");
    let sql = "-- @law foreign_key(a -> t.b)\nSELECT id FROM orders\n";
    let directives = parse_sql_directives(sql).expect("foreign_key is a registry law");
    assert_eq!(directives.laws.len(), 1);

    let err = prepare_query(sql, &schema, None).expect_err("foreign_key has no law form");
    assert_eq!(err.to_string(), "`foreign_key` has no law form");
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert_eq!(source, LawError::FormNotOpen { law: LawName::new("foreign_key"), form: Form::Law });
    let span = span.expect("expected directive span");
    assert_eq!(span_slice(sql, span.offset, span.len), Some("@law foreign_key(a -> t.b)"));
}

#[test]
fn bad_law_column_keeps_its_error() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");
    let sql = "-- @law not_null(ordr_id)\nSELECT id FROM orders\n";
    let err = prepare_query(sql, &schema, None).expect_err("misspelled column should fail");
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new("ordr_id"))));
    let span = span.expect("expected directive span");
    assert_eq!(span_slice(sql, span.offset, span.len), Some("@law not_null(ordr_id)"));
}

#[test]
fn prepare_query_binds_one_claim_per_directive_in_order() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");
    let sql = "-- @law unique(id, nulls_distinct = false)\n\
               -- @law unique(id, amount, nulls_distinct = true)\n\
               -- @law not_null(amount)\n\
               -- @law unique(id)\n\
               SELECT id, amount FROM orders\n";
    let prepared = prepare_query(sql, &schema, None).expect("all laws bind");
    let labels: Vec<(&str, &str)> = prepared
        .spec
        .laws
        .iter()
        .map(|claim| (claim.label.law.as_str(), claim.label.text.as_str()))
        .collect();
    assert_eq!(
        labels,
        [
            ("unique", "unique(id)"),
            ("unique", "unique(id, amount, nulls_distinct = true)"),
            ("not_null", "not_null(amount)"),
            ("unique", "unique(id)"),
        ]
    );
    assert!(prepared.spec.laws.iter().all(|claim| claim.label.on.is_none()));
}

#[test]
fn parses_multiline_law_with_following_bound_and_nested_options() {
    let sql = "\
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

    let directives = parse_sql_directives(sql).expect("multi-line laws should parse");
    assert_eq!(directives.bound_override.map(|(bound, _)| bound.get()), Some(5));
    let expected_filtered = preserves_sum((None, "orders", "amount"), "total_amount")
        .with("by", Value::pairs(&[("token", "token")]))
        .with("filtered", Value::Flag(true));
    let expected_nested = preserves_sum((Some("analytics"), "orders", "amount"), "total_amount")
        .with("by", Value::pairs(&[("a", "x"), ("b", "b")]));
    assert_eq!(
        directives.laws.iter().map(|law| law.call.clone()).collect::<Vec<_>>(),
        vec![expected_filtered, expected_nested]
    );
    let first_span = directives.laws[0].span;
    assert_eq!(
        span_slice(sql, first_span.offset, first_span.len),
        Some(
            "@law preserves_sum(\n\
             --    orders.amount -> total_amount,\n\
             --    by = token,\n\
             --    filtered = true\n\
             -- )"
        )
    );
}

#[test]
fn multiline_law_handles_crlf_utf8_quotes_and_eof() {
    let sql = "-- café\r\n\
               -- @law unique(   \r\n\
               --   \"a)b\"\"(c\",   \r\n\
               --   \"é\"  \r\n\
               -- )   ";

    let directives = parse_sql_directives(sql).expect("CRLF and quoted parens should parse");
    assert_eq!(directives.laws.len(), 1);
    assert_eq!(
        directives.laws[0].call,
        Call::new(LawName::new("unique")).with("columns", Value::columns(&["a)b\"(c", "é"]))
    );
    let span = directives.laws[0].span;
    assert_eq!(
        span_slice(sql, span.offset, span.len),
        Some("@law unique(   \r\n--   \"a)b\"\"(c\",   \r\n--   \"é\"  \r\n-- )")
    );

    let single_with_quoted_open = "-- @law unique(\"a(b\")\n-- plain comment\nSELECT 1\n";
    let parsed = parse_sql_directives(single_with_quoted_open).expect("single-line quoted `(`");
    assert_eq!(
        span_slice(single_with_quoted_open, parsed.laws[0].span.offset, parsed.laws[0].span.len),
        Some("@law unique(\"a(b\")")
    );
}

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
fn multiline_law_stops_before_next_directive_blank_line_sql_or_bad_tokens() {
    for (sql, expected_message, expected_slice) in MULTILINE_DIRECTIVE_ERRORS {
        let err = parse_sql_directives(sql).expect_err("malformed multi-line law should fail");
        let FrontendError::InvalidDirectiveSyntax { message, span } = err else {
            panic!("expected InvalidDirectiveSyntax for `{sql}`, got {err:?}");
        };
        assert_eq!(message, *expected_message, "for `{sql}`");
        assert_eq!(span_slice(sql, span.offset, span.len), Some(*expected_slice), "for `{sql}`");
    }
}

#[test]
fn multiline_law_after_sql_reports_full_directive_span() {
    let sql = "SELECT id FROM orders;\n\
               -- @law not_null(\n\
               --   id\n\
               -- )\n";
    let err = parse_sql_directives(sql).expect_err("directive after SQL should fail");
    let FrontendError::DirectiveAfterSql { span } = err else {
        panic!("expected DirectiveAfterSql, got {err:?}");
    };
    assert_eq!(span_slice(sql, span.offset, span.len), Some("@law not_null(\n--   id\n-- )"));
}

#[test]
fn prepare_query_binds_and_reports_errors_for_multiline_laws() {
    let schema: SchemaSpec = parse_schema_toml(&orders_schema_toml(None)).expect("valid schema");
    let passing = "\
        -- @law preserves_sum(\n\
        --   orders.amount -> total_amount,\n\
        --   by = id\n\
        -- )\n\
        -- @bound 4\n\
        SELECT id, SUM(amount) AS total_amount FROM orders GROUP BY id\n";
    let prepared = prepare_query(passing, &schema, None).expect("multi-line law should bind");
    assert_eq!(prepared.spec.max_bound.get(), 4);
    assert_one_label(
        &prepared,
        "preserves_sum",
        "preserves_sum(public.orders.amount -> total_amount, by = id)",
    );

    let bad_col = "\
        -- @law preserves_sum(\n\
        --   orders.amount -> missing_total,\n\
        --   by = id\n\
        -- )\n\
        SELECT id, SUM(amount) AS total_amount FROM orders GROUP BY id\n";
    let err = prepare_query(bad_col, &schema, None).expect_err("missing column should fail");
    let FrontendError::Ir { source, span } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(
        source,
        IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new("missing_total")))
    );
    let span = span.expect("expected directive span");
    assert_eq!(
        span_slice(bad_col, span.offset, span.len),
        Some(
            "@law preserves_sum(\n\
             --   orders.amount -> missing_total,\n\
             --   by = id\n\
             -- )"
        )
    );
}
