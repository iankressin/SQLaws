use sqlparser::ast::{
    Expr, LimitClause, OrderBy, OrderByKind, OrderBySort, Query, Select, SelectItem, Spanned,
    Value, ValueWithSpan,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, LimitId, Literal, NullPlacement, OrderKey, OrderedLimit,
    OutputColumn, OutputSchema, ProjectionItem, RelationalExpression, ScalarExpression,
    SortDirection, SqlType,
};

use super::aggregate::SelectAggregates;
use super::analyze::sql_type;
use super::integer::{Projection, ProjectionType};
use super::parameters::ParameterUse;
use super::rewrite::unwrap_nested;
use super::scope::FromScope;
use super::select::Clause;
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
    pub distinct: bool,
}

impl OrderScope<'_> {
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

pub(super) struct SortKey {
    key: OrderKey,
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
            .map(|SortKey { mut key, span }| {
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
        Ok(OrderedLimit { count: count.count, id: count.id, keys })
    }

    pub(super) fn lower_order_by(
        &self,
        order: Option<&OrderBy>,
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<Vec<SortKey>> {
        self.sort_keys(order, |expr| self.sort_expr(expr, scope, aggs))
    }

    /// Orders and limits the whole result of a set operation.
    pub(super) fn order_rows(
        &self,
        mut rows: Projection,
        order: Option<&OrderBy>,
        limit: Option<LimitCount>,
    ) -> Result<Projection> {
        let keys = self.sort_keys(order, |expr| self.output_expr(expr, &rows))?;
        self.validate_sort_keys(&keys, &rows.query.output_schema, limit)?;
        if let Some(LimitCount { id, count }) = limit {
            let keys = keys.into_iter().map(|sort| sort.key).collect();
            let limit = OrderedLimit { id, count, keys };
            rows.query.plan =
                RelationalExpression::Limit { input: Box::new(rows.query.plan), limit };
        }
        Ok(rows)
    }

    fn sort_keys(
        &self,
        order: Option<&OrderBy>,
        mut resolve: impl FnMut(&Expr) -> Result<ScalarExpression>,
    ) -> Result<Vec<SortKey>> {
        let Some(order) = order else { return Ok(Vec::new()) };
        let OrderByKind::Expressions(keys) = &order.kind else {
            return Err(self.unsupported("ORDER BY ALL", order.span()));
        };
        if order.interpolate.is_some() {
            return Err(self.unsupported("ORDER BY INTERPOLATE", order.span()));
        }
        keys.iter()
            .map(|key| {
                if key.with_fill.is_some()
                    || matches!(key.options.sort, Some(OrderBySort::Using(_)))
                {
                    return Err(self.unsupported("ORDER BY modifier", key.span()));
                }
                let expr = unwrap_nested(&key.expr);
                if let Expr::Identifier(name) = expr
                    && self.dialect.reserved(name)
                {
                    let construct = "unquoted reserved word in ORDER BY";
                    return Err(self.unsupported(construct, name.span));
                }
                let expr = resolve(expr)?;
                let descending = matches!(key.options.sort, Some(OrderBySort::Desc));
                let direction = if descending { SortDirection::Desc } else { SortDirection::Asc };
                let nulls = match key.options.nulls_first {
                    Some(true) => NullPlacement::First,
                    Some(false) => NullPlacement::Last,
                    None => self.dialect.default_nulls(direction),
                };
                Ok(SortKey { key: OrderKey { expr, direction, nulls }, span: key.expr.span() })
            })
            .collect()
    }

    fn at_position<'i, T>(&self, expr: &Expr, outputs: &'i [T]) -> Result<Option<&'i T>> {
        let Expr::Value(ValueWithSpan { value: Value::Number(position, false), .. }) = expr else {
            return Ok(None);
        };
        let index = position.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let output = index.and_then(|index| outputs.get(index));
        output.map(Some).ok_or_else(|| self.unsupported("invalid ORDER BY position", expr.span()))
    }

    // PostgreSQL: ORDER BY after a set operation sees only the output columns, which take their
    // names from the first branch.
    fn output_expr(&self, expr: &Expr, rows: &Projection) -> Result<ScalarExpression> {
        let span = expr.span();
        let columns = &rows.query.output_schema.columns;
        let output = |column: &OutputColumn| {
            ScalarExpression::Column(ColumnRef::unqualified(column.name.clone()))
        };
        if let Some(column) = self.at_position(expr, columns)? {
            return Ok(output(column));
        }
        let Expr::Identifier(name) = expr else {
            return Err(self.unsupported("ORDER BY expression over a set operation", span));
        };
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

    fn sort_expr(
        &self,
        expr: &Expr,
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<ScalarExpression> {
        let span = expr.span();
        if let Some(item) = self.at_position(expr, scope.items)? {
            return Ok(item.expr.clone());
        }
        if let Expr::Identifier(name) = expr {
            let alias = self.dialect.normalize(name);
            let mut matches =
                scope.items.iter().enumerate().filter(|(_, item)| item.alias.as_str() == alias);
            let projected = matches.next();
            if let Some((first, _)) = projected
                && matches.any(|(index, _)| !scope.same_expression(first, index))
            {
                return Err(self.unsupported("ambiguous ORDER BY alias", span));
            }
            if let Some((_, item)) = projected {
                return Ok(item.expr.clone());
            }
        }
        if let Expr::Function(func) = expr {
            let key = aggs.order_aggregate(self, func, scope.from, scope.input)?;
            if scope.distinct && !scope.items.iter().any(|item| item.expr == key) {
                return Err(self.unsupported("ORDER BY key missing from SELECT DISTINCT", span));
            }
            return Ok(key);
        }
        let column = self.require_column(expr, scope.from, "ORDER BY expression")?;
        let modifier = self.declared_type(&column, scope.from)?.and_then(|ty| ty.typmod);
        let resolved =
            scope.input.resolve(&column.target).map_err(|err| self.ir_error(err, span))?;
        let target = column.target.clone();
        aggs.record_column(column);
        if !scope.distinct {
            return Ok(ScalarExpression::Column(target));
        }
        let selected = scope.items.iter().zip(scope.modifiers).find(|(item, claimed)| {
            matches!(&item.expr, ScalarExpression::Column(projected)
                if scope.input.resolve(projected).ok() == Some(resolved))
                && claimed.typmod == modifier
                && projects_column(self.dialect, scope.projection, &item.alias)
        });
        selected
            .map(|(item, _)| item.expr.clone())
            .ok_or_else(|| self.unsupported("ORDER BY key missing from SELECT DISTINCT", span))
    }

    pub(super) fn validate_sort_keys(
        &self,
        keys: &[SortKey],
        scope: &OutputSchema,
        limit: Option<LimitCount>,
    ) -> Result<()> {
        for key in keys {
            if limit.is_some() && sql_type(scope, &key.key.expr) == Some(SqlType::Text) {
                self.require_collation("text ordering", key.span)?;
            }
            let ScalarExpression::Column(column) = &key.key.expr else { continue };
            let resolved = scope.resolve(column).map_err(|err| self.ir_error(err, key.span))?;
            self.reject_opaque([Some(resolved.ty.sql)], "ORDER BY on an opaque column", key.span)?;
        }
        Ok(())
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
