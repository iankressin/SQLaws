use sqlws_ir::{NullPlacement, OrderKey, OrderedLimit, ScalarExpression};
use z3::ast::{Bool, Int};

use crate::error::Result;
use crate::scalar::sorts_before;
use crate::sym::{SymTable, SymVal};
use crate::text_domain::TextDomain;
use crate::z3_ops::try_and;

use super::{count_true, project_item};

struct Candidate {
    slot: usize,
    present: Bool,
    preferred: Bool,
    partition: Vec<SymVal>,
    values: Vec<SymVal>,
}

pub(super) fn encode_limit(
    mut table: SymTable,
    limit: &OrderedLimit,
    domain: &TextDomain,
) -> Result<SymTable> {
    if usize::try_from(limit.count).is_ok_and(|n| n >= table.rows.len()) {
        return Ok(table);
    }
    if limit.count == 0 {
        table.rows.clear();
        return Ok(table);
    }
    let candidates = candidates(&table, limit, domain)?;
    let count = Int::from_u64(limit.count);
    for (row, current) in table.rows.iter_mut().zip(&candidates) {
        let earlier = candidates.iter().filter(|other| other.slot != current.slot).map(|other| {
            let before = precedes(other, current, &limit.keys)?;
            if limit.partition.is_empty() {
                return Ok(Bool::and(&[&other.present, &before]));
            }
            Ok(Bool::and(&[&other.present, &same_partition(other, current)?, &before]))
        });
        let rank = count_true(earlier)?.val;
        row.present = Bool::and(&[&current.present, &rank.lt(&count)]);
    }
    Ok(table)
}

fn candidates(
    table: &SymTable,
    limit: &OrderedLimit,
    domain: &TextDomain,
) -> Result<Vec<Candidate>> {
    table
        .rows
        .iter()
        .enumerate()
        .map(|(slot, row)| {
            let value =
                |expr: &ScalarExpression| project_item(expr, &table.schema, &row.vals, domain);
            let partition = limit.partition.iter().map(value).collect::<Result<_>>()?;
            let values = limit.keys.iter().map(|key| value(&key.expr)).collect::<Result<_>>()?;
            let preferred = Bool::new_const(format!("limit_{}_slot_{slot}", limit.id.0));
            Ok(Candidate { slot, present: row.present.clone(), preferred, partition, values })
        })
        .collect()
}

// SQL: Two NULLs in a DISTINCT ON or PARTITION BY key belong to the same group.
fn same_partition(left: &Candidate, right: &Candidate) -> Result<Bool> {
    let keys = left.partition.iter().zip(&right.partition);
    try_and(keys.map(|(l, r)| l.is_not_distinct_from(r)))
}

fn precedes(left: &Candidate, right: &Candidate, keys: &[OrderKey]) -> Result<Bool> {
    // SQL: ORDER BY ... LIMIT leaves tied rows at the cutoff unconstrained; any tied subset may win.
    let mut before = if left.slot < right.slot {
        Bool::or(&[&left.preferred, &right.preferred.not()])
    } else {
        Bool::and(&[&left.preferred, &right.preferred.not()])
    };
    for ((l, r), key) in left.values.iter().zip(&right.values).zip(keys).rev() {
        let cmp = sorts_before(key.direction, l, r)?;
        let null_first = match key.nulls {
            NullPlacement::First => l.is_null(),
            NullPlacement::Last => r.is_null(),
        };
        let has_null = Bool::or(&[l.is_null(), r.is_null()]);
        before = l.is_not_distinct_from(r)?.ite(&before, &has_null.ite(null_first, &cmp));
    }
    Ok(before)
}
