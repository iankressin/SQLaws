use sqlws_frontend::{
    DirectiveKind, DirectiveLine, DirectivePlacement, DirectiveToken, FrontendError, TextSpan,
    check_sql_syntax, diagnostic_span, parse_sql_directives, scan_directives,
};

use crate::common::span_slice;

fn tokens(sql: &str, line: &DirectiveLine) -> String {
    let token =
        |token: &DirectiveToken| format!("{:?} {}", token.kind, span_slice(sql, token.span));
    line.tokens.iter().map(token).collect::<Vec<_>>().join(", ")
}

#[test]
fn incomplete_and_partial_headers_keep_spaces_and_quotes_and_differ_from_complete_ones() {
    let sql = "-- @law pre  \r\n-- @law unique(\"a\"\"b\"";
    let lines = scan_directives(sql);
    let [first, second] = lines.as_slice() else { panic!("{lines:?}") };
    assert_eq!(first.placement, DirectivePlacement::Header);
    assert_eq!(span_slice(sql, first.span), "@law pre  ");
    assert_eq!(tokens(sql, first), "Directive @law, LawName pre");
    assert_eq!(tokens(sql, second), "Directive @law, LawName unique, Identifier \"a\"\"b\"");
    assert!(parse_sql_directives(sql).is_err());

    let sql = "-- @\n-- @la\n-- @boun\n-- @law\n-- @bound 12\t";
    let lines = scan_directives(sql);
    let kinds: Vec<_> = lines.iter().map(|line| line.kind).collect();
    let heads: Vec<_> = lines.iter().map(|line| span_slice(sql, line.span)).collect();
    assert_eq!(kinds, [None, None, None, Some(DirectiveKind::Law), Some(DirectiveKind::Bound)]);
    assert_eq!(heads, ["@", "@la", "@boun", "@law", "@bound 12\t"]);
    assert_eq!(tokens(sql, &lines[0]), "Directive @");
    assert_eq!(tokens(sql, &lines[4]), "Directive @bound, Number 12");
    assert!(scan_directives("-- @lawyer\n-- @boundary\n-- @note unrelated\n-- @123").is_empty());
}

#[test]
fn arguments_keep_source_order_during_edits_and_flag_words_in_column_positions_are_identifiers() {
    let sql = "-- @law preserves_count(orders -> n, filtered = false, by=(id -> \"🦀";
    let expected = "Directive @law, LawName preserves_count, Identifier orders, Operator ->, \
                    Identifier n, Option filtered, Operator =, Boolean false, Option by, \
                    Operator =, Identifier id, Operator ->, Identifier \"🦀";
    assert_eq!(tokens(sql, &scan_directives(sql)[0]), expected);

    let sql = "-- @law unique(true, nulls_distinct, nulls_distinct = true)";
    assert!(parse_sql_directives(sql).is_ok());
    let expected = "Directive @law, LawName unique, Identifier true, Identifier nulls_distinct, \
                    Option nulls_distinct, Operator =, Boolean true";
    assert_eq!(tokens(sql, &scan_directives(sql)[0]), expected);

    let sql = "-- @law preserves_sum(orders.amount +\n-- web.\"a+b\" -> n)";
    let expected = "Directive @law, LawName preserves_sum, Identifier orders, Identifier amount, \
                    Operator +, Identifier web, Identifier \"a+b\", Operator ->, Identifier n";
    assert_eq!(tokens(sql, &scan_directives(sql)[0]), expected);

    let sql = "-- @law preserves_count(orders, by = true)";
    assert!(parse_sql_directives(sql).is_ok());
    assert!(tokens(sql, &scan_directives(sql)[0]).ends_with(", Identifier true"));
}

#[test]
fn multiline_law_keeps_token_positions_and_flag_context() {
    let sql = concat!(
        "-- @law preserves_sum(\r\n",
        "  --   orders.\"🦀)\" -> total,\r\n",
        "-- by = (\r\n",
        "--\tid -> order_id),\r\n",
        "-- filtered\r\n",
        "--\r\n",
        "--   =\r\n",
        "--   true)\r\n",
        "-- ordinary comment\r\n",
        "-- @bound 4\r\n",
        "SELECT 1",
    );
    let parsed = parse_sql_directives(sql).unwrap();
    let lines = scan_directives(sql);
    let [law, bound] = lines.as_slice() else { panic!("{lines:?}") };
    let expected = "Directive @law, LawName preserves_sum, Identifier orders, Identifier \"🦀)\", \
                    Operator ->, Identifier total, Option by, Operator =, Identifier id, \
                    Operator ->, Identifier order_id, Option filtered, Operator =, Boolean true";
    assert_eq!(tokens(sql, law), expected);
    assert_eq!(law.span, parsed.laws[0].span);
    assert_eq!(span_slice(sql, bound.span), "@bound 4");
}

