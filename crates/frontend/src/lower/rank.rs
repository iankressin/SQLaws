use std::collections::BTreeMap;

use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArguments, Ident, OrderByExpr, Query, SelectItem,
    SetExpr, Spanned, WindowType,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, LimitId, Literal, OrderKey, OrderedLimit, OutputSchema,
    ProjectionItem, RelationalExpression, ScalarExpression,
};

use super::aggregate::SelectAggregates;
use super::operators::{ComparisonOp, OperatorKind, binary_operator};
use super::order::OrderScope;
use super::rewrite::unwrap_nested;
use super::scope::FromScope;
use super::{Lowerer, Result};
use crate::dialects::Extension;

pub(super) const RANK_USE: &str = "row_number() outside a top-level rank filter";

/// `row_number() OVER (PARTITION BY ... ORDER BY ...) AS name` in a SELECT list.
#[derive(Clone, Copy, Debug)]
pub(super) struct RankItem<'q> {
    pub(super) call: &'q Function,
    pub(super) name: &'q Ident,
    pub(super) partition: &'q [Expr],
    pub(super) order: &'q [OrderByExpr],
}

/// The numbering a `row_number()` column asks for, before the query projects its rows.
pub(super) struct Numbering {
    name: ColumnName,
    span: Span,
    id: LimitId,
    partition: Vec<(ColumnRef, Span)>,
    keys: Vec<(OrderKey, Span)>,
}

/// A query with a `row_number()` column, which its plan and output schema leave out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Ranking {
    pub(super) name: ColumnName,
    pub(super) span: Span,
    id: LimitId,
    partition: Vec<ScalarExpression>,
    keys: Vec<OrderKey>,
    rows: RelationalExpression,
    items: Vec<ProjectionItem>,
}

impl Numbering {
    pub(super) fn over(self, rows: RelationalExpression, items: Vec<ProjectionItem>) -> Ranking {
        let Self { name, span, id, partition, keys } = self;
        let partition = partition.into_iter().map(|(key, _)| ScalarExpression::Column(key));
        let (partition, keys) =
            (partition.collect(), keys.into_iter().map(|(key, _)| key).collect());
        Ranking { name, span, id, partition, keys, rows, items }
    }
}

impl Ranking {
    /// The query's output for the first `count` rows of each group.
    fn first(&self, count: u64) -> RelationalExpression {
        let limit = OrderedLimit {
            id: self.id,
            partition: self.partition.clone(),
            count,
            keys: self.keys.clone(),
        };
        let input = RelationalExpression::Limit { input: Box::new(self.rows.clone()), limit };
        RelationalExpression::Project { input: Box::new(input), items: self.items.clone() }
    }
}

