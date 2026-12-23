use std::cell::RefCell;
use std::slice;

use proptest::prelude::{BoxedStrategy, any};
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, FileFailurePersistence, TestRunner};

use crate::fuzz::r#gen::{
    FuzzCase, axiom_candidates, join_aggregate_case_strategy, join_case_strategy, law_candidates,
    single_table_case_strategy, timestamp_case_strategy,
};
use crate::law_checks::duck::probe_row_counts;
use crate::support::prelude::*;

const PROVEN_SAMPLE_COUNT: usize = 25;

fn run_fuzz_suite(default_cases: u32, case_strategy: BoxedStrategy<FuzzCase>) {
    let persistence = Box::new(FileFailurePersistence::WithSource("proptest-regressions"));
    let base = Config::with_source_file(file!());
    let mut config = Config { failure_persistence: Some(persistence), ..base };
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = default_cases;
    }
    let session = RefCell::new(DuckDbSession::open().expect("DuckDB session must initialize"));
    let mut runner = TestRunner::new(config);
    let strategy = (case_strategy, any::<u64>());
    runner
        .run(&strategy, |(case, sample_seed)| {
            assert_bidirectional_soundness(&case, sample_seed, &mut session.borrow_mut());
            Ok(())
        })
        .unwrap_or_else(|err| panic!("bidirectional fuzz suite failed:\n{err}"));
}

fn assert_bidirectional_soundness(case: &FuzzCase, sample_seed: u64, session: &mut DuckDbSession) {
    let bound = case.bound_spec();
    let results = verify_in_domain(&case.plan, &bound.spec, duckdb_input_domain())
        .unwrap_or_else(|err| panic!("verification must succeed: {err:?}\n{}", case.fmt_context()));
    assert_eq!(results.len(), bound.law_calls.len(), "one result per law claim");
    let mut proven = Vec::new();
    for ((law, claim), result) in bound.law_calls.iter().zip(&bound.spec.laws).zip(results) {
        match result.outcome {
            Outcome::Violated { counterexample, witness } => {
                assert_violated(case, (law, claim), (&counterexample, &witness), session);
            }
            Outcome::Proven { bound, .. } => {
                assert_eq!(
                    bound,
                    case.spec.max_bound,
                    "proven bound mismatch:\n{}\nlaw: {law:#?}",
                    case.fmt_context(),
                );
                proven.push((law.clone(), claim));
            }
        }
    }
    if !proven.is_empty() {
        assert_proven(case, &proven, sample_seed, session);
    }
}

fn assert_violated(
    case: &FuzzCase,
    (law, claim): (&Call, &Claim),
    (cx, witness): (&Counterexample, &Witness),
    session: &mut DuckDbSession,
) {
    let context = || {
        let shown = format!("law: {law:#?}\nclaim: {claim:#?}\nwitness: {witness:#?}");
        format!("{}\n{shown}\ncounterexample: {cx:#?}", case.fmt_context())
    };
    let typed_cells =
        cx.output.rows.iter().flat_map(|row| row.cells.iter().zip(&case.schema.columns));
    for (cell, column) in typed_cells {
        assert!(
            cell.matches_type(column.ty.sql),
            "counterexample cell {cell:?} is not of the plan's {} type for `{}`:\n{}",
            column.ty.sql,
            column.name,
            context(),
        );
    }
    let spec = &case.spec;
    let query = Query { sql: &case.sql, plan: &case.plan };
    if let Err(err) = verify_counterexample_with(session, query, spec, law, cx) {
        panic!("counterexample rejected by DuckDB oracle: {err:?}\n{}", context());
    }
    let inputs = normalize_inputs(&spec.catalog, &cx.inputs);
    let counts = probe_row_counts(session, &spec.catalog, claim, slice::from_ref(&inputs));
    let witnessed = counts.first().and_then(|probe_counts| probe_counts.get(witness.probe));
    let found = witnessed.is_some_and(|count| *count >= 1);
    assert!(found, "DuckDB finds no row for the witness probe: {counts:?}\n{}", context());
    let verdict = spec.law_holds_on(&case.plan, law, cx);
    assert_eq!(verdict, Ok(false), "holds must reject the counterexample\n{}", context());
}

