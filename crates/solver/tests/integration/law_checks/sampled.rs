use std::collections::{BTreeMap, BTreeSet};

use sqlws_laws::{
    Example, Form, Relation, Site, World, as_axiom, bind, examples, forms, holds, names,
};

use super::duck::{duckdb_judges, probe_row_counts};
use super::examples::query_example;
use crate::fuzz::sample::sample_valid_datasets;
use crate::fuzz::sql_render::render_sql;
use crate::oracle::{DuckDbSession, OutputTypeHints};
use crate::support::host::CatalogHost;
use crate::support::prelude::*;

const SAMPLES_PER_SITE: usize = 500;
const SAMPLE_BOUND: usize = 3;
const SHARDS: usize = 24;

#[derive(Debug, Clone, Eq, PartialEq)]
struct SampledSite {
    form: Form,
    catalog: Catalog,
    subject: TableName,
    query: Option<RelationalExpression>,
    call: Call,
}

impl SampledSite {
    fn subject(&self) -> Relation<'_> {
        let subject = match &self.query {
            Some(plan) => Relation::from_plan(&self.catalog, plan.clone()),
            None => Relation::from_table(&self.catalog, &self.subject),
        };
        subject.unwrap_or_else(|err| panic!("subject of {self:?} must resolve: {err:?}"))
    }
}

fn site_form(law: &LawName) -> Form {
    let forms = forms(law).unwrap_or_else(|err| panic!("forms({law}) failed: {err:?}"));
    if forms.has(Form::Law) { Form::Law } else { Form::Axiom }
}

fn sites_of(law: &LawName, form: Form) -> Vec<SampledSite> {
    let examples = examples(law).unwrap_or_else(|err| panic!("examples({law}) failed: {err:?}"));
    let mut sites: Vec<SampledSite> = Vec::new();
    for site in examples.into_iter().filter_map(|example| site_of(law, form, example)) {
        if !sites.contains(&site) {
            sites.push(site);
        }
    }
    sites
}

fn site_of(law: &LawName, form: Form, example: Example) -> Option<SampledSite> {
    let call = match (form, &example.query) {
        (Form::Law, _) => example.call.clone(),
        (Form::Axiom, Some(_)) => return None,
        (Form::Axiom, None) => as_axiom(&example.call, &example.subject).unwrap_or_else(|err| {
            panic!("as_axiom failed for example `{}` of {law}: {err:?}", example.name)
        }),
    };
    let catalog = example.catalog();
    Some(SampledSite { form, catalog, subject: example.subject, query: example.query, call })
}

fn sample_datasets(catalog: &Catalog, seed: u64) -> Vec<BTreeMap<TableName, TableInstance>> {
    let sample_spec = spec(catalog.clone(), Vec::new(), Vec::new(), SAMPLE_BOUND);
    sample_valid_datasets(&sample_spec, SAMPLE_BOUND, seed, SAMPLES_PER_SITE, |_| true)
}

fn subject_rows_of(
    session: &mut DuckDbSession,
    site: &SampledSite,
    subject: &Relation<'_>,
    datasets: &[BTreeMap<TableName, TableInstance>],
) -> Vec<TableInstance> {
    let Some(plan) = &site.query else {
        return datasets.iter().map(|dataset| table_of(dataset, &site.subject)).collect();
    };
    let sql = render_sql(plan);
    let hints = OutputTypeHints::from_schema(subject.columns());
    session
        .execute_batch_with_hints(&sql, &site.catalog, datasets, &hints)
        .unwrap_or_else(|err| panic!("DuckDB must run the query of {site:?}: {err:?}\n{sql}"))
}

fn table_of(dataset: &BTreeMap<TableName, TableInstance>, table: &TableName) -> TableInstance {
    dataset
        .get(table)
        .cloned()
        .unwrap_or_else(|| panic!("a dataset lacks the subject `{table}`: {dataset:#?}"))
}

fn check_site(session: &mut DuckDbSession, site: &SampledSite, seed: u64) -> BTreeSet<bool> {
    let (catalog, form) = (&site.catalog, site.form);
    let host = CatalogHost { catalog };
    let subject = site.subject();
    let law_site = Site { subject: &subject, host: &host, form };
    let claims = bind(&site.call, &law_site)
        .unwrap_or_else(|err| panic!("bind failed for {site:?} in {form} form: {err:?}"));
    let [claim] = claims.as_slice() else {
        panic!("{site:?} must bind to one claim, got {claims:#?}");
    };
    let datasets = sample_datasets(catalog, seed);
    let counts = probe_row_counts(session, catalog, claim, &datasets);
    assert_eq!(counts.len(), datasets.len(), "one count row per dataset for {site:?}");
    let subject_rows = subject_rows_of(session, site, &subject, &datasets);
    assert_eq!(subject_rows.len(), datasets.len(), "one subject per dataset for {site:?}");
    let mut verdicts = BTreeSet::new();
    let samples = datasets.iter().zip(&counts).zip(&subject_rows);
    for (index, ((dataset, probe_counts), subject_rows)) in samples.enumerate() {
        let duckdb_holds = probe_counts.iter().all(|count| *count == 0);
        let verdict = holds(&site.call, &law_site, &World::new(subject_rows, dataset));
        assert_eq!(
            verdict,
            Ok(duckdb_holds),
            "holds disagrees with DuckDB on dataset #{index} (seed {seed}):\ncall: {:?}\nform: {form}\nsubject: {}\nsubject rows: {subject_rows:?}\nprobe counts: {probe_counts:?}\ndataset: {dataset:#?}",
            site.call,
            site.subject,
        );
        verdicts.insert(duckdb_holds);
    }
    verdicts
}

