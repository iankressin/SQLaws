use std::cell::RefCell;
use std::collections::BTreeSet;

use proptest::prelude::{BoxedStrategy, any};
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, FileFailurePersistence, TestRunner};
use sqlws_laws::{Param, Value, as_axiom, params};

use crate::fuzz::r#gen::{
    FuzzCase, axiom_candidates, join_aggregate_case_strategy, join_case_strategy, law_candidates,
    single_table_case_strategy,
};
use crate::fuzz::sample::sample_valid_datasets;
use crate::fuzz::sql_render::render_sql;
use crate::oracle::{
    DuckDbSession, OracleError, OutputTypeHints, Query, check_schema_and_axioms,
    duckdb_input_domain, execute_in_duckdb, verify_counterexample_with,
};
use crate::support::prelude::*;

const PROVEN_SAMPLE_COUNT: usize = 25;

pub(crate) fn fuzz_config(source_file: &'static str, default_cases: u32) -> Config {
    let mut config = Config {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource(
            "proptest-regressions",
        ))),
        ..Config::with_source_file(source_file)
    };
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = default_cases;
    }
    config
}

fn run_fuzz_suite(default_cases: u32, case_strategy: BoxedStrategy<FuzzCase>) {
    let session = RefCell::new(DuckDbSession::open().expect("DuckDB session must initialize"));
    let mut runner = TestRunner::new(fuzz_config(file!(), default_cases));
    let strategy = (case_strategy, any::<u64>());
    runner
        .run(&strategy, |(case, sample_seed)| {
            assert_bidirectional_soundness(&case, sample_seed, &mut session.borrow_mut());
            Ok(())
        })
        .unwrap_or_else(|err| panic!("bidirectional fuzz suite failed:\n{err}"));
}

fn assert_bidirectional_soundness(case: &FuzzCase, sample_seed: u64, session: &mut DuckDbSession) {
    let checked = Checked { case, sql: render_sql(&case.plan) };
    let bound = case.bound_spec();
    let results = sqlws_solver::verify_in_domain(&case.plan, &bound.spec, duckdb_input_domain())
        .unwrap_or_else(|err| {
            panic!("sqlws_solver::verify_in_domain failed:\n{}\nerror: {err:?}", checked.context())
        });
    assert_eq!(
        results.len(),
        bound.law_calls.len(),
        "law result count mismatch:\n{}\nresults: {results:#?}",
        checked.context(),
    );
    let (violated, proven) = checked.partition(bound.law_calls.into_iter().zip(results).collect());
    for (law, cx) in &violated {
        checked.assert_violated(law, cx, session);
    }
    if !proven.is_empty() {
        checked.assert_proven(&proven, sample_seed, session);
    }
}

struct Checked<'a> {
    case: &'a FuzzCase,
    sql: String,
}

