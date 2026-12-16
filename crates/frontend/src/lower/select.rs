use std::collections::BTreeMap;

use sqlparser::ast::{
    Distinct, Expr, GroupByExpr, OrderBy, Query, Select, SelectFlavor, SelectItem,
    SelectItemQualifiedWildcardKind, SetExpr, Spanned, WildcardAdditionalOptions,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    Catalog, ColumnName, IrError, NumericTypmod, OutputSchema, ProjectionItem,
    RelationalExpression, ScalarExpression, validate_plan,
};

use crate::error::FrontendError;
use crate::temporal::SessionSettings;

use super::aggregate::{self, SelectAggregates};
use super::cast_type::CastTarget;
use super::order::{self, LimitCount, OrderScope};
use super::parse::{QualifiedNameRole, normalize_ident, parse_query};
use super::rewrite::unwrap_nested;
use super::scope::FromScope;
use super::{Lowerer, Result, from, subquery};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoweredQuery {
    pub plan: RelationalExpression,
    pub output_schema: OutputSchema,
}

/// A clause `sqlws` does not lower: its name, and where it appears in a statement whose span is
/// the second argument, or `None` when the statement lacks it.
pub(super) type Clause<T> = (&'static str, fn(&T, Span) -> Option<Span>);

const QUERY_OUTPUT_CLAUSES: &[Clause<Query>] = &[
    ("locking clause", |query, at| (!query.locks.is_empty()).then_some(at)),
    ("FOR clause", |query, at| query.for_clause.is_some().then_some(at)),
    ("SETTINGS", |query, at| {
        query.settings.as_deref().map(|items| items.first().map_or(at, Spanned::span))
    }),
    ("FORMAT", |query, at| query.format_clause.is_some().then_some(at)),
    ("pipe operator", |query, at| (!query.pipe_operators.is_empty()).then_some(at)),
];

const SELECT_LIST_CLAUSES: &[Clause<Select>] = &[
    ("FROM-first SELECT", |select, at| is_from_first(select.flavor).then_some(at)),
    ("SELECT EXCLUDE", |select, _| select.exclude.as_ref().map(Spanned::span)),
    ("SELECT INTO", |select, _| select.into.as_ref().map(Spanned::span)),
    ("optimizer hints", |select, at| (!select.optimizer_hints.is_empty()).then_some(at)),
    ("SELECT modifiers", |select, at| select.select_modifiers.is_some().then_some(at)),
    ("TOP", |select, at| (select.top.is_some() || select.top_before_distinct).then_some(at)),
    ("value table mode", |select, at| select.value_table_mode.is_some().then_some(at)),
];

const WINDOW_CLAUSES: &[Clause<Select>] = &[
    ("WINDOW", |select, _| select.named_window.first().map(Spanned::span)),
    ("QUALIFY", |select, _| select.qualify.as_ref().map(Spanned::span)),
    ("WINDOW/QUALIFY", |select, at| select.window_before_qualify.then_some(at)),
];

/// Unsupported query clauses, by the stage that would lower them, in the order they are reported.
const QUERY_CLAUSES: [&[Clause<Query>]; 2] = [order::LIMIT_CLAUSES, QUERY_OUTPUT_CLAUSES];

/// Unsupported `SELECT` clauses, by the stage that would lower them, in the order they are
/// reported.
const SELECT_CLAUSES: [&[Clause<Select>]; 6] = [
    SELECT_LIST_CLAUSES,
    from::FROM_CLAUSES,
    subquery::WHERE_CLAUSES,
    order::SORT_CLAUSES,
    aggregate::GROUPING_CLAUSES,
    WINDOW_CLAUSES,
];

const fn is_from_first(flavor: SelectFlavor) -> bool {
    match flavor {
        SelectFlavor::Standard => false,
        SelectFlavor::FromFirst | SelectFlavor::FromFirstNoSelect => true,
    }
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

type BoundProjection = (ProjectionItem, Option<NumericTypmod>);

enum PendingItem<'a> {
    Projection(BoundProjection),
    Wildcard {
        item: &'a SelectItem,
        options: &'a WildcardAdditionalOptions,
        qualifier: Option<&'a SelectItemQualifiedWildcardKind>,
    },
}

pub(super) fn has_wildcard_modifier(options: &WildcardAdditionalOptions) -> bool {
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

impl Lowerer<'_> {
    fn reject_unsupported<T>(&self, node: &T, at: Span, stages: &[&[Clause<T>]]) -> Result<()> {
        for (construct, span) in stages.iter().copied().flatten() {
            if let Some(span) = span(node, at) {
                return Err(self.unsupported_or(*construct, span, at));
            }
        }
        Ok(())
    }

    pub(super) fn reject_query_clauses(&self, query: &Query) -> Result<()> {
        self.reject_unsupported(query, query.span(), &QUERY_CLAUSES)
    }

    pub(super) fn reject_select_clauses(&self, select: &Select, select_span: Span) -> Result<()> {
        self.reject_unsupported(select, select_span, &SELECT_CLAUSES)
    }

    pub(super) fn lower_query(&self, query: &Query) -> Result<LoweredQuery> {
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
        order: Option<&OrderBy>,
        limit: Option<LimitCount>,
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
            column.ty.typmod = modifier;
        }
        Ok(LoweredQuery { plan, output_schema })
    }

    pub(super) fn is_distinct(
        &self,
        distinct: Option<&Distinct>,
        select_span: Span,
    ) -> Result<bool> {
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

    pub(super) fn group_by_exprs<'g>(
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
        let (expr, alias, lowered) = match item {
            SelectItem::UnnamedExpr(expr) => {
                let lowered = self.lower_select_expr(expr, scope, from_scope, aggs)?;
                (expr, self.bare_column_alias(expr)?, lowered)
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let alias = ColumnName::new(normalize_ident(alias));
                let lowered = if let Expr::Function(func) = unwrap_nested(expr) {
                    aggs.aggregate(self, func, Some(&alias), from_scope)?
                } else {
                    self.lower_select_expr(expr, scope, from_scope, aggs)?
                };
                (expr, alias, lowered)
            }
            SelectItem::ExprWithAliases { .. } => {
                return Err(self.unsupported("multi-alias projection", item.span()));
            }
            SelectItem::Wildcard(options) => {
                return Ok(PendingItem::Wildcard { item, options, qualifier: None });
            }
            SelectItem::QualifiedWildcard(kind, options) => {
                return Ok(PendingItem::Wildcard { item, options, qualifier: Some(kind) });
            }
        };
        let modifier = self.projected_modifier(expr, from_scope)?;
        Ok(PendingItem::Projection((ProjectionItem { expr: lowered, alias }, modifier)))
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
                .and_then(|bound| bound.ty.typmod));
        }
        let Some(constant) = self.typed_constant(expr)? else {
            return Ok(None);
        };
        let target = CastTarget::from_data_type(constant.data_type)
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
                let expr = ScalarExpression::Column(col.target.clone());
                (ProjectionItem { expr, alias: col.name.clone() }, col.ty.typmod)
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

