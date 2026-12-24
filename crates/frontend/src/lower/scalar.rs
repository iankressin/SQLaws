use std::collections::{BTreeMap, BTreeSet};

use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, Ident,
    InTarget, ObjectNamePart, OrderBy, OrderByKind, Query, Select, SelectItem, SetExpr, Spanned,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, BinaryOp, ColumnName, ColumnRef, JoinKind, Literal,
    OutputColumn, OutputSchema, ProjectionItem, RelationName, RelationalExpression,
    ScalarExpression,
};

use super::aggregate::SelectAggregates;
use super::analyze::{ColumnBinding, Names, combined_scope};
use super::coalesce::is_coalesce;
use super::expr::{Aggregates, ExprCx};
use super::from::{contains_limit, join_plan};
use super::functions::aggregate_named;
use super::integer::{Projection, ProjectionType};
use super::output::{OutputNames, ProjectionMode};
use super::rank::RANK_USE;
use super::rewrite::{fold, unwrap_nested};
use super::scope::FromScope;
use super::select::{QUERY_CLAUSES, SELECT_CLAUSES, SelectedRows};
use super::subquery::{Subquery, conjuncts, scalar_comparison};
use super::{Lowerer, Result};
use crate::dialects::Extension;

const ROW: &str = "__sqlws_row";

/// What an expression reads in place of a scalar subquery joined to its query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ScalarValue {
    pub(super) expr: ScalarExpression,
    pub(super) ty: ProjectionType,
}

/// The columns a select list reads through its scalar subqueries, and the columns of its own
/// query that those subqueries read.
#[derive(Debug, Default)]
pub(super) struct ScalarReads {
    pub(super) columns: Vec<ColumnRef>,
    pub(super) outer_keys: Vec<ColumnBinding>,
}

#[derive(Debug)]
struct ScalarJoin {
    right: RelationalExpression,
    on: ScalarExpression,
}

/// The FROM rows of a SELECT, joined to the scalar subqueries that its expressions read.
pub(super) struct SelectRows<'q> {
    pub(super) plan: RelationalExpression,
    pub(super) from: FromScope,
    pub(super) scope: OutputSchema,
    pub(super) reads: ScalarReads,
    pub(super) above: AboveAggregate,
    /// The `WHERE` terms that still apply to `plan`.
    pub(super) filters: Vec<&'q Expr>,
}

/// Scalar subqueries of an aggregate query without GROUP BY. Its one row exists even when no
/// input row does, so they join the aggregate and not its input.
pub(super) struct AboveAggregate(Vec<ScalarJoin>);

impl AboveAggregate {
    pub(super) fn join(self, plan: RelationalExpression) -> RelationalExpression {
        attach(plan, self.0)
    }
}

pub(super) struct Singleton {
    pub(super) plan: RelationalExpression,
    pub(super) column: OutputColumn,
    ty: ProjectionType,
}

/// An aggregate subquery whose WHERE clause equates its own columns with outer columns.
struct Correlation<'q> {
    query: &'q Query,
    select: &'q Select,
    input: RelationalExpression,
    inner: FromScope,
    keys: Vec<ColumnRef>,
    outer_keys: Vec<ColumnBinding>,
    equalities: Vec<&'q Expr>,
    filters: Vec<&'q Expr>,
}