impl Checked<'_> {
    fn context(&self) -> String {
        format!("sql: {}\n{}", self.sql, self.case.fmt_context())
    }

    fn output_schema(&self) -> OutputSchema {
        validate_plan(&self.case.spec.catalog, &self.case.plan)
            .unwrap_or_else(|err| panic!("fuzz plan must validate: {err:?}\n{}", self.context()))
    }

    fn partition(
        &self,
        results: Vec<(Call, ClaimResult)>,
    ) -> (Vec<(Call, Counterexample)>, Vec<Call>) {
        let mut violated = Vec::new();
        let mut proven = Vec::new();
        for (law, ClaimResult { outcome, .. }) in results {
            match outcome {
                Outcome::Violated { counterexample, .. } => violated.push((law, counterexample)),
                Outcome::Proven { bound, .. } => {
                    assert_eq!(
                        bound,
                        self.case.spec.max_bound,
                        "proven bound mismatch:\n{}\nlaw: {law:#?}",
                        self.context(),
                    );
                    proven.push(law);
                }
            }
        }
        (violated, proven)
    }

    fn assert_violated(&self, law: &Call, cx: &Counterexample, session: &mut DuckDbSession) {
        let schema = self.output_schema();
        for row in &cx.output.rows {
            for (cell, column) in row.cells.iter().zip(&schema.columns) {
                assert!(
                    cell.matches_type(column.ty.sql),
                    "counterexample cell {cell:?} is not of the plan's {} type for `{}`:\n{}\ncounterexample: {cx:#?}",
                    column.ty.sql,
                    column.name,
                    self.context(),
                );
            }
        }
        let query = Query { sql: &self.sql, plan: &self.case.plan };
        if let Err(err) = verify_counterexample_with(session, query, &self.case.spec, law, cx) {
            panic!(
                "counterexample rejected by DuckDB oracle:\n{}\nlaw: {law:#?}\ncounterexample: {cx:#?}\nerror: {err:?}",
                self.context(),
            );
        }
    }

    fn assert_proven(&self, laws: &[Call], sample_seed: u64, session: &mut DuckDbSession) {
        let (spec, sql) = (&self.case.spec, self.sql.as_str());
        let bound = spec.max_bound.get();
        let context = || format!("{}\nlaws: {laws:#?}\nbound: {bound}", self.context());
        let datasets =
            sample_valid_datasets(spec, bound, sample_seed, PROVEN_SAMPLE_COUNT, |data| {
                check_schema_and_axioms(spec, data).is_ok()
            });
        let first_dataset = datasets.first().unwrap_or_else(|| {
            panic!("sample_valid_datasets returned no datasets:\n{}", context())
        });
        assert!(
            first_dataset.values().all(|instance| instance.rows.is_empty()),
            "dataset #0 must be all-empty:\n{}\ndataset0: {first_dataset:#?}",
            context(),
        );
        let hints = OutputTypeHints::from_schema(&self.output_schema());
        let outputs = session
            .execute_batch_with_hints(sql, &spec.catalog, &datasets, &hints)
            .unwrap_or_else(|err| {
                panic!(
                    "DuckDB failed to execute SQL for proven laws:\n{}\nerror: {err:?}",
                    context()
                )
            });
        let runs = datasets.iter().zip(&outputs);
        for ((dataset, actual), law) in runs.flat_map(|run| laws.iter().map(move |law| (run, law)))
        {
            let verdict = spec.law_holds(&self.case.plan, law, dataset, actual);
            if verdict != Ok(true) {
                let oracle_actual = execute_in_duckdb(sql, &spec.catalog, dataset);
                panic!(
                    "proven law failed on sampled dataset:\n{}\nlaw: {law:#?}\nbound: {bound}\ninputs: {dataset:#?}\nactual: {actual:#?}\noracle_cross_check: {oracle_actual:#?}\nholds: {verdict:?}",
                    self.context(),
                );
            }
        }
    }
}

#[test]
fn fuzz_single_table_queries() {
    run_fuzz_suite(32, single_table_case_strategy());
}

#[test]
fn fuzz_join_queries() {
    run_fuzz_suite(24, join_case_strategy());
}

#[test]
fn fuzz_join_aggregate_queries() {
    run_fuzz_suite(20, join_aggregate_case_strategy());
}

fn committed_regression_case() -> FuzzCase {
    let a_col = |column: &str| qcol("a", column);
    let b_minus_a = bin(BinaryOp::Sub, qcol("b", "c0"), a_col("c0"));
    let on = or(neq(a_col("c2"), qcol("b", "c2")), and(a_col("c1"), lte(b_minus_a, a_col("c0"))));
    let joined = join(JoinKind::Left, scan("t0", Some("a")), scan("t0", Some("b")), on);
    let since = Timestamp::from_micros(-63_082_281_600_000_001).expect("PostgreSQL timestamp");
    let predicate = lte(timestamptz_lit(since), a_col("c2"));
    let plan = project(filter(joined, predicate), vec![(int_lit(0), "p0")]);
    let catalog = tables(&[("t0", "c0 int not null, c1 bool not null, c2 timestamptz not null")]);
    let axioms = vec![unique_axiom("t0", &["c2"], false)];
    FuzzCase { plan, spec: spec(catalog, axioms, vec![unique_law(&["p0"], false)], 2) }
}

