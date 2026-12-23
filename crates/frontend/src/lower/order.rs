use sqlparser::ast::{
    Expr, LimitClause, OrderBy, OrderByExpr, OrderByKind, OrderBySort, Query, Select, SelectItem,
    Spanned, Value, ValueWithSpan,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, LimitId, Literal, NullPlacement, NumericTypmod, OrderKey,
    OrderedLimit, OutputColumn, OutputSchema, ProjectionItem, RelationalExpression,
    ScalarExpression, SortDirection, SqlType,
};

use super::aggregate::{GroupNames, SelectAggregates};
use super::analyze::sql_type;
use super::integer::{Projection, ProjectionType};
use super::parameters::ParameterUse;
use super::rank::{Numbering, RankItem};
use super::rewrite::unwrap_nested;
use super::scope::FromScope;
use super::select::{Clause, SelectedRows};
use super::{Lowerer, Result};
use crate::dialects::Extension;

pub(super) const LIMIT_CLAUSES: &[Clause<Query>] =
    &[("FETCH", |query, _| query.fetch.as_ref().map(Spanned::span))];

pub(super) const SORT_CLAUSES: &[Clause<Select>] = &[
    ("CLUSTER BY", |select, _| select.cluster_by.first().map(Spanned::span)),
    ("DISTRIBUTE BY", |select, _| select.distribute_by.first().map(Spanned::span)),
    ("SORT BY", |select, _| select.sort_by.first().map(Spanned::span)),
];

pub(super) struct OrderScope<'s> {
    pub projection: &'s [SelectItem],
    pub items: &'s [ProjectionItem],
    pub modifiers: &'s [ProjectionType],
    pub input: &'s OutputSchema,
    pub from: &'s FromScope,
    pub selected: SelectedRows<'s>,
}

impl OrderScope<'_> {
    fn distinct(&self) -> bool {
        matches!(self.selected, SelectedRows::Distinct)
    }

    fn same_expression(&self, first: usize, other: usize) -> bool {
        let column = |index: usize| {
            let ScalarExpression::Column(target) = &self.items.get(index)?.expr else {
                return None;
            };
            Some((self.input.position(target).ok()?, self.modifiers.get(index)?))
        };
        if column(first).is_some_and(|source| Some(source) == column(other)) {
            return true;
        }
        if self.items.len() != self.projection.len() {
            return false;
        }
        let expression = |index| match self.projection.get(index)? {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                Some(unwrap_nested(expr))
            }
            SelectItem::ExprWithAliases { .. }
            | SelectItem::Wildcard(_)
            | SelectItem::QualifiedWildcard(..) => None,
        };
        expression(first).is_some_and(|expr| Some(expr) == expression(other))
    }
}

// PostgreSQL: an ORDER BY or DISTINCT ON key names one entry of the target list. Two output
// columns with the same expression are different keys.
#[derive(Clone, Debug, Eq, PartialEq)]
enum KeyTarget {
    Output(usize),
    Hidden { column: ColumnRef, typmod: Option<NumericTypmod> },
}

struct ResolvedKey {
    expr: ScalarExpression,
    target: KeyTarget,
}

impl ResolvedKey {
    fn output(index: usize, item: &ProjectionItem) -> Self {
        Self { expr: item.expr.clone(), target: KeyTarget::Output(index) }
    }
}

/// How a `SELECT` sorts, cuts and numbers its rows before it projects them.
pub(super) struct RowOrder {
    pub(super) keys: Vec<SortKey>,
    pub(super) first: Option<OrderedLimit>,
    pub(super) numbering: Option<Numbering>,
}

impl RowOrder {
    /// Reads the grouping keys by the names that `names` gives them above the aggregate.
    pub(super) fn rename(&mut self, names: &GroupNames) {
        let first = self.first.iter_mut().flat_map(|first| {
            let keys = first.keys.iter_mut().map(|key| &mut key.expr);
            first.partition.iter_mut().chain(keys)
        });
        for expr in self.keys.iter_mut().map(|key| &mut key.key.expr).chain(first) {
            *expr = names.expression(expr);
        }
        if let Some(numbering) = &mut self.numbering {
            numbering.rename(names);
        }
    }
}