impl Lowerer<'_> {
    /// Separates the ranking column of a SELECT list from its other items.
    pub(super) fn split_rank<'q>(
        &self,
        projection: &'q [SelectItem],
    ) -> Result<(Option<RankItem<'q>>, Vec<&'q SelectItem>)> {
        let mut rank = None;
        let mut others = Vec::with_capacity(projection.len());
        for item in projection {
            match self.rank_item(item)? {
                None => others.push(item),
                Some(_) if rank.is_some() => {
                    return Err(self.unsupported("more than one row_number() column", item.span()));
                }
                found => rank = found,
            }
        }
        Ok((rank, others))
    }

    /// Whether `query` is a SELECT with a ranking column of its own.
    pub(super) fn defines_rank(&self, query: &Query) -> Result<bool> {
        let SetExpr::Select(select) = query.body.as_ref() else { return Ok(false) };
        Ok(self.split_rank(&select.projection)?.0.is_some())
    }

    // PostgreSQL: names in a window definition always refer to input columns. Output aliases and
    // positions have no meaning there.
    pub(super) fn lower_numbering(
        &self,
        rank: &RankItem<'_>,
        scope: &OrderScope<'_>,
        aggs: &mut SelectAggregates,
    ) -> Result<Numbering> {
        let span = rank.call.span();
        let name = ColumnName::new(self.dialect.normalize(rank.name));
        if scope.items.iter().any(|item| item.alias == name) {
            return Err(self.ir_error(IrError::DuplicateColumnName(name), span));
        }
        let mut column = |expr| {
            let construct = "row_number() key other than a column";
            let column = self.require_column(unwrap_nested(expr), scope.from, construct)?;
            aggs.record_column(column.clone());
            Ok((column.target, column.span))
        };
        let partition = rank.partition.iter().map(&mut column).collect::<Result<_>>()?;
        let mut keys = Vec::with_capacity(rank.order.len());
        for key in rank.order {
            self.reject_sort_modifier(key)?;
            let (target, span) = column(&key.expr)?;
            keys.push((self.order_key(key, ScalarExpression::Column(target)), span));
        }
        let offset = self.span(span).map(|span| span.offset);
        let id = LimitId(offset.ok_or_else(|| self.unsupported(RANK_USE, span))?);
        Ok(Numbering { name, span, id, partition, keys })
    }

    pub(super) fn validate_numbering(
        &self,
        numbering: &Numbering,
        rows: &OutputSchema,
    ) -> Result<()> {
        for (key, span) in &numbering.partition {
            rows.resolve(key).map_err(|source| self.ir_error(source, *span))?;
        }
        let mut keys = numbering.keys.iter();
        keys.try_for_each(|(key, span)| self.validate_sort_key(key, *span, rows, true))
    }

    /// Applies the rank filter that a numbered `input` needs. Returns the other `WHERE` terms.
    pub(super) fn keep_first_rows<'q>(
        &self,
        input: RelationalExpression,
        scope: &FromScope,
        predicate: Option<&'q Expr>,
        select_span: Span,
    ) -> Result<(RelationalExpression, Vec<&'q Expr>)> {
        let Some(ranking) = scope.ranking() else {
            return Ok((input, predicate.into_iter().collect()));
        };
        let is_rank = |expr: &Expr| {
            Ok(self.column_ref(expr)?.is_some_and(|column| scope.reads_rank(&column)))
        };
        let mut cutoff = None;
        let mut others = Vec::new();
        for term in predicate.into_iter().flat_map(conjuncts) {
            match self.rank_cutoff(term, is_rank)? {
                None => others.push(term),
                Some(_) if cutoff.is_some() => {
                    return Err(self.unsupported("more than one row_number() filter", term.span()));
                }
                found => cutoff = found,
            }
        }
        let construct = "row_number() column without a top-level rank filter";
        let count = cutoff.ok_or_else(|| self.unsupported(construct, select_span))?;
        Ok((input.map_inputs(|_| ranking.first(count)), others))
    }

    pub(super) fn reject_mixed_cutoffs(&self, plan: &RelationalExpression, at: Span) -> Result<()> {
        // SQL: every read of a materialized CTE sees the same row numbers. The choice behind one
        // cutoff does not say which of its rows a smaller cutoff would keep.
        let mut counts = BTreeMap::new();
        for node in plan.nodes() {
            if let RelationalExpression::Limit { limit, .. } = node
                && counts.insert(limit.id, limit.count).is_some_and(|count| count != limit.count)
            {
                let construct = "different row_number() cutoffs on one CTE";
                return Err(self.unsupported(construct, at));
            }
        }
        Ok(())
    }

    /// The ranking column of a SELECT item, or `None` for every other item.
    fn rank_item<'q>(&self, item: &'q SelectItem) -> Result<Option<RankItem<'q>>> {
        if !self.dialect.supports(Extension::PerGroupLimit) {
            return Ok(None);
        }
        let SelectItem::ExprWithAlias { expr, alias } = item else { return Ok(None) };
        let Expr::Function(call) = unwrap_nested(expr) else { return Ok(None) };
        let Some(window) = &call.over else { return Ok(None) };
        let Ok(name) = self.single_ident(&call.name, "qualified function name") else {
            return Ok(None);
        };
        if self.dialect.normalize(name) != "row_number" {
            return Ok(None);
        }
        let unsupported = |construct: &str| self.unsupported(construct, call.span());
        if has_modifiers(call) {
            return Err(unsupported("row_number() with an argument or modifier"));
        }
        let WindowType::WindowSpec(window) = window else {
            return Err(unsupported("row_number() over a named window"));
        };
        if window.window_name.is_some() {
            return Err(unsupported("row_number() over a named window"));
        }
        if window.window_frame.is_some() {
            return Err(unsupported("row_number() with a window frame"));
        }
        if window.partition_by.is_empty() {
            return Err(unsupported("row_number() without PARTITION BY"));
        }
        if window.order_by.is_empty() {
            return Err(unsupported("row_number() without ORDER BY"));
        }
        let (partition, order) = (&window.partition_by, &window.order_by);
        Ok(Some(RankItem { call, name: alias, partition, order }))
    }

    /// The rows per group that `term` keeps, or `None` if neither side is the ranking column.
    fn rank_cutoff(
        &self,
        term: &Expr,
        is_rank: impl Fn(&Expr) -> Result<bool>,
    ) -> Result<Option<u64>> {
        let term = unwrap_nested(term);
        let Expr::BinaryOp { left, op, right } = term else { return Ok(None) };
        let (left, right) = (unwrap_nested(left), unwrap_nested(right));
        let Some(OperatorKind::Comparison(op)) = binary_operator(op) else { return Ok(None) };
        let (op, bound) = if is_rank(left)? {
            (op, right)
        } else if is_rank(right)? {
            (op.flipped(), left)
        } else {
            return Ok(None);
        };
        let count = match (op, self.integer_literal(bound)?) {
            (ComparisonOp::Eq, Some(1)) => Some(1),
            (ComparisonOp::Lte, Some(n)) => Some(n),
            // SQL: row numbers start at one, so `rn < 0` keeps as few rows as `rn < 1`.
            (ComparisonOp::Lt, Some(n)) => Some(n.saturating_sub(1)),
            (
                ComparisonOp::Eq
                | ComparisonOp::Neq
                | ComparisonOp::Lt
                | ComparisonOp::Lte
                | ComparisonOp::Gt
                | ComparisonOp::Gte,
                _,
            ) => None,
        };
        let construct = "row_number() filter other than = 1, <= n or < n";
        count.map(Some).ok_or_else(|| self.unsupported(construct, term.span()))
    }

    fn integer_literal(&self, expr: &Expr) -> Result<Option<u64>> {
        let Expr::Value(value) = expr else { return Ok(None) };
        if self.parameter_use(expr)?.is_some() {
            return Ok(None);
        }
        let Literal::Int(count) = self.lower_literal(value)? else { return Ok(None) };
        Ok(u64::try_from(count).ok())
    }
}