fn assert_proven(case: &FuzzCase, laws: &[(Call, &Claim)], seed: u64, session: &mut DuckDbSession) {
    let spec = &case.spec;
    let sql = case.sql.as_str();
    let bound = spec.max_bound.get();
    let context = || format!("{}\nlaws: {laws:#?}\nbound: {bound}", case.fmt_context());
    let datasets = sample_valid_datasets(spec, bound, seed, PROVEN_SAMPLE_COUNT, |data| {
        check_schema_and_axioms(spec, data).is_ok()
    });
    let first_dataset = datasets
        .first()
        .unwrap_or_else(|| panic!("sample_valid_datasets returned no datasets:\n{}", context()));
    assert!(
        first_dataset.values().all(|instance| instance.rows.is_empty()),
        "dataset #0 must be all-empty:\n{}\ndataset0: {first_dataset:#?}",
        context(),
    );
    let hints = OutputTypeHints::from_schema(&case.schema);
    let outputs = session
        .execute_batch_with_hints(sql, &spec.catalog, &datasets, &hints)
        .unwrap_or_else(|err| panic!("DuckDB failed on proven laws: {err:?}\n{}", context()));
    for (dataset, actual) in datasets.iter().zip(&outputs) {
        for (law, _) in laws {
            let verdict = spec.law_holds(&case.plan, law, dataset, actual);
            assert!(
                verdict == Ok(true),
                "proven law failed on sampled dataset:\n{}\nlaw: {law:#?}\nbound: {bound}\ninputs: {dataset:#?}\nactual: {actual:#?}\noracle_cross_check: {:#?}\nholds: {verdict:?}",
                case.fmt_context(),
                execute_in_duckdb(sql, &spec.catalog, dataset),
            );
        }
    }
    for (_, claim) in laws {
        let counts = probe_row_counts(session, &spec.catalog, claim, &datasets);
        for (dataset, probe_counts) in datasets.iter().zip(&counts) {
            assert!(
                probe_counts.iter().all(|count| *count == 0),
                "a probe of a proven claim finds rows: {probe_counts:?}\n{}\nclaim: {claim:#?}\ndataset: {dataset:#?}",
                context(),
            );
        }
    }
}

#[test]
fn fuzz_single_table_queries() {
    run_fuzz_suite(48, single_table_case_strategy());
}

#[test]
fn fuzz_join_queries() {
    run_fuzz_suite(36, join_case_strategy());
}

#[test]
fn fuzz_join_aggregate_queries() {
    run_fuzz_suite(30, join_aggregate_case_strategy());
}

#[test]
fn fuzz_timestamp_queries() {
    run_fuzz_suite(24, timestamp_case_strategy());
}

#[test]
fn committed_regression_case_replays_postgres_domain_witnesses_in_duckdb() {
    let a_col = |column: &str| qcol("a", column);
    let b_minus_a = sub(qcol("b", "c0"), a_col("c0"));
    let on = or(neq(a_col("c2"), qcol("b", "c2")), and(a_col("c1"), lte(b_minus_a, a_col("c0"))));
    let joined = join(JoinKind::Left, scan("t0", Some("a")), scan("t0", Some("b")), on);
    let since = Timestamp::from_micros(-63_082_281_600_000_001).expect("PostgreSQL timestamp");
    let predicate = lte(timestamptz_lit(since), a_col("c2"));
    let plan = project(filter(joined, predicate), vec![(int_lit(0), "p0")]);
    let catalog = tables(&[("t0", "c0 int not null, c1 bool not null, c2 timestamptz not null")]);
    let schema = validate_plan(&catalog, &plan).expect("the regression plan validates");
    let axioms = vec![unique_axiom("t0", &["c2"], false)];
    let laws = vec![unique_law(&["p0"], false)];
    let sql = render_sql(&plan);
    let case = FuzzCase { plan, schema, sql, spec: spec(catalog, axioms, laws, 2) };
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let mut assert_replays_or_exceeds_duckdb = |law: &Call, cx: &Counterexample| {
        let query = Query { sql: &case.sql, plan: &case.plan };
        let replay = verify_counterexample_with(&mut session, query, &case.spec, law, cx);
        assert!(
            matches!(replay, Ok(()) | Err(OracleError::UnrepresentableInDuckDb { .. })),
            "a PostgreSQL-domain witness replays or lies above DuckDB's maximum: {replay:?}\n{cx:#?}"
        );
    };
    let verified = verified_in_domain(&case.plan, &case.spec, InputDomain::POSTGRES);
    let [(law, result)]: [_; 1] = verified.try_into().expect("one law");
    let (counterexample, _) = violated(result.outcome);
    assert_replays_or_exceeds_duckdb(&law, &counterexample);

    let t0_row = |micros| {
        let at = Timestamp::from_micros(micros).expect("PostgreSQL timestamp");
        row([CellValue::Int(0), CellValue::Bool(false), CellValue::TimestampTz(at)])
    };
    let t0 = table_rows(&["c0", "c1", "c2"], vec![t0_row(0), t0_row(1)]);
    let duplicate_p0 = table_rows(&["p0"], vec![row([CellValue::Int(0)]); 2]);
    let inside_duckdb_range = Counterexample {
        parameters: ParameterValues::new(),
        inputs: inputs([("t0", t0)]),
        output: duplicate_p0,
    };
    assert_replays_or_exceeds_duckdb(&unique_law(&["p0"], false), &inside_duckdb_range);
    assert_bidirectional_soundness(&case, 455_010_624_383_219_941, &mut session);
}

