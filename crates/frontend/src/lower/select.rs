use sqlparser::ast::{
    Distinct, Expr, GroupByExpr, Ident, OrderBy, Query, Select, SelectFlavor, SelectItem,
    SelectItemQualifiedWildcardKind, SetExpr, Spanned, WildcardAdditionalOptions,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    Catalog, ColumnName, IrError, Literal, OutputSchema, ProjectionItem, RelationalExpression,
    ScalarExpression, SqlType, validate_plan,
};

use crate::error::FrontendError;
use crate::schema::SchemaSpec;
use crate::temporal::SessionSettings;

use super::aggregate::{self, SelectAggregates};
use super::analyze::Names;
use super::coalesce::is_coalesce;
use super::division::division_operator;
use super::expr::ExprCx;
use super::integer::{Projection, ProjectionType};
use super::operators::OperatorKind;
use super::order::{self, LimitCount, OrderScope};
use super::output::{ProjectionMode, plan_labels};
use super::parameters::Parameters;
use super::parse::{QualifiedNameRole, parse_query};
use super::rewrite::unwrap_nested;
use super::scope::{BoundColumn, FromScope};
use super::{Lowerer, Result, from, lower_checked_sql, subquery};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoweredQuery {
    pub plan: RelationalExpression,
    pub output_schema: OutputSchema,
}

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
    ("FROM-first SELECT", |select, at| match select.flavor {
        SelectFlavor::Standard => None,
        SelectFlavor::FromFirst | SelectFlavor::FromFirstNoSelect => Some(at),
    }),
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

pub(super) const QUERY_CLAUSES: &[&[Clause<Query>]] = &[order::LIMIT_CLAUSES, QUERY_OUTPUT_CLAUSES];

pub(super) const SELECT_CLAUSES: &[&[Clause<Select>]] = &[
    SELECT_LIST_CLAUSES,
    from::FROM_CLAUSES,
    subquery::WHERE_CLAUSES,
    order::SORT_CLAUSES,
    aggregate::GROUPING_CLAUSES,
    WINDOW_CLAUSES,
];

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
    let query = parse_query(sql, crate::Dialect::default())?;
    let parameters = Parameters::default();
    let lowerer = Lowerer::new(sql, catalog, session, &parameters);
    lowerer.lower_statement(&query, ProjectionMode::Values)?.complete()
}

impl SchemaSpec {
    /// Resolves a single SQL query against this schema and its session.
    ///
    /// # Errors
    /// Returns a frontend error for unsupported SQL or invalid bindings.
    pub fn lower_sql(&self, sql: &str) -> Result<LoweredQuery> {
        lower_checked_sql(sql, self, &Parameters::default())?.complete()
    }
}