/// The operands of a top-level conjunction, left to right.
fn conjuncts(predicate: &Expr) -> Vec<&Expr> {
    if let Expr::BinaryOp { left, op: BinaryOperator::And, right } = unwrap_nested(predicate) {
        let mut terms = conjuncts(left);
        terms.extend(conjuncts(right));
        return terms;
    }
    vec![predicate]
}

fn has_modifiers(call: &Function) -> bool {
    let Function {
        name: _,
        uses_odbc_syntax,
        parameters,
        args,
        within_group,
        filter,
        null_treatment,
        over: _,
    } = call;
    let plain = matches!(parameters, FunctionArguments::None)
        && matches!(args, FunctionArguments::List(list)
            if list.duplicate_treatment.is_none() && list.args.is_empty() && list.clauses.is_empty());
    !plain
        || *uses_odbc_syntax
        || !within_group.is_empty()
        || filter.is_some()
        || null_treatment.is_some()
}

#[cfg(test)]
mod tests {
    use sqlparser::ast::{Expr, Select, SetExpr};
    use sqlws_ir::Catalog;

    use super::super::parse::parse_query;
    use super::super::{Lowerer, Parameters};
    use super::conjuncts;
    use crate::temporal::SessionSettings;

    fn with_select<T>(sql: &str, check: impl FnOnce(&Lowerer<'_>, &Select) -> T) -> T {
        let query = parse_query(sql, crate::Dialect::default()).unwrap();
        let SetExpr::Select(select) = query.body.as_ref() else { panic!("expected a SELECT") };
        let (catalog, session) = (Catalog::default(), SessionSettings::default());
        check(&Lowerer::new(sql, &catalog, &session, &Parameters::default()), select)
    }

    #[test]
    fn only_a_plain_partitioned_and_ordered_row_number_is_a_ranking_column() {
        for (item, expected) in [
            ("row_number() OVER (PARTITION BY a, b ORDER BY c) AS rn", Ok(Some((2, 1)))),
            ("(ROW_NUMBER() OVER (PARTITION BY a ORDER BY c DESC, d)) AS rn", Ok(Some((1, 2)))),
            ("a AS rn", Ok(None)),
            ("rank() OVER (PARTITION BY a ORDER BY c) AS rn", Ok(None)),
            ("SUM(a) OVER (PARTITION BY a) AS rn", Ok(None)),
            ("\"ROW_NUMBER\"() OVER (PARTITION BY a ORDER BY c) AS rn", Ok(None)),
            ("pg_catalog.row_number() OVER (PARTITION BY a ORDER BY c) AS rn", Ok(None)),
            ("row_number() OVER (PARTITION BY a ORDER BY c)", Ok(None)),
            ("row_number(a) OVER (PARTITION BY a ORDER BY c) AS rn", Err("argument or modifier")),
            ("row_number() OVER w AS rn", Err("named window")),
            ("row_number() OVER (w ORDER BY c) AS rn", Err("named window")),
            ("row_number() OVER (ORDER BY c) AS rn", Err("without PARTITION BY")),
            ("row_number() OVER (PARTITION BY a) AS rn", Err("without ORDER BY")),
            (
                "row_number() OVER (PARTITION BY a ORDER BY c ROWS UNBOUNDED PRECEDING) AS rn",
                Err("window frame"),
            ),
        ] {
            let sql = format!("SELECT {item} FROM t");
            let found: super::Result<_> = with_select(&sql, |lowerer, select| {
                let found = lowerer.rank_item(&select.projection[0])?;
                Ok(found.map(|rank| (rank.partition.len(), rank.order.len())))
            });
            match expected {
                Ok(keys) => assert_eq!(found, Ok(keys), "{item}"),
                Err(construct) => {
                    let error = found.expect_err(item);
                    assert!(error.to_string().contains(construct), "{item}: {error}");
                    assert!(error.span().is_some(), "{item}");
                }
            }
        }
    }

    #[test]
    fn cutoffs_keep_the_first_rows_and_reject_every_other_rank_test() {
        let is_rank =
            |expr: &Expr| Ok(matches!(expr, Expr::Identifier(name) if name.value == "rn"));
        for (term, expected) in [
            ("rn = 1", Ok(Some(1))),
            ("(1) = (rn)", Ok(Some(1))),
            ("rn <= 3", Ok(Some(3))),
            ("3 >= rn", Ok(Some(3))),
            ("rn < 3", Ok(Some(2))),
            ("3 > rn", Ok(Some(2))),
            ("rn < 1", Ok(Some(0))),
            ("rn < 0", Ok(Some(0))),
            ("rn <= 0", Ok(Some(0))),
            ("a = 1", Ok(None)),
            ("rn = 1 OR a = 1", Ok(None)),
            ("NOT rn = 1", Ok(None)),
            ("rn = 2", Err(())),
            ("rn > 1", Err(())),
            ("1 <= rn", Err(())),
            ("rn <> 1", Err(())),
            ("rn <= 1.5", Err(())),
            ("rn <= -1", Err(())),
            ("rn <= a", Err(())),
            ("rn <= '1'", Err(())),
        ] {
            with_select(&format!("SELECT a FROM t WHERE {term}"), |lowerer, select| {
                let count = lowerer.rank_cutoff(select.selection.as_ref().unwrap(), is_rank);
                assert_eq!(
                    count.map_err(|error| assert!(error.span().is_some())),
                    expected,
                    "{term}"
                );
            });
        }
    }

    #[test]
    fn conjuncts_split_only_top_level_and() {
        with_select("SELECT a FROM t WHERE (a = 1 AND b = 2) AND (c = 3 OR d = 4)", |_, select| {
            let terms = conjuncts(select.selection.as_ref().unwrap());
            let terms: Vec<_> = terms.into_iter().map(ToString::to_string).collect();
            assert_eq!(terms, ["a = 1", "b = 2", "(c = 3 OR d = 4)"]);
        });
    }
}