fn drawn_kinds(case: &FuzzCase) -> Vec<String> {
    let laws = case.spec.laws.iter().map(|call| format!("law {}", law_kind(call)));
    let axioms = case.spec.axioms.iter().map(|call| format!("axiom {}", call.law()));
    let aggregates =
        ["MIN", "MAX"].into_iter().filter(|name| case.sql.contains(&format!("{name}(")));
    let joins = JOINS.into_iter().filter(|join| case.sql.contains(join)).map(String::from);
    let products = case.sql.contains(" * ").then(|| PRODUCT.to_owned());
    let nodes = case.plan.nodes().into_iter().flat_map(RelationalExpression::expressions);
    let scalars: Vec<_> = nodes.flat_map(ScalarExpression::nodes).collect();
    let casts = scalars.iter().copied().filter_map(rounding_cast_kind);
    let is_case = |expr: &&ScalarExpression| matches!(expr, ScalarExpression::Case { .. });
    let conditional = scalars.iter().any(is_case).then(|| CONDITIONAL.to_owned());
    let named = aggregates.map(|name| format!("aggregate {name}"));
    let unions = case.sql.contains("UNION ALL").then(|| UNION.to_owned());
    let kinds = laws.chain(axioms).chain(named).chain(joins).chain(products).chain(unions);
    kinds.chain(conditional).chain(casts.map(str::to_owned)).collect()
}

const ROUNDING_CASTS: [&str; 2] = ["cast to an integer", "cast to numeric(p,s)"];

fn rounding_cast_kind(expr: &ScalarExpression) -> Option<&'static str> {
    let ScalarExpression::Unary { op, .. } = expr else { return None };
    let [to_int, to_numeric] = ROUNDING_CASTS;
    match op {
        UnaryOp::CastToInt => Some(to_int),
        UnaryOp::CastToNumeric(_) => Some(to_numeric),
        UnaryOp::Not | UnaryOp::Neg | UnaryOp::IsNull | UnaryOp::IsNotNull | UnaryOp::Time(_) => {
            None
        }
    }
}

fn law_kind(call: &Call) -> String {
    let law_params = params(call.law()).expect("a fuzzed law has params");
    let set_options = law_params.options.iter().filter(|option| sets(call, option));
    let options = set_options.filter_map(option_field).map(|field| format!(" {field}"));
    std::iter::once(call.law().to_string()).chain(options).collect()
}

const JOINS: [&str; 3] = ["INNER JOIN", "LEFT JOIN", "FULL JOIN"];

const COUNTING_LAWS: [&str; 3] = ["preserves_count", "at_most_once", "at_least_once"];

const SUMMING_LAW: &str = "preserves_sum";

const PRODUCT: &str = "operator *";

const UNION: &str = "union";

const CONDITIONAL: &str = "expression CASE";

fn expected_kinds() -> Vec<String> {
    let aggregates = ["MIN", "MAX"].map(|name| format!("aggregate {name}"));
    let plain_laws = ["unique", "unique nulls_distinct", "not_null", "no_overlap", "no_overlap by"];
    let scoped_laws = std::iter::once(SUMMING_LAW).chain(COUNTING_LAWS).flat_map(|law| {
        ["", " filtered", " by", " by filtered"].map(|scope| format!("law {law}{scope}"))
    });
    let axioms = ["unique", "not_null", "foreign_key", "no_overlap", SUMMING_LAW];
    let axioms = axioms.into_iter().chain(COUNTING_LAWS).map(|law| format!("axiom {law}"));
    let laws = plain_laws.map(|kind| format!("law {kind}"));
    let joins = JOINS.map(String::from);
    let casts = ROUNDING_CASTS.map(str::to_owned);
    let kinds = aggregates.into_iter().chain(laws).chain(scoped_laws).chain(axioms).chain(joins);
    let expressions = [PRODUCT, UNION, CONDITIONAL].map(str::to_owned);
    kinds.chain(expressions).chain(casts).collect()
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
    let expected = expected_kinds();
    assert_eq!(expected.len(), 39, "the expected kinds changed: {expected:#?}");
    for kind in expected {
        assert!(drawn.contains(&kind), "the fuzzer never draws {kind}: {drawn:#?}");
    }
}

#[test]
fn timestamp_queries_draw_steps_fields_and_casts() {
    let mut runner = TestRunner::deterministic();
    let strategy = timestamp_case_strategy();
    let mut draw = || strategy.new_tree(&mut runner).expect("the strategy draws a case").current();
    let drawn: Vec<String> = (0..48).map(|_| draw().sql).collect();
    for text in ["INTERVAL", "EXTRACT(", " AS DATE)"] {
        assert!(drawn.iter().any(|sql| sql.contains(text)), "the fuzzer never draws {text}");
    }
}

fn counting_law(law: &str, input_table: &str) -> Call {
    Call::new(LawName::new(law))
        .with("input_table", Value::table(input_table))
        .with("input_schema", Value::Schema(SchemaName::public()))
}

#[test]
fn candidates_offer_bindable_flag_copies_and_only_laws_duckdb_judges() {
    let catalog = tables(&[("t", "a int")]);
    let on_t = |call: Call| axiom_on(&call, &TableName::public("t"));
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

    let numeric = tables(&[("t", "x numeric")]);
    let mut offered = law_candidates(&numeric, &scan("t", None));
    offered.extend(axiom_candidates(&numeric));
    let unjudged: Vec<&Call> =
        offered.iter().filter(|call| call.law().as_str() == "finite").collect();
    assert_eq!(unjudged, Vec::<&Call>::new(), "DuckDB cannot judge `finite`");
}
