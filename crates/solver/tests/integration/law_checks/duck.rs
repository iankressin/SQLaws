use std::collections::BTreeMap;

use sqlws_laws::{DuckDb, duckdb};

use crate::fuzz::sql_render::render_sql;
use crate::oracle::DuckDbSession;
use crate::support::prelude::*;

pub(crate) fn duckdb_judges(law: &LawName) -> bool {
    let judge = duckdb(law)
        .unwrap_or_else(|err| panic!("`{law}` must say whether DuckDB judges it: {err:?}"));
    match judge {
        DuckDb::Judges => true,
        DuckDb::CannotJudge => false,
    }
}

pub(crate) fn counting_sql(claim: &Claim) -> String {
    let counts = claim
        .probes
        .iter()
        .enumerate()
        .map(|(index, probe)| {
            let rows = render_sql(&probe.rows);
            format!("(SELECT COUNT(*) FROM ({rows}) AS p{index}) AS p{index}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("SELECT {counts}")
}

pub(crate) fn probe_row_counts(
    session: &mut DuckDbSession,
    catalog: &Catalog,
    claim: &Claim,
    datasets: &[BTreeMap<TableName, TableInstance>],
) -> Vec<Vec<i128>> {
    let sql = counting_sql(claim);
    let outputs = session.execute_batch(&sql, catalog, datasets).unwrap_or_else(|err| {
        panic!("DuckDB must run the probes of `{}`: {err:?}\n{sql}", claim.label.text)
    });
    outputs.iter().map(|output| counts_of(claim, output)).collect()
}

fn counts_of(claim: &Claim, output: &TableInstance) -> Vec<i128> {
    let [row] = output.rows.as_slice() else {
        panic!("the counting SQL of `{}` must return one row: {output:?}", claim.label.text);
    };
    assert_eq!(
        row.cells.len(),
        claim.probes.len(),
        "one count per probe of `{}`",
        claim.label.text
    );
    row.cells.iter().map(count_of).collect()
}

fn count_of(cell: &CellValue) -> i128 {
    let CellValue::Int(count) = cell else {
        panic!("COUNT(*) must return an integer, got {cell:?}");
    };
    *count
}
