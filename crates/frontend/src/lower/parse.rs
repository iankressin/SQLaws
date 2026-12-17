use sqlparser::ast::{
    Expr, Ident, ObjectName, ObjectNamePart, Query, Spanned, Statement, Value, ValueWithSpan,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Span, Token, TokenWithSpan, Tokenizer};
use sqlws_ir::{ColumnName, ColumnRef, RelationName, SchemaName, TableQualifier};

use crate::error::FrontendError;
use crate::span::{TextSpan, from_sqlparser_span};

use super::{Lowerer, Result, unsupported_at};

/// Parses a single `PostgreSQL` query without resolving names or lowering expressions.
///
/// # Errors
/// Returns [`FrontendError`] for invalid SQL, empty input, multiple statements or a non-query.
pub fn check_sql_syntax(sql: &str) -> Result<(), FrontendError> {
    parse_query(sql).map(drop)
}

pub(super) fn parse_query(sql: &str) -> Result<Box<Query>> {
    parse_query_with_divisions(sql).map(|(query, _)| query)
}

pub(super) fn parse_query_with_divisions(sql: &str) -> Result<(Box<Query>, usize)> {
    if let Some(offset) = sql.find('\0') {
        return Err(unsupported_at("NUL byte in SQL input", Some(TextSpan { offset, len: 1 })));
    }
    let dialect = PostgreSqlDialect {};
    let tokens = Tokenizer::new(&dialect, sql)
        .tokenize_with_location()
        .map_err(|err| FrontendError::SqlParse { message: err.to_string() })?;
    let tokens = postgres_tokens(sql, tokens)?;
    let divisions = tokens.iter().filter(|token| token.token == Token::Div).count();
    let mut statements = Parser::new(&dialect)
        .with_tokens_with_locations(tokens)
        .parse_statements()
        .map_err(|err| FrontendError::SqlParse { message: err.to_string() })?;
    if let Some(second) = statements.get(1) {
        let span = from_sqlparser_span(sql, second.span());
        return Err(FrontendError::MultipleStatements { count: statements.len(), span });
    }
    let statement = statements.pop().ok_or(FrontendError::EmptyQuery)?;
    let Statement::Query(query) = statement else {
        let span = from_sqlparser_span(sql, statement.span());
        return Err(unsupported_at("non-SELECT statement", span));
    };
    Ok((query, divisions))
}

fn postgres_tokens(sql: &str, tokens: Vec<TokenWithSpan>) -> Result<Vec<TokenWithSpan>> {
    let mut output = Vec::with_capacity(tokens.len());
    let mut tokens = tokens.into_iter();
    let mut follows_value = false;
    let mut after_dot = false;
    while let Some(mut token) = tokens.next() {
        if matches!(token.token, Token::Whitespace(_)) {
            output.push(token);
            continue;
        }
        if matches!(token.token, Token::Number(..))
            && let Some(next) = tokens.as_slice().first()
            && matches!(&next.token, Token::Word(word) if word.quote_style.is_none())
            && token.span.end == next.span.start
        {
            let span = from_sqlparser_span(sql, token.span.union(&next.span));
            return Err(unsupported_at("trailing junk after numeric literal", span));
        }
        if token.token == Token::DoubleEq {
            let span = from_sqlparser_span(sql, token.span);
            return Err(unsupported_at("binary operator `==`", span));
        }
        if let Token::Word(word) = &token.token
            && word.quote_style == Some('"')
            && word.value.is_empty()
        {
            let span = from_sqlparser_span(sql, token.span);
            return Err(unsupported_at("zero-length delimited identifier", span));
        }
        // PostgreSQL: reads postfix ISNULL as IS NULL, even where an implicit alias could appear.
        if follows_value
            && let Token::Word(word) = &token.token
            && word.quote_style.is_none()
            && word.value.eq_ignore_ascii_case("isnull")
        {
            output.push(TokenWithSpan::new(Token::make_keyword("IS"), token.span));
            token.token = Token::make_keyword("NULL");
        }
        // PostgreSQL: accepts postfix NOTNULL and IS NOT NULL, but NOT NULL by itself
        // must start an expression. The parser otherwise folds all three spellings.
        if follows_value
            && matches!(&token.token, Token::Word(word) if word.keyword == Keyword::NOT)
            && next_is_null(tokens.as_slice())
        {
            let span = from_sqlparser_span(sql, token.span);
            return Err(unsupported_at("postfix NOT NULL (use IS NOT NULL)", span));
        }
        follows_value = after_dot || ends_value(&token.token);
        after_dot = token.token == Token::Period;
        output.push(token);
    }
    Ok(output)
}

fn next_is_null(tokens: &[TokenWithSpan]) -> bool {
    tokens.iter().find(|t| !matches!(t.token, Token::Whitespace(_))).is_some_and(
        |next| matches!(&next.token, Token::Word(word) if word.keyword == Keyword::NULL),
    )
}

