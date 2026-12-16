use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::RelationalExpression as Rel;

use crate::oracle::{duckdb_decimal_type_name, quote_ident, quote_table, sql_type_name};
use crate::support::prelude::*;

type Rewrites = BTreeMap<TableQualifier, RelationName>;

struct RenderedFrom {
    sql: String,
    rewrites: Rewrites,
}

impl RenderedFrom {
    fn plain(sql: String) -> Self {
        Self { sql, rewrites: BTreeMap::new() }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SelectDistinct {
    All,
    Distinct,
}

impl SelectDistinct {
    fn keyword(self) -> &'static str {
        match self {
            Self::All => "SELECT",
            Self::Distinct => "SELECT DISTINCT",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FromPosition {
    Select,
    JoinOperand,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ColumnScope<'a> {
    Qualified(&'a Rewrites),
    Unqualified,
}

#[derive(Clone, Copy)]
enum SelectList<'a> {
    Star,
    Projection(&'a [ProjectionItem]),
    Aggregate { group_by: &'a [ColumnRef], aggregates: &'a [AggregateExpression] },
}

struct SqlRenderer<'a> {
    next_subquery: usize,
    reserved_aliases: BTreeSet<&'a str>,
}

#[must_use]
pub(crate) fn render_sql(plan: &Rel) -> String {
    let reserved_aliases = plan.nodes().into_iter().filter_map(exposed_alias).collect();
    let mut renderer = SqlRenderer { next_subquery: 0, reserved_aliases };
    renderer.render_query(plan, SelectDistinct::All)
}

fn exposed_alias(node: &Rel) -> Option<&str> {
    match node {
        Rel::Scan { table, alias } => Some(alias.as_ref().unwrap_or_else(|| table.name()).as_str()),
        Rel::Rename { alias, .. } => Some(alias.as_str()),
        Rel::Filter { .. }
        | Rel::Project { .. }
        | Rel::Aggregate { .. }
        | Rel::Limit { .. }
        | Rel::Distinct { .. }
        | Rel::Join { .. } => None,
    }
}

impl SqlRenderer<'_> {
    fn next_subquery_alias(&mut self) -> String {
        loop {
            let candidate = format!("__sub{}", self.next_subquery);
            self.next_subquery += 1;
            if !self.reserved_aliases.contains(candidate.as_str()) {
                return candidate;
            }
        }
    }

    fn render_query(&mut self, plan: &Rel, distinct: SelectDistinct) -> String {
        match plan {
            Rel::Distinct { input } => self.render_query(input, SelectDistinct::Distinct),
            Rel::Limit { input, limit } => {
                if distinct == SelectDistinct::Distinct {
                    return self.render_select(plan, SelectList::Star, distinct, None);
                }
                self.render_select(input, SelectList::Star, distinct, Some(limit))
            }
            Rel::Project { input, items } => {
                let select = SelectList::Projection(items);
                if let Rel::Limit { input, limit } = input.as_ref()
                    && distinct == SelectDistinct::All
                {
                    return self.render_select(input, select, distinct, Some(limit));
                }
                self.render_select(input, select, distinct, None)
            }
            Rel::Aggregate { input, group_by, aggregates } => {
                let select = SelectList::Aggregate { group_by, aggregates };
                self.render_select(input, select, distinct, None)
            }
            Rel::Filter { .. } | Rel::Scan { .. } | Rel::Join { .. } | Rel::Rename { .. } => {
                self.render_select(plan, SelectList::Star, distinct, None)
            }
        }
    }

    fn render_select(
        &mut self,
        source: &Rel,
        select_list: SelectList<'_>,
        distinct: SelectDistinct,
        limit: Option<&OrderedLimit>,
    ) -> String {
        let (base, predicates) = collect_filters(source);
        let RenderedFrom { sql: from_sql, rewrites } = self.render_from(base, FromPosition::Select);
        let scope = column_scope_for_source(base, &rewrites);
        let projection = match select_list {
            SelectList::Star => String::from("*"),
            SelectList::Projection(items) => render_projection_items(items, scope),
            SelectList::Aggregate { group_by, aggregates } => {
                render_aggregate_select_list(group_by, aggregates, scope)
            }
        };
        let where_sql = render_where_clause(&predicates, scope);
        let group_by_sql = match select_list {
            SelectList::Aggregate { group_by, .. } => render_group_by_clause(group_by, scope),
            SelectList::Star | SelectList::Projection(_) => String::new(),
        };
        let suffix = limit.map(|limit| render_limit(limit, scope)).unwrap_or_default();
        let keyword = distinct.keyword();
        format!("{keyword} {projection} FROM {from_sql}{where_sql}{group_by_sql}{suffix}")
    }

    fn render_from(&mut self, source: &Rel, position: FromPosition) -> RenderedFrom {
        match source {
            Rel::Scan { table, alias } => RenderedFrom::plain(render_scan(table, alias.as_ref())),
            Rel::Rename { input, alias } => {
                RenderedFrom::plain(self.render_subquery(input, alias.as_str()))
            }
            Rel::Join { kind, left, right, on } => {
                let joined = self.render_join(*kind, left, right, on);
                match position {
                    FromPosition::Select => joined,
                    FromPosition::JoinOperand => {
                        RenderedFrom { sql: format!("({})", joined.sql), rewrites: joined.rewrites }
                    }
                }
            }
            Rel::Filter { .. } if position == FromPosition::JoinOperand => {
                self.render_filtered_join_operand(source)
            }
            Rel::Filter { .. }
            | Rel::Project { .. }
            | Rel::Aggregate { .. }
            | Rel::Limit { .. }
            | Rel::Distinct { .. } => RenderedFrom::plain(self.render_auto_subquery(source)),
        }
    }

    fn render_filtered_join_operand(&mut self, operand: &Rel) -> RenderedFrom {
        let (base, _) = collect_filters(operand);
        match base {
            Rel::Scan { alias: Some(alias), .. } | Rel::Rename { alias, .. } => {
                RenderedFrom::plain(self.render_subquery(operand, alias.as_str()))
            }
            Rel::Scan { table, alias: None } => {
                let alias = self.next_subquery_alias();
                let sql = self.render_subquery(operand, &alias);
                let rewrites = BTreeMap::from([(table.qualifier(), RelationName::new(alias))]);
                RenderedFrom { sql, rewrites }
            }
            Rel::Filter { .. }
            | Rel::Project { .. }
            | Rel::Join { .. }
            | Rel::Aggregate { .. }
            | Rel::Limit { .. }
            | Rel::Distinct { .. } => RenderedFrom::plain(self.render_auto_subquery(operand)),
        }
    }

    fn render_auto_subquery(&mut self, plan: &Rel) -> String {
        let alias = self.next_subquery_alias();
        self.render_subquery(plan, &alias)
    }

    fn render_subquery(&mut self, plan: &Rel, alias: &str) -> String {
        let inner = self.render_query(plan, SelectDistinct::All);
        format!("({inner}) AS {}", quote_ident(alias))
    }

    fn render_join(
        &mut self,
        kind: JoinKind,
        left: &Rel,
        right: &Rel,
        on: &ScalarExpression,
    ) -> RenderedFrom {
        let left_rendered = self.render_from(left, FromPosition::JoinOperand);
        let right_rendered = self.render_from(right, FromPosition::JoinOperand);
        let mut rewrites = left_rendered.rewrites;
        rewrites.extend(right_rendered.rewrites);
        let kind_sql = match kind {
            JoinKind::Inner => "INNER JOIN",
            JoinKind::Left => "LEFT JOIN",
            JoinKind::Semi => "SEMI JOIN",
            JoinKind::Anti => "ANTI JOIN",
        };
        let on_sql = render_scalar(on, ColumnScope::Qualified(&rewrites));
        let sql = format!("{} {kind_sql} {} ON ({on_sql})", left_rendered.sql, right_rendered.sql);
        RenderedFrom { sql, rewrites }
    }
}

fn render_aggregate_select_list(
    group_by: &[ColumnRef],
    aggregates: &[AggregateExpression],
    scope: ColumnScope<'_>,
) -> String {
    let groups = group_by.iter().map(|col_ref| {
        format!("{} AS {}", render_column_ref(col_ref, scope), quote_ident(col_ref.column.as_str()))
    });
    let aggregates = aggregates.iter().map(|agg| render_aggregate_expr(agg, scope));
    select_list(groups.chain(aggregates))
}

fn select_list(items: impl Iterator<Item = String>) -> String {
    let items = comma_separated(items);
    if items.is_empty() { String::from("*") } else { items }
}

fn comma_separated(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(", ")
}

fn render_aggregate_expr(agg: &AggregateExpression, scope: ColumnScope<'_>) -> String {
    let alias = quote_ident(agg.alias.as_str());
    let distinct = if agg.op.distinct { "DISTINCT " } else { "" };
    let op_sql = match &agg.op.arg {
        AggArg::Star => format!("{}(*)", agg.op.func.name()),
        AggArg::Column(col_ref) => {
            format!("{}({distinct}{})", agg.op.func.name(), render_column_ref(col_ref, scope))
        }
    };
    format!("{op_sql} AS {alias}")
}

fn render_group_by_clause(group_by: &[ColumnRef], scope: ColumnScope<'_>) -> String {
    if group_by.is_empty() {
        // SQL ungrouped global aggregates omit GROUP BY and return 1 row on empty input.
        return String::new();
    }
    let columns = comma_separated(group_by.iter().map(|col_ref| render_column_ref(col_ref, scope)));
    format!(" GROUP BY {columns}")
}

fn collect_filters(mut plan: &Rel) -> (&Rel, Vec<&ScalarExpression>) {
    let mut predicates = Vec::new();
    while let Rel::Filter { input, predicate } = plan {
        predicates.push(predicate);
        plan = input;
    }
    predicates.reverse();
    (plan, predicates)
}

fn column_scope_for_source<'a>(source: &Rel, rewrites: &'a Rewrites) -> ColumnScope<'a> {
    match source {
        Rel::Scan { .. } | Rel::Join { .. } | Rel::Rename { .. } => {
            ColumnScope::Qualified(rewrites)
        }
        Rel::Filter { .. }
        | Rel::Project { .. }
        | Rel::Aggregate { .. }
        | Rel::Limit { .. }
        | Rel::Distinct { .. } => ColumnScope::Unqualified,
    }
}

fn render_scan(table: &TableName, alias: Option<&RelationName>) -> String {
    let quoted_table = quote_table(table);
    match alias {
        Some(table_alias) => format!("{quoted_table} AS {}", quote_ident(table_alias.as_str())),
        None => quoted_table,
    }
}

fn render_projection_items(items: &[ProjectionItem], scope: ColumnScope<'_>) -> String {
    select_list(items.iter().map(|item| {
        format!("{} AS {}", render_scalar(&item.expr, scope), quote_ident(item.alias.as_str()))
    }))
}

fn render_limit(limit: &OrderedLimit, scope: ColumnScope<'_>) -> String {
    let keys = comma_separated(limit.keys.iter().map(|key| {
        let mut expr = render_scalar(&key.expr, scope);
        if matches!(key.expr, ScalarExpression::Literal(_)) {
            expr = format!("CASE WHEN TRUE THEN {expr} END");
        }
        format!("{expr} {} {}", key.direction, key.nulls)
    }));
    format!(" ORDER BY {keys} LIMIT {}", limit.count)
}

fn render_where_clause(predicates: &[&ScalarExpression], scope: ColumnScope<'_>) -> String {
    let mut rendered = predicates.iter().map(|pred| render_scalar(pred, scope));
    let Some(first) = rendered.next() else {
        return String::new();
    };
    let combined = rendered.fold(first, |acc, next| format!("(({acc}) AND ({next}))"));
    format!(" WHERE {combined}")
}

fn render_scalar(expr: &ScalarExpression, scope: ColumnScope<'_>) -> String {
    match expr {
        ScalarExpression::Column(col_ref) => render_column_ref(col_ref, scope),
        ScalarExpression::Literal(literal) => render_literal(literal),
        ScalarExpression::Unary { op, expr: inner } => {
            render_unary(*op, &render_scalar(inner, scope))
        }
        ScalarExpression::Binary { op, left, right } => {
            render_binary(*op, &render_scalar(left, scope), &render_scalar(right, scope))
        }
    }
}

fn render_column_ref(col_ref: &ColumnRef, scope: ColumnScope<'_>) -> String {
    let column = quote_ident(col_ref.column.as_str());
    let (ColumnScope::Qualified(rewrites), Some(table)) = (scope, &col_ref.table) else {
        return column;
    };
    if let Some(alias) = resolve_rewrite(table, rewrites) {
        return format!("{}.{column}", quote_ident(alias.as_str()));
    }
    let table_name = quote_ident(table.name().as_str());
    match table.schema() {
        Some(schema) => format!("{}.{table_name}.{column}", quote_ident(schema.as_str())),
        None => format!("{table_name}.{column}"),
    }
}

fn resolve_rewrite<'a>(table: &TableQualifier, rewrites: &'a Rewrites) -> Option<&'a RelationName> {
    if let Some(alias) = rewrites.get(table) {
        return Some(alias);
    }
    let mut matches =
        rewrites.iter().filter(|(scope, _)| table.matches_scope(scope)).map(|(_, alias)| alias);
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

