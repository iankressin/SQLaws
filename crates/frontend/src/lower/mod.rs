mod aggregate;
mod cast;
mod cast_type;
mod compare;
mod containment;
mod expr;
mod from;
mod membership;
mod order;
mod pattern;
mod preimage;
mod range;
mod scope;
mod subquery;
mod temporal;

use std::collections::BTreeMap;

use sqlparser::ast::{
    Distinct, Expr, Function, GroupByExpr, Ident, ObjectName, ObjectNamePart, Query, Select,
    SelectFlavor, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Spanned, Statement,
    WildcardAdditionalOptions,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Span, Token, TokenWithSpan, Tokenizer};
use sqlws_ir::{
    Catalog, ColumnName, IrError, NumericTypmod, OutputSchema, ProjectionItem, RelationName,
    RelationalExpression, ScalarExpression, SchemaName, TableQualifier, validate_plan,
};

use crate::error::FrontendError;
use crate::numeric::NumericError;
use crate::span::{TextSpan, from_sqlparser_span};
use crate::temporal::{SessionSettings, TemporalError};

use self::aggregate::SelectAggregates;
use self::expr::unwrap_nested;
use self::order::OrderScope;
use self::scope::FromScope;

pub use self::cast_type::CastType;
pub use self::range::{MalformedRangeDetail, RangeError, RangeType};
pub use self::scope::{JoinSide, JoinUsingError};

type Result<T, E = FrontendError> = std::result::Result<T, E>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoweredQuery {
    pub plan: RelationalExpression,
    pub output_schema: OutputSchema,
}

