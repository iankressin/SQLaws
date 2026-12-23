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
    // SQL: Rows that share a cutoff agree on its partition keys, so only other keys can tie.
    let fixed = |column| {
        let keys = limit.keys.iter().map(|key| &key.expr);
        limit
            .partition
            .iter()
            .chain(keys)
            .any(|expr| matches!(expr, ScalarExpression::Column(c) if c == column))
    };
    !group_by.iter().all(fixed)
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
    use sqlws_ir::{
        Catalog, ColumnName, ColumnRef, JoinKind, LimitId, NullPlacement, OrderKey, OrderedLimit,
        RelationalExpression, SortDirection,
    };

    use super::{differences, equal, independent, limit_ids, needs_comparison};
    use crate::relation::Relation;
    use crate::shared::logic::always;
    use crate::testing::{
        assert_probe_columns, column, schema_catalog, table_instance, table_relation,
    };

    fn first_rows<'c>(
        catalog: &'c Catalog,
        input: RelationalExpression,
        id: usize,
        (partition, keys, count): (&[&str], &[&str], u64),
    ) -> Relation<'c> {
        let key = |name: &&str| OrderKey {
            expr: column(name),
            direction: SortDirection::Asc,
            nulls: NullPlacement::Last,
        };
        let partition = partition.iter().map(|name| column(name)).collect();
        let keys = keys.iter().map(key).collect();
        let limit = OrderedLimit { id: LimitId(id), partition, count, keys };
        let plan = RelationalExpression::Limit { input: Box::new(input), limit };
        Relation::from_plan(catalog, plan).unwrap()
    }

    #[test]
    fn a_cutoff_over_groups_needs_no_comparison_once_its_keys_cover_the_grouping() {
        let catalog = schema_catalog(&["t: a int, b int"]);
        let groups = RelationalExpression::Aggregate {
            input: Box::new(table_relation(&catalog, "t").into_plan()),
            group_by: ["a", "b"].map(|name| ColumnRef::unqualified(ColumnName::new(name))).into(),
            aggregates: Vec::new(),
        };
        let cases: [(&[&str], &[&str], u64, bool); 7] = [
            (&["a"], &["b"], 1, false),
            (&["a", "b"], &[], 1, false),
            (&["a"], &[], 1, true),
            (&["a"], &["a"], 1, true),
            (&["a"], &[], 0, false),
            (&[], &["a", "b"], 1, false),
            (&[], &["a"], 1, true),
        ];
        for (partition, keys, count, expected) in cases {
            let query = first_rows(&catalog, groups.clone(), 0, (partition, keys, count));
            assert_eq!(needs_comparison(&query), expected, "{}", query.plan());
        }
    }

    #[test]
    fn an_independent_copy_shares_no_choice_with_either_partitioned_cutoff() {
        let catalog = schema_catalog(&["t: a int, b int"]);
        let rows = table_relation(&catalog, "t").into_plan();
        let inner = first_rows(&catalog, rows, 3, (&["a"], &["b"], 2)).into_plan();
        let query = first_rows(&catalog, inner, 7, (&["b"], &[], 1));
        let copy = independent(&query, query.plan()).unwrap();
        let (first, second) = (limit_ids(query.plan()), limit_ids(copy.plan()));
        assert_eq!((first.len(), second.len()), (2, 2));
        assert!(first.is_disjoint(&second), "{first:?} and {second:?}");
    }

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
