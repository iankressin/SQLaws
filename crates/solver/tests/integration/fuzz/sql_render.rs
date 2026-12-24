use sqlws_ir::RelationalExpression as Rel;

use sqlws_ir::{InDialect, SqlDialect};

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
        | Rel::UnionAll { .. }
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
            Rel::UnionAll { left, right } if distinct == SelectDistinct::All => {
                let [left, right] =
                    [left, right].map(|branch| self.render_query(branch, SelectDistinct::All));
                format!("({left}) UNION ALL ({right})")
            }
            Rel::UnionAll { .. }
            | Rel::Filter { .. }
            | Rel::Scan { .. }
            | Rel::Join { .. }
            | Rel::Rename { .. } => self.render_select(plan, SelectList::Star, distinct, None),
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
        let (projection, group_by_sql) = match select_list {
            SelectList::Star => (String::from("*"), String::new()),
            SelectList::Projection(items) => {
                let items = items.iter().map(|item| {
                    let alias = quote_ident(item.alias.as_str());
                    format!("{} AS {alias}", render_scalar(&item.expr, scope))
                });
                (star_or_list(items), String::new())
            }
            SelectList::Aggregate { group_by, aggregates } => {
                let groups = group_by.iter().map(|col_ref| {
                    let name = quote_ident(col_ref.column.as_str());
                    format!("{} AS {name}", render_column_ref(col_ref, scope))
                });
                let aggregates = aggregates.iter().map(|agg| render_aggregate_expr(agg, scope));
                (star_or_list(groups.chain(aggregates)), render_group_by_clause(group_by, scope))
            }
        };
        let where_sql = render_where_clause(&predicates, scope);
        let suffix = limit.map(|limit| render_limit(limit, scope)).unwrap_or_default();
        let keyword = match distinct {
            SelectDistinct::All => "SELECT",
            SelectDistinct::Distinct => "SELECT DISTINCT",
        };
        format!("{keyword} {projection} FROM {from_sql}{where_sql}{group_by_sql}{suffix}")
    }

    fn render_from(&mut self, source: &Rel, position: FromPosition) -> RenderedFrom {
        match source {
            Rel::Scan { table, alias } => {
                let alias =
                    alias.as_ref().map(|name| format!(" AS {}", quote_ident(name.as_str())));
                RenderedFrom::plain(format!("{}{}", quote_table(table), alias.unwrap_or_default()))
            }
            Rel::Rename { input, alias } => {
                RenderedFrom::plain(self.render_subquery(input, alias.as_str()))
            }
            Rel::Join { kind, left, right, on } => {
                let left = self.render_from(left, FromPosition::JoinOperand);
                let right = self.render_from(right, FromPosition::JoinOperand);
                let mut rewrites = left.rewrites;
                rewrites.extend(right.rewrites);
                let on_sql = render_scalar(on, ColumnScope::Qualified(&rewrites));
                let sql =
                    format!("{} {} {} ON ({on_sql})", left.sql, join_keyword(*kind), right.sql);
                let sql = match position {
                    FromPosition::Select => sql,
                    FromPosition::JoinOperand => format!("({sql})"),
                };
                RenderedFrom { sql, rewrites }
            }
            Rel::Filter { .. } if position == FromPosition::JoinOperand => {
                self.render_filtered_join_operand(source)
            }
            Rel::Filter { .. }
            | Rel::Project { .. }
            | Rel::UnionAll { .. }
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
            | Rel::UnionAll { .. }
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
}

fn join_keyword(kind: JoinKind) -> &'static str {
    match kind {
        JoinKind::Inner => "INNER JOIN",
        JoinKind::Left => "LEFT JOIN",
        JoinKind::Full => "FULL JOIN",
        JoinKind::Semi => "SEMI JOIN",
        JoinKind::Anti => "ANTI JOIN",
    }
}

fn star_or_list(items: impl Iterator<Item = String>) -> String {
    let items = comma_separated(items);
    if items.is_empty() { String::from("*") } else { items }
}