fn assert_postgres_domain_witness_replays_or_exceeds_duckdb(
    session: &mut DuckDbSession,
    case: &FuzzCase,
    law: &Call,
    cx: &Counterexample,
) {
    let sql = render_sql(&case.plan);
    let query = Query { sql: &sql, plan: &case.plan };
    let replay = verify_counterexample_with(session, query, &case.spec, law, cx);
    assert!(
        matches!(replay, Ok(()) | Err(OracleError::UnrepresentableInDuckDb { .. })),
        "a PostgreSQL-domain witness replays or lies above DuckDB's maximum: {replay:?}\n{cx:#?}"
    );
}

#[test]
fn committed_regression_case_replays_in_duckdb_without_rejection() {
    let case = committed_regression_case();
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let checked = Checked { case: &case, sql: render_sql(&case.plan) };
    let (violated, _) = checked.partition(verified(&case.plan, &case.spec));
    let [(law, cx)] = violated.as_slice() else { panic!("one violated law: {violated:#?}") };
    assert_postgres_domain_witness_replays_or_exceeds_duckdb(&mut session, &case, law, cx);
    assert_bidirectional_soundness(&case, 455_010_624_383_219_941, &mut session);
}

#[test]
fn committed_regression_case_accepts_a_postgres_domain_witness_inside_duckdb_range() {
    let case = committed_regression_case();
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let at = |micros| {
        CellValue::TimestampTz(Timestamp::from_micros(micros).expect("PostgreSQL timestamp"))
    };
    let (zero, no) = (CellValue::Int(0), CellValue::Bool(false));
    let t0_rows = vec![row([zero.clone(), no.clone(), at(0)]), row([zero.clone(), no, at(1)])];
    let t0 = table_rows(&["c0", "c1", "c2"], t0_rows);
    let duplicate_p0 = table_rows(&["p0"], vec![row([zero.clone()]), row([zero])]);
    let cx = Counterexample { inputs: inputs([("t0", t0)]), output: duplicate_p0 };
    let law = unique_law(&["p0"], false);
    assert_postgres_domain_witness_replays_or_exceeds_duckdb(&mut session, &case, &law, &cx);
}

fn drawn_kinds(case: &FuzzCase) -> Vec<String> {
    let laws = case.spec.laws.iter().map(|call| format!("law {}", law_kind(call)));
    let axioms = case.spec.axioms.iter().map(|call| format!("axiom {}", call.law()));
    let sql = render_sql(&case.plan);
    let aggregates = ["MIN", "MAX"]
        .into_iter()
        .filter(|name| sql.contains(&format!("{name}(")))
        .map(|name| format!("aggregate {name}"));
    laws.chain(axioms).chain(aggregates).collect()
}

fn law_kind(call: &Call) -> String {
    let law_params = params(call.law()).expect("a fuzzed law has params");
    let option_fields: BTreeSet<&str> =
        law_params.options.iter().filter_map(option_field).collect();
    let options = call
        .fields()
        .filter(|(field, value)| option_fields.contains(field) && sets_option(value))
        .map(|(field, _)| format!(" {field}"));
    std::iter::once(call.law().to_string()).chain(options).collect()
}

const fn option_field(param: &Param) -> Option<&'static str> {
    match *param {
        Param::Column(field)
        | Param::Columns(field)
        | Param::Flag(field)
        | Param::KeyMap(field) => Some(field),
        Param::Table { .. }
        | Param::TableColumn { .. }
        | Param::Arrow(..)
        | Param::OptionalArrow(..) => None,
    }
}

fn sets_option(value: &Value) -> bool {
    match value {
        Value::Flag(set) => *set,
        Value::Pairs(pairs) => !pairs.is_empty(),
        Value::Column(_) => true,
        Value::Columns(columns) => !columns.is_empty(),
        Value::Table(_) | Value::Schema(_) => false,
    }
}

const COUNTING_LAWS: [&str; 3] = ["preserves_count", "at_most_once", "at_least_once"];

const SUMMING_LAW: &str = "preserves_sum";

fn expected_kinds() -> Vec<String> {
    let aggregates = ["MIN", "MAX"].map(|name| format!("aggregate {name}"));
    let plain_laws = ["unique", "unique nulls_distinct", "not_null", "no_overlap", "no_overlap by"];
    let scoped_laws = std::iter::once(SUMMING_LAW).chain(COUNTING_LAWS).flat_map(|law| {
        ["", " filtered", " by", " by filtered"].map(|scope| format!("law {law}{scope}"))
    });
    let axioms = ["unique", "not_null", "foreign_key", "no_overlap", SUMMING_LAW];
    let axioms = axioms.into_iter().chain(COUNTING_LAWS).map(|law| format!("axiom {law}"));
    let laws = plain_laws.map(|kind| format!("law {kind}"));
    aggregates.into_iter().chain(laws).chain(scoped_laws).chain(axioms).collect()
}