fn seeded_sites(law: &LawName) -> Vec<(u64, SampledSite)> {
    let sites = sites_of(law, site_form(law));
    assert!(!sites.is_empty(), "{law} has no example site");
    (0_u64..).zip(sites).collect()
}

fn check_shard(shard: usize) {
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let sites: Vec<(u64, SampledSite)> =
        names().iter().filter(|law| duckdb_judges(law)).flat_map(seeded_sites).collect();
    for (seed, site) in sites.iter().skip(shard).step_by(SHARDS) {
        check_site(&mut session, site, *seed);
    }
}

fn holds_verdicts(seed: u64, site: &SampledSite) -> BTreeSet<bool> {
    let host = CatalogHost { catalog: &site.catalog };
    let subject = site.subject();
    let law_site = Site { subject: &subject, host: &host, form: site.form };
    let verdict = |dataset: BTreeMap<TableName, TableInstance>| {
        let rows = table_of(&dataset, &site.subject);
        holds(&site.call, &law_site, &World::new(&rows, &dataset)).unwrap_or_else(|err| {
            panic!("holds failed for {site:?}: {err:?}\ndataset: {dataset:#?}")
        })
    };
    sample_datasets(&site.catalog, seed).into_iter().map(verdict).collect()
}

#[test]
fn every_law_both_holds_and_fails_among_its_table_site_samples() {
    for law in names().into_iter().filter(duckdb_judges) {
        let table_sites = seeded_sites(&law).into_iter().filter(|(_, site)| site.query.is_none());
        let verdicts: BTreeSet<bool> =
            table_sites.flat_map(|(seed, site)| holds_verdicts(seed, &site)).collect();
        assert_eq!(
            verdicts,
            BTreeSet::from([false, true]),
            "{law} must both hold and fail among the samples of its table sites",
        );
    }
}

macro_rules! shard_tests {
    ($($shard:literal => $name:ident,)*) => {
        $(#[test] fn $name() { check_shard($shard); })*
    };
}

shard_tests! {
    0 => holds_agrees_with_duckdb_shard_0, 1 => holds_agrees_with_duckdb_shard_1,
    2 => holds_agrees_with_duckdb_shard_2, 3 => holds_agrees_with_duckdb_shard_3,
    4 => holds_agrees_with_duckdb_shard_4, 5 => holds_agrees_with_duckdb_shard_5,
    6 => holds_agrees_with_duckdb_shard_6, 7 => holds_agrees_with_duckdb_shard_7,
    8 => holds_agrees_with_duckdb_shard_8, 9 => holds_agrees_with_duckdb_shard_9,
    10 => holds_agrees_with_duckdb_shard_10, 11 => holds_agrees_with_duckdb_shard_11,
    12 => holds_agrees_with_duckdb_shard_12, 13 => holds_agrees_with_duckdb_shard_13,
    14 => holds_agrees_with_duckdb_shard_14, 15 => holds_agrees_with_duckdb_shard_15,
    16 => holds_agrees_with_duckdb_shard_16, 17 => holds_agrees_with_duckdb_shard_17,
    18 => holds_agrees_with_duckdb_shard_18, 19 => holds_agrees_with_duckdb_shard_19,
    20 => holds_agrees_with_duckdb_shard_20, 21 => holds_agrees_with_duckdb_shard_21,
    22 => holds_agrees_with_duckdb_shard_22, 23 => holds_agrees_with_duckdb_shard_23,
}

#[test]
fn a_query_site_reads_its_subject_rows_from_duckdb() {
    let example = query_example(Vec::new(), eq(ucol("b"), int_lit(1)), Vec::new(), true);
    let law = example.call.law().clone();
    assert_eq!(site_of(&law, Form::Axiom, example.clone()), None);
    let site = site_of(&law, Form::Law, example).expect("a query example gives a law site");
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    assert_eq!(check_site(&mut session, &site, 0), BTreeSet::from([false, true]));
}
