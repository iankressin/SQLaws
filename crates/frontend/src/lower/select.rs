use sqlparser::ast::{
    Distinct, Expr, GroupByExpr, OrderBy, Query, Select, SelectFlavor, SelectItem,
    SelectItemQualifiedWildcardKind, SetExpr, Spanned, WildcardAdditionalOptions,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    Catalog, ColumnName, IrError, OutputSchema, ProjectionItem, RelationalExpression,
    ScalarExpression, SqlType, validate_plan, validate_predicate,
};

use crate::error::FrontendError;
use crate::schema::SchemaSpec;
use crate::temporal::SessionSettings;

use super::aggregate::SelectAggregates;
use super::analyze::Names;
use super::case::is_nullif;
use super::expr::{Aggregates, ExprCx};
use super::integer::{Projection, ProjectionType};
use super::order::{self, LimitCount, OrderScope, RowOrder};
use super::output::{OutputNames, ProjectionMode, disambiguate_repeated_labels};
use super::parameters::Parameters;
use super::parse::{QualifiedNameRole, parse_query};
use super::rank::RANK_USE;
use super::rewrite::unwrap_nested;
use super::scalar::SelectRows;
use super::scope::{BoundColumn, FromScope};
use super::{Lowerer, Result, from, subquery};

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
    Lowerer::new(sql, catalog, session, &Parameters::default()).lower_query(&query)
}

impl SchemaSpec {
    /// Resolves a single SQL query against this schema and its session.
    ///
    /// # Errors
    /// Returns a frontend error for unsupported SQL or invalid bindings.
    pub fn lower_sql(&self, sql: &str) -> Result<LoweredQuery> {
        lower_checked_sql(sql, self, &Parameters::default())
    }
}

pub(crate) fn lower_sql(
    sql: &str,
    schema: &SchemaSpec,
    parameters: &Parameters,
) -> Result<LoweredQuery> {
    let query = parse_query(sql, schema.dialect())?;
    Lowerer::for_rows(sql, schema, parameters).lower_query(&query)
}

pub(crate) fn lower_checked_sql(
    sql: &str,
    schema: &SchemaSpec,
    parameters: &Parameters,
) -> Result<LoweredQuery> {
    let query = parse_query(sql, schema.dialect())?;
    Lowerer::from_schema(sql, schema, parameters).lower_query(&query)
}

/// The projected rows that a `SELECT` returns.
#[derive(Clone, Copy, Debug)]
pub(super) enum SelectedRows<'s> {
    All,
    Distinct,
    PerGroup { on: &'s [Expr], at: Span },
}

pub(super) type BoundProjection = (ProjectionItem, ProjectionType);

