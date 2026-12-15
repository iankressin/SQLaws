mod average;
mod extremum;
mod limit;

use std::collections::BTreeSet;

use sqlws_ir::{
    AggOp, AggregateExpression, ColumnRef, JoinKind, ProjectionItem, RelationalExpression,
    ScalarExpression, SortDirection, SqlType, TableQualifier,
};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::scalar::{eval_predicate, eval_scalar, infer_expr_type};
use crate::sym::{
    SymColMeta, SymInputs, SymInt, SymRow, SymTable, SymVal, lookup_table, sum_int_column,
    sum_numeric_column,
};
use crate::text_domain::TextDomain;
use crate::z3_ops::{try_and, z3_or, z3_sum_ints};

enum ResolvedAgg {
    CountStar,
    CountColumn(usize),
    CountDistinct(Vec<Bool>),
    SumInt(usize),
    SumNumeric(usize),
    Average(average::Average),
    Extremum(extremum::Extremum),
}

impl ResolvedAgg {
    const fn sql_type(&self) -> SqlType {
        match self {
            Self::CountStar | Self::CountColumn(_) | Self::CountDistinct(_) | Self::SumInt(_) => {
                SqlType::Int
            }
            Self::SumNumeric(_) | Self::Average(_) => SqlType::Numeric,
            Self::Extremum(extreme) => extreme.ty,
        }
    }
}

