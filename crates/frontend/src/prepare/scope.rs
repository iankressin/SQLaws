use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{Catalog, Claim, JoinKind, RelationalExpression, TableName, VerificationSpec};

pub(super) fn split_laws(
    plan: &RelationalExpression,
    spec: VerificationSpec,
) -> Vec<VerificationSpec> {
    if spec.laws.len() <= 1 {
        return vec![spec];
    }
    let mut tables = BTreeSet::new();
    collect_tables(plan, &mut tables);
    let query_table_count = tables.len();
    for law in &spec.laws {
        collect_claim_tables(law, &mut tables);
    }
    if tables.len() == query_table_count {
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
    let mut pending = BTreeSet::new();
    collect_tables(plan, &mut pending);
    for law in laws {
        collect_claim_tables(law, &mut pending);
    }

    let dependencies = axioms_by_table(claims);
    let mut tables = BTreeSet::new();
    let mut axioms = BTreeMap::new();
    while let Some(table) = pending.pop_first() {
        if !tables.insert(table) {
            continue;
        }
        let Some(dependent) = dependencies.get(table) else {
            continue;
        };
        for &(index, claim) in dependent {
            if axioms.insert(index, claim).is_none() {
                collect_claim_tables(claim, &mut pending);
            }
        }
    }

    let tables = tables
        .into_iter()
        .filter_map(|name| catalog.tables.get_key_value(name))
        .map(|(name, table)| (name.clone(), table.clone()))
        .collect();
    (Catalog { tables }, axioms.into_values().cloned().collect())
}

fn axioms_by_table(axioms: &[Claim]) -> BTreeMap<&TableName, Vec<(usize, &Claim)>> {
    let mut by_table = BTreeMap::<_, Vec<_>>::new();
    for (index, claim) in axioms.iter().enumerate() {
        let mut inputs = BTreeSet::new();
        for probe in &claim.probes {
            if let Some(table) = required_row_source(&probe.rows) {
                inputs.insert(table);
            } else {
                collect_tables(&probe.rows, &mut inputs);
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
        // A global aggregate emits a row even on empty input.
        RelationalExpression::Aggregate { group_by, .. } if group_by.is_empty() => None,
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

fn collect_claim_tables<'a>(claim: &'a Claim, tables: &mut BTreeSet<&'a TableName>) {
    for probe in &claim.probes {
        collect_tables(&probe.rows, tables);
    }
}

fn collect_tables<'a>(plan: &'a RelationalExpression, tables: &mut BTreeSet<&'a TableName>) {
    match plan {
        RelationalExpression::Scan { table, .. } => {
            tables.insert(table);
        }
        RelationalExpression::Filter { input, .. }
        | RelationalExpression::Project { input, .. }
        | RelationalExpression::Aggregate { input, .. }
        | RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Rename { input, .. } => collect_tables(input, tables),
        RelationalExpression::Join { left, right, .. } => {
            collect_tables(left, tables);
            collect_tables(right, tables);
        }
    }
}