#[test]
fn fuzz_draws_every_kind() {
    let mut runner = TestRunner::deterministic();
    let strategies =
        [single_table_case_strategy(), join_case_strategy(), join_aggregate_case_strategy()];
    let mut drawn = BTreeSet::new();
    for strategy in &strategies {
        for _ in 0..128 {
            let case = strategy.new_tree(&mut runner).expect("the strategy draws a case").current();
            drawn.extend(drawn_kinds(&case));
        }
    }
    for kind in expected_kinds() {
        assert!(drawn.contains(&kind), "the fuzzer never draws {kind}: {drawn:#?}");
    }
}

fn counting_law(law: &str, input_table: &str) -> Call {
    Call::new(LawName::new(law))
        .with("input_table", Value::table(input_table))
        .with("input_schema", Value::Schema(SchemaName::public()))
}

#[test]
fn candidates_offer_flag_copies_only_where_they_bind() {
    let catalog = tables(&[("t", "a int")]);
    let on_t = |call: Call| as_axiom(&call, &TableName::public("t")).expect("an axiom subject");
    let axioms = axiom_candidates(&catalog);
    let expected_axioms = [
        unique_axiom("t", &["a"], false),
        unique_axiom("t", &["a"], true),
        on_t(counting_law("preserves_count", "t")),
        on_t(preserves_sum_law("t", "a", "a")),
    ];
    for axiom in expected_axioms {
        assert!(axioms.contains(&axiom), "no axiom {axiom:?}: {axioms:#?}");
    }
    let flagged: Vec<&Call> = axioms.iter().filter(|call| call.get("filtered").is_some()).collect();
    assert!(flagged.is_empty(), "an axiom keeps `filtered`: {flagged:#?}");

    let filtered = |call: Call| call.with("filtered", Value::Flag(true));
    let once = law_candidates(&catalog, &scan("t", None));
    let mut expected_once = vec![unique_law(&["a"], false), unique_law(&["a"], true)];
    expected_once.push(filtered(preserves_sum_law("t", "a", "a")));
    expected_once.extend(COUNTING_LAWS.map(|law| filtered(counting_law(law, "t"))));
    for law in expected_once {
        assert!(once.contains(&law), "no {law:?} over one scan: {once:#?}");
    }

    let on = eq(qcol("x", "a"), qcol("y", "a"));
    let joined = join(JoinKind::Inner, scan("t", Some("x")), scan("t", Some("y")), on);
    let self_join = project(joined, vec![(qcol("x", "a"), "p0"), (qcol("y", "a"), "p1")]);
    let twice = law_candidates(&catalog, &self_join);
    let expected_twice = COUNTING_LAWS.map(|law| counting_law(law, "t"));
    for law in expected_twice.into_iter().chain([preserves_sum_law("t", "a", "p0")]) {
        assert!(twice.contains(&law), "no {law:?} over a self-join: {twice:#?}");
    }
    let scoped: Vec<&str> = std::iter::once(SUMMING_LAW).chain(COUNTING_LAWS).collect();
    let is_refused =
        |call: &&Call| call.get("filtered").is_some() && scoped.contains(&call.law().as_str());
    let refused: Vec<&Call> = twice.iter().filter(is_refused).collect();
    assert_eq!(refused, Vec::<&Call>::new(), "t is scanned twice");
}

#[test]
fn candidates_leave_out_laws_duckdb_cannot_judge() {
    let catalog = tables(&[("t", "x numeric")]);
    let mut offered = law_candidates(&catalog, &scan("t", None));
    offered.extend(axiom_candidates(&catalog));
    let unjudged: Vec<&Call> =
        offered.iter().filter(|call| call.law().as_str() == "finite").collect();
    assert_eq!(unjudged, Vec::<&Call>::new());
}