fn comma_separated(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(", ")
}

fn render_aggregate_expr(agg: &AggregateExpression, scope: ColumnScope<'_>) -> String {
    format!("{} AS {}", InDialect(&agg.op, &DuckDb { scope }), quote_ident(agg.alias.as_str()))
}

fn render_group_by_clause(group_by: &[ColumnRef], scope: ColumnScope<'_>) -> String {
    if group_by.is_empty() {
        // SQL: ungrouped global aggregates omit GROUP BY and return 1 row on empty input.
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
        | Rel::UnionAll { .. }
        | Rel::Aggregate { .. }
        | Rel::Limit { .. }
        | Rel::Distinct { .. } => ColumnScope::Unqualified,
    }
}

fn render_limit(limit: &OrderedLimit, scope: ColumnScope<'_>) -> String {
    let order = render_order(limit, scope);
    if limit.partition.is_empty() {
        return format!("{order} LIMIT {}", limit.count);
    }
    let partition = comma_separated(limit.partition.iter().map(|key| render_scalar(key, scope)));
    let window = format!("PARTITION BY {partition}{order}");
    format!(" QUALIFY row_number() OVER ({window}) <= {}", limit.count)
}

fn render_order(limit: &OrderedLimit, scope: ColumnScope<'_>) -> String {
    if limit.keys.is_empty() {
        return String::new();
    }
    let keys = comma_separated(limit.keys.iter().map(|key| {
        let mut expr = render_scalar(&key.expr, scope);
        if matches!(key.expr, ScalarExpression::Literal(_)) {
            expr = format!("CASE WHEN TRUE THEN {expr} END");
        }
        format!("{expr} {} {}", key.direction, key.nulls)
    }));
    format!(" ORDER BY {keys}")
}

fn render_where_clause(predicates: &[&ScalarExpression], scope: ColumnScope<'_>) -> String {
    let rendered = predicates.iter().map(|pred| render_scalar(pred, scope));
    let combined = rendered.reduce(|acc, next| format!("(({acc}) AND ({next}))"));
    combined.map(|combined| format!(" WHERE {combined}")).unwrap_or_default()
}

/// `DuckDB` spellings for the oracle: quoted and rewritten column names, `DuckDB` literal syntax and
/// an explicit `ESCAPE`, because `DuckDB` patterns have no default escape character.
struct DuckDb<'a> {
    scope: ColumnScope<'a>,
}

impl SqlDialect for DuckDb<'_> {
    fn column(&self, column: &ColumnRef, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&render_column_ref(column, self.scope))
    }

    fn literal(&self, literal: &Literal, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&render_literal(literal))
    }

    fn time_op(
        &self,
        op: &TimeOp,
        operand: &dyn std::fmt::Display,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        let sql = match op {
            TimeOp::ToDate => format!("CAST({operand} AS DATE)"),
            TimeOp::ToTimestamp => format!("CAST({operand} AS TIMESTAMP)"),
            TimeOp::ToTimestampTz => format!("CAST({operand} AS TIMESTAMPTZ)"),
            TimeOp::Map(map) => render_time_map(map, operand),
            TimeOp::Extract(field) => render_extract(*field, operand),
        };
        f.write_str(&sql)
    }

    fn pattern_escape(&self) -> &'static str {
        " ESCAPE '\\'"
    }
}

fn render_time_map(map: &TimeMap, operand: &dyn std::fmt::Display) -> String {
    let steps = std::iter::once(&map.first).chain(map.later.values());
    let branches = map.later.keys().zip(steps.clone()).map(|(until, step)| {
        let until = duckdb_timestamp_text(*until, "");
        format!(" WHEN {operand} < TIMESTAMP '{until}' THEN {}", render_time_step(*step, operand))
    });
    let branches: String = branches.collect();
    let last = render_time_step(*steps.last().unwrap_or(&map.first), operand);
    if branches.is_empty() { last } else { format!("CASE{branches} ELSE {last} END") }
}