pub(super) type BoundProjection = (ProjectionItem, ProjectionType);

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
    pub(super) fn reject_any<T: Spanned>(&self, node: &T, stages: &[&[Clause<T>]]) -> Result<()> {
        let at = node.span();
        let clauses = stages.iter().copied().flatten();
        self.reject_clauses(at, clauses.map(|(construct, span)| (span(node, at), *construct)))
    }

    /// Lowers a query inside another one, which reads every column.
    pub(super) fn lower_query(&self, query: &Query) -> Result<LoweredQuery> {
        let projection = self.lower_projection(query, ProjectionMode::Values)?;
        self.require_known(&projection.types, query.span())?;
        Ok(projection.exposed())
    }

    fn require_known(&self, types: &[ProjectionType], span: Span) -> Result<()> {
        let unknown = types.iter().find_map(|ty| ty.source.unknown());
        unknown.map_or(Ok(()), |quotient| Err(self.unknown_quotient(quotient, span)))
    }

    pub(super) fn lower_projection(
        &self,
        query: &Query,
        mode: ProjectionMode,
    ) -> Result<Projection> {
        self.reject_any(query, QUERY_CLAUSES)?;
        let Query { with, body, order_by, limit_clause, .. } = query;
        let limit = limit_clause
            .as_ref()
            .map(|clause| self.lower_limit(clause, order_by.is_some()))
            .transpose()?
            .flatten();
        let with_scope = with.as_ref().map(|with| self.lower_with(with, mode)).transpose()?;
        let lowerer = with_scope.as_ref().unwrap_or(self);
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let construct = match body.as_ref() {
            SetExpr::Select(select) => {
                return lowerer.lower_select(select, order_by.as_ref(), limit, mode);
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
        mode: ProjectionMode,
    ) -> Result<Projection> {
        let select_span = select.span();
        self.reject_any(select, SELECT_CLAUSES)?;
        let select_distinct = self.is_distinct(select, select_span)?;
        let group_by = self.group_by_exprs(select, select_span)?;

        // SQL: logical evaluation order: FROM/JOIN -> WHERE -> GROUP BY/aggregate -> SELECT -> DISTINCT.
        let (mut input, from_scope) = self.lower_from(&select.from, select_span)?;
        let scope = self.static_scope(&input);
        if let Some(predicate) = &select.selection {
            input = self.lower_where(input, predicate, &scope, &from_scope)?;
        }
        let mut aggs = SelectAggregates::new(self, &input, group_by, &from_scope, select_span)?;
        let lower_item = |item| {
            if mode == ProjectionMode::Descriptor
                && let Some(item) = self.describe_item(item, &from_scope, &mut aggs)?
            {
                return Ok(PendingItem::Projection(item));
            }
            self.lower_select_item(item, &scope, &from_scope, &mut aggs)
        };
        let pending = select.projection.iter().map(lower_item).collect::<Result<_>>()?;
        let (mut items, modifiers) =
            self.expand_wildcards(pending, (!aggs.is_aggregate()).then_some(&from_scope))?;
        if select_distinct {
            self.require_known(&modifiers, select_span)?;
        }
        let order_scope = OrderScope {
            projection: &select.projection,
            items: &items,
            modifiers: &modifiers,
            input: &scope,
            from: &from_scope,
            distinct: select_distinct,
        };
        let keys = self.lower_order_by(order, &order_scope, &mut aggs)?;
        self.evaluate_selected(&input, &aggs);
        if aggs.is_aggregate() {
            input = aggs.finish(self, input, select_span)?;
        }
        if !keys.is_empty() {
            let rows = self.plan_schema(&input, select_span)?;
            self.validate_sort_keys(&keys, &rows, limit)?;
        }
        let labels = plan_labels(&mut items, &modifiers, mode);
        let limit =
            limit.map(|count| self.bind_limit(count, keys, &items, select_distinct)).transpose()?;
        let plan = order::project(input, items, select_distinct, limit);
        let mut output_schema = self.validate_projection(&plan, select_span, order)?;
        for (column, modifier) in output_schema.columns.iter_mut().zip(&modifiers) {
            column.ty.typmod = modifier.typmod;
            self.dialect.validate_column(column.ty).map_err(|error| {
                self.unsupported(format!("unsupported output type ({error})"), select_span)
            })?;
        }
        Ok(Projection { query: LoweredQuery { plan, output_schema }, types: modifiers, labels })
    }

    fn validate_projection(
        &self,
        plan: &RelationalExpression,
        select_span: Span,
        order: Option<&OrderBy>,
    ) -> Result<OutputSchema> {
        validate_plan(self.catalog, plan).map_err(|source| {
            if let IrError::UnorderedLimitKey(ty) = source {
                let span = order.map_or(select_span, Spanned::span);
                return self.unsupported(format!("ordered LIMIT on {ty}"), span);
            }
            self.ir_error(source, select_span)
        })
    }

    pub(super) fn is_distinct(&self, select: &Select, select_span: Span) -> Result<bool> {
        match &select.distinct {
            None => Ok(false),
            Some(Distinct::Distinct) => Ok(true),
            Some(Distinct::All) => Err(self.unsupported("SELECT ALL", select_span)),
            Some(Distinct::On(exprs)) => {
                let span = exprs.first().map_or(select_span, Spanned::span);
                Err(self.unsupported_or("SELECT DISTINCT ON", span, select_span))
            }
        }
    }

    pub(super) fn group_by_exprs<'s>(&self, select: &'s Select, at: Span) -> Result<&'s [Expr]> {
        let span = select.group_by.span();
        match &select.group_by {
            GroupByExpr::All(_) => Err(self.unsupported_or("GROUP BY ALL", span, at)),
            GroupByExpr::Expressions(_, modifiers) if !modifiers.is_empty() => {
                Err(self.unsupported_or("GROUP BY modifier", span, at))
            }
            GroupByExpr::Expressions(exprs, _) => Ok(exprs),
        }
    }

    fn lower_select_item<'p>(
        &self,
        item: &'p SelectItem,
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<PendingItem<'p>> {
        if let Some(item) = self.lower_quotient_item(item, scope, from_scope, aggs)? {
            return Ok(PendingItem::Projection(item));
        }
        let (expr, alias, lowered) = match item {
            SelectItem::UnnamedExpr(expr) => {
                let lowered = self.lower_local_expr(expr, scope, from_scope, Some(aggs))?;
                let alias = if let Some(column) = self.column_ref(expr)? {
                    column.column
                } else if matches!(unwrap_nested(expr), Expr::Function(func) if is_coalesce(func)) {
                    self.require(
                        crate::dialects::Extension::ImplicitLabels,
                        "COALESCE without an alias",
                        expr.span(),
                    )?;
                    ColumnName::new("coalesce")
                } else {
                    let span = self.span(expr.span());
                    return Err(FrontendError::MissingAlias { expr: expr.to_string(), span });
                };
                (expr, alias, lowered)
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let alias = self.column_alias(alias)?;
                let lowered = if let Expr::Function(func) = unwrap_nested(expr)
                    && !is_coalesce(func)
                {
                    aggs.aggregate(self, func, Some(&alias), from_scope)?
                } else {
                    self.lower_local_expr(expr, scope, from_scope, Some(aggs))?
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
        if matches!(lowered, ScalarExpression::Literal(Literal::Null)) {
            self.require(
                crate::dialects::Extension::UnknownAsText,
                "projection with unknown type",
                expr.span(),
            )?;
        }
        let modifier = self.projected_type(expr, &lowered, from_scope, aggs)?;
        Ok(PendingItem::Projection((ProjectionItem { expr: lowered, alias }, modifier)))
    }

    /// A top-level quotient, or a column with one that sqlws cannot compute.
    fn lower_quotient_item(
        &self,
        item: &SelectItem,
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<Option<BoundProjection>> {
        let (expr, alias) = match item {
            SelectItem::UnnamedExpr(expr) => (unwrap_nested(expr), None),
            SelectItem::ExprWithAlias { expr, alias } => (unwrap_nested(expr), Some(alias)),
            SelectItem::ExprWithAliases { .. }
            | SelectItem::Wildcard(_)
            | SelectItem::QualifiedWildcard(..) => return Ok(None),
        };
        if let Some(column) = self.bind_name(expr, Names::Local(from_scope))? {
            let bound = self.bound_column(&column, from_scope)?;
            if bound.source.unknown().is_none() {
                return Ok(None);
            }
            let alias = alias.map(|alias| self.column_alias(alias)).transpose()?;
            let alias = alias.unwrap_or_else(|| column.reference.column.clone());
            let item = unknown_item(bound.ty.sql, alias);
            let ty = ProjectionType::column(bound);
            aggs.record_column(column);
            return Ok(Some((item, ty)));
        }
        let (Some(op), Expr::BinaryOp { left, right, .. }) = (division_operator(expr), expr) else {
            return Ok(None);
        };
        if !OperatorKind::Division(op).available(self.dialect) {
            return Ok(None);
        }
        let mut cx = ExprCx { scope, names: Names::Local(from_scope), aggs: Some(aggs) };
        let division = self.lower_division(op, [left, right], expr.span(), &mut cx)?;
        let alias = alias.map(|alias| self.column_alias(alias)).transpose()?;
        Ok(Some(division.into_item(alias)))
    }

    fn column_alias(&self, alias: &Ident) -> Result<ColumnName> {
        if self.dialect.reserved(alias) {
            self.require(
                crate::dialects::Extension::ReservedColumnAliases,
                "unquoted reserved word in column alias",
                alias.span,
            )?;
        }
        Ok(ColumnName::new(self.dialect.normalize(alias)))
    }

    /// The projection with each wildcard expanded in `row_scope`. An aggregate query has no row
    /// scope and rejects wildcards.
    fn expand_wildcards(
        &self,
        pending: Vec<PendingItem<'_>>,
        row_scope: Option<&FromScope>,
    ) -> Result<(Vec<ProjectionItem>, Vec<ProjectionType>)> {
        let mut items = Vec::with_capacity(pending.len());
        for entry in pending {
            match (entry, row_scope) {
                (PendingItem::Projection(item), _) => items.push(item),
                (PendingItem::Wildcard { options, qualifier, .. }, Some(from_scope)) => {
                    items.extend(self.lower_wildcard(from_scope, options, qualifier)?);
                }
                (PendingItem::Wildcard { item, .. }, None) => {
                    return Err(self.unsupported("wildcard in aggregate query", item.span()));
                }
            }
        }
        Ok(items.into_iter().unzip())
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
                let qualifier = self.table_qualifier(name, QualifiedNameRole::WILDCARD)?;
                self.check_qualifier(from_scope, &qualifier, name.0.len(), name.span())?;
                from_scope
                    .qualified(&qualifier)
                    .map_err(|source| self.ir_error(source, name.span()))?
            }
            Some(SelectItemQualifiedWildcardKind::Expr(expr)) => {
                return Err(self.unsupported("expression wildcard", expr.span()));
            }
        };
        let project = |col: &BoundColumn| {
            let item = if col.source.unknown().is_some() {
                unknown_item(col.ty.sql, col.name.clone())
            } else {
                let expr = ScalarExpression::Column(col.target.clone());
                ProjectionItem { expr, alias: col.name.clone() }
            };
            (item, ProjectionType::column(col))
        };
        Ok(columns.iter().map(project).collect())
    }
}

/// An item with the type of a quotient that sqlws cannot compute, and no value.
pub(super) fn unknown_item(ty: SqlType, alias: ColumnName) -> ProjectionItem {
    ProjectionItem { expr: ScalarExpression::Literal(Literal::TypedNull(ty)), alias }
}

#[cfg(test)]
mod tests {
    use sqlparser::ast::{Query, Select, SetExpr};

    use super::{QUERY_CLAUSES, SELECT_CLAUSES, parse_query};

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
        } = *parse_query("SELECT a FROM t", crate::Dialect::default()).expect("query parses").query;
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