pub(super) struct SortKey {
    key: OrderKey,
    target: KeyTarget,
    span: Span,
}

struct GroupKey {
    key: ResolvedKey,
    span: Span,
}

#[derive(Clone, Copy)]
pub(super) struct LimitCount {
    id: LimitId,
    count: u64,
}

impl Lowerer<'_> {
    pub(super) fn lower_limit(
        &self,
        clause: &LimitClause,
        ordered: bool,
    ) -> Result<Option<LimitCount>> {
        let unsupported = || self.unsupported("LIMIT/OFFSET", clause.span());
        let LimitClause::LimitOffset { limit, offset, limit_by } = clause else {
            return Err(unsupported());
        };
        if !limit_by.is_empty() {
            return Err(unsupported());
        }
        if let Some(offset) = offset {
            self.require(Extension::ZeroOffset, "OFFSET", offset.value.span())?;
            self.require_zero_offset(&offset.value, clause.span())?;
            if limit.is_none() {
                return Ok(None);
            }
        }
        let expr = limit.as_ref().ok_or_else(unsupported)?;
        if !ordered {
            return Err(unsupported());
        }
        let count = if let Some(parameter) = self.parameter_use(expr)? {
            self.require(Extension::ParameterLimit, "LIMIT parameter", expr.span())?;
            self.limit_parameter(parameter)?
        } else {
            let Expr::Value(ValueWithSpan { value: Value::Number(count, false), .. }) = expr else {
                return Err(unsupported());
            };
            let parsed = count.parse::<i64>().ok().and_then(|n| u64::try_from(n).ok());
            parsed.ok_or_else(unsupported)?
        };
        let span = self.span(expr.span()).ok_or_else(unsupported)?;
        Ok(Some(LimitCount { id: LimitId(span.offset), count }))
    }

    fn require_zero_offset(&self, expr: &Expr, span: Span) -> Result<()> {
        if let Some(parameter) = self.parameter_use(expr)? {
            let value = self.parameter_value(parameter, Some(SqlType::Int))?;
            if matches!(value, ScalarExpression::Literal(Literal::Int(0))) {
                return Ok(());
            }
            return Err(
                self.unsupported_parameter(parameter, "in LIMIT/OFFSET (fix OFFSET at zero)")
            );
        }
        if let Expr::Value(ValueWithSpan { value: Value::Number(count, false), .. }) = expr
            && count.parse::<i64>() == Ok(0)
        {
            return Ok(());
        }
        Err(self.unsupported("LIMIT/OFFSET", span))
    }

    fn limit_parameter(&self, parameter: ParameterUse) -> Result<u64> {
        let value = self.parameter_value(parameter, Some(SqlType::Int))?;
        let ScalarExpression::Literal(Literal::Int(count)) = value else {
            let problem = "as a LIMIT count (give it a fixed integer value)";
            return Err(self.unsupported_parameter(parameter, problem));
        };
        u64::try_from(count)
            .map_err(|_| self.unsupported_parameter(parameter, "as a negative LIMIT count"))
    }

    pub(super) fn bind_limit(
        &self,
        count: LimitCount,
        keys: Vec<SortKey>,
        items: &[ProjectionItem],
        distinct: bool,
    ) -> Result<OrderedLimit> {
        let keys = keys
            .into_iter()
            .map(|SortKey { mut key, span, .. }| {
                if !distinct {
                    return Ok(key);
                }
                let item = items.iter().find(|item| item.expr == key.expr).ok_or_else(|| {
                    self.unsupported("ORDER BY key missing from SELECT DISTINCT", span)
                })?;
                key.expr = ScalarExpression::Column(ColumnRef::unqualified(item.alias.clone()));
                Ok(key)
            })
            .collect::<Result<_>>()?;
        Ok(OrderedLimit { id: count.id, partition: Vec::new(), count: count.count, keys })
    }

    pub(super) fn order_rows(
        &self,
        order: Option<&OrderBy>,
        rank: Option<&RankItem<'_>>,
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<RowOrder> {
        if let Some(rank) = rank
            && (order.is_some() || !matches!(scope.selected, SelectedRows::All))
        {
            let construct = "row_number() with DISTINCT, ORDER BY or LIMIT in the same SELECT";
            return Err(self.unsupported(construct, rank.call.span()));
        }
        let keys = self.lower_order_by(order, scope, aggs)?;
        let first = match scope.selected {
            SelectedRows::PerGroup { on, at } => {
                Some(self.first_per_group((on, at), &keys, scope, aggs)?)
            }
            SelectedRows::All | SelectedRows::Distinct => None,
        };
        let numbering = rank.map(|rank| self.lower_numbering(rank, scope, aggs)).transpose()?;
        Ok(RowOrder { keys, first, numbering })
    }

    fn lower_order_by(
        &self,
        order: Option<&OrderBy>,
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<Vec<SortKey>> {
        self.order_by_keys(order)?
            .iter()
            .map(|key| {
                self.reject_sort_modifier(key)?;
                let ResolvedKey { expr, target } =
                    self.resolve_key(unwrap_nested(&key.expr), "ORDER BY", scope, aggs)?;
                Ok(SortKey { key: self.order_key(key, expr), target, span: key.expr.span() })
            })
            .collect()
    }

    fn order_by_keys<'o>(&self, order: Option<&'o OrderBy>) -> Result<&'o [OrderByExpr]> {
        let Some(order) = order else { return Ok(&[]) };
        let OrderByKind::Expressions(keys) = &order.kind else {
            return Err(self.unsupported("ORDER BY ALL", order.span()));
        };
        if order.interpolate.is_some() {
            return Err(self.unsupported("ORDER BY INTERPOLATE", order.span()));
        }
        Ok(keys)
    }

    /// Orders and limits the whole result of a set operation.
    pub(super) fn order_combined(
        &self,
        mut rows: Projection,
        order: Option<&OrderBy>,
        limit: Option<LimitCount>,
    ) -> Result<Projection> {
        let mut keys = Vec::new();
        for key in self.order_by_keys(order)? {
            self.reject_sort_modifier(key)?;
            let expr = self.output_expr(unwrap_nested(&key.expr), &rows)?;
            let key_span = key.expr.span();
            let key = self.order_key(key, expr);
            self.validate_sort_key(&key, key_span, &rows.query.output_schema, limit.is_some())?;
            keys.push(key);
        }
        if let Some(LimitCount { id, count }) = limit {
            let limit = OrderedLimit { id, partition: Vec::new(), count, keys };
            rows.query.plan =
                RelationalExpression::Limit { input: Box::new(rows.query.plan), limit };
        }
        Ok(rows)
    }

    // PostgreSQL: ORDER BY after a set operation sees only the output columns, which take their
    // names from the first branch.
    fn output_expr(&self, expr: &Expr, rows: &Projection) -> Result<ScalarExpression> {
        let span = expr.span();
        let columns = &rows.query.output_schema.columns;
        let output = |column: &OutputColumn| {
            ScalarExpression::Column(ColumnRef::unqualified(column.name.clone()))
        };
        if let Expr::Value(ValueWithSpan { value: Value::Number(position, false), .. }) = expr {
            let index = position.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
            let column = index.and_then(|index| columns.get(index));
            return column
                .map(output)
                .ok_or_else(|| self.unsupported("invalid ORDER BY position", span));
        }
        let Expr::Identifier(name) = expr else {
            return Err(self.unsupported("ORDER BY expression over a set operation", span));
        };
        if self.dialect.reserved(name) {
            return Err(self.unsupported("unquoted reserved word in ORDER BY", span));
        }
        let name = ColumnName::new(self.dialect.normalize(name));
        let mut matches = columns
            .iter()
            .enumerate()
            .filter_map(|(index, column)| (rows.label(index) == Some(&name)).then_some(column));
        let (first, second) = (matches.next(), matches.next());
        if second.is_some() {
            return Err(self.unsupported("ambiguous ORDER BY alias", span));
        }
        let unknown = || self.ir_error(IrError::UnknownColumn(ColumnRef::unqualified(name)), span);
        first.map(output).ok_or_else(unknown)
    }

    pub(super) fn reject_sort_modifier(&self, key: &OrderByExpr) -> Result<()> {
        if key.with_fill.is_some() || matches!(key.options.sort, Some(OrderBySort::Using(_))) {
            return Err(self.unsupported("ORDER BY modifier", key.span()));
        }
        Ok(())
    }

    pub(super) fn order_key(&self, key: &OrderByExpr, expr: ScalarExpression) -> OrderKey {
        let descending = matches!(key.options.sort, Some(OrderBySort::Desc));
        let direction = if descending { SortDirection::Desc } else { SortDirection::Asc };
        let nulls = match key.options.nulls_first {
            Some(true) => NullPlacement::First,
            Some(false) => NullPlacement::Last,
            None => self.dialect.default_nulls(direction),
        };
        OrderKey { expr, direction, nulls }
    }

    /// The first row of each group of equal `DISTINCT ON` keys, in the order of the other `sort` keys.
    fn first_per_group(
        &self,
        (on, at): (&[Expr], Span),
        sort: &[SortKey],
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<OrderedLimit> {
        let mut groups = Vec::<GroupKey>::with_capacity(on.len());
        for expr in on {
            let key = self.resolve_key(unwrap_nested(expr), "DISTINCT ON", scope, aggs)?;
            if groups.iter().all(|group| group.key.target != key.target) {
                groups.push(GroupKey { key, span: expr.span() });
            }
        }
        if sort.is_empty() {
            return Err(self.unsupported("DISTINCT ON without ORDER BY", at));
        }
        // PostgreSQL: the leading sort keys may name the DISTINCT ON keys in any order, but no
        // other key may come before one of them. A repeated sort key has no effect.
        let misplaced =
            |span| self.unsupported("DISTINCT ON key that does not lead ORDER BY", span);
        let mut seen = Vec::with_capacity(sort.len());
        let mut keys = Vec::new();
        for SortKey { key, target, span } in sort {
            if seen.contains(&target) {
                continue;
            }
            seen.push(target);
            if groups.iter().all(|group| group.key.target != *target) {
                keys.push(key.clone());
            } else if !keys.is_empty() {
                return Err(misplaced(*span));
            }
        }
        let unsorted = groups.iter().find(|group| !seen.contains(&&group.key.target));
        if let Some(group) = unsorted
            && !keys.is_empty()
        {
            return Err(misplaced(group.span));
        }
        let offset = self.span(at).map(|span| span.offset);
        let id = offset.ok_or_else(|| self.unsupported("SELECT DISTINCT ON", at))?;
        let partition = groups.into_iter().map(|group| group.key.expr).collect();
        Ok(OrderedLimit { id: LimitId(id), partition, count: 1, keys })
    }

    /// The output column that a position or an alias names.
    fn output_key(
        &self,
        expr: &Expr,
        clause: &str,
        scope: &OrderScope<'_>,
    ) -> Result<Option<ResolvedKey>> {
        let span = expr.span();
        if let Expr::Value(ValueWithSpan { value: Value::Number(position, false), .. }) = expr {
            let index = position.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
            let item = index.and_then(|index| Some((index, scope.items.get(index)?)));
            return item
                .map(|(index, item)| Some(ResolvedKey::output(index, item)))
                .ok_or_else(|| self.unsupported(format!("invalid {clause} position"), span));
        }
        let Expr::Identifier(name) = expr else { return Ok(None) };
        if self.dialect.reserved(name) {
            return Err(self.unsupported(format!("unquoted reserved word in {clause}"), span));
        }
        let alias = self.dialect.normalize(name);
        let mut matches =
            scope.items.iter().enumerate().filter(|(_, item)| item.alias.as_str() == alias);
        let projected = matches.next();
        if let Some((first, _)) = projected
            && matches.any(|(index, _)| !scope.same_expression(first, index))
        {
            return Err(self.unsupported(format!("ambiguous {clause} alias"), span));
        }
        Ok(projected.map(|(index, item)| ResolvedKey::output(index, item)))
    }

    fn resolve_key(
        &self,
        expr: &Expr,
        clause: &str,
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<ResolvedKey> {
        let span = expr.span();
        if let Some(key) = self.output_key(expr, clause, scope)? {
            return Ok(key);
        }
        if let Expr::Function(func) = expr
            && !self.is_scalar_function(func)
        {
            let column = aggs.order_aggregate(self, func, scope.from)?;
            let expr = ScalarExpression::Column(column.clone());
            let target = match scope.items.iter().position(|item| item.expr == expr) {
                Some(index) => KeyTarget::Output(index),
                None if scope.distinct() => {
                    return Err(self.unsupported("ORDER BY key missing from SELECT DISTINCT", span));
                }
                None => KeyTarget::Hidden { column, typmod: None },
            };
            return Ok(ResolvedKey { expr, target });
        }
        let column = self.require_column(expr, scope.from, &format!("{clause} expression"))?;
        let modifier = self.declared_type(&column, scope.from)?.and_then(|ty| ty.typmod);
        let target = self.plain_column(&column)?;
        let resolved = scope.input.resolve(&target).map_err(|err| self.ir_error(err, span))?;
        let expr = ScalarExpression::Column(target);
        aggs.record_column(column);
        let mut items = scope.items.iter().zip(scope.modifiers).enumerate();
        let selected = items.find(|(_, (item, claimed))| {
            matches!(&item.expr, ScalarExpression::Column(projected)
                if scope.input.resolve(projected).ok() == Some(resolved))
                && claimed.typmod == modifier
                && projects_column(self.dialect, scope.projection, &item.alias)
        });
        match selected {
            Some((index, (item, _))) if scope.distinct() => Ok(ResolvedKey::output(index, item)),
            Some((index, _)) => Ok(ResolvedKey { expr, target: KeyTarget::Output(index) }),
            None if scope.distinct() => {
                Err(self.unsupported("ORDER BY key missing from SELECT DISTINCT", span))
            }
            None => {
                let (table, name) = (resolved.qualifier.clone(), resolved.name.clone());
                let column = ColumnRef { table, column: name };
                Ok(ResolvedKey { expr, target: KeyTarget::Hidden { column, typmod: modifier } })
            }
        }
    }

    /// Checks sort keys against `input`, the rows after grouping.
    pub(super) fn validate_row_order(
        &self,
        order: &RowOrder,
        input: &RelationalExpression,
        limited: bool,
        select_span: Span,
    ) -> Result<()> {
        let RowOrder { keys, first, numbering } = order;
        if keys.is_empty() && numbering.is_none() {
            return Ok(());
        }
        let rows = self.plan_schema(input, select_span)?;
        for SortKey { key, span, .. } in keys {
            let picks_first = first.as_ref().is_some_and(|first| first.keys.contains(key));
            self.validate_sort_key(key, *span, &rows, limited || picks_first)?;
        }
        numbering.iter().try_for_each(|numbering| self.validate_numbering(numbering, &rows))
    }

    pub(super) fn validate_sort_key(
        &self,
        key: &OrderKey,
        span: Span,
        scope: &OutputSchema,
        chooses_rows: bool,
    ) -> Result<()> {
        if chooses_rows && sql_type(scope, &key.expr) == Some(SqlType::Text) {
            self.require_collation("text ordering", span)?;
        }
        let ScalarExpression::Column(column) = &key.expr else { return Ok(()) };
        let resolved = scope.resolve(column).map_err(|err| self.ir_error(err, span))?;
        self.reject_opaque([Some(resolved.ty.sql)], "ORDER BY on an opaque column", span)
    }
}

// PostgreSQL: matches DISTINCT sort keys before simplifying casts that drop a typmod.
fn projects_column(dialect: crate::Dialect, projection: &[SelectItem], name: &ColumnName) -> bool {
    for item in projection {
        if let SelectItem::ExprWithAlias { expr, alias } = item
            && dialect.normalize(alias) == name.as_str()
        {
            let expr = unwrap_nested(expr);
            return matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_));
        }
    }
    true
}

pub(super) fn project(
    input: RelationalExpression,
    items: Vec<ProjectionItem>,
    distinct: bool,
    limit: Option<OrderedLimit>,
) -> RelationalExpression {
    let project = |input| RelationalExpression::Project { input: Box::new(input), items };
    let apply_limit = |input| match limit {
        Some(limit) => RelationalExpression::Limit { input: Box::new(input), limit },
        None => input,
    };
    if distinct {
        return apply_limit(RelationalExpression::Distinct { input: Box::new(project(input)) });
    }
    project(apply_limit(input))
}
