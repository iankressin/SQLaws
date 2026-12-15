use sqlws_ir::{NullPlacement, OrderKey, OrderedLimit, SortDirection};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::scalar::{eval_scalar, sort_less};
use crate::sym::{SymTable, SymVal};
use crate::text_domain::TextDomain;

use super::count_true;

struct Candidate {
    slot: usize,
    present: Bool,
    preferred: Bool,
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
            Ok(Bool::and(&[&other.present, &before]))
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
            let values = limit
                .keys
                .iter()
                .map(|key| {
                    eval_scalar(&key.expr, &table.schema, &table.scopes, &row.vals, domain)?
                        .ok_or_else(|| SolverError::invariant("untyped NULL sort key"))
                })
                .collect::<Result<_>>()?;
            let preferred = Bool::new_const(format!("limit_{}_slot_{slot}", limit.id.0));
            Ok(Candidate { slot, present: row.present.clone(), preferred, values })
        })
        .collect()
}

fn precedes(left: &Candidate, right: &Candidate, keys: &[OrderKey]) -> Result<Bool> {
    // Any subset of tied rows may fill the cutoff. Choose that subset first, then break ties by slot.
    let mut before = if left.slot < right.slot {
        Bool::or(&[&left.preferred, &right.preferred.not()])
    } else {
        Bool::and(&[&left.preferred, &right.preferred.not()])
    };
    for ((l, r), key) in left.values.iter().zip(&right.values).zip(keys).rev() {
        let cmp = match key.direction {
            SortDirection::Asc => sort_less(l, r)?,
            SortDirection::Desc => sort_less(r, l)?,
        };
        let null_first = match key.nulls {
            NullPlacement::First => l.is_null(),
            NullPlacement::Last => r.is_null(),
        };
        let has_null = Bool::or(&[l.is_null(), r.is_null()]);
        before = l.is_not_distinct_from(r)?.ite(&before, &has_null.ite(null_first, &cmp));
    }
    Ok(before)
}