enum PendingItem<'a> {
    Projection {
        item: BoundProjection,
        missing_alias: Option<FrontendError>,
    },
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

    pub(super) fn lower_query(&self, query: &Query) -> Result<LoweredQuery> {
        let names = OutputNames { mode: ProjectionMode::Values, listed: 0 };
        self.exposed(self.lower_projection(query, names)?)
    }

    pub(super) fn lower_projection(&self, query: &Query, names: OutputNames) -> Result<Projection> {
        self.reject_any(query, QUERY_CLAUSES)?;
        let Query { with, body, order_by, limit_clause, .. } = query;
        let limit = limit_clause
            .as_ref()
            .map(|clause| self.lower_limit(clause, order_by.is_some()))
            .transpose()?
            .flatten();
        let with_scope = with.as_ref().map(|with| self.lower_with(with, names.mode)).transpose()?;
        let lowerer = with_scope.as_ref().unwrap_or(self);
        lowerer.lower_body(body, order_by.as_ref(), limit, names)
    }

    pub(super) fn lower_body(
        &self,
        body: &SetExpr,
        order: Option<&OrderBy>,
        limit: Option<LimitCount>,
        names: OutputNames,
    ) -> Result<Projection> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let construct = match body {
            SetExpr::Select(select) => return self.lower_select(select, order, limit, names),
            SetExpr::SetOperation { left, op, set_quantifier, right } => {
                let operation = self.set_operation(*op, *set_quantifier, body.span())?;
                let rows = self.combine(operation, [left, right], names)?;
                return self.order_combined(rows, order, limit);
            }
            SetExpr::Query(_) => "parenthesized query",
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
        OutputNames { mode, listed }: OutputNames,
    ) -> Result<Projection> {
        let select_span = select.span();
        self.reject_select_clauses(select)?;
        let selected = self.selected_rows(select, select_span)?;
        let select_distinct = matches!(selected, SelectedRows::Distinct);
        let (rank, projection) = self.split_rank(&select.projection)?;
        let group_by = self.group_by_exprs(select, select_span)?;

        // SQL: logical evaluation order: FROM/JOIN -> WHERE -> GROUP BY/aggregate -> HAVING -> SELECT -> DISTINCT.
        let rows = self.lower_rows(select, order, select_span, mode)?;
        let SelectRows { plan: mut input, from: from_scope, scope, reads, above, .. } =
            self.filter_rows(rows, select_span)?;
        let mut aggs =
            SelectAggregates::new(self, (&input, &scope), select, group_by, &from_scope)?;
        aggs.read_scalars(reads);
        let scope = aggs.grouping_scope(scope);
        let lower_item = |item| {
            if mode == ProjectionMode::Descriptor
                && let Some(item) = self.describe_item(item, &from_scope, &mut aggs)?
            {
                return Ok(PendingItem::Projection { item, missing_alias: None });
            }
            match self.lower_select_item(item, &scope, &from_scope, &mut aggs)? {
                PendingItem::Projection { missing_alias: Some(error), .. } if listed == 0 => {
                    Err(error)
                }
                item @ (PendingItem::Projection { .. } | PendingItem::Wildcard { .. }) => Ok(item),
            }
        };
        let pending = projection.into_iter().map(lower_item).collect::<Result<_>>()?;
        let row_scope = (!aggs.is_aggregate()).then_some(&from_scope);
        let (mut items, modifiers) = self.expand_wildcards(pending, row_scope, listed)?;
        let having = self.lower_having(select, &scope, &from_scope, &mut aggs)?;
        let order_scope = OrderScope {
            projection: &select.projection,
            items: &items,
            modifiers: &modifiers,
            input: &scope,
            from: &from_scope,
            selected,
        };
        let mut row_order = self.order_rows(order, rank.as_ref(), &order_scope, &mut aggs)?;
        let outputs = (items.as_mut_slice(), &mut row_order);
        input = self.group_rows(input, (aggs, having), outputs, select_span)?;
        input = above.join(input);
        self.validate_row_order(&row_order, &input, limit.is_some(), select_span)?;
        let RowOrder { keys, first, numbering } = row_order;
        if let Some(limit) = first {
            input = RelationalExpression::Limit { input: Box::new(input), limit };
        }
        let labels = if mode == ProjectionMode::Descriptor || listed > 0 {
            disambiguate_repeated_labels(&mut items)
        } else {
            Vec::new()
        };
        let limit =
            limit.map(|count| self.bind_limit(count, keys, &items, select_distinct)).transpose()?;
        let ranking = numbering.map(|numbering| numbering.over(input.clone(), items.clone()));
        let plan = order::project(input, items, select_distinct, limit);
        self.reject_mixed_cutoffs(&plan, select_span)?;
        let output_schema = self.validate_projection(&plan, &modifiers, select_span, order)?;
        let query = LoweredQuery { plan, output_schema };
        Ok(Projection { query, types: modifiers, labels, ranking })
    }

    fn reject_select_clauses(&self, select: &Select) -> Result<()> {
        self.reject_any(select, SELECT_CLAUSES)?;
        let Some(predicate) = &select.having else { return Ok(()) };
        self.require(crate::dialects::Extension::Having, "HAVING", predicate.span())
    }

    fn lower_having(
        &self,
        select: &Select,
        scope: &OutputSchema,
        from_scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<Option<(ScalarExpression, Span)>> {
        let Some(predicate) = &select.having else { return Ok(None) };
        self.expect_type(predicate, SqlType::Bool)?;
        let aggs = Aggregates::Having(aggs);
        let mut cx = ExprCx { scope, names: Names::Local(from_scope), aggs };
        Ok(Some((self.lower_expr(predicate, &mut cx)?, predicate.span())))
    }

    /// Groups `input` and filters the groups. The outputs then read the grouping keys by the
    /// names they have above the aggregate.
    fn group_rows(
        &self,
        input: RelationalExpression,
        (aggs, having): (SelectAggregates, Option<(ScalarExpression, Span)>),
        (items, order): (&mut [ProjectionItem], &mut RowOrder),
        select_span: Span,
    ) -> Result<RelationalExpression> {
        if !aggs.is_aggregate() {
            return Ok(input);
        }
        let (groups, names) = aggs.finish(self, input, select_span)?;
        for item in items {
            item.expr = names.expression(&item.expr);
        }
        order.rename(&names);
        let Some((predicate, span)) = having else { return Ok(groups) };
        let predicate = names.expression(&predicate);
        let schema = self.plan_schema(&groups, select_span)?;
        validate_predicate(&schema, &predicate).map_err(|err| self.ir_error(err, span))?;
        Ok(RelationalExpression::Filter { input: Box::new(groups), predicate })
    }

    fn validate_projection(
        &self,
        plan: &RelationalExpression,
        modifiers: &[ProjectionType],
        select_span: Span,
        order: Option<&OrderBy>,
    ) -> Result<OutputSchema> {
        let mut schema = validate_plan(self.catalog, plan).map_err(|source| {
            if let IrError::UnorderedLimitKey(ty) = source {
                let span = order.map_or(select_span, Spanned::span);
                return self.unsupported(format!("ordered LIMIT on {ty}"), span);
            }
            self.ir_error(source, select_span)
        })?;
        self.declare_types(&mut schema, modifiers, select_span)?;
        Ok(schema)
    }

    pub(super) fn declare_types(
        &self,
        output: &mut OutputSchema,
        types: &[ProjectionType],
        span: Span,
    ) -> Result<()> {
        for (column, declared) in output.columns.iter_mut().zip(types) {
            column.ty.typmod = declared.typmod;
            self.dialect.validate_column(column.ty).map_err(|error| {
                self.unsupported(format!("unsupported output type ({error})"), span)
            })?;
        }
        Ok(())
    }

    pub(super) fn selected_rows<'s>(
        &self,
        select: &'s Select,
        select_span: Span,
    ) -> Result<SelectedRows<'s>> {
        match &select.distinct {
            None => Ok(SelectedRows::All),
            Some(Distinct::Distinct) => Ok(SelectedRows::Distinct),
            Some(Distinct::All) => Err(self.unsupported("SELECT ALL", select_span)),
            Some(Distinct::On(keys)) => {
                let Some(first) = keys.first() else {
                    return Err(self.unsupported("SELECT DISTINCT ON without keys", select_span));
                };
                let feature = crate::dialects::Extension::PerGroupLimit;
                let at = first.span();
                self.require(feature, "SELECT DISTINCT ON", at)?;
                Ok(SelectedRows::PerGroup { on: keys, at })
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
        let mut missing_alias = None;
        let (expr, alias, lowered) = match item {
            SelectItem::UnnamedExpr(expr) => {
                let lowered = self.lower_local_expr(expr, scope, from_scope, Some(aggs))?;
                let (alias, error) = self.unaliased_output(expr)?;
                missing_alias = error;
                (expr, alias, lowered)
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                if self.dialect.reserved(alias) {
                    self.require(
                        crate::dialects::Extension::ReservedColumnAliases,
                        "unquoted reserved word in column alias",
                        alias.span,
                    )?;
                }
                let alias = ColumnName::new(self.dialect.normalize(alias));
                let lowered = if let Expr::Function(func) = unwrap_nested(expr)
                    && !self.is_scalar_function(func)
                    && !is_nullif(func)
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
        if matches!(lowered, ScalarExpression::Literal(sqlws_ir::Literal::Null)) {
            self.require(
                crate::dialects::Extension::UnknownAsText,
                "projection with unknown type",
                expr.span(),
            )?;
        }
        let modifier = self.projected_type(expr, &lowered, from_scope, Some(aggs))?;
        let item = (ProjectionItem { expr: lowered, alias }, modifier);
        Ok(PendingItem::Projection { item, missing_alias })
    }

    /// The name of an output without an alias, with the error to raise unless a list renames it.
    fn unaliased_output(&self, expr: &Expr) -> Result<(ColumnName, Option<FrontendError>)> {
        if let Some(column) = self.column_ref(expr)? {
            return Ok((column.column, None));
        }
        if let Expr::Function(func) = unwrap_nested(expr)
            && self.is_scalar_function(func)
        {
            self.require(
                crate::dialects::Extension::ImplicitLabels,
                "COALESCE without an alias",
                expr.span(),
            )?;
            let name = self.single_ident(&func.name, "qualified function name")?;
            return Ok((ColumnName::new(self.dialect.normalize(name)), None));
        }
        if let Some(label) = self.conditional_label(expr)? {
            return Ok((label, None));
        }
        let span = self.span(expr.span());
        let error = FrontendError::MissingAlias { expr: expr.to_string(), span };
        match self.implicit_label(expr)? {
            Some(label) => Ok((label, Some(error))),
            None => Err(error),
        }
    }

    /// The projection with each wildcard expanded in `row_scope`. An aggregate query has no row
    /// scope and rejects wildcards.
    fn expand_wildcards(
        &self,
        pending: Vec<PendingItem<'_>>,
        row_scope: Option<&FromScope>,
        listed: usize,
    ) -> Result<(Vec<ProjectionItem>, Vec<ProjectionType>)> {
        let mut items = Vec::with_capacity(pending.len());
        for entry in pending {
            match (entry, row_scope) {
                (PendingItem::Projection { missing_alias: Some(error), .. }, _)
                    if items.len() >= listed =>
                {
                    return Err(error);
                }
                (PendingItem::Projection { item, .. }, _) => items.push(item),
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
        if from_scope.ranking().is_some() {
            return Err(self.unsupported(RANK_USE, options.span()));
        }
        let columns = match qualifier {
            None if from_scope.is_empty() => {
                return Err(self.unsupported("wildcard without FROM", options.span()));
            }
            None => from_scope.visible(),
            Some(SelectItemQualifiedWildcardKind::ObjectName(name)) => {
                let qualifier = self.table_qualifier(name, QualifiedNameRole::WILDCARD)?;
                self.check_qualifier(from_scope, &qualifier, name.0.len(), name.span())?;
                from_scope
                    .qualified(&qualifier)
                    .map_err(|source| self.wildcard_error(source, &qualifier, name.span()))?
            }
            Some(SelectItemQualifiedWildcardKind::Expr(expr)) => {
                return Err(self.unsupported("expression wildcard", expr.span()));
            }
        };
        let project = |col: &BoundColumn| {
            let item = ProjectionItem { expr: col.target.clone(), alias: col.name.clone() };
            (item, ProjectionType::column(col))
        };
        Ok(columns.iter().map(project).collect())
    }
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
        } = *parse_query("SELECT a FROM t", crate::Dialect::default()).expect("query parses");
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
        assert_eq!(SELECT_CLAUSES.iter().map(|stage| stage.len()).sum::<usize>(), 16);
    }
}
