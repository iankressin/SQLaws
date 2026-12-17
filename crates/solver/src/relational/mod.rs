mod aggregate;
mod average;
mod limit;

use sqlws_ir::{
    JoinKind, OutputSchema, ProjectionItem, RelationalExpression, ScalarExpression, SqlType,
    join_schema, project_schema, rename_schema, scan_qualifier,
};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::scalar::{eval_predicate, eval_scalar};
use crate::sym::{SymInputs, SymInt, SymRow, SymTable, SymVal, lookup_table};
use crate::text_domain::TextDomain;
use crate::z3_ops::{try_and, z3_or, z3_sum_ints};

pub(crate) fn encode_rel(
    plan: &RelationalExpression,
    inputs: &SymInputs,
    text_domain: &TextDomain,
) -> Result<SymTable> {
    let encode_input = |input: &RelationalExpression| encode_rel(input, inputs, text_domain);
    match plan {
        RelationalExpression::Scan { table, alias } => {
            let SymTable { schema, rows } = lookup_table(inputs, table)?.clone();
            let schema = schema.requalified(scan_qualifier(table, alias.as_ref()));
            Ok(SymTable { schema, rows })
        }
        RelationalExpression::Filter { input, predicate } => {
            encode_filter(encode_input(input)?, predicate, text_domain)
        }
        RelationalExpression::Project { input, items } => {
            encode_project(&encode_input(input)?, items, text_domain)
        }
        RelationalExpression::Join { kind, left, right, on } => {
            let left_table = encode_input(left)?;
            let right_table = encode_input(right)?;
            encode_join(*kind, left_table, &right_table, on, text_domain)
        }
        RelationalExpression::Aggregate { input, group_by, aggregates } => {
            aggregate::encode_aggregate(&encode_input(input)?, group_by, aggregates)
        }
        RelationalExpression::Distinct { input } => encode_distinct(&encode_input(input)?),
        RelationalExpression::Limit { input, limit } => {
            limit::encode_limit(encode_input(input)?, limit, text_domain)
        }
        RelationalExpression::Rename { input, alias } => {
            let SymTable { schema, rows } = encode_input(input)?;
            Ok(SymTable { schema: rename_schema(schema, alias)?, rows })
        }
    }
}

fn encode_filter(
    table: SymTable,
    predicate: &ScalarExpression,
    text_domain: &TextDomain,
) -> Result<SymTable> {
    let rows = table
        .rows
        .into_iter()
        .map(|row| {
            let pred = eval_predicate(predicate, &table.schema, &row.vals, text_domain)?;
            Ok(SymRow { present: Bool::and(&[&row.present, &pred]), vals: row.vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema: table.schema, rows })
}

fn encode_project(
    table: &SymTable,
    items: &[ProjectionItem],
    text_domain: &TextDomain,
) -> Result<SymTable> {
    let rows = table
        .rows
        .iter()
        .map(|row| {
            let vals = items
                .iter()
                .map(|item| project_item(&item.expr, &table.schema, &row.vals, text_domain))
                .collect::<Result<Vec<_>>>()?;
            Ok(SymRow { present: row.present.clone(), vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema: project_schema(&table.schema, items)?, rows })
}

fn project_item(
    expr: &ScalarExpression,
    schema: &OutputSchema,
    vals: &[SymVal],
    text_domain: &TextDomain,
) -> Result<SymVal> {
    // PostgreSQL: Bare untyped NULL in a projection defaults to nullable TEXT, matching IR validation.
    Ok(eval_scalar(expr, schema, vals, text_domain)?
        .unwrap_or_else(|| SymVal::null_of_type(SqlType::Text)))
}

fn encode_join(
    kind: JoinKind,
    left: SymTable,
    right: &SymTable,
    on: &ScalarExpression,
    text_domain: &TextDomain,
) -> Result<SymTable> {
    let schema = join_schema(kind, left.schema.clone(), right.schema.clone(), on)?;
    let combined = join_schema(JoinKind::Inner, left.schema, right.schema.clone(), on)?;
    let right_nulls = match kind {
        JoinKind::Inner | JoinKind::Semi | JoinKind::Anti => Vec::new(),
        JoinKind::Left => {
            right.schema.columns.iter().map(|col| SymVal::null_of_type(col.ty.sql)).collect()
        }
    };
    let mut rows = Vec::new();
    for l_row in &left.rows {
        let mut match_conds = Vec::with_capacity(right.rows.len());
        for r_row in &right.rows {
            let vals = [l_row.vals.as_slice(), &r_row.vals].concat();
            let cond = eval_predicate(on, &combined, &vals, text_domain)?;
            let present = match kind {
                JoinKind::Inner => Bool::and(&[&l_row.present, &r_row.present, &cond]),
                JoinKind::Left => {
                    let matched = Bool::and(&[&r_row.present, &cond]);
                    let present = Bool::and(&[&l_row.present, &matched]);
                    match_conds.push(matched);
                    present
                }
                JoinKind::Semi | JoinKind::Anti => {
                    match_conds.push(Bool::and(&[&r_row.present, &cond]));
                    continue;
                }
            };
            rows.push(SymRow { present, vals });
        }
        match kind {
            JoinKind::Inner => {}
            JoinKind::Left => {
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
