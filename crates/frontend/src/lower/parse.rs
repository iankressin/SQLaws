use sqlparser::ast::{
    Expr, Ident, ObjectName, ObjectNamePart, Query, Spanned, Statement, Value, ValueWithSpan,
};
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::{Span, Token, TokenWithSpan, Tokenizer};
use sqlws_ir::{ColumnName, ColumnRef, RelationName, SchemaName, TableQualifier};

use crate::Dialect;
use crate::error::FrontendError;
use crate::span::{TextSpan, from_sqlparser_span};

use super::{Lowerer, Result, unsupported_at};

/// Parses a single `PostgreSQL` query without resolving names or lowering expressions.
///
/// # Errors
/// Returns [`FrontendError`] for invalid SQL, empty input, multiple statements or a non-query.
pub fn check_sql_syntax(sql: &str) -> Result<(), FrontendError> {
    Dialect::default().check_sql_syntax(sql)
}

impl Dialect {
    /// Parses one query using this dialect's lexer and grammar.
    ///
    /// # Errors
    /// Rejects lexical errors, invalid SQL and non-query statements.
    pub fn check_sql_syntax(self, sql: &str) -> Result<()> {
        parse_query(sql, self).map(drop)
    }
}

pub(super) fn parse_query(sql: &str, dialect: Dialect) -> Result<Box<Query>> {
    parse_query_with_divisions(sql, dialect).map(|(query, _)| query)
}

pub(super) fn parse_query_with_divisions(
    sql: &str,
    dialect: Dialect,
) -> Result<(Box<Query>, usize)> {
    let tokens = tokenize(sql, dialect)?;
    let divisions = tokens.iter().filter(|token| token.token == Token::Div).count();
    let mut statements = Parser::new(dialect.parser())
        .with_tokens_with_locations(tokens)
        .parse_statements()
        .map_err(|err| parse_error(&err))?;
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

/// Parses `sql` as one expression and nothing after it.
pub(super) fn parse_condition(sql: &str, dialect: Dialect) -> Result<Expr> {
    let tokens = tokenize(sql, dialect)?;
    let mut parser = Parser::new(dialect.parser()).with_tokens_with_locations(tokens);
    let condition = parser.parse_expr().map_err(|err| parse_error(&err))?;
    parser.expect_token(&Token::EOF).map_err(|err| parse_error(&err))?;
    Ok(condition)
}

fn tokenize(sql: &str, dialect: Dialect) -> Result<Vec<TokenWithSpan>> {
    if let Some(offset) = sql.find('\0') {
        return Err(unsupported_at("NUL byte in SQL input", Some(TextSpan { offset, len: 1 })));
    }
    let tokens = Tokenizer::new(dialect.parser(), sql)
        .tokenize_with_location()
        .map_err(|err| FrontendError::SqlParse { message: err.to_string() })?;
    dialect.tokens(sql, tokens)
}

fn parse_error(error: &ParserError) -> FrontendError {
    FrontendError::SqlParse { message: error.to_string() }
}

pub(super) fn single_quoted(expr: &Expr) -> Option<(&str, Span)> {
    let Expr::Value(value) = expr else { return None };
    single_quoted_value(value).map(|text| (text, value.span))
}

pub(super) fn single_quoted_value(value: &ValueWithSpan) -> Option<&str> {
    let Value::SingleQuotedString(text) = &value.value else { return None };
    Some(text)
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
    pub(super) fn relation_name(&self, ident: &Ident) -> RelationName {
        RelationName::new(self.dialect.normalize(ident))
    }

    fn schema_qualified(&self, schema: &Ident, table: &Ident) -> TableQualifier {
        TableQualifier::qualified(
            SchemaName::new(self.dialect.normalize(schema)),
            self.relation_name(table),
        )
    }

    fn check_catalog(&self, catalog: &Ident) -> Result<()> {
        let actual = self.dialect.normalize(catalog);
        if self.catalog_name != Some(actual.as_str()) {
            return Err(self.unsupported("cross-catalog reference", catalog.span));
        }
        Ok(())
    }

    pub(super) fn check_qualifier(
        &self,
        scope: &super::scope::FromScope,
        table: &TableQualifier,
        parts: usize,
        span: Span,
    ) -> Result<()> {
        if self.catalog_name.is_some()
            && parts > 1
            && !scope.exposes_qualifier(table, parts).map_err(|err| self.ir_error(err, span))?
        {
            return Err(self.unsupported("qualifier not visible in FROM", span));
        }
        Ok(())
    }

    pub(super) fn column_ref(&self, expr: &Expr) -> Result<Option<ColumnRef>> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let idents = match expr {
            Expr::Identifier(ident) => std::slice::from_ref(ident),
            Expr::CompoundIdentifier(idents) => idents.as_slice(),
            _ => return Ok(None),
        };
        if let Some(name) = idents.first()
            && self.dialect.reserved(name)
        {
            return Err(self.unsupported("unquoted reserved word in column reference", name.span));
        }
        let name = |ident| ColumnName::new(self.dialect.normalize(ident));
        match idents {
            [column] => Ok(Some(ColumnRef::unqualified(name(column)))),
            [table, column] => {
                Ok(Some(ColumnRef::qualified(self.relation_name(table), name(column))))
            }
            [catalog, schema, table, column] if self.catalog_name.is_some() => {
                self.check_catalog(catalog)?;
                Ok(Some(ColumnRef::qualified(self.schema_qualified(schema, table), name(column))))
            }
            [schema, table, column] => {
                Ok(Some(ColumnRef::qualified(self.schema_qualified(schema, table), name(column))))
            }
            _ => {
                let problem = if self.catalog_name.is_some() {
                    "multi-part identifier with more than four parts"
                } else {
                    "multi-part identifier with more than three parts"
                };
                Err(self.unsupported(problem, expr.span()))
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
            [table] => Ok(TableQualifier::unqualified(self.relation_name(table))),
            [schema, table] => Ok(self.schema_qualified(schema, table)),
            [catalog, schema, table] if self.catalog_name.is_some() => {
                self.check_catalog(catalog)?;
                Ok(self.schema_qualified(schema, table))
            }
            [_, _, _] => Err(self.unsupported(role.catalog, name.span())),
            [] => Err(self.unsupported(role.non_identifier, name.span())),
            [_, _, _, _, ..] if self.catalog_name.is_some() => {
                Err(self.unsupported("relation qualifier with more than three parts", name.span()))
            }
            [_, _, _, _, ..] => Err(self.unsupported(role.too_many_parts, name.span())),
        }
    }
}