fn ends_value(token: &Token) -> bool {
    matches!(token, Token::RParen | Token::Number(..) | Token::SingleQuotedString(_))
        || matches!(token, Token::Word(word) if !matches!(word.keyword,
            Keyword::IS | Keyword::SELECT | Keyword::DISTINCT | Keyword::ALL | Keyword::WHERE
            | Keyword::ON | Keyword::NOT | Keyword::AND | Keyword::OR | Keyword::BETWEEN
            | Keyword::BY | Keyword::HAVING | Keyword::WHEN | Keyword::THEN | Keyword::ELSE
            | Keyword::AS))
}

// PostgreSQL: clips identifiers to NAMEDATALEN - 1 bytes without splitting a multibyte character.
pub(super) fn normalize_ident(ident: &Ident) -> String {
    let mut name = match ident.quote_style {
        Some(_) => ident.value.clone(),
        None => ident.value.to_ascii_lowercase(),
    };
    name.truncate(name.floor_char_boundary(63));
    name
}

// PostgreSQL: v17 excludes both reserved and type/function-only keywords from bare column names.
pub(super) fn reserved_name(name: &Ident) -> bool {
    const WORDS: &str = "all analyse analyze and any array as asc asymmetric authorization binary both \
        case cast check collate collation column concurrently constraint create cross current_catalog \
        current_date current_role current_schema current_time current_timestamp current_user default \
        deferrable desc distinct do else end except false fetch for foreign freeze from full grant \
        group having ilike in initially inner intersect into is isnull join lateral leading left like \
        limit localtime localtimestamp natural not notnull null offset on only or order outer overlaps \
        placing primary references returning right select session_user similar some symmetric system_user \
        table tablesample then to trailing true union unique user using variadic verbose when where window with";
    name.quote_style.is_none()
        && WORDS.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case(&name.value))
}

pub(super) fn single_quoted(expr: &Expr) -> Option<(&str, Span)> {
    let Expr::Value(value) = expr else { return None };
    single_quoted_value(value).map(|text| (text, value.span))
}

pub(super) fn single_quoted_value(value: &ValueWithSpan) -> Option<&str> {
    let Value::SingleQuotedString(text) = &value.value else { return None };
    Some(text)
}

pub(super) fn relation_name(ident: &Ident) -> RelationName {
    RelationName::new(normalize_ident(ident))
}

fn schema_qualified(schema: &Ident, table: &Ident) -> TableQualifier {
    TableQualifier::qualified(SchemaName::new(normalize_ident(schema)), relation_name(table))
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) struct QualifiedNameRole {
    catalog: &'static str,
    too_many_parts: &'static str,
    non_identifier: &'static str,
}

impl QualifiedNameRole {
    pub(super) const TABLE: Self = Self {
        catalog: "catalog-qualified table name",
        too_many_parts: "table name with more than two parts",
        non_identifier: "multi-part table name",
    };
    pub(super) const WILDCARD: Self = Self {
        catalog: "catalog-qualified wildcard",
        too_many_parts: "wildcard qualifier with more than two parts",
        non_identifier: "multi-part wildcard qualifier",
    };
}

impl Lowerer<'_> {
    pub(super) fn column_ref(&self, expr: &Expr) -> Result<Option<ColumnRef>> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let idents = match expr {
            Expr::Identifier(ident) => std::slice::from_ref(ident),
            Expr::CompoundIdentifier(idents) => idents.as_slice(),
            _ => return Ok(None),
        };
        if let Some(name) = idents.first()
            && reserved_name(name)
        {
            return Err(self.unsupported("unquoted reserved word in column reference", name.span));
        }
        let name = |ident| ColumnName::new(normalize_ident(ident));
        match idents {
            [column] => Ok(Some(ColumnRef::unqualified(name(column)))),
            [table, column] => Ok(Some(ColumnRef::qualified(relation_name(table), name(column)))),
            [schema, table, column] => {
                Ok(Some(ColumnRef::qualified(schema_qualified(schema, table), name(column))))
            }
            _ => {
                Err(self
                    .unsupported("multi-part identifier with more than three parts", expr.span()))
            }
        }
    }

    pub(super) fn single_ident<'n>(
        &self,
        name: &'n ObjectName,
        construct: &str,
    ) -> Result<&'n Ident> {
        match name.0.as_slice() {
            [ObjectNamePart::Identifier(ident)] => Ok(ident),
            _ => Err(self.unsupported(construct, name.span())),
        }
    }

    pub(super) fn table_qualifier(
        &self,
        name: &ObjectName,
        role: QualifiedNameRole,
    ) -> Result<TableQualifier> {
        let Some(idents) = name.0.iter().map(ObjectNamePart::as_ident).collect::<Option<Vec<_>>>()
        else {
            return Err(self.unsupported(role.non_identifier, name.span()));
        };
        match idents.as_slice() {
            [table] => Ok(TableQualifier::unqualified(relation_name(table))),
            [schema, table] => Ok(schema_qualified(schema, table)),
            [_, _, _] => Err(self.unsupported(role.catalog, name.span())),
            [] => Err(self.unsupported(role.non_identifier, name.span())),
            [_, _, _, _, ..] => Err(self.unsupported(role.too_many_parts, name.span())),
        }
    }
}
