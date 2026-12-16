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

use super::{Lowerer, Result};

#[doc = "Parses a single `PostgreSQL` query without resolving names or lowering expressions."]
#[doc = ""]
#[doc = "# Errors"]
#[doc = "Returns [`FrontendError`] for invalid SQL, empty input, multiple statements"]
#[doc = "or a non-query statement."]
pub fn check_sql_syntax(sql: &str) -> Result<(), FrontendError> {
    parse_query(sql).map(drop)
}

pub(super) fn parse_query(sql: &str) -> Result<Box<Query>> {
    if let Some(offset) = sql.find('\0') {
        return Err(FrontendError::UnsupportedConstruct {
            construct: "NUL byte in SQL input".to_owned(),
            span: Some(TextSpan { offset, len: 1 }),
        });
    }
    let dialect = PostgreSqlDialect {};
    let tokens = Tokenizer::new(&dialect, sql)
        .tokenize_with_location()
        .map_err(|err| FrontendError::SqlParse { message: err.to_string() })?;
    reject_postfix_not_null(sql, &tokens)?;
    let mut statements = Parser::new(&dialect)
        .with_tokens_with_locations(tokens)
        .parse_statements()
        .map_err(|err| FrontendError::SqlParse { message: err.to_string() })?;
    if let Some(second) = statements.get(1) {
        return Err(FrontendError::MultipleStatements {
            count: statements.len(),
            span: from_sqlparser_span(sql, second.span()),
        });
    }
    let statement = statements.pop().ok_or(FrontendError::EmptyQuery)?;
    let Statement::Query(query) = statement else {
        return Err(FrontendError::UnsupportedConstruct {
            construct: "non-SELECT statement".to_owned(),
            span: from_sqlparser_span(sql, statement.span()),
        });
    };
    Ok(query)
}

// PostgreSQL accepts postfix NOTNULL and IS NOT NULL, but NOT NULL by itself
// must start an expression. The parser otherwise folds all three spellings.
fn reject_postfix_not_null(sql: &str, tokens: &[TokenWithSpan]) -> Result<()> {
    let mut significant =
        tokens.iter().filter(|t| !matches!(t.token, Token::Whitespace(_))).peekable();
    let mut follows_value = false;
    while let Some(token) = significant.next() {
        if follows_value
            && matches!(&token.token, Token::Word(word) if word.keyword == Keyword::NOT)
            && significant.peek().is_some_and(
                |next| matches!(&next.token, Token::Word(word) if word.keyword == Keyword::NULL),
            )
        {
            return Err(FrontendError::UnsupportedConstruct {
                construct: "postfix NOT NULL (use IS NOT NULL)".to_owned(),
                span: from_sqlparser_span(sql, token.span),
            });
        }
        follows_value =
            matches!(token.token, Token::RParen | Token::Number(..) | Token::SingleQuotedString(_))
                || matches!(&token.token, Token::Word(word) if !matches!(word.keyword,
                Keyword::IS | Keyword::SELECT | Keyword::DISTINCT | Keyword::ALL | Keyword::WHERE
                | Keyword::ON | Keyword::NOT | Keyword::AND | Keyword::OR | Keyword::BETWEEN
                | Keyword::BY | Keyword::HAVING | Keyword::WHEN | Keyword::THEN | Keyword::ELSE));
    }
    Ok(())
}

// PostgreSQL clips identifiers to NAMEDATALEN - 1 bytes without splitting a multibyte character.
pub(super) fn normalize_ident(ident: &Ident) -> String {
    let mut name = match ident.quote_style {
        Some(_) => ident.value.clone(),
        None => ident.value.to_ascii_lowercase(),
    };
    name.truncate(name.floor_char_boundary(63));
    name
}

// PostgreSQL 17 excludes both reserved and type/function-only keywords from bare column names.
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
    let Expr::Value(value) = expr else {
        return None;
    };
    single_quoted_value(value).map(|text| (text, value.span))
}

pub(super) fn single_quoted_value(value: &ValueWithSpan) -> Option<&str> {
    let Value::SingleQuotedString(text) = &value.value else {
        return None;
    };
    Some(text)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum QualifiedNameRole {
    Table,
    Wildcard,
}

impl QualifiedNameRole {
    const fn catalog_construct(self) -> &'static str {
        match self {
            Self::Table => "catalog-qualified table name",
            Self::Wildcard => "catalog-qualified wildcard",
        }
    }

    const fn too_many_parts_construct(self) -> &'static str {
        match self {
            Self::Table => "table name with more than two parts",
            Self::Wildcard => "wildcard qualifier with more than two parts",
        }
    }

    const fn non_identifier_construct(self) -> &'static str {
        match self {
            Self::Table => "multi-part table name",
            Self::Wildcard => "multi-part wildcard qualifier",
        }
    }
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
            [table, column] => Ok(Some(ColumnRef::qualified(
                RelationName::new(normalize_ident(table)),
                name(column),
            ))),
            [schema, table, column] => Ok(Some(ColumnRef::qualified(
                TableQualifier::qualified(
                    SchemaName::new(normalize_ident(schema)),
                    RelationName::new(normalize_ident(table)),
                ),
                name(column),
            ))),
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
        let Some(idents) = name
            .0
            .iter()
            .map(|part| match part {
                ObjectNamePart::Identifier(ident) => Some(ident),
                ObjectNamePart::Function(_) => None,
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Err(self.unsupported(role.non_identifier_construct(), name.span()));
        };
        match idents.as_slice() {
            [table] => Ok(TableQualifier::unqualified(RelationName::new(normalize_ident(table)))),
            [schema, table] => Ok(TableQualifier::qualified(
                SchemaName::new(normalize_ident(schema)),
                RelationName::new(normalize_ident(table)),
            )),
            [_, _, _] => Err(self.unsupported(role.catalog_construct(), name.span())),
            [] => Err(self.unsupported(role.non_identifier_construct(), name.span())),
            [_, _, _, _, ..] => Err(self.unsupported(role.too_many_parts_construct(), name.span())),
        }
    }
}
