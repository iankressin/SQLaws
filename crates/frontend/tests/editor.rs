#![cfg(test)]

use sqlws_frontend::{
    DirectiveKind, DirectiveLine, DirectivePlacement, DirectiveTokenKind, FrontendError, TextSpan,
    check_sql_syntax, diagnostic_span, parse_sql_directives, scan_directives,
};

fn slice(sql: &str, span: TextSpan) -> &str {
    &sql[span.offset..span.offset + span.len]
}

fn tokens<'a>(sql: &'a str, line: &DirectiveLine) -> Vec<(DirectiveTokenKind, &'a str)> {
    line.tokens.iter().map(|token| (token.kind, slice(sql, token.span))).collect()
}

#[test]
fn incomplete_header_preserves_spaces_and_quoted_identifiers() {
    use DirectiveTokenKind::{Directive, Identifier, LawName};

    let sql = "-- @law pre  \r\n-- @law unique(\"a\"\"b\"";
    let lines = scan_directives(sql);
    let [first, second] = lines.as_slice() else { panic!("{lines:?}") };
    assert_eq!(first.placement, DirectivePlacement::Header);
    assert_eq!(slice(sql, first.span), "@law pre  ");
    assert_eq!(tokens(sql, first), [(Directive, "@law"), (LawName, "pre")]);
    assert_eq!(
        tokens(sql, second),
        [(Directive, "@law"), (LawName, "unique"), (Identifier, "\"a\"\"b\"")]
    );
    assert!(parse_sql_directives(sql).is_err());
}

#[test]
fn partial_headers_are_distinct_from_complete_directives() {
    let sql = "-- @\n-- @la\n-- @boun\n-- @law\n-- @bound 12\t";
    let lines = scan_directives(sql);
    let heads: Vec<_> = lines.iter().map(|line| (line.kind, slice(sql, line.span))).collect();
    assert_eq!(
        heads,
        [
            (None, "@"),
            (None, "@la"),
            (None, "@boun"),
            (Some(DirectiveKind::Law), "@law"),
            (Some(DirectiveKind::Bound), "@bound 12\t"),
        ]
    );
    assert_eq!(tokens(sql, &lines[0]), [(DirectiveTokenKind::Directive, "@")]);
    assert_eq!(
        tokens(sql, &lines[4]),
        [(DirectiveTokenKind::Directive, "@bound"), (DirectiveTokenKind::Number, "12")]
    );
    assert!(scan_directives("-- @lawyer\n-- @boundary\n-- @note unrelated\n-- @123").is_empty());
}

#[test]
fn arguments_keep_source_order_during_edits() {
    use DirectiveTokenKind::{Boolean, Directive, Identifier, LawName, Operator, Option};

    let sql = "-- @law preserves_count(orders -> n, filtered = false, by=(id -> \"🦀";
    let lines = scan_directives(sql);
    assert_eq!(
        tokens(sql, &lines[0]),
        [
            (Directive, "@law"),
            (LawName, "preserves_count"),
            (Identifier, "orders"),
            (Operator, "->"),
            (Identifier, "n"),
            (Option, "filtered"),
            (Operator, "="),
            (Boolean, "false"),
            (Option, "by"),
            (Operator, "="),
            (Identifier, "id"),
            (Operator, "->"),
            (Identifier, "\"🦀"),
        ]
    );
}

#[test]
fn flag_words_in_column_positions_are_identifiers() {
    use DirectiveTokenKind::{Boolean, Directive, Identifier, LawName, Operator, Option};

    let sql = "-- @law unique(true, nulls_distinct, nulls_distinct = true)";
    assert!(parse_sql_directives(sql).is_ok());
    assert_eq!(
        tokens(sql, &scan_directives(sql)[0]),
        [
            (Directive, "@law"),
            (LawName, "unique"),
            (Identifier, "true"),
            (Identifier, "nulls_distinct"),
            (Option, "nulls_distinct"),
            (Operator, "="),
            (Boolean, "true"),
        ]
    );

    let sql = "-- @law preserves_count(orders, by = true)";
    assert!(parse_sql_directives(sql).is_ok());
    assert_eq!(tokens(sql, &scan_directives(sql)[0]).last(), Some(&(Identifier, "true")));
}

#[test]
fn ignores_sql_literals_and_ordinary_comments() {
    assert!(scan_directives("SELECT $$-- @law unique(x)$$").is_empty());
    for sql in [
        "/* outer /* @law unique(x) */ -- @bound 2 */ SELECT 1",
        "-- ordinary comment with -- @law unique(x)\nSELECT 1",
        "SELECT '-- @law unique(x)', \"-- @bound 2\"",
        "SELECT E'it\\'s -- @law unique(x)'",
        "SELECT 1 -- @la\n/* @author */",
    ] {
        assert!(scan_directives(sql).is_empty(), "{sql}");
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
    assert_eq!(slice(sql, block.tokens[0].span), "@bound");
    assert_eq!(body.placement, DirectivePlacement::Body);
    assert_eq!(body.kind, Some(DirectiveKind::Law));
    assert_eq!(slice(sql, body.span), "@law not_null(x)");
}

#[test]
fn syntax_check_needs_no_schema_or_lowering() {
    assert!(check_sql_syntax("SELECT unknown FROM missing ORDER BY unknown").is_ok());
    assert_eq!(check_sql_syntax("-- @bound 2"), Err(FrontendError::EmptyQuery));
    assert!(matches!(
        check_sql_syntax("SELECT 1; SELECT 2"),
        Err(FrontendError::MultipleStatements { count: 2, span: Some(_) })
    ));
    assert!(matches!(
        check_sql_syntax("DELETE FROM orders"),
        Err(FrontendError::UnsupportedConstruct { span: Some(_), .. })
    ));
}

#[test]
fn parser_locations() {
    let sql = "-- @law unique(order_id)\nSELECT ) FROM orders";
    let error = check_sql_syntax(sql).unwrap_err();
    assert_eq!(error.span(), None);
    assert_eq!(diagnostic_span(sql, &error), Some(TextSpan { offset: 32, len: 1 }));
    assert_eq!(slice(sql, diagnostic_span(sql, &error).unwrap()), ")");

    let sql = "SELECT order_id FROM";
    let error = check_sql_syntax(sql).unwrap_err();
    assert_eq!(diagnostic_span(sql, &error), Some(TextSpan { offset: sql.len(), len: 0 }));

    let sql = "-- 🦀\r\n-- @law unique(order_id)\r\nSELECT ) FROM orders";
    let error = check_sql_syntax(sql).unwrap_err();
    assert_eq!(slice(sql, diagnostic_span(sql, &error).unwrap()), ")");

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
}

#[test]
fn parser_columns_count_unicode_scalars() {
    let error = FrontendError::SqlParse { message: "bad token at Line: 1, Column: 3".to_owned() };
    assert_eq!(diagnostic_span("é 🦀", &error), Some(TextSpan { offset: 3, len: 4 }));
    for sql in ["é ", "é \nSELECT 1", "é \r\nSELECT 1"] {
        assert_eq!(diagnostic_span(sql, &error), None);
    }
}