impl Lowerer<'_> {
    pub(super) fn lower_rows<'q>(
        &self,
        select: &'q Select,
        order: Option<&OrderBy>,
        span: Span,
        mode: ProjectionMode,
    ) -> Result<SelectRows<'q>> {
        let (mut rows, mut from) = (None, FromScope::default());
        let mut terms = select.selection.iter().collect();
        if select.from.is_empty() {
            self.require(Extension::SelectWithoutFrom, "SELECT without FROM", span)?;
        } else {
            let (plan, scope) = self.lower_from(&select.from, span, mode)?;
            let (plan, unranked) =
                self.keep_first_rows(plan, &scope, select.selection.as_ref(), span)?;
            (rows, from, terms) = (Some(plan), scope, unranked);
        }
        let listed: Vec<_> = select_exprs(select).flat_map(subqueries).collect();
        let grouped = !self.group_by_exprs(select, span)?.is_empty();
        let global = !grouped && (select.having.is_some() || self.calls_aggregate(select, order));
        if global
            && select.selection.is_some()
            && let Some(query) = listed.first()
        {
            let construct = "scalar subquery selected by an aggregate query with WHERE and no \
                             GROUP BY";
            return Err(self.unsupported(construct, query.span()));
        }
        let scope = rows.as_ref().map(|plan| self.static_scope(plan)).unwrap_or_default();
        let filters = select.selection.iter().flat_map(conjuncts);
        let mut below = self.filter_scalars(filters, &mut from, &scope)?;
        let (mut above, reads) = self.lower_scalars(listed, &mut from, &scope)?;
        if !global {
            below.append(&mut above);
        }
        let plan = match rows {
            Some(plan) => plan,
            None => self.single_row(&mut below, &above, span)?,
        };
        let plan = attach(plan, below);
        let scope = self.rows_scope(&plan, &above);
        Ok(SelectRows { plan, from, scope, reads, above: AboveAggregate(above), filters: terms })
    }

    /// Applies the `WHERE` terms that still apply to `rows`, then projects the merged columns
    /// that need a computation, so that grouping and the select list read them as columns.
    pub(super) fn filter_rows<'q>(
        &self,
        rows: SelectRows<'q>,
        span: Span,
    ) -> Result<SelectRows<'q>> {
        let SelectRows { plan, from, scope, reads, above, filters } = rows;
        let plan = self.lower_filters(plan, &filters, &scope, &from)?;
        let (plan, targets) = self.computed_projection(plan, &from, span)?;
        if targets.is_empty() {
            return Ok(SelectRows { plan, from, scope, reads, above, filters: Vec::new() });
        }
        let scope = self.rows_scope(&plan, &above.0);
        let read = |column: ColumnRef| {
            targets.get(&ScalarExpression::Column(column.clone())).cloned().unwrap_or(column)
        };
        let key = |key: ColumnBinding| match targets.get(&key.target) {
            Some(target) => {
                ColumnBinding { target: ScalarExpression::Column(target.clone()), ..key }
            }
            None => key,
        };
        let reads = ScalarReads {
            columns: reads.columns.into_iter().map(read).collect(),
            outer_keys: reads.outer_keys.into_iter().map(key).collect(),
        };
        let from = from.retarget(&targets);
        Ok(SelectRows { plan, from, scope, reads, above, filters: Vec::new() })
    }

    fn rows_scope(&self, plan: &RelationalExpression, above: &[ScalarJoin]) -> OutputSchema {
        above.iter().fold(self.static_scope(plan), |scope, join| {
            combined_scope(scope, self.static_scope(&join.right))
        })
    }

    pub(super) fn scalar_value<'s>(
        &self,
        query: &Query,
        scope: &'s FromScope,
    ) -> Result<&'s ScalarValue> {
        scope.scalar(query).ok_or_else(|| {
            let construct = "scalar subquery in this position (only SELECT items and top-level \
                             WHERE expressions, outside casts and aggregate arguments, are \
                             supported)";
            self.unsupported(construct, query.span())
        })
    }

    fn calls_aggregate(&self, select: &Select, order: Option<&OrderBy>) -> bool {
        let sorted = order.into_iter().flat_map(|order| match &order.kind {
            OrderByKind::Expressions(keys) => keys.as_slice(),
            OrderByKind::All(_) => &[],
        });
        let exprs = select_exprs(select).chain(sorted.map(|key| &key.expr));
        exprs.flat_map(nodes).any(|node| {
            matches!(node, Expr::Function(Function { name, .. })
                if matches!(name.0.as_slice(), [ObjectNamePart::Identifier(name)]
                    if aggregate_named(&self.dialect.normalize(name)).is_some()))
        })
    }

    fn filter_scalars<'q>(
        &self,
        terms: impl IntoIterator<Item = &'q Expr>,
        from: &mut FromScope,
        rows: &OutputSchema,
    ) -> Result<Vec<ScalarJoin>> {
        let mut queries = Vec::new();
        for term in terms {
            if Subquery::predicate(term).is_none() && !self.is_semijoin(term, from)? {
                queries.extend(subqueries(term));
            }
        }
        self.lower_scalars(queries, from, rows).map(|(joins, _)| joins)
    }

    fn is_semijoin(&self, term: &Expr, from: &FromScope) -> Result<bool> {
        let Some(test) = scalar_comparison(term) else { return Ok(false) };
        Ok(self.column_ref(test.operand)?.is_some()
            && self.within(from).correlation(test.query, from)?.is_none())
    }

    fn lower_scalars<'q>(
        &self,
        queries: impl IntoIterator<Item = &'q Query>,
        from: &mut FromScope,
        rows: &OutputSchema,
    ) -> Result<(Vec<ScalarJoin>, ScalarReads)> {
        let mut joins = Vec::new();
        let mut reads = ScalarReads::default();
        for query in queries {
            if from.scalar(query).is_some() {
                continue;
            }
            self.require(Extension::Subqueries, "scalar subquery", query.span())?;
            let lowerer = self.within(from);
            let alias = from.free_scope(format!("__sqlws_scalar_{}", from.scalar_count()));
            let (join, value) = match lowerer.correlation(query, from)? {
                Some(correlation) => {
                    reads.outer_keys.extend(correlation.outer_keys.iter().cloned());
                    lowerer.lower_correlated(correlation, from, rows, &alias)?
                }
                None => uncorrelated(lowerer.lower_singleton(query)?, alias),
            };
            reads.columns.extend(value.expr.columns().into_iter().cloned());
            joins.push(join);
            from.add_scalar(query, value);
        }
        Ok((joins, reads))
    }

    pub(super) fn within<'b>(&'b self, outer: &'b FromScope) -> Lowerer<'b> {
        let mut lowerer: Lowerer<'b> = self.clone();
        lowerer.outers.push(outer);
        lowerer
    }

    pub(super) fn lower_singleton(&self, query: &Query) -> Result<Singleton> {
        let names = OutputNames { mode: ProjectionMode::Values, listed: 0 };
        let Projection { query: lowered, types, ranking, .. } =
            self.lower_projection(&with_column_name(query), names)?;
        if let Some(ranking) = ranking {
            return Err(self.unsupported(RANK_USE, ranking.span));
        }
        let ([column], [ty]) = (lowered.output_schema.columns.as_slice(), types.as_slice()) else {
            return Err(self.unsupported("multi-column scalar subquery", query.span()));
        };
        if lowered.plan.max_rows().is_none_or(|rows| rows > 1) {
            let construct = "scalar subquery could return more than one row";
            return Err(self.unsupported(construct, query.span()));
        }
        Ok(Singleton { plan: lowered.plan, column: column.clone(), ty: *ty })
    }

    fn correlation<'q>(
        &self,
        query: &'q Query,
        outer: &FromScope,
    ) -> Result<Option<Correlation<'q>>> {
        let SetExpr::Select(select) = query.body.as_ref() else { return Ok(None) };
        let Some(predicate) = &select.selection else { return Ok(None) };
        if query.with.is_some() || select.from.is_empty() {
            return Ok(None);
        }
        let (input, inner) =
            self.lower_from(&select.from, select.span(), ProjectionMode::Values)?;
        let (input, inner) = self.project_computed(input, inner, select.span())?;
        let mut correlation = Correlation {
            query,
            select,
            input,
            inner,
            keys: Vec::new(),
            outer_keys: Vec::new(),
            equalities: Vec::new(),
            filters: Vec::new(),
        };
        for term in conjuncts(predicate) {
            let Some([key, outer_key]) = self.key_pair(term, &correlation.inner, outer)? else {
                correlation.filters.push(term);
                continue;
            };
            let key = self.plain_column(&key)?;
            if !correlation.keys.contains(&key) {
                correlation.keys.push(key);
            }
            correlation.outer_keys.push(outer_key);
            correlation.equalities.push(term);
        }
        Ok((!correlation.keys.is_empty()).then_some(correlation))
    }

    fn key_pair(
        &self,
        term: &Expr,
        inner: &FromScope,
        outer: &FromScope,
    ) -> Result<Option<[ColumnBinding; 2]>> {
        let Expr::BinaryOp { left, op: BinaryOperator::Eq, right } = unwrap_nested(term) else {
            return Ok(None);
        };
        let [left, right] = [left, right].map(|side| unwrap_nested(side));
        let (Some(left_ref), Some(right_ref)) = (self.column_ref(left)?, self.column_ref(right)?)
        else {
            return Ok(None);
        };
        let reads_inner = |column| matches!(inner.lookup(column), Ok(Some(_)));
        let reads_outer = |column| {
            matches!(inner.lookup(column), Ok(None)) && matches!(outer.lookup(column), Ok(Some(_)))
        };
        let (key, outer_key) = if reads_inner(&left_ref) && reads_outer(&right_ref) {
            (left, right)
        } else if reads_outer(&left_ref) && reads_inner(&right_ref) {
            (right, left)
        } else {
            return Ok(None);
        };
        let bind = |expr, scope| -> Result<ColumnBinding> {
            let column = self.require_column(expr, scope, "non-column correlation")?;
            let target = self.bound_column(&column, scope)?.target.clone();
            Ok(ColumnBinding { target, ..column })
        };
        Ok(Some([bind(key, inner)?, bind(outer_key, outer)?]))
    }

    // SQL: a correlated aggregate reads the inner rows whose keys equal the outer row's keys.
    // Grouping the inner rows by those keys gives the same values once for each key. An outer
    // row without a group has no inner rows, where COUNT is zero and the other aggregates NULL.
    fn lower_correlated(
        &self,
        correlation: Correlation<'_>,
        outer: &FromScope,
        rows: &OutputSchema,
        alias: &RelationName,
    ) -> Result<(ScalarJoin, ScalarValue)> {
        let expr = self.correlated_item(&correlation)?;
        let Correlation { select, input, mut inner, keys, equalities, filters, .. } = correlation;
        let scope = self.static_scope(&input);
        let joins = self.filter_scalars(filters.iter().copied(), &mut inner, &scope)?;
        let input = attach(input, joins);
        let scope = self.static_scope(&input);
        let input = self.lower_filters(input, &filters, &scope, &inner)?;

        let mut aggs = SelectAggregates::keyed(self, &input, keys.clone(), select.span());
        let value = self.lower_local_expr(expr, &scope, &inner, Some(&mut aggs))?;
        let ty = self.projected_type(expr, &value, &inner, Some(&aggs))?;
        let aggregates: Vec<_> = aggs.expressions().cloned().collect();
        if aggregates.is_empty() {
            let construct = "correlated scalar subquery without an aggregate";
            return Err(self.unsupported(construct, select.span()));
        }
        let (groups, names) = aggs.finish(self, input, select.span())?;
        let keys = keys.into_iter().map(|key| (names.column(&key), key)).collect();
        let (right, targets) = isolate_groups(groups, keys, &aggregates, alias);

        let scope = combined_scope(rows.clone(), self.static_scope(&right));
        let names = Names::Correlated { inner: &inner, outer, targets: &targets };
        let mut cx = ExprCx { scope: &scope, names, aggs: Aggregates::Rejected };
        let equalities: Vec<_> = equalities
            .into_iter()
            .map(|term| self.lower_expr(term, &mut cx))
            .collect::<Result<_>>()?;
        let on = fold(BinaryOp::And, equalities).unwrap_or(always());
        let value = ScalarValue { expr: above_join(&value, &aggregates, alias), ty };
        Ok((ScalarJoin { right, on }, value))
    }

    fn correlated_item<'q>(&self, correlation: &Correlation<'q>) -> Result<&'q Expr> {
        let Correlation { query, select, input, inner, .. } = correlation;
        let span = select.span();
        if inner.ranking().is_some() {
            let construct = "row_number() column in a correlated scalar subquery";
            return Err(self.unsupported(construct, span));
        }
        self.reject_any(*query, QUERY_CLAUSES)?;
        self.reject_any(*select, SELECT_CLAUSES)?;
        if query.order_by.is_some() || query.limit_clause.is_some() {
            return Err(self.unsupported("ORDER BY or LIMIT in a correlated scalar subquery", span));
        }
        let distinct = !matches!(self.selected_rows(select, span)?, SelectedRows::All);
        if !self.group_by_exprs(select, span)?.is_empty() || distinct {
            let construct = "GROUP BY or DISTINCT in a correlated scalar subquery";
            return Err(self.unsupported(construct, span));
        }
        if let Some(having) = &select.having {
            return Err(self.unsupported("HAVING in a correlated scalar subquery", having.span()));
        }
        if contains_limit(input) {
            return Err(self.unsupported("correlated scalar subquery depending on LIMIT", span));
        }
        let [item] = select.projection.as_slice() else {
            return Err(self.unsupported("multi-column scalar subquery", span));
        };
        self.select_item_expr(item, "wildcard in a correlated scalar subquery")
    }

    // SQL: SELECT without FROM reads one row. An aggregate without GROUP BY returns exactly one
    // row for any table, so either a selected subquery or COUNT(*) supplies that row.
    fn single_row(
        &self,
        below: &mut Vec<ScalarJoin>,
        above: &[ScalarJoin],
        span: Span,
    ) -> Result<RelationalExpression> {
        if let Some(index) = below.iter().position(|join| returns_one_row(&join.right)) {
            return Ok(below.remove(index).right);
        }
        let read = below.iter().chain(above).flat_map(|join| join.right.scanned_tables()).next();
        let Some(table) = read.or_else(|| self.catalog.tables.keys().next()).cloned() else {
            return Err(self.unsupported("SELECT without FROM in a schema without tables", span));
        };
        let row = AggregateExpression { op: AggOp::count_star(), alias: ColumnName::new(ROW) };
        Ok(RelationalExpression::Aggregate {
            input: Box::new(RelationalExpression::Scan { table, alias: None }),
            group_by: Vec::new(),
            aggregates: vec![row],
        })
    }
}