fn render_literal(literal: &Literal) -> String {
    match literal {
        Literal::Null => String::from("NULL"),
        Literal::TypedNull(ty) => format!("CAST(NULL AS {})", sql_type_name(*ty)),
        Literal::Int(value) => value.to_string(),
        Literal::Bool(true) => String::from("TRUE"),
        Literal::Bool(false) => String::from("FALSE"),
        Literal::Text(text) => format!("'{}'", text.replace('\'', "''")),
        Literal::Date(date) => format!("DATE '{}'", duckdb_date_text(*date)),
        Literal::Timestamp(at) => format!("TIMESTAMP '{}'", duckdb_timestamp_text(*at, "")),
        Literal::TimestampTz(at) => format!("TIMESTAMPTZ '{}'", duckdb_timestamp_text(*at, "+00")),
        Literal::Numeric(numeric) => {
            let scale = match numeric {
                Numeric::Finite(decimal) => decimal.fractional_digits(),
                Numeric::NegInfinity | Numeric::Infinity | Numeric::NaN => 0,
            };
            format!("CAST('{numeric}' AS {})", duckdb_decimal_type_name(scale))
        }
    }
}

fn duckdb_date_text(date: Date) -> String {
    date.civil().map_or_else(|| date.to_string(), duckdb_civil_date_text)
}

