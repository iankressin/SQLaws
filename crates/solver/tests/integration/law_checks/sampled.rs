use super::duck::{counted_rows, duckdb_judges, probe_row_counts};
use super::examples::{call_in, query_example};
use crate::support::prelude::*;

const SAMPLES_PER_SITE: usize = 500;
const SAMPLE_BOUND: usize = 3;

#[derive(Debug, Eq, PartialEq)]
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

fn site_of(form: Form, example: Example) -> Option<SampledSite> {
    if !example.forms(Forms::Both).contains(&form) {
        return None;
    }
    let (call, catalog) = (call_in(form, &example.call, &example.subject), example.catalog());
    Some(SampledSite { form, catalog, subject: example.subject, query: example.query, call })
}

fn sample_datasets(catalog: &Catalog, seed: u64) -> Vec<Dataset> {
    let sample_spec = spec(catalog.clone(), Vec::new(), Vec::new(), SAMPLE_BOUND);
    sample_valid_datasets(&sample_spec, SAMPLE_BOUND, seed, SAMPLES_PER_SITE, |_| true)
}

fn subject_rows_of(
    session: &mut DuckDbSession,
    site: &SampledSite,
    subject: &Relation<'_>,
    datasets: &[Dataset],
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

fn table_of(dataset: &Dataset, table: &TableName) -> TableInstance {
    dataset.get(table).cloned().unwrap_or_else(|| panic!("no subject `{table}` in {dataset:#?}"))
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
    let subject_rows = subject_rows_of(session, site, &subject, &datasets);
    let counted_rows = counted_rows(session, &site.call, &law_site, catalog, &datasets);
    assert_eq!(subject_rows.len(), datasets.len(), "one subject per dataset for {site:?}");
    let mut verdicts = BTreeSet::new();
    let samples = datasets.iter().zip(&counts).zip(subject_rows.iter().zip(&counted_rows));
    for (index, ((dataset, probe_counts), (subject_rows, counted_rows))) in samples.enumerate() {
        let duckdb_holds = probe_counts.iter().all(|count| *count == 0);
        let world = World::new(subject_rows, dataset).with_counted(counted_rows);
        let verdict = holds(&site.call, &law_site, &world);
        assert_eq!(
            verdict,
            Ok(duckdb_holds),
            "holds disagrees with DuckDB on dataset #{index} (seed {seed}) of {site:?}:\nsubject rows: {subject_rows:?}\ncounted rows: {counted_rows:?}\nprobe counts: {probe_counts:?}\ndataset: {dataset:#?}",
        );
        verdicts.insert(duckdb_holds);
    }
    verdicts
}

fn seeded_sites(law: &LawName) -> Vec<(u64, SampledSite)> {
    let forms = forms(law).unwrap_or_else(|err| panic!("forms({law}) failed: {err:?}"));
    let form = if forms.has(Form::Law) { Form::Law } else { Form::Axiom };
    let examples = examples(law).unwrap_or_else(|err| panic!("examples({law}) failed: {err:?}"));
    let mut sites: Vec<SampledSite> = Vec::new();
    for site in examples.into_iter().filter_map(|example| site_of(form, example)) {
        if !sites.contains(&site) {
            sites.push(site);
        }
    }
    assert!(!sites.is_empty(), "{law} has no example site");
    (0_u64..).zip(sites).collect()
}

fn check_shard(test_name: &str) {
    let shard = test_name.rsplit('_').next().and_then(|digits| digits.parse::<usize>().ok());
    let shard = shard.unwrap_or_else(|| panic!("{test_name} must end in its shard number"));
    assert!(shard < SHARDS, "{test_name} names a shard beyond the {SHARDS} shards");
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
    let verdict = |dataset: Dataset| {
        let rows = table_of(&dataset, &site.subject);
        holds(&site.call, &law_site, &World::new(&rows, &dataset)).unwrap_or_else(|err| {
            panic!("holds failed for {site:?}: {err:?}\ndataset: {dataset:#?}")
        })
    };
    sample_datasets(&site.catalog, seed).into_iter().map(verdict).collect()
}

fn query_verdict(law: &LawName, case: &QueryCase) -> bool {
    let example = &case.example;
    assert_eq!(example.call.law(), law);
    let (catalog, dataset) = (example.catalog(), example.dataset());
    let host =
        QueryHost { tables: CatalogHost { catalog: &catalog }, zero_divisors: &case.zero_divisors };
    let subject = example.site_subject(&catalog).unwrap();
    let site = Site { host: &host, subject: &subject, form: Form::Law };
    let mut world = World::new(&dataset[&example.subject], &dataset);
    if let Some(peer) = &case.comparison {
        world = world.with_comparison(peer);
    }
    let actual = holds(&example.call, &site, &world).unwrap();
    assert_eq!(actual, example.holds, "{}: {}", law, example.name);
    let claims = bind(&example.call, &site).unwrap();
    let [claim] = claims.as_slice() else { panic!("expected one claim for {law}") };
    super::examples::check_solver(claim, example);
    actual
}

#[test]
fn every_law_both_holds_and_fails_among_its_applicable_sites() {
    for law in names().into_iter().filter(duckdb_judges) {
        let table_sites = seeded_sites(&law).into_iter().filter(|(_, site)| site.query.is_none());
        let verdicts: BTreeSet<bool> =
            table_sites.flat_map(|(seed, site)| holds_verdicts(seed, &site)).collect();
        let queries = query_cases(&law).unwrap();
        let both = BTreeSet::from([false, true]);
        if queries.is_empty() {
            assert_eq!(verdicts, both, "{law} must hold and fail on its table-site samples");
        } else {
            assert_eq!(verdicts, BTreeSet::from([true]), "{law} over a plain table");
            let checked: BTreeSet<_> =
                queries.iter().map(|case| query_verdict(&law, case)).collect();
            assert_eq!(checked, both, "{law} must hold and fail on its query samples");
        }
    }
}

macro_rules! shard_tests {
    ($($name:ident,)*) => {
        const SHARDS: usize = [$(stringify!($name)),*].len();
        $(#[test] fn $name() { check_shard(stringify!($name)); })*
    };
}

shard_tests! {
    holds_agrees_with_duckdb_shard_0, holds_agrees_with_duckdb_shard_1,
    holds_agrees_with_duckdb_shard_2, holds_agrees_with_duckdb_shard_3,
    holds_agrees_with_duckdb_shard_4, holds_agrees_with_duckdb_shard_5,
    holds_agrees_with_duckdb_shard_6, holds_agrees_with_duckdb_shard_7,
    holds_agrees_with_duckdb_shard_8, holds_agrees_with_duckdb_shard_9,
    holds_agrees_with_duckdb_shard_10, holds_agrees_with_duckdb_shard_11,
    holds_agrees_with_duckdb_shard_12, holds_agrees_with_duckdb_shard_13,
    holds_agrees_with_duckdb_shard_14, holds_agrees_with_duckdb_shard_15,
    holds_agrees_with_duckdb_shard_16, holds_agrees_with_duckdb_shard_17,
    holds_agrees_with_duckdb_shard_18, holds_agrees_with_duckdb_shard_19,
    holds_agrees_with_duckdb_shard_20, holds_agrees_with_duckdb_shard_21,
    holds_agrees_with_duckdb_shard_22, holds_agrees_with_duckdb_shard_23,
}

#[test]
fn a_query_site_reads_its_subject_rows_from_duckdb() {
    let example = query_example("", eq(ucol("b"), int_lit(1)), "", true);
    assert_eq!(site_of(Form::Axiom, example.clone()), None);
    let site = site_of(Form::Law, example).expect("a query example gives a law site");
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    assert_eq!(check_site(&mut session, &site, 0), BTreeSet::from([false, true]));
}