#[test]
fn incomplete_law_highlights_continuations_only_until_the_next_boundary() {
    for stop in ["\n-- @bound 3", "\n\n-- unrelated", "\nSELECT 1", ""] {
        let sql = format!("-- @law unique(\n--   order_id{stop}");
        let lines = scan_directives(&sql);
        assert_eq!(tokens(&sql, &lines[0]), "Directive @law, LawName unique, Identifier order_id");
        assert_eq!(span_slice(&sql, lines[0].span), "@law unique(\n--   order_id");
    }
}

#[test]
fn misplaced_directives_retain_their_placement() {
    let sql = "/* 🦀 */ -- @law unique(x)\n/* @bound 4 */\nSELECT x -- @law not_null(x)";
    let lines = scan_directives(sql);
    let [header, block, body] = lines.as_slice() else { panic!("{lines:?}") };
    assert_eq!(header.placement, DirectivePlacement::Header);
    assert_eq!(block.placement, DirectivePlacement::Block);
    assert_eq!(block.kind, Some(DirectiveKind::Bound));
    assert_eq!(span_slice(sql, block.tokens[0].span), "@bound");
    assert_eq!(body.placement, DirectivePlacement::Body);
    assert_eq!(body.kind, Some(DirectiveKind::Law));
    assert_eq!(span_slice(sql, body.span), "@law not_null(x)");
}

#[test]
fn syntax_check_needs_no_schema_or_lowering() {
    use FrontendError::{EmptyQuery, MultipleStatements, UnsupportedConstruct};
    assert!(check_sql_syntax("SELECT unknown FROM missing ORDER BY unknown").is_ok());
    assert_eq!(check_sql_syntax("-- @bound 2"), Err(EmptyQuery));
    let statements = check_sql_syntax("SELECT 1; SELECT 2");
    assert!(matches!(statements, Err(MultipleStatements { count: 2, span: Some(_) })));
    let delete = check_sql_syntax("DELETE FROM orders");
    assert!(matches!(delete, Err(UnsupportedConstruct { span: Some(_), .. })));
}

#[test]
fn diagnostic_spans_count_unicode_scalars_keep_directive_spans_and_skip_bad_messages() {
    let located = |sql: &str| diagnostic_span(sql, &check_sql_syntax(sql).unwrap_err());
    let sql = "-- @law unique(order_id)\nSELECT ) FROM orders";
    assert_eq!(check_sql_syntax(sql).unwrap_err().span(), None);
    assert_eq!(located(sql), Some(TextSpan { offset: 32, len: 1 }));
    let sql = "SELECT order_id FROM";
    assert_eq!(located(sql), Some(TextSpan { offset: sql.len(), len: 0 }));
    let sql = "-- 🦀\r\n-- @law unique(order_id)\r\nSELECT ) FROM orders";
    assert_eq!(span_slice(sql, located(sql).unwrap()), ")");

    for message in [
        "unrecognized parser message",
        "unexpected token at Line: 1, Column: bad",
        "unexpected token at Line: 1, Column: 2 extra",
        "unexpected token at Line: 1, Column: 99",
        "unexpected token at Line: 0, Column: 1",
        "unexpected token at Line: 1, Column: 0",
    ] {
        let error = FrontendError::SqlParse { message: message.to_owned() };
        assert_eq!(diagnostic_span(sql, &error), None, "{message}");
    }

    let span = TextSpan { offset: 12, len: 21 };
    let error = FrontendError::InvalidDirectiveSyntax { message: "bad law".to_owned(), span };
    assert_eq!(diagnostic_span(sql, &error), Some(span));

    let error = FrontendError::SqlParse { message: "bad token at Line: 1, Column: 3".to_owned() };
    assert_eq!(diagnostic_span("é 🦀", &error), Some(TextSpan { offset: 3, len: 4 }));
    for sql in ["é ", "é \nSELECT 1", "é \r\nSELECT 1"] {
        assert_eq!(diagnostic_span(sql, &error), None);
    }
}