fn duckdb_timestamp_text(timestamp: Timestamp, utc_offset: &str) -> String {
    let Some((date, CivilTime { hour, minute, second, microsecond })) = timestamp.civil() else {
        return timestamp.to_string();
    };
    let date = duckdb_civil_date_text(date);
    format!("{date} {hour:02}:{minute:02}:{second:02}.{microsecond:06}{utc_offset}")
}

// DuckDB writes and parses astronomical year 0 as `0001-..-.. (BC)` with the era right after the
// date part, where PostgreSQL appends ` BC` after the time and offset.
fn duckdb_civil_date_text(date: CivilDate) -> String {
    let (year, era) = if date.year > 0 {
        (i64::from(date.year), "")
    } else {
        (1 - i64::from(date.year), " (BC)")
    };
    format!("{year:04}-{:02}-{:02}{era}", date.month, date.day)
}

fn render_unary(op: UnaryOp, inner: &str) -> String {
    match op {
        UnaryOp::Not => format!("(NOT ({inner}))"),
        UnaryOp::Neg => format!("(- ({inner}))"),
        UnaryOp::IsNull => format!("(({inner}) IS NULL)"),
        UnaryOp::IsNotNull => format!("(({inner}) IS NOT NULL)"),
    }
}

fn render_binary(op: BinaryOp, left_sql: &str, right_sql: &str) -> String {
    let op_sql = match op {
        BinaryOp::Eq => "=",
        BinaryOp::Neq => "!=",
        BinaryOp::Lt | BinaryOp::TextBefore => "<",
        BinaryOp::Like | BinaryOp::ILike => {
            return format!("(({left_sql}) {op} ({right_sql}) ESCAPE '\\')");
        }
        BinaryOp::Lte => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Gte => ">=",
        BinaryOp::And => "AND",
        BinaryOp::Or => "OR",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
    };
    format!("(({left_sql}) {op_sql} ({right_sql}))")
}