pub(crate) fn encode_rel(
    plan: &RelationalExpression,
    inputs: &SymInputs,
    text_domain: &TextDomain,
) -> Result<SymTable> {
    let encode_input = |input: &RelationalExpression| encode_rel(input, inputs, text_domain);
    match plan {
        RelationalExpression::Scan { table, alias } => {
            let qualifier = alias
                .as_ref()
                .map_or_else(|| table.qualifier(), |a| TableQualifier::unqualified(a.clone()));
            Ok(requalify(lookup_table(inputs, table)?.clone(), &qualifier))
        }
        RelationalExpression::Filter { input, predicate } => {
            encode_filter(encode_input(input)?, predicate, text_domain)
        }
        RelationalExpression::Project { input, items } => {
            encode_project(encode_input(input)?, items, text_domain)
        }
        RelationalExpression::Join { kind, left, right, on } => {
            let left_table = encode_input(left)?;
            let right_table = encode_input(right)?;
            encode_join(*kind, &left_table, &right_table, on, text_domain)
        }
        RelationalExpression::Aggregate { input, group_by, aggregates } => {
            encode_aggregate(&encode_input(input)?, group_by, aggregates)
        }
        RelationalExpression::Distinct { input } => encode_distinct(&encode_input(input)?),
        RelationalExpression::Limit { input, limit } => {
            limit::encode_limit(encode_input(input)?, limit, text_domain)
        }
        RelationalExpression::Rename { input, alias } => {
            Ok(requalify(encode_input(input)?, &TableQualifier::unqualified(alias.clone())))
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
            let pred =
                eval_predicate(predicate, &table.schema, &table.scopes, &row.vals, text_domain)?;
            Ok(SymRow { present: Bool::and(&[&row.present, &pred]), vals: row.vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema: table.schema, scopes: table.scopes, rows })
}

fn encode_project(
    table: SymTable,
    items: &[ProjectionItem],
    text_domain: &TextDomain,
) -> Result<SymTable> {
    let schema = items
        .iter()
        .map(|item| {
            let ty =
                infer_expr_type(&item.expr, &table.schema, &table.scopes)?.unwrap_or(SqlType::Text);
            let numeric_typmod = if let ScalarExpression::Column(column) = &item.expr {
                let index = table.resolve(column)?;
                table.schema.get(index).and_then(|meta| meta.numeric_typmod)
            } else {
                None
            };
            Ok(SymColMeta { qualifier: None, name: item.alias.clone(), ty, numeric_typmod })
        })
        .collect::<Result<Vec<_>>>()?;
    let rows = table
        .rows
        .into_iter()
        .map(|row| {
            let vals = items
                .iter()
                .map(|item| {
                    project_item(&item.expr, &table.schema, &table.scopes, &row.vals, text_domain)
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(SymRow { present: row.present, vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema, scopes: BTreeSet::new(), rows })
}

fn requalify(mut table: SymTable, qualifier: &TableQualifier) -> SymTable {
    for meta in &mut table.schema {
        meta.qualifier = Some(qualifier.clone());
    }
    table.scopes = BTreeSet::from([qualifier.clone()]);
    table
}

fn project_item(
    expr: &ScalarExpression,
    schema: &[SymColMeta],
    scopes: &BTreeSet<TableQualifier>,
    vals: &[SymVal],
    text_domain: &TextDomain,
) -> Result<SymVal> {
    // Bare untyped NULL in a projection defaults to nullable TEXT, matching IR validation.
    Ok(eval_scalar(expr, schema, scopes, vals, text_domain)?
        .unwrap_or_else(|| SymVal::null_of_type(SqlType::Text)))
}

fn encode_join(
    kind: JoinKind,
    left: &SymTable,
    right: &SymTable,
    on: &ScalarExpression,
    text_domain: &TextDomain,
) -> Result<SymTable> {
    let schema: Vec<SymColMeta> = [left.schema.as_slice(), &right.schema].concat();
    let mut scopes = left.visible_scopes();
    scopes.extend(right.visible_scopes());
    let right_nulls = match kind {
        JoinKind::Inner | JoinKind::Semi | JoinKind::Anti => Vec::new(),
        JoinKind::Left => right.schema.iter().map(|meta| SymVal::null_of_type(meta.ty)).collect(),
    };
    let mut rows = Vec::new();
    for l_row in &left.rows {
        let mut match_conds = Vec::with_capacity(right.rows.len());
        for r_row in &right.rows {
            let vals = [l_row.vals.as_slice(), &r_row.vals].concat();
            let cond = eval_predicate(on, &schema, &scopes, &vals, text_domain)?;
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
                // LEFT JOIN emits one row with NULL-padded right columns when no right-hand row satisfies ON.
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
    match kind {
        JoinKind::Inner | JoinKind::Left => Ok(SymTable { schema, scopes, rows }),
        JoinKind::Semi | JoinKind::Anti => {
            Ok(SymTable { schema: left.schema.clone(), scopes: left.visible_scopes(), rows })
        }
    }
}

pub(crate) fn encode_distinct(input: &SymTable) -> Result<SymTable> {
    let rows = &input.rows;
    let out_rows = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            // SQL DISTINCT compares tuples via IS NOT DISTINCT FROM so NULLs deduplicate together.
            let present = first_occurrence(rows.get(..idx).unwrap_or_default(), row, same_tuple)?;
            Ok(SymRow { present, vals: row.vals.clone() })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema: input.schema.clone(), scopes: input.scopes.clone(), rows: out_rows })
}

pub(crate) fn encode_aggregate(
    input: &SymTable,
    group_by: &[ColumnRef],
    aggregates: &[AggregateExpression],
) -> Result<SymTable> {
    let group_indices: Vec<usize> =
        group_by.iter().map(|col_ref| input.resolve(col_ref)).collect::<Result<_>>()?;
    let resolved_aggs = resolve_aggregates(input, &group_indices, aggregates)?;
    let schema = aggregate_schema(input, &group_indices, aggregates, &resolved_aggs)?;
    let scopes = input.visible_scopes();
    let rows = &input.rows;
    if group_indices.is_empty() {
        // SQL ungrouped aggregation always emits one row even when the input relation is empty.
        let members: Vec<Bool> = rows.iter().map(|row| row.present.clone()).collect();
        let vals = eval_aggregates(rows, &members, &resolved_aggs, 0)?;
        return Ok(SymTable {
            schema,
            scopes,
            rows: vec![SymRow { present: Bool::from_bool(true), vals }],
        });
    }
    let same_group = |a: &SymRow, b: &SymRow| group_keys_match(a, b, &group_indices);
    let out_rows = rows
        .iter()
        .enumerate()
        .map(|(idx, rep)| {
            let present = first_occurrence(rows.get(..idx).unwrap_or_default(), rep, same_group)?;
            let tail = rows.get(idx..).unwrap_or_default();
            let mut members = vec![rep.present.clone()];
            for later in tail.iter().skip(1) {
                members.push(Bool::and(&[&later.present, &same_group(later, rep)?]));
            }
            let mut vals: Vec<SymVal> =
                group_indices.iter().map(|&col| rep.val(col).cloned()).collect::<Result<_>>()?;
            vals.extend(eval_aggregates(tail, &members, &resolved_aggs, idx)?);
            Ok(SymRow { present, vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema, scopes, rows: out_rows })
}

fn resolve_aggregates(
    input: &SymTable,
    group_indices: &[usize],
    aggregates: &[AggregateExpression],
) -> Result<Vec<ResolvedAgg>> {
    aggregates
        .iter()
        .map(|agg| match &agg.op {
            AggOp::CountStar => Ok(ResolvedAgg::CountStar),
            AggOp::CountColumn(col_ref) => Ok(ResolvedAgg::CountColumn(input.resolve(col_ref)?)),
            AggOp::CountDistinct(col_ref) => {
                let col = input.resolve(col_ref)?;
                distinct_values(&input.rows, group_indices, col).map(ResolvedAgg::CountDistinct)
            }
            AggOp::Sum(col_ref) => resolve_sum(input, input.resolve(col_ref)?),
            AggOp::Avg(col_ref) => {
                average::Average::resolve(input, input.resolve(col_ref)?, group_indices)
                    .map(ResolvedAgg::Average)
            }
            AggOp::Min(col_ref) => extremum::Extremum::resolve(input, col_ref, SortDirection::Asc)
                .map(ResolvedAgg::Extremum),
            AggOp::Max(col_ref) => extremum::Extremum::resolve(input, col_ref, SortDirection::Desc)
                .map(ResolvedAgg::Extremum),
        })
        .collect()
}

fn distinct_values(rows: &[SymRow], group_indices: &[usize], col: usize) -> Result<Vec<Bool>> {
    // Each non-NULL value contributes once per group, independently of other aggregates.
    let mut keys = group_indices.to_vec();
    keys.push(col);
    rows.iter()
        .enumerate()
        .map(|(idx, row)| {
            let prior = rows.get(..idx).unwrap_or_default();
            let first = first_occurrence(prior, row, |a, b| group_keys_match(a, b, &keys))?;
            Ok(Bool::and(&[&first, &row.val(col)?.is_null().not()]))
        })
        .collect()
}

fn resolve_sum(input: &SymTable, col_idx: usize) -> Result<ResolvedAgg> {
    let meta = input.schema.get(col_idx).ok_or_else(|| {
        SolverError::invariant(format!("sum column index {col_idx} out of bounds"))
    })?;
    match meta.ty {
        SqlType::Int => Ok(ResolvedAgg::SumInt(col_idx)),
        SqlType::Numeric => Ok(ResolvedAgg::SumNumeric(col_idx)),
        ty @ (SqlType::Bool
        | SqlType::Text
        | SqlType::Date
        | SqlType::Timestamp
        | SqlType::TimestampTz
        | SqlType::Opaque) => {
            Err(SolverError::invariant(format!("SUM over non-summable {ty} column")))
        }
    }
}

fn aggregate_schema(
    input: &SymTable,
    group_indices: &[usize],
    aggregates: &[AggregateExpression],
    resolved_aggs: &[ResolvedAgg],
) -> Result<Vec<SymColMeta>> {
    let mut schema: Vec<SymColMeta> = group_indices
        .iter()
        .map(|&idx| {
            input.schema.get(idx).cloned().ok_or_else(|| {
                SolverError::invariant(format!("group column index {idx} out of bounds"))
            })
        })
        .collect::<Result<_>>()?;
    schema.extend(aggregates.iter().zip(resolved_aggs).map(|(agg, resolved)| SymColMeta {
        qualifier: None,
        name: agg.alias.clone(),
        ty: resolved.sql_type(),
        numeric_typmod: if let ResolvedAgg::Extremum(extreme) = resolved {
            extreme.numeric_typmod
        } else {
            None
        },
    }));
    Ok(schema)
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

// SQL GROUP BY treats NULL keys as equal via IS NOT DISTINCT FROM.
fn group_keys_match(left: &SymRow, right: &SymRow, group_indices: &[usize]) -> Result<Bool> {
    try_and(
        group_indices
            .iter()
            .map(|&col_idx| left.val(col_idx)?.is_not_distinct_from(right.val(col_idx)?)),
    )
}

fn eval_aggregates(
    rows: &[SymRow],
    members: &[Bool],
    aggregates: &[ResolvedAgg],
    start: usize,
) -> Result<Vec<SymVal>> {
    aggregates
        .iter()
        .map(|agg| {
            Ok(match *agg {
                ResolvedAgg::CountStar => SymVal::Int(count_true(members.iter().cloned().map(Ok))?),
                ResolvedAgg::CountColumn(col_idx) => {
                    SymVal::Int(count_column(rows, members, col_idx)?)
                }
                ResolvedAgg::CountDistinct(ref firsts) => {
                    let group = firsts
                        .get(start..)
                        .ok_or_else(|| SolverError::invariant("invalid distinct count range"))?;
                    SymVal::Int(count_true(
                        group
                            .iter()
                            .zip(members)
                            .map(|(first, member)| Ok(Bool::and(&[first, member]))),
                    )?)
                }
                ResolvedAgg::SumInt(col_idx) => {
                    SymVal::Int(sum_int_column(rows.iter().zip(members), col_idx)?)
                }
                ResolvedAgg::SumNumeric(col_idx) => {
                    SymVal::Numeric(sum_numeric_column(rows.iter().zip(members), col_idx)?)
                }
                ResolvedAgg::Average(mean) => SymVal::Numeric(mean.evaluate(rows, members)?),
                ResolvedAgg::Extremum(extreme) => extreme.evaluate(rows, members)?,
            })
        })
        .collect()
}

fn count_column(rows: &[SymRow], members: &[Bool], index: usize) -> Result<SymInt> {
    count_true(
        rows.iter()
            .zip(members)
            .map(|(row, member)| Ok(Bool::and(&[member, &row.val(index)?.is_null().not()]))),
    )
}

fn count_true(conds: impl Iterator<Item = Result<Bool>>) -> Result<SymInt> {
    let (zero, one) = (Int::from_i64(0), Int::from_i64(1));
    let terms = conds.map(|cond| Ok(cond?.ite(&one, &zero))).collect::<Result<Vec<_>>>()?;
    Ok(SymInt::non_null(z3_sum_ints(&terms)))
}

#[cfg(test)]
mod tests;
