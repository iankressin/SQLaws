use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{Catalog, Claim, JoinKind, RelationalExpression, TableName, VerificationSpec};

pub(super) fn split_laws(
    plan: &RelationalExpression,
    spec: VerificationSpec,
) -> Vec<VerificationSpec> {
    if spec.laws.len() <= 1 || scope_tables(plan, &spec.laws) == scope_tables(plan, &[]) {
        return vec![spec];
    }
    spec.laws
        .into_iter()
        .map(|law| {
            let laws = vec![law];
            let (catalog, axioms) = inputs(plan, &laws, &spec.catalog, &spec.axioms);
            VerificationSpec { catalog, axioms, laws, max_bound: spec.max_bound }
        })
        .collect()
}

pub(super) fn inputs(
    plan: &RelationalExpression,
    laws: &[Claim],
    catalog: &Catalog,
    claims: &[Claim],
) -> (Catalog, Vec<Claim>) {
    let mut pending = scope_tables(plan, laws);

    let dependencies = axioms_by_table(claims);
    let mut tables = BTreeSet::new();
    let mut axioms = BTreeMap::new();
    while let Some(table) = pending.pop_first() {
        if !tables.insert(table) {
            continue;
        }
        let Some(dependent) = dependencies.get(table) else { continue };
        for &(index, claim) in dependent {
            if axioms.insert(index, claim).is_none() {
                pending.extend(claim_tables(claim));
            }
        }
    }

    let tables = tables
        .into_iter()
        .filter_map(|name| Some((name.clone(), catalog.tables.get(name)?.clone())))
        .collect();
    (Catalog { tables }, axioms.into_values().cloned().collect())
}

fn scope_tables<'a>(plan: &'a RelationalExpression, laws: &'a [Claim]) -> BTreeSet<&'a TableName> {
    plan.scanned_tables().into_iter().chain(laws.iter().flat_map(claim_tables)).collect()
}

fn axioms_by_table(axioms: &[Claim]) -> BTreeMap<&TableName, Vec<(usize, &Claim)>> {
    let mut by_table = BTreeMap::<_, Vec<_>>::new();
    for (index, claim) in axioms.iter().enumerate() {
        let mut inputs = BTreeSet::new();
        for probe in &claim.probes {
            match required_row_source(&probe.rows) {
                Some(table) => {
                    inputs.insert(table);
                }
                None => inputs.extend(probe.rows.scanned_tables()),
            }
        }
        for table in inputs {
            by_table.entry(table).or_default().push((index, claim));
        }
    }
    by_table
}

fn required_row_source(plan: &RelationalExpression) -> Option<&TableName> {
    match plan {
        RelationalExpression::Scan { table, .. } => Some(table),
        // SQL: A global aggregate emits a row even on empty input.
        RelationalExpression::Aggregate { group_by, .. } if group_by.is_empty() => None,
        // SQL: UNION ALL returns rows while either input has any, so neither input is required.
        // SQL: A FULL JOIN emits the rows of either side even if the other side is empty.
        RelationalExpression::UnionAll { .. }
        | RelationalExpression::Join { kind: JoinKind::Full, .. } => None,
        RelationalExpression::Aggregate { input, .. }
        | RelationalExpression::Filter { input, .. }
        | RelationalExpression::Project { input, .. }
        | RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Rename { input, .. }
        | RelationalExpression::Join {
            kind: JoinKind::Inner | JoinKind::Left | JoinKind::Semi | JoinKind::Anti,
            left: input,
            ..
        } => required_row_source(input),
    }
}

fn claim_tables(claim: &Claim) -> impl Iterator<Item = &TableName> {
    claim.all_probes().flat_map(|probe| probe.rows.scanned_tables())
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{JoinKind, Literal, RelationalExpression, ScalarExpression, TableName};

    use super::required_row_source;

    #[test]
    fn only_a_full_join_can_emit_rows_while_its_left_table_is_empty() {
        let scan =
            |name| RelationalExpression::Scan { table: TableName::public(name), alias: None };
        let join = |kind, left| RelationalExpression::Join {
            kind,
            left: Box::new(left),
            right: Box::new(scan("payments")),
            on: ScalarExpression::Literal(Literal::Bool(true)),
        };
        let orders = TableName::public("orders");
        for kind in [JoinKind::Inner, JoinKind::Left, JoinKind::Semi, JoinKind::Anti] {
            let plan = join(kind, scan("orders"));
            assert_eq!(required_row_source(&plan), Some(&orders), "{kind:?}");
        }
        let full = join(JoinKind::Full, scan("orders"));
        assert_eq!(required_row_source(&full), None);
        assert_eq!(required_row_source(&join(JoinKind::Inner, full)), None);
    }
}
