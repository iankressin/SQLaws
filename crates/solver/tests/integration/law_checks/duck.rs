use crate::support::prelude::*;

pub(crate) fn duckdb_judges(law: &LawName) -> bool {
    let judge = duckdb(law)
        .unwrap_or_else(|err| panic!("`{law}` must say whether DuckDB judges it: {err:?}"));
    match judge {
        DuckDb::Judges => true,
        DuckDb::CannotJudge => false,
    }
}

pub(crate) fn probe_row_counts(
    session: &mut DuckDbSession,
    catalog: &Catalog,
    claim: &Claim,
    datasets: &[Dataset],
) -> Vec<Vec<i128>> {
    let count = |(index, probe): (usize, &Probe)| {
        format!("(SELECT COUNT(*) FROM ({}) AS p{index}) AS p{index}", render_sql(&probe.rows))
    };
    let counts: Vec<String> = claim.probes.iter().enumerate().map(count).collect();
    let sql = format!("SELECT {}", counts.join(", "));
    let outputs = session.execute_batch(&sql, catalog, datasets).unwrap_or_else(|err| {
        panic!("DuckDB must run the probes of `{}`: {err:?}\n{sql}", claim.label.text)
    });
    assert_eq!(outputs.len(), datasets.len(), "one count row per dataset for {}", claim.label.text);
    outputs.iter().map(|output| counts_of(claim, output)).collect()
}

/// The rows that `World::with_counted` needs, for each dataset.
pub(super) fn counted_rows(
    session: &mut DuckDbSession,
    call: &Call,
    site: &Site<'_>,
    catalog: &Catalog,
    datasets: &[Dataset],
) -> Vec<Vec<TableInstance>> {
    let relations = counted(call, site)
        .unwrap_or_else(|err| panic!("{call:?} must name the rows that it counts: {err:?}"));
    let mut worlds = vec![Vec::new(); datasets.len()];
    for relation in relations {
        let (sql, hints) =
            (render_sql(relation.plan()), OutputTypeHints::from_schema(relation.columns()));
        let tables = session
            .execute_batch_with_hints(&sql, catalog, datasets, &hints)
            .unwrap_or_else(|err| panic!("DuckDB must run the rows of {call:?}: {err:?}\n{sql}"));
        assert_eq!(tables.len(), datasets.len(), "one table per dataset for {call:?}");
        worlds.iter_mut().zip(tables).for_each(|(world, table)| world.push(table));
    }
    worlds
}

fn counts_of(claim: &Claim, output: &TableInstance) -> Vec<i128> {
    let [row] = output.rows.as_slice() else {
        panic!("the counting SQL of `{}` must return one row: {output:?}", claim.label.text);
    };
    assert_eq!(row.cells.len(), claim.probes.len(), "one count per probe of {}", claim.label.text);
    let count = |cell: &CellValue| {
        let CellValue::Int(count) = cell else { panic!("COUNT(*) gave {cell:?}, not an integer") };
        *count
    };
    row.cells.iter().map(count).collect()
}