// DuckDB: truncates decades before year 1 toward zero and starts centuries and millennia in years
// divisible by 100 and 1000, so those cuts differ from PostgreSQL's.
fn render_time_step(step: TimeStep, operand: &dyn std::fmt::Display) -> String {
    match step {
        TimeStep::AddMicros(micros) => format!("{operand} + INTERVAL '{micros} microseconds'"),
        TimeStep::AddMonths(months) => format!("{operand} + INTERVAL '{months} months'"),
        TimeStep::Bin { stride, origin } => {
            let origin = duckdb_timestamp_text(origin, "");
            format!(
                "time_bucket(INTERVAL '{stride} microseconds', {operand}, TIMESTAMP '{origin}')"
            )
        }
        TimeStep::Trunc(unit) => format!("date_trunc('{unit}', {operand})"),
    }
}

// DuckDB: returns whole seconds and milliseconds, counts a year 0, and gives NULL for every field
// of an infinite value.
fn render_extract(field: TimeField, operand: &dyn std::fmt::Display) -> String {
    let number = match field {
        TimeField::Second => format!("EXTRACT(microseconds FROM {operand}) / 1000000"),
        TimeField::Milliseconds => format!("EXTRACT(microseconds FROM {operand}) / 1000"),
        TimeField::Epoch
        | TimeField::Year
        | TimeField::Quarter
        | TimeField::Month
        | TimeField::Day
        | TimeField::DayOfWeek
        | TimeField::IsoDayOfWeek
        | TimeField::DayOfYear
        | TimeField::Hour
        | TimeField::Minute
        | TimeField::Microseconds => format!("EXTRACT({field} FROM {operand})"),
    };
    format!("CAST({number} AS {})", duckdb_decimal_type_name(6))
}

fn render_scalar(expr: &ScalarExpression, scope: ColumnScope<'_>) -> String {
    let sql = InDialect(expr, &DuckDb { scope }).to_string();
    // DuckDB: INT has 32 bits, and the oracle stores integers as HUGEINT.
    sql.replace(" AS INT)", " AS HUGEINT)")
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
        Literal::Null | Literal::Int(_) | Literal::Bool(_) | Literal::Text(_) => {
            literal.to_string()
        }
        Literal::TypedNull(ty) => format!("CAST(NULL AS {})", sql_type_name(*ty)),
        Literal::Date(date) => format!("DATE '{}'", duckdb_date_text(*date)),
        Literal::Timestamp(at) => format!("TIMESTAMP '{}'", duckdb_timestamp_text(*at, "")),
        Literal::TimestampTz(at) => format!("TIMESTAMPTZ '{}'", duckdb_timestamp_text(*at, "+00")),
        Literal::Numeric(numeric) => {
            let text = numeric.to_string();
            // DuckDB: COALESCE and CASE over two DECIMAL(38) types keep the smaller scale and round
            // to it, so a literal is only as wide as its digits.
            let ty = match numeric {
                Numeric::Finite(decimal) => {
                    let width = text.bytes().filter(u8::is_ascii_digit).count();
                    format!("DECIMAL({width}, {})", decimal.fractional_digits())
                }
                Numeric::NegInfinity | Numeric::Infinity | Numeric::NaN => {
                    duckdb_decimal_type_name(0)
                }
            };
            format!("CAST('{text}' AS {ty})")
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

// DuckDB: writes and parses astronomical year 0 as `0001-..-.. (BC)` with the era right after the
// date part, where PostgreSQL appends ` BC` after the time and offset.
fn duckdb_civil_date_text(date: CivilDate) -> String {
    let (year, era) = if date.year > 0 {
        (i64::from(date.year), "")
    } else {
        (1 - i64::from(date.year), " (BC)")
    };
    format!("{year:04}-{:02}-{:02}{era}", date.month, date.day)
}