#[cfg(test)]
mod tests {
    use sqlparser::ast::{Query, Select, SetExpr};

    use super::{QUERY_CLAUSES, SELECT_CLAUSES, parse_query};

    /// Fails to compile when `sqlparser` adds a clause that no stage lowers or rejects.
    #[test]
    fn every_clause_is_lowered_or_rejected() {
        let Query {
            body,
            with: _,
            order_by: _,
            limit_clause: _,
            fetch: _,
            locks: _,
            for_clause: _,
            settings: _,
            format_clause: _,
            pipe_operators: _,
        } = *parse_query("SELECT a FROM t").expect("query parses");
        let SetExpr::Select(select) = *body else { panic!("expected a SELECT body") };
        let Select {
            select_token: _,
            distinct: _,
            projection: _,
            from: _,
            selection: _,
            group_by: _,
            optimizer_hints: _,
            select_modifiers: _,
            top: _,
            top_before_distinct: _,
            exclude: _,
            into: _,
            lateral_views: _,
            prewhere: _,
            connect_by: _,
            cluster_by: _,
            distribute_by: _,
            sort_by: _,
            having: _,
            named_window: _,
            qualify: _,
            window_before_qualify: _,
            value_table_mode: _,
            flavor: _,
        } = *select;
        assert_eq!(QUERY_CLAUSES.iter().map(|stage| stage.len()).sum::<usize>(), 6);
        assert_eq!(SELECT_CLAUSES.iter().map(|stage| stage.len()).sum::<usize>(), 17);
    }
}