fn select_exprs(select: &Select) -> impl Iterator<Item = &Expr> {
    select.projection.iter().filter_map(|item| match item {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => Some(expr),
        SelectItem::ExprWithAliases { .. }
        | SelectItem::Wildcard(_)
        | SelectItem::QualifiedWildcard(..) => None,
    })
}

fn subqueries(expr: &Expr) -> Vec<&Query> {
    let mut queries = Vec::new();
    for node in nodes(expr) {
        if let Expr::Subquery(query) = node {
            queries.push(query.as_ref());
        }
    }
    queries
}

pub(super) fn nodes(expr: &Expr) -> Vec<&Expr> {
    let below = operands(expr).into_iter().flat_map(nodes);
    std::iter::once(expr).chain(below).collect()
}

/// The parts of `expr` that lowering evaluates in the same query as `expr`.
fn operands(expr: &Expr) -> Vec<&Expr> {
    if let Expr::Nested(inner)
    | Expr::UnaryOp { expr: inner, .. }
    | Expr::IsNull(inner)
    | Expr::IsNotNull(inner) = expr
    {
        return vec![inner];
    }
    if let Expr::BinaryOp { left, right, .. }
    | Expr::Like { expr: left, pattern: right, .. }
    | Expr::ILike { expr: left, pattern: right, .. } = expr
    {
        return vec![left, right];
    }
    if let Expr::Between { expr, low, high, .. } = expr {
        return vec![expr, low, high];
    }
    if let Expr::In { expr, target: InTarget::List(items), .. } = expr {
        return std::iter::once(expr.as_ref()).chain(items).collect();
    }
    if let Expr::Function(func) = expr
        && is_coalesce(func)
        && let FunctionArguments::List(list) = &func.args
    {
        return list.args.iter().filter_map(positional).collect();
    }
    Vec::new()
}