#[doc = "Parses a single `PostgreSQL` query without resolving names or lowering expressions."]
#[doc = ""]
#[doc = "# Errors"]
#[doc = "Returns [`FrontendError`] for invalid SQL, empty input, multiple statements"]
#[doc = "or a non-query statement."]
pub fn check_sql_syntax(sql: &str) -> Result<(), FrontendError> {
    parse_query(sql).map(drop)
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

fn parse_query(sql: &str) -> Result<Box<Query>> {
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

/// Parses and lowers a single SQL `SELECT` statement into a validated relational IR plan,
/// reading date/time literals under the `session` settings.
///
/// # Errors
/// Returns [`FrontendError`] if the SQL fails to parse, is not exactly one supported `SELECT`
/// statement, omits a required column alias, contains an invalid cast, date/time literal, range,
/// or `JOIN USING` clause, or fails IR plan validation.
pub fn parse_and_lower_sql(
    sql: &str,
    catalog: &Catalog,
    session: &SessionSettings,
) -> Result<LoweredQuery, FrontendError> {
    let query = parse_query(sql)?;
    let lowerer = Lowerer { sql, catalog, session, ctes: BTreeMap::new() };
    lowerer.lower_query(&query)
}

#[derive(Clone)]
pub(super) struct Lowerer<'a> {
    sql: &'a str,
    pub(super) catalog: &'a Catalog,
    session: &'a SessionSettings,
    ctes: BTreeMap<RelationName, LoweredQuery>,
}

impl Lowerer<'_> {
    pub(super) fn span(&self, span: Span) -> Option<TextSpan> {
        from_sqlparser_span(self.sql, span)
    }

    pub(super) fn span_or(&self, span: Span, fallback: Span) -> Option<TextSpan> {
        self.span(span).or_else(|| self.span(fallback))
    }

    pub(super) fn unsupported(&self, construct: impl Into<String>, span: Span) -> FrontendError {
        FrontendError::UnsupportedConstruct { construct: construct.into(), span: self.span(span) }
    }

    pub(super) fn unsupported_or(
        &self,
        construct: impl Into<String>,
        span: Span,
        fallback: Span,
    ) -> FrontendError {
        FrontendError::UnsupportedConstruct {
            construct: construct.into(),
            span: self.span_or(span, fallback),
        }
    }

    pub(super) fn ir_error(&self, source: IrError, span: Span) -> FrontendError {
        FrontendError::Ir { source, span: self.span(span) }
    }

    pub(super) fn temporal_error(&self, source: TemporalError, span: Span) -> FrontendError {
        FrontendError::InvalidTemporalLiteral { source, span: self.span(span) }
    }

    pub(super) fn numeric_error(&self, source: NumericError, span: Span) -> FrontendError {
        FrontendError::InvalidNumeric { source, span: self.span(span) }
    }

    pub(super) fn range_error(&self, source: RangeError, span: Span) -> FrontendError {
        FrontendError::InvalidRange { source, span: self.span(span) }
    }

    pub(super) fn join_using_error(&self, source: JoinUsingError, span: Span) -> FrontendError {
        FrontendError::InvalidJoinUsing { source, span: self.span(span) }
    }

    pub(super) fn call_span(&self, func: &Function) -> Option<TextSpan> {
        let span = self.span(func.span())?;
        let rest = self.sql.get(span.offset + span.len..)?;
        let after_space = rest.trim_start();
        let closing_len =
            if after_space.starts_with(')') { rest.len() - after_space.len() + 1 } else { 0 };
        Some(TextSpan { offset: span.offset, len: span.len + closing_len })
    }

    pub(super) fn static_scope(&self, plan: &RelationalExpression) -> OutputSchema {
        validate_plan(self.catalog, plan).unwrap_or_default()
    }

    pub(super) fn reject_clauses<'c>(
        &self,
        fallback: Span,
        clauses: impl IntoIterator<Item = (Option<Span>, &'c str)>,
    ) -> Result<()> {
        for (clause_span, construct) in clauses {
            if let Some(span) = clause_span {
                return Err(self.unsupported_or(construct, span, fallback));
            }
        }
        Ok(())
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

    fn reject_query_clauses(&self, query: &Query) -> Result<()> {
        let Query {
            with: _,
            body: _,
            order_by: _,
            limit_clause: _,
            fetch,
            locks,
            for_clause,
            settings,
            format_clause,
            pipe_operators,
        } = query;
        let query_span = query.span();
        let settings_span =
            settings.as_deref().map(|items| items.first().map_or(query_span, Spanned::span));
        let clauses = [
            (fetch.as_ref().map(Spanned::span), "FETCH"),
            ((!locks.is_empty()).then_some(query_span), "locking clause"),
            (for_clause.is_some().then_some(query_span), "FOR clause"),
            (settings_span, "SETTINGS"),
            (format_clause.is_some().then_some(query_span), "FORMAT"),
            ((!pipe_operators.is_empty()).then_some(query_span), "pipe operator"),
        ];
        self.reject_clauses(query_span, clauses)
    }

    fn lower_query(&self, query: &Query) -> Result<LoweredQuery> {
        self.reject_query_clauses(query)?;
        let Query { with, body, order_by, limit_clause, .. } = query;
        let limit = limit_clause
            .as_ref()
            .map(|clause| self.lower_limit(clause, order_by.is_some()))
            .transpose()?;
        let with_scope = with.as_ref().map(|with| self.lower_with(with)).transpose()?;
        let lowerer = with_scope.as_ref().unwrap_or(self);
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let construct = match body.as_ref() {
            SetExpr::Select(select) => {
                return lowerer.lower_select(select, order_by.as_ref(), limit);
            }
            SetExpr::Query(_) => "parenthesized query",
            SetExpr::SetOperation { .. } => "set operation (UNION/INTERSECT/EXCEPT)",
            SetExpr::Values(_) => "VALUES query",
            _ => "unsupported query body",
        };
        Err(self.unsupported(construct, body.span()))
    }

    fn lower_select(
        &self,
        select: &Select,
        order: Option<&sqlparser::ast::OrderBy>,
        limit: Option<order::LimitCount>,
    ) -> Result<LoweredQuery> {
        let select_span = select.span();
        self.reject_select_clauses(select, select_span)?;
        let select_distinct = self.is_distinct(select.distinct.as_ref(), select_span)?;
        let group_by = self.group_by_exprs(&select.group_by, select_span)?;

        // SQL logical evaluation order: FROM/JOIN -> WHERE -> GROUP BY/aggregate -> SELECT -> DISTINCT.
        let (mut input, from_scope) = self.lower_from(&select.from, select_span)?;
        let scope = self.static_scope(&input);
        if let Some(predicate) = &select.selection {
            input = self.lower_where(input, predicate, &scope, &from_scope)?;
        }
        let mut aggs = SelectAggregates::new(self, &input, group_by, &from_scope, select_span)?;
        let pending = self.lower_projection(&select.projection, &scope, &from_scope, &mut aggs)?;
        let items = if aggs.is_aggregate() {
            self.collect_aggregate_items(pending)?
        } else {
            self.expand_row_items(&from_scope, pending)?
        };
        let (items, modifiers): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        let order_scope = OrderScope {
            projection: &select.projection,
            items: &items,
            modifiers: &modifiers,
            input: &scope,
            from: &from_scope,
            distinct: select_distinct,
        };
        let keys = self.lower_order_by(order, &order_scope, &mut aggs)?;
        if aggs.is_aggregate() {
            input = aggs.finish(self, input, select_span)?;
        }
        if !keys.is_empty() {
            let rows = validate_plan(self.catalog, &input)
                .map_err(|source| self.ir_error(source, select_span))?;
            self.validate_sort_keys(&keys, &rows, limit)?;
        }
        let limit = limit.map(|count| self.bind_limit(count, keys, &order_scope)).transpose()?;
        let plan = order::project(input, items, select_distinct, limit);
        let mut output_schema = validate_plan(self.catalog, &plan).map_err(|source| {
            if let IrError::UnorderedLimitKey(ty) = source {
                return self.unsupported(
                    format!("ordered LIMIT on {ty}"),
                    order.map_or(select_span, Spanned::span),
                );
            }
            self.ir_error(source, select_span)
        })?;
        // A cast or JOIN USING can drop the SQL type modifier without changing
        // the stored value's scale. Subsequent joins see the exposed modifier.
        for (column, modifier) in output_schema.columns.iter_mut().zip(modifiers) {
            column.numeric_typmod = modifier;
        }
        Ok(LoweredQuery { plan, output_schema })
    }

    fn reject_select_clauses(&self, select: &Select, select_span: Span) -> Result<()> {
        let Select {
            select_token: _,
            optimizer_hints,
            distinct: _,
            select_modifiers,
            top,
            top_before_distinct,
            projection: _,
            exclude,
            into,
            from: _,
            lateral_views,
            prewhere,
            selection: _,
            connect_by,
            group_by: _,
            cluster_by,
            distribute_by,
            sort_by,
            having,
            named_window,
            qualify,
            window_before_qualify,
            value_table_mode,
            flavor,
        } = select;
        let from_first = match flavor {
            SelectFlavor::Standard => false,
            SelectFlavor::FromFirst | SelectFlavor::FromFirstNoSelect => true,
        };
        let clauses = [
            (from_first.then_some(select_span), "FROM-first SELECT"),
            (exclude.as_ref().map(Spanned::span), "SELECT EXCLUDE"),
            (into.as_ref().map(Spanned::span), "SELECT INTO"),
            ((!optimizer_hints.is_empty()).then_some(select_span), "optimizer hints"),
            (select_modifiers.is_some().then_some(select_span), "SELECT modifiers"),
            ((top.is_some() || *top_before_distinct).then_some(select_span), "TOP"),
            (value_table_mode.is_some().then_some(select_span), "value table mode"),
            (lateral_views.first().map(Spanned::span), "LATERAL VIEW"),
            (prewhere.as_ref().map(Spanned::span), "PREWHERE"),
            (connect_by.first().map(Spanned::span), "CONNECT BY"),
            (cluster_by.first().map(Spanned::span), "CLUSTER BY"),
            (distribute_by.first().map(Spanned::span), "DISTRIBUTE BY"),
            (sort_by.first().map(Spanned::span), "SORT BY"),
            (having.as_ref().map(Spanned::span), "HAVING"),
            (named_window.first().map(Spanned::span), "WINDOW"),
            (qualify.as_ref().map(Spanned::span), "QUALIFY"),
            ((*window_before_qualify).then_some(select_span), "WINDOW/QUALIFY"),
        ];
        self.reject_clauses(select_span, clauses)
    }

    fn is_distinct(&self, distinct: Option<&Distinct>, select_span: Span) -> Result<bool> {
        match distinct {
            None => Ok(false),
            Some(Distinct::Distinct) => Ok(true),
            Some(Distinct::All) => Err(self.unsupported("SELECT ALL", select_span)),
            Some(Distinct::On(exprs)) => {
                let span = exprs.first().map_or(select_span, Spanned::span);
                Err(self.unsupported_or("SELECT DISTINCT ON", span, select_span))
            }
        }
    }

    fn group_by_exprs<'g>(
        &self,
        group_by: &'g GroupByExpr,
        select_span: Span,
    ) -> Result<&'g [Expr]> {
        let span = group_by.span();
        match group_by {
            GroupByExpr::All(_) => Err(self.unsupported_or("GROUP BY ALL", span, select_span)),
            GroupByExpr::Expressions(_, modifiers) if !modifiers.is_empty() => {
                Err(self.unsupported_or("GROUP BY modifier", span, select_span))
            }
            GroupByExpr::Expressions(exprs, _) => Ok(exprs),
        }
    }

    fn lower_projection<'p>(
        &self,
        projection: &'p [SelectItem],
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<Vec<PendingItem<'p>>> {
        projection
            .iter()
            .map(|item| self.lower_select_item(item, scope, from_scope, aggs))
            .collect()
    }

    fn lower_select_item<'p>(
        &self,
        item: &'p SelectItem,
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<PendingItem<'p>> {
        match item {
            SelectItem::UnnamedExpr(expr) => {
                let lowered = self.lower_select_expr(expr, scope, from_scope, aggs)?;
                let alias = self.bare_column_alias(expr)?;
                let modifier = self.projected_modifier(expr, from_scope)?;
                Ok(PendingItem::Projection((ProjectionItem { expr: lowered, alias }, modifier)))
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let alias = ColumnName::new(normalize_ident(alias));
                let lowered = if let Expr::Function(func) = unwrap_nested(expr) {
                    aggs.aggregate(self, func, Some(&alias), from_scope)?
                } else {
                    self.lower_select_expr(expr, scope, from_scope, aggs)?
                };
                let modifier = self.projected_modifier(expr, from_scope)?;
                Ok(PendingItem::Projection((ProjectionItem { expr: lowered, alias }, modifier)))
            }
            SelectItem::ExprWithAliases { .. } => {
                Err(self.unsupported("multi-alias projection", item.span()))
            }
            SelectItem::Wildcard(options) => {
                Ok(PendingItem::Wildcard { item, options, qualifier: None })
            }
            SelectItem::QualifiedWildcard(kind, options) => {
                Ok(PendingItem::Wildcard { item, options, qualifier: Some(kind) })
            }
        }
    }

    fn projected_modifier(
        &self,
        expr: &Expr,
        from_scope: &FromScope,
    ) -> Result<Option<NumericTypmod>> {
        let expr = unwrap_nested(expr);
        if let Some(column) = self.column_ref(expr)? {
            return Ok(from_scope
                .lookup(&column)
                .map_err(|source| self.ir_error(source, expr.span()))?
                .and_then(|bound| bound.numeric_typmod));
        }
        let Some(constant) = self.typed_constant(expr)? else {
            return Ok(None);
        };
        let target = cast_type::CastTarget::from_data_type(constant.data_type)
            .map_err(|source| self.numeric_error(source, constant.span))?;
        Ok(target.and_then(|cast| cast.typmod))
    }

    fn collect_aggregate_items(
        &self,
        pending: Vec<PendingItem<'_>>,
    ) -> Result<Vec<BoundProjection>> {
        let mut items = Vec::with_capacity(pending.len());
        for entry in pending {
            match entry {
                PendingItem::Projection(item) => items.push(item),
                PendingItem::Wildcard { item, .. } => {
                    return Err(self.unsupported("wildcard in aggregate query", item.span()));
                }
            }
        }
        Ok(items)
    }

    fn expand_row_items(
        &self,
        from_scope: &FromScope,
        pending: Vec<PendingItem<'_>>,
    ) -> Result<Vec<BoundProjection>> {
        let mut items = Vec::with_capacity(pending.len());
        for entry in pending {
            match entry {
                PendingItem::Projection(item) => items.push(item),
                PendingItem::Wildcard { options, qualifier, .. } => {
                    items.extend(self.lower_wildcard(from_scope, options, qualifier)?);
                }
            }
        }
        Ok(items)
    }

    fn lower_wildcard(
        &self,
        from_scope: &FromScope,
        options: &WildcardAdditionalOptions,
        qualifier: Option<&SelectItemQualifiedWildcardKind>,
    ) -> Result<Vec<BoundProjection>> {
        if has_wildcard_modifier(options) {
            return Err(self.unsupported("wildcard modifier", options.span()));
        }
        let columns = match qualifier {
            None => from_scope.visible(),
            Some(SelectItemQualifiedWildcardKind::ObjectName(name)) => {
                let qualifier = self.table_qualifier(name, QualifiedNameRole::Wildcard)?;
                from_scope
                    .qualified(&qualifier)
                    .map_err(|source| self.ir_error(source, name.span()))?
            }
            Some(SelectItemQualifiedWildcardKind::Expr(expr)) => {
                return Err(self.unsupported("expression wildcard", expr.span()));
            }
        };
        Ok(columns
            .iter()
            .map(|col| {
                (
                    ProjectionItem {
                        expr: ScalarExpression::Column(col.target.clone()),
                        alias: col.name.clone(),
                    },
                    col.numeric_typmod,
                )
            })
            .collect())
    }

    fn bare_column_alias(&self, expr: &Expr) -> Result<ColumnName> {
        match self.column_ref(expr)? {
            Some(col_ref) => Ok(col_ref.column),
            None => Err(FrontendError::MissingAlias {
                expr: expr.to_string(),
                span: self.span(expr.span()),
            }),
        }
    }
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

type BoundProjection = (ProjectionItem, Option<NumericTypmod>);

enum PendingItem<'a> {
    Projection(BoundProjection),
    Wildcard {
        item: &'a SelectItem,
        options: &'a WildcardAdditionalOptions,
        qualifier: Option<&'a SelectItemQualifiedWildcardKind>,
    },
}

fn has_wildcard_modifier(options: &WildcardAdditionalOptions) -> bool {
    let WildcardAdditionalOptions {
        wildcard_token: _,
        opt_ilike,
        opt_exclude,
        opt_except,
        opt_replace,
        opt_rename,
        opt_alias,
    } = options;
    opt_ilike.is_some()
        || opt_exclude.is_some()
        || opt_except.is_some()
        || opt_replace.is_some()
        || opt_rename.is_some()
        || opt_alias.is_some()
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
