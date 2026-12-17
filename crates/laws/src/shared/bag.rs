use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    AggOp, BinaryOp, ColumnName, ColumnRef, IrError, JoinKind, LimitId, Message, OrderedLimit,
    Piece, Probe, RelationName, RelationalExpression, ScalarExpression, TableInstance,
};

use crate::relation::Relation;
use crate::shared::keys::key_values;
use crate::shared::logic::{gt, int, is_true};
use crate::shared::options::by::{KeyCell, key_cell, same_columns};

#[must_use]
pub fn equal(left: &TableInstance, right: &TableInstance) -> bool {
    fn counts(table: &TableInstance) -> BTreeMap<Vec<KeyCell>, usize> {
        let mut counts = BTreeMap::new();
        for row in &table.rows {
            let key = row.cells.iter().map(key_cell).collect();
            *counts.entry(key).or_default() += 1;
        }
        counts
    }
    left.columns.len() == right.columns.len() && counts(left) == counts(right)
}

fn limits(
    plan: &RelationalExpression,
) -> impl Iterator<Item = (&RelationalExpression, &OrderedLimit)> {
    plan.nodes().into_iter().filter_map(|node| {
        if let RelationalExpression::Limit { input, limit } = node {
            Some((input.as_ref(), limit))
        } else {
            None
        }
    })
}

#[must_use]
pub fn needs_comparison(query: &Relation<'_>) -> bool {
    let mut choices = limits(query.plan());
    let Some((input, limit)) = choices.next() else { return false };
    if choices.next().is_some() {
        return true;
    }
    if limit.count == 0 {
        return false;
    }
    let RelationalExpression::Aggregate { group_by, .. } = input else { return true };
    // SQL: GROUP BY produces one row per key tuple, including tuples containing NULL.
    let ordered = |column| {
        limit.keys.iter().any(|key| matches!(&key.expr, ScalarExpression::Column(c) if c == column))
    };
    !group_by.iter().all(ordered)
}

/// # Errors
/// Returns an error if the two independent evaluations cannot be compared.
pub fn alternatives(query: &Relation<'_>) -> Result<Vec<Probe>, IrError> {
    if !needs_comparison(query) {
        return Ok(Vec::new());
    }
    differences(query, query, ["first result", "second result"])
}

pub(crate) fn differences(
    query: &Relation<'_>,
    reference: &Relation<'_>,
    [first_name, second_name]: [&str; 2],
) -> Result<Vec<Probe>, IrError> {
    let slots = Slots::new(query);
    let first = slots.counts(query.clone(), "first_bag")?;
    let second = slots.counts(independent(reference, query.plan())?, "second_bag")?;
    Ok(vec![
        slots.extra(first.clone(), second.clone(), [first_name, second_name])?,
        slots.extra(second, first, [second_name, first_name])?,
    ])
}

struct Slots {
    names: Vec<ColumnName>,
    columns: Vec<ColumnName>,
}

impl Slots {
    fn new(query: &Relation<'_>) -> Self {
        let names = query.column_names();
        let columns = (1..=names.len()).map(|i| ColumnName::new(format!("value_{i}"))).collect();
        Self { names, columns }
    }

    fn counts<'c>(&self, rows: Relation<'c>, alias: &str) -> Result<Relation<'c>, IrError> {
        let items = rows
            .columns()
            .columns
            .iter()
            .zip(&self.columns)
            .map(|(column, slot)| {
                let source =
                    ColumnRef { table: column.qualifier.clone(), column: column.name.clone() };
                (ScalarExpression::Column(source), slot.clone())
            })
            .collect();
        rows.project(items)?
            .group(&self.columns, vec![(AggOp::count_star(), ColumnName::new("copies"))])?
            .rename(&RelationName::new(alias))
    }

    fn extra<'c>(
        &self,
        left: Relation<'c>,
        right: Relation<'c>,
        [first, second]: [&str; 2],
    ) -> Result<Probe, IrError> {
        let on = same_columns(&left, &right, &self.columns)?;
        let count = ColumnName::new("copies");
        let lhs = left.col(&count)?;
        let rhs = ScalarExpression::binary(BinaryOp::Coalesce, right.col(&count)?, int(0));
        let mut items = self
            .columns
            .iter()
            .map(|slot| Ok((left.col(slot)?, slot.clone())))
            .collect::<Result<Vec<_>, IrError>>()?;
        let a = ColumnName::new("left_copies");
        let b = ColumnName::new("right_copies");
        items.extend([(lhs.clone(), a.clone()), (rhs.clone(), b.clone())]);
        let rows =
            left.join(JoinKind::Left, right, on)?.filter(is_true(gt(lhs, rhs)))?.project(items)?;
        let mut pieces =
            key_values("row (", self.names.iter().cloned().zip(self.columns.iter().cloned()));
        pieces.extend([
            Piece::Text(format!(") has {first} copies = ")),
            Piece::Count(a),
            Piece::Text(format!(", {second} copies = ")),
            Piece::Count(b),
        ]);
        Ok(Probe { rows: rows.into_plan(), says: Message(pieces) })
    }
}

fn limit_ids(plan: &RelationalExpression) -> BTreeSet<LimitId> {
    limits(plan).map(|(_, limit)| limit.id).collect()
}

fn independent<'c>(
    other: &Relation<'c>,
    first: &RelationalExpression,
) -> Result<Relation<'c>, IrError> {
    let used = limit_ids(first);
    let available = (0..).map(LimitId).filter(|id| !used.contains(id));
    // SQL: each distinct LIMIT gets an independent choice. Repeated reads of a
    // materialized CTE still share the same choice within one evaluation.
    let ids = limit_ids(other.plan()).into_iter().zip(available).collect();
    let plan = remap(other.plan().clone(), &ids);
    Relation::from_plan(other.catalog(), plan)
}

fn remap(mut plan: RelationalExpression, ids: &BTreeMap<LimitId, LimitId>) -> RelationalExpression {
    if let RelationalExpression::Limit { limit, .. } = &mut plan
        && let Some(id) = ids.get(&limit.id)
    {
        limit.id = *id;
    }
    plan.map_inputs(|child| remap(child, ids))
}

#[cfg(test)]
mod tests {
    use sqlws_ir::JoinKind;

    use super::{differences, equal};
    use crate::shared::logic::always;
    use crate::testing::{assert_probe_columns, schema_catalog, table_instance, table_relation};

    #[test]
    fn equality_counts_complete_rows_including_nulls() {
        let a = table_instance("k n", "NULL 1, NULL 1, a 2");
        let b = table_instance("id count", "a 2, NULL 1, NULL 1");
        let fewer = table_instance("k n", "a 2, NULL 1");
        let other = table_instance("k n", "NULL 1, a 2, a 2");
        assert!(equal(&a, &b));
        assert!(!equal(&a, &fewer));
        assert!(!equal(&a, &other));
    }

    #[test]
    fn comparison_slots_accept_both_qualified_ids_of_a_join() {
        let catalog = schema_catalog(&["a: id int", "b: id int"]);
        let left = table_relation(&catalog, "a");
        let right = table_relation(&catalog, "b");
        let rows = left.join(JoinKind::Inner, right, always()).unwrap();
        let probes = differences(&rows, &rows, ["first", "second"]).unwrap();
        assert_eq!(probes.len(), 2);
        assert_probe_columns(
            &catalog,
            &probes,
            &["value_1", "value_2", "left_copies", "right_copies"],
        );
    }
}