fn positional(argument: &FunctionArg) -> Option<&Expr> {
    let FunctionArg::Unnamed(FunctionArgExpr::Expr(expr)) = argument else { return None };
    Some(expr)
}

// PostgreSQL: names an unaliased function column after the function and any other unaliased
// expression `?column?`.
fn with_column_name(query: &Query) -> Query {
    let mut query = query.clone();
    if let SetExpr::Select(select) = query.body.as_mut()
        && let [item] = select.projection.as_mut_slice()
        && let SelectItem::UnnamedExpr(expr) = item
    {
        let value = unwrap_nested(expr);
        if matches!(value, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
            return query;
        }
        let alias = if let Expr::Function(Function { name, .. }) = value
            && let [ObjectNamePart::Identifier(name)] = name.0.as_slice()
        {
            name.clone()
        } else {
            Ident::with_quote('"', "?column?")
        };
        *item = SelectItem::ExprWithAlias { expr: expr.clone(), alias };
    }
    query
}

fn uncorrelated(scalar: Singleton, alias: RelationName) -> (ScalarJoin, ScalarValue) {
    let column = ColumnRef::qualified(alias.clone(), scalar.column.name);
    let right = RelationalExpression::Rename { input: Box::new(scalar.plan), alias };
    let value = ScalarValue { expr: ScalarExpression::Column(column), ty: scalar.ty };
    (ScalarJoin { right, on: always() }, value)
}

