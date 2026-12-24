mod aggregate;
mod average;
mod cast_errors;
mod limit;

use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    BinaryOp, ColumnRef, JoinKind, OutputSchema, ProjectionItem, RelationalExpression,
    ScalarExpression, SqlType, join_schema, project_schema, rename_schema, scan_qualifier,
    union_all_schema,
};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::scalar::{ScalarCx, eval_predicate, eval_scalar};
use crate::sym::{SymInputs, SymInt, SymRow, SymTable, SymVal, lookup_table, sum_ints};
use crate::z3_ops::{try_and, z3_or, z3_sum_ints};

pub(crate) use cast_errors::{encode_cast_errors, encode_condition_errors};

/// Maps output positions to the original GROUP BY positions. Two aliases of
/// the same column still account for only one component of the key.
#[derive(Default)]
struct GroupKey {
    width: usize,
    columns: BTreeMap<usize, usize>,
}

impl GroupKey {
    fn new(width: usize) -> Self {
        Self { width, columns: (0..width).map(|i| (i, i)).collect() }
    }

    fn projected(&self, input: &SymTable, items: &[ProjectionItem]) -> Result<Self> {
        if self.columns.is_empty() {
            return Ok(Self::default());
        }
        let mut columns = BTreeMap::new();
        for (position, item) in items.iter().enumerate() {
            if let ScalarExpression::Column(column) = &item.expr
                && let Some(&key) = self.columns.get(&input.resolve(column)?)
            {
                columns.insert(position, key);
            }
        }
        Ok(Self { width: self.width, columns })
    }

    fn covered_by(
        &self,
        on: &ScalarExpression,
        schema: &OutputSchema,
        left_width: usize,
    ) -> Result<bool> {
        if self.width == 0 || self.columns.len() < self.width {
            return Ok(false);
        }
        let right_position =
            |column: &ColumnRef| schema.position(column).map(|i| i.checked_sub(left_width));
        let key_position = |column: &ScalarExpression, value: &ScalarExpression| {
            let ScalarExpression::Column(column) = column else { return Ok(None) };
            let reads = value.columns().into_iter().map(right_position);
            let reads_left = reads.collect::<Result<Vec<_>, _>>()?.iter().all(Option::is_none);
            Ok::<_, SolverError>(right_position(column)?.filter(|_| reads_left))
        };
        let mut covered = BTreeSet::new();
        for conjunct in on.conjuncts() {
            let ScalarExpression::Binary { op: BinaryOp::Eq, left, right } = conjunct else {
                continue;
            };
            let positions = [key_position(left, right)?, key_position(right, left)?];
            let keys = positions.into_iter().flatten().filter_map(|i| self.columns.get(&i));
            covered.extend(keys.copied());
        }
        Ok(covered.len() == self.width)
    }
}

pub(crate) fn encode_rel(
    plan: &RelationalExpression,
    inputs: &SymInputs,
    cx: &ScalarCx<'_>,
) -> Result<SymTable> {
    encode_with_group_key(plan, inputs, cx).map(|(table, _)| table)
}

fn encode_with_group_key(
    plan: &RelationalExpression,
    inputs: &SymInputs,
    cx: &ScalarCx<'_>,
) -> Result<(SymTable, GroupKey)> {
    let encode_input = |input: &RelationalExpression| encode_rel(input, inputs, cx);
    let mut key = GroupKey::default();
    let table = match plan {
        RelationalExpression::Scan { table, alias } => {
            let SymTable { schema, rows } = lookup_table(inputs, table)?.clone();
            let schema = schema.requalified(scan_qualifier(table, alias.as_ref()));
            Ok(SymTable { schema, rows })
        }
        RelationalExpression::Filter { input, predicate } => {
            encode_filter(encode_input(input)?, predicate, cx)
        }
        RelationalExpression::Project { input, items } => {
            let (table, input_key) = encode_with_group_key(input, inputs, cx)?;
            key = input_key.projected(&table, items)?;
            encode_project(&table, items, cx)
        }
        RelationalExpression::Join { kind, left, right, on } => {
            let left_table = encode_input(left)?;
            let right_table = encode_with_group_key(right, inputs, cx)?;
            encode_join(*kind, left_table, &right_table, on, cx)
        }
        RelationalExpression::UnionAll { left, right } => {
            encode_union_all(encode_input(left)?, encode_input(right)?)
        }
        RelationalExpression::Aggregate { input, group_by, aggregates } => {
            key = GroupKey::new(group_by.len());
            aggregate::encode_aggregate(&encode_input(input)?, group_by, aggregates)
        }
        RelationalExpression::Distinct { input } => encode_distinct(&encode_input(input)?),
        RelationalExpression::Limit { input, limit } => {
            limit::encode_limit(encode_input(input)?, limit, cx)
        }
        RelationalExpression::Rename { input, alias } => {
            let (SymTable { schema, rows }, input_key) = encode_with_group_key(input, inputs, cx)?;
            key = input_key;
            Ok(SymTable { schema: rename_schema(schema, alias)?, rows })
        }
    }?;
    Ok((table, key))
}

