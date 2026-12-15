use sqlparser::ast::{
    Expr, Ident, LimitClause, OrderBy, OrderByKind, OrderBySort, SelectItem, Spanned, Value,
    ValueWithSpan,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    ColumnName, ColumnRef, LimitId, NullPlacement, NumericTypmod, OrderKey, OrderedLimit,
    OutputSchema, ProjectionItem, RelationalExpression, ScalarExpression, SortDirection, SqlType,
};

use super::aggregate::SelectAggregates;
use super::compare::static_type;
use super::expr::unwrap_nested;
use super::scope::FromScope;
use super::{Lowerer, Result, normalize_ident};

pub(super) struct OrderScope<'s> {
    pub projection: &'s [SelectItem],
    pub items: &'s [ProjectionItem],
    pub modifiers: &'s [Option<NumericTypmod>],
    pub input: &'s OutputSchema,
    pub from: &'s FromScope,
    pub distinct: bool,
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
    pub(super) fn lower_limit(&self, clause: &LimitClause, ordered: bool) -> Result<LimitCount> {
        let unsupported = || self.unsupported("LIMIT/OFFSET", clause.span());
        let LimitClause::LimitOffset { limit: Some(expr), offset: None, limit_by } = clause else {
            return Err(unsupported());
        };
        if !ordered || !limit_by.is_empty() {
            return Err(unsupported());
        }
        let Expr::Value(ValueWithSpan { value: Value::Number(count, false), .. }) = expr else {
            return Err(unsupported());
        };
        let count = count
            .parse::<i64>()
            .ok()
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(unsupported)?;
        let span = self.span(expr.span()).ok_or_else(unsupported)?;
        Ok(LimitCount { id: LimitId(span.offset), count })
    }

    pub(super) fn bind_limit(
        &self,
        count: LimitCount,
        keys: Vec<SortKey>,
        scope: &OrderScope<'_>,
    ) -> Result<OrderedLimit> {
        let keys = keys
            .into_iter()
            .map(|SortKey { mut key, span }| {
                if !scope.distinct {
                    return Ok(key);
                }
                let item =
                    scope.items.iter().find(|item| item.expr == key.expr).ok_or_else(|| {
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
                let expr = self.sort_expr(unwrap_nested(&key.expr), scope, aggs)?;
                let descending = matches!(key.options.sort, Some(OrderBySort::Desc));
                let direction = if descending { SortDirection::Desc } else { SortDirection::Asc };
                let nulls = if key.options.nulls_first.unwrap_or(descending) {
                    NullPlacement::First
                } else {
                    NullPlacement::Last
                };
                Ok(SortKey { key: OrderKey { expr, direction, nulls }, span: key.expr.span() })
            })
            .collect()
    }

    fn sort_expr(
        &self,
        expr: &Expr,
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<ScalarExpression> {
        let span = expr.span();
        if let Expr::Value(ValueWithSpan { value: Value::Number(position, false), .. }) = expr {
            let item = position
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|index| scope.items.get(index))
                .ok_or_else(|| self.unsupported("invalid ORDER BY position", span))?;
            return Ok(item.expr.clone());
        }
        if let Expr::Identifier(name) = expr {
            if reserved_name(name) {
                return Err(self.unsupported("unquoted reserved word in ORDER BY", span));
            }
            let alias = normalize_ident(name);
            if let Some(item) = scope.items.iter().find(|item| item.alias.as_str() == alias) {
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
        let Some(column) = self.column_ref(expr)? else {
            return Err(self.unsupported("ORDER BY expression", span));
        };
        let form = scope.from.column_form(&column);
        let modifier = scope
            .from
            .lookup(&column)
            .map_err(|err| self.ir_error(err, span))?
            .and_then(|col| col.numeric_typmod);
        let column = scope.from.resolve_ref(column).map_err(|err| self.ir_error(err, span))?;
        let resolved = scope.input.resolve(&column).map_err(|err| self.ir_error(err, span))?;
        aggs.record_column(column.clone(), span, form);
        if !scope.distinct {
            return Ok(ScalarExpression::Column(column));
        }
        let selected = scope.items.iter().zip(scope.modifiers).find(|(item, claimed)| {
            matches!(&item.expr, ScalarExpression::Column(projected)
                if scope.input.resolve(projected).ok() == Some(resolved))
                && **claimed == modifier
                && projects_column(scope.projection, &item.alias)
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
            if limit.is_some() && static_type(scope, &key.key.expr) == Some(SqlType::Text) {
                self.require_text_order(key.span)?;
            }
            let ScalarExpression::Column(column) = &key.key.expr else { continue };
            let resolved = scope.resolve(column).map_err(|err| self.ir_error(err, key.span))?;
            if resolved.ty == SqlType::Opaque {
                return Err(self.unsupported("ORDER BY on an opaque column", key.span));
            }
        }
        Ok(())
    }
}

// PostgreSQL matches DISTINCT sort keys before simplifying casts that drop a typmod.
fn projects_column(projection: &[SelectItem], name: &ColumnName) -> bool {
    for item in projection {
        if let SelectItem::ExprWithAlias { expr, alias } = item
            && normalize_ident(alias) == name.as_str()
        {
            return matches!(
                unwrap_nested(expr),
                Expr::Identifier(_) | Expr::CompoundIdentifier(_)
            );
        }
    }
    true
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