/// Projects the groups to their keys and aggregates. Each key pairs its name in `groups` with the
/// inner column that it groups.
fn isolate_groups(
    groups: RelationalExpression,
    keys: Vec<(ColumnRef, ColumnRef)>,
    aggregates: &[AggregateExpression],
    alias: &RelationName,
) -> (RelationalExpression, BTreeMap<ColumnRef, ColumnRef>) {
    let mut targets = BTreeMap::new();
    let mut items = Vec::new();
    for (index, (grouped, key)) in keys.into_iter().enumerate() {
        let name = ColumnName::new(format!("k{index}"));
        targets.insert(key, ColumnRef::qualified(alias.clone(), name.clone()));
        items.push(ProjectionItem { expr: ScalarExpression::Column(grouped), alias: name });
    }
    items.extend(aggregates.iter().map(|aggregate| {
        let column = ColumnRef::unqualified(aggregate.alias.clone());
        ProjectionItem { expr: ScalarExpression::Column(column), alias: aggregate.alias.clone() }
    }));
    let projection = RelationalExpression::Project { input: Box::new(groups), items };
    let right = RelationalExpression::Rename { input: Box::new(projection), alias: alias.clone() };
    (right, targets)
}

fn above_join(
    value: &ScalarExpression,
    aggregates: &[AggregateExpression],
    alias: &RelationName,
) -> ScalarExpression {
    let counts: BTreeSet<_> = aggregates
        .iter()
        .filter(|aggregate| aggregate.op.func == AggFunc::Count)
        .map(|aggregate| &aggregate.alias)
        .collect();
    let mut read = |column: &ColumnRef| {
        let output = ColumnRef::qualified(alias.clone(), column.column.clone());
        let output = ScalarExpression::Column(output);
        if !counts.contains(&column.column) {
            return Ok::<_, std::convert::Infallible>(output);
        }
        let zero = ScalarExpression::Literal(Literal::Int(0));
        Ok(ScalarExpression::binary(BinaryOp::Coalesce, output, zero))
    };
    let Ok(expr) = value.try_map_columns(&mut read);
    expr
}

const fn always() -> ScalarExpression {
    ScalarExpression::Literal(Literal::Bool(true))
}

fn returns_one_row(plan: &RelationalExpression) -> bool {
    if let RelationalExpression::Project { input, .. }
    | RelationalExpression::Rename { input, .. } = plan
    {
        return returns_one_row(input);
    }
    matches!(plan, RelationalExpression::Aggregate { group_by, .. } if group_by.is_empty())
}

// SQL: a scalar subquery without rows is NULL and must not remove the row that reads it.
fn attach(plan: RelationalExpression, joins: Vec<ScalarJoin>) -> RelationalExpression {
    joins.into_iter().fold(plan, |left, ScalarJoin { right, on }| {
        let kind = if returns_one_row(&right) { JoinKind::Inner } else { JoinKind::Left };
        join_plan(kind, left, right, on)
    })
}