fn encode_filter(
    table: SymTable,
    predicate: &ScalarExpression,
    cx: &ScalarCx<'_>,
) -> Result<SymTable> {
    let rows = table
        .rows
        .into_iter()
        .map(|row| {
            let pred = eval_predicate(predicate, &table.schema, &row.vals, cx)?;
            cx.times.require_in_range(&row.present);
            Ok(SymRow { present: Bool::and(&[&row.present, &pred]), vals: row.vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema: table.schema, rows })
}

fn encode_project(
    table: &SymTable,
    items: &[ProjectionItem],
    cx: &ScalarCx<'_>,
) -> Result<SymTable> {
    let rows = table
        .rows
        .iter()
        .map(|row| {
            let vals = items
                .iter()
                .map(|item| project_item(&item.expr, &table.schema, &row.vals, cx))
                .collect::<Result<Vec<_>>>()?;
            cx.times.require_in_range(&row.present);
            Ok(SymRow { present: row.present.clone(), vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema: project_schema(&table.schema, items)?, rows })
}

fn project_item(
    expr: &ScalarExpression,
    schema: &OutputSchema,
    vals: &[SymVal],
    cx: &ScalarCx<'_>,
) -> Result<SymVal> {
    // PostgreSQL: Bare untyped NULL in a projection defaults to nullable TEXT, matching IR validation.
    Ok(eval_scalar(expr, schema, vals, cx)?.unwrap_or_else(|| SymVal::null_of_type(SqlType::Text)))
}

fn encode_join(
    kind: JoinKind,
    left: SymTable,
    (right, right_key): &(SymTable, GroupKey),
    on: &ScalarExpression,
    cx: &ScalarCx<'_>,
) -> Result<SymTable> {
    let schema = join_schema(kind, left.schema.clone(), right.schema.clone(), on)?;
    let unique_match =
        kind == JoinKind::Left && right_key.covered_by(on, &schema, left.schema.columns.len())?;
    let (left_nulls, right_nulls) = match kind {
        JoinKind::Inner | JoinKind::Semi | JoinKind::Anti => (Vec::new(), Vec::new()),
        JoinKind::Left => (Vec::new(), null_row(&right.schema)),
        JoinKind::Full => (null_row(&left.schema), null_row(&right.schema)),
    };
    let combined = join_schema(JoinKind::Inner, left.schema, right.schema.clone(), on)?;
    let mut rows = Vec::new();
    let mut right_matches = vec![Vec::new(); right.rows.len()];
    for mut l_row in left.rows {
        let mut match_conds = Vec::with_capacity(right.rows.len());
        for r_row in &right.rows {
            let vals = [l_row.vals.as_slice(), &r_row.vals].concat();
            let cond = eval_predicate(on, &combined, &vals, cx)?;
            cx.times.require_in_range(&Bool::and(&[&l_row.present, &r_row.present]));
            let present = match kind {
                JoinKind::Inner => Bool::and(&[&l_row.present, &r_row.present, &cond]),
                JoinKind::Left | JoinKind::Full if !unique_match => {
                    let matched = Bool::and(&[&r_row.present, &cond]);
                    let present = Bool::and(&[&l_row.present, &matched]);
                    match_conds.push(matched);
                    present
                }
                JoinKind::Left | JoinKind::Full | JoinKind::Semi | JoinKind::Anti => {
                    match_conds.push(Bool::and(&[&r_row.present, &cond]));
                    continue;
                }
            };
            rows.push(SymRow { present, vals });
        }
        if kind == JoinKind::Full {
            for (matches, matched) in right_matches.iter_mut().zip(&match_conds) {
                matches.push(Bool::and(&[&l_row.present, matched]));
            }
        }
        match kind {
            JoinKind::Inner => {}
            JoinKind::Left if unique_match => {
                // SQL: At most one group can match the full key, so LEFT JOIN preserves each left row once.
                l_row.vals.extend(select_match(right, &match_conds, &right_nulls)?);
                rows.push(l_row);
            }
            JoinKind::Left | JoinKind::Full => {
                // SQL: LEFT JOIN emits one row with NULL-padded right columns when no right-hand row satisfies ON.
                let present = Bool::and(&[&l_row.present, &z3_or(&match_conds).not()]);
                rows.push(SymRow { present, vals: [l_row.vals.as_slice(), &right_nulls].concat() });
            }
            JoinKind::Semi | JoinKind::Anti => {
                let matched = z3_or(&match_conds);
                let keep = if kind == JoinKind::Semi { matched } else { matched.not() };
                let present = Bool::and(&[&l_row.present, &keep]);
                rows.push(SymRow { present, vals: l_row.vals.clone() });
            }
        }
    }
    if kind == JoinKind::Full {
        rows.extend(unmatched_right_rows(&right.rows, &right_matches, &left_nulls));
    }
    Ok(SymTable { schema, rows })
}

fn unmatched_right_rows(
    right: &[SymRow],
    matches: &[Vec<Bool>],
    left_nulls: &[SymVal],
) -> impl Iterator<Item = SymRow> {
    // SQL: FULL JOIN also emits one row with NULL-padded left columns when no left-hand row satisfies ON.
    right.iter().zip(matches).map(move |(row, matches)| SymRow {
        present: Bool::and(&[&row.present, &z3_or(matches).not()]),
        vals: [left_nulls, &row.vals].concat(),
    })
}

fn null_row(schema: &OutputSchema) -> Vec<SymVal> {
    schema.columns.iter().map(|col| SymVal::null_of_type(col.ty.sql)).collect()
}

fn select_match(right: &SymTable, matches: &[Bool], nulls: &[SymVal]) -> Result<Vec<SymVal>> {
    let select = |(index, null): (usize, &SymVal)| {
        let mut candidates = right.rows.iter().zip(matches);
        if let SymVal::Int(_) = null {
            // SQL: With at most one match, SUM of the matching integers is the selected value,
            // including NULL for no match or a NULL value.
            let mut terms = Vec::with_capacity(right.rows.len());
            for (row, take) in candidates {
                let value = row.val(index)?;
                terms.push((value, Bool::and(&[take, &value.is_null().not()])));
            }
            return sum_ints(terms.iter().map(|(value, flag)| (*value, flag))).map(SymVal::Int);
        }
        candidates
            .try_fold(null.clone(), |old, (row, take)| SymVal::ite(take, row.val(index)?, &old))
    };
    nulls.iter().enumerate().map(select).collect()
}

fn encode_union_all(left: SymTable, right: SymTable) -> Result<SymTable> {
    let schema = union_all_schema(&left.schema, &right.schema)?;
    // SQL: UNION ALL never merges rows, so each slot of either input keeps its own presence.
    let rows = left.rows.into_iter().chain(right.rows).collect();
    Ok(SymTable { schema, rows })
}

pub(crate) fn encode_distinct(input: &SymTable) -> Result<SymTable> {
    let rows = &input.rows;
    let out_rows = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            // SQL: DISTINCT compares tuples via IS NOT DISTINCT FROM so NULLs deduplicate together.
            let present = first_occurrence(rows.get(..idx).unwrap_or_default(), row, same_tuple)?;
            Ok(SymRow { present, vals: row.vals.clone() })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema: input.schema.clone(), rows: out_rows })
}

fn first_occurrence(
    earlier: &[SymRow],
    row: &SymRow,
    same: impl Fn(&SymRow, &SymRow) -> Result<Bool>,
) -> Result<Bool> {
    let unmatched = try_and(
        earlier.iter().map(|prior| Ok(Bool::and(&[&prior.present, &same(prior, row)?]).not())),
    )?;
    Ok(Bool::and(&[&row.present, &unmatched]))
}

fn same_tuple(left: &SymRow, right: &SymRow) -> Result<Bool> {
    if left.vals.len() != right.vals.len() {
        return Err(SolverError::invariant(format!(
            "distinct row width mismatch: {} vs {}",
            left.vals.len(),
            right.vals.len()
        )));
    }
    try_and(left.vals.iter().zip(&right.vals).map(|(l, r)| l.is_not_distinct_from(r)))
}

// SQL: GROUP BY treats NULL keys as equal via IS NOT DISTINCT FROM.
fn group_keys_match(left: &SymRow, right: &SymRow, group_indices: &[usize]) -> Result<Bool> {
    try_and(
        group_indices
            .iter()
            .map(|&col_idx| left.val(col_idx)?.is_not_distinct_from(right.val(col_idx)?)),
    )
}

fn count_true(conds: impl Iterator<Item = Result<Bool>>) -> Result<SymInt> {
    let (zero, one) = (Int::from_i64(0), Int::from_i64(1));
    let terms = conds.map(|cond| Ok(cond?.ite(&one, &zero))).collect::<Result<Vec<_>>>()?;
    Ok(SymInt::non_null(z3_sum_ints(&terms)))
}

#[cfg(test)]
mod tests;
