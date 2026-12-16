use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::{BoxedStrategy, any};
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, FileFailurePersistence, TestRunner};
use sqlws_ir::{
    BinaryOp, CellValue, ClaimResult, Counterexample, JoinKind, LawName, Outcome, OutputSchema,
    RelationalExpression, SchemaName, SqlType, TableInstance, TableName, Timestamp, validate_plan,
};
use sqlws_laws::{Call, Param, Value, as_axiom, params};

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
use crate::support::case::verified;
use crate::support::dsl::{
    bin, catalog, inputs, int_lit, not_null_col, null_col, numeric_col, proj_item, qcol, row, scan,
    spec, table_rows, table_schema, timestamptz_lit, unique_axiom, unique_law,
};

const PROVEN_SAMPLE_COUNT: usize = 25;

struct ProvenBatchContext<'a> {
    case: &'a FuzzCase,
    sql: &'a str,
    laws: &'a [Call],
    bound: usize,
}

impl ProvenBatchContext<'_> {
    fn fmt_context(&self) -> String {
        format!(
            "sql: {}\n{}\nlaws: {:#?}\nbound: {}",
            self.sql,
            self.case.fmt_context(),
            self.laws,
            self.bound,
        )
    }
}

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
    let sql = render_sql(&case.plan);
    let bound = case.bound_spec();
    let results = sqlws_solver::verify_in_domain(&case.plan, &bound.spec, duckdb_input_domain())
        .unwrap_or_else(|err| {
            panic!(
                "sqlws_solver::verify_in_domain failed:\nsql: {sql}\n{}\nerror: {err:?}",
                case.fmt_context()
            )
        });
    assert_eq!(
        results.len(),
        bound.law_calls.len(),
        "law result count mismatch:\nsql: {sql}\n{}\nresults: {results:#?}",
        case.fmt_context(),
    );
    let paired = bound.law_calls.into_iter().zip(results).collect();
    let (violated, proven) = partition_outcomes(case, &sql, paired);
    for (law, cx) in &violated {
        assert_violated_outcome(case, &sql, law, cx, session);
    }
    if !proven.is_empty() {
        let ctx =
            ProvenBatchContext { case, sql: &sql, laws: &proven, bound: case.spec.max_bound.get() };
        assert_proven_batch(&ctx, sample_seed, session);
    }
}

fn partition_outcomes(
    case: &FuzzCase,
    sql: &str,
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
                    case.spec.max_bound,
                    "proven bound mismatch:\nsql: {sql}\n{}\nlaw: {law:#?}",
                    case.fmt_context(),
                );
                proven.push(law);
            }
        }
    }
    (violated, proven)
}

fn plan_output_schema(case: &FuzzCase) -> OutputSchema {
    validate_plan(&case.spec.catalog, &case.plan)
        .unwrap_or_else(|err| panic!("fuzz plan must validate: {err:?}\n{}", case.fmt_context()))
}

fn assert_output_cells_match_plan_types(case: &FuzzCase, sql: &str, cx: &Counterexample) {
    let schema = plan_output_schema(case);
    for row in &cx.output.rows {
        for (cell, column) in row.cells.iter().zip(&schema.columns) {
            assert!(
                cell.matches_type(column.ty.sql),
                "counterexample cell {cell:?} is not of the plan's {} type for `{}`:\nsql: {sql}\n{}\ncounterexample: {cx:#?}",
                column.ty.sql,
                column.name,
                case.fmt_context(),
            );
        }
    }
}

fn assert_violated_outcome(
    case: &FuzzCase,
    sql: &str,
    law: &Call,
    cx: &Counterexample,
    session: &mut DuckDbSession,
) {
    assert_output_cells_match_plan_types(case, sql, cx);
    if let Err(err) =
        verify_counterexample_with(session, Query { sql, plan: &case.plan }, &case.spec, law, cx)
    {
        panic!(
            "counterexample rejected by DuckDB oracle:\nsql: {sql}\n{}\nlaw: {law:#?}\ncounterexample: {cx:#?}\nerror: {err:?}",
            case.fmt_context(),
        );
    }
}

fn assert_proven_batch(
    ctx: &ProvenBatchContext<'_>,
    sample_seed: u64,
    session: &mut DuckDbSession,
) {
    let datasets = sample_valid_datasets(
        &ctx.case.spec,
        ctx.bound,
        sample_seed,
        PROVEN_SAMPLE_COUNT,
        |dataset| check_schema_and_axioms(&ctx.case.spec, dataset).is_ok(),
    );
    let first_dataset = datasets.first().unwrap_or_else(|| {
        panic!("sample_valid_datasets returned no datasets:\n{}", ctx.fmt_context())
    });
    assert!(
        first_dataset.values().all(|instance| instance.rows.is_empty()),
        "dataset #0 must be all-empty:\n{}\ndataset0: {first_dataset:#?}",
        ctx.fmt_context(),
    );
    let hints = OutputTypeHints::from_schema(&plan_output_schema(ctx.case));
    let outputs = session
        .execute_batch_with_hints(ctx.sql, &ctx.case.spec.catalog, &datasets, &hints)
        .unwrap_or_else(|err| {
            panic!(
                "DuckDB failed to execute SQL for proven laws:\n{}\nerror: {err:?}",
                ctx.fmt_context()
            )
        });
    for (dataset, actual) in datasets.iter().zip(outputs.iter()) {
        assert_proven_dataset(ctx, dataset, actual);
    }
}

fn assert_proven_dataset(
    ctx: &ProvenBatchContext<'_>,
    dataset: &BTreeMap<TableName, TableInstance>,
    actual: &TableInstance,
) {
    for law in ctx.laws {
        let verdict = ctx.case.spec.law_holds(&ctx.case.plan, law, dataset, actual);
        if verdict != Ok(true) {
            let oracle_actual = execute_in_duckdb(ctx.sql, &ctx.case.spec.catalog, dataset);
            panic!(
                "proven law failed on sampled dataset:\nsql: {}\n{}\nlaw: {law:#?}\nbound: {}\ninputs: {dataset:#?}\nactual: {actual:#?}\noracle_cross_check: {oracle_actual:#?}\nholds: {verdict:?}",
                ctx.sql,
                ctx.case.fmt_context(),
                ctx.bound,
            );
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
    let on = bin(
        BinaryOp::Or,
        bin(BinaryOp::Neq, a_col("c2"), qcol("b", "c2")),
        bin(
            BinaryOp::And,
            a_col("c1"),
            bin(BinaryOp::Lte, bin(BinaryOp::Sub, qcol("b", "c0"), a_col("c0")), a_col("c0")),
        ),
    );
    let join = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("t0", Some("a"))),
        right: Box::new(scan("t0", Some("b"))),
        on,
    };
    let since = Timestamp::from_micros(-63_082_281_600_000_001).expect("PostgreSQL timestamp");
    let plan = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(join),
            predicate: bin(BinaryOp::Lte, timestamptz_lit(since), a_col("c2")),
        }),
        items: vec![proj_item(int_lit(0), "p0")],
    };
    let t0 = table_schema(
        "t0",
        vec![
            not_null_col("c0", SqlType::Int),
            not_null_col("c1", SqlType::Bool),
            not_null_col("c2", SqlType::TimestampTz),
        ],
    );
    let spec = spec(
        catalog(vec![t0]),
        vec![unique_axiom("t0", &["c2"], false)],
        vec![unique_law(&["p0"], false)],
        2,
    );
    FuzzCase { plan, spec }
}

fn assert_postgres_domain_witness_replays_or_exceeds_duckdb(
    session: &mut DuckDbSession,
    case: &FuzzCase,
    law: &Call,
    cx: &Counterexample,
) {
    let sql = render_sql(&case.plan);
    let replay = verify_counterexample_with(
        session,
        Query { sql: &sql, plan: &case.plan },
        &case.spec,
        law,
        cx,
    );
    assert!(
        matches!(replay, Ok(()) | Err(OracleError::UnrepresentableInDuckDb { .. })),
        "a PostgreSQL-domain witness replays or lies above DuckDB's maximum: {replay:?}\n{cx:#?}"
    );
}

#[test]
fn committed_regression_case_replays_in_duckdb_without_rejection() {
    let case = committed_regression_case();
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let sql = render_sql(&case.plan);
    let postgres_results = verified(&case.plan, &case.spec);
    let (violated, _) = partition_outcomes(&case, &sql, postgres_results);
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
    let t0 = table_rows(
        &["c0", "c1", "c2"],
        vec![
            row([CellValue::Int(0), CellValue::Bool(false), at(0)]),
            row([CellValue::Int(0), CellValue::Bool(false), at(1)]),
        ],
    );
    let duplicate_p0 =
        table_rows(&["p0"], vec![row([CellValue::Int(0)]), row([CellValue::Int(0)])]);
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
    let expected = [
        "aggregate MIN",
        "aggregate MAX",
        "law unique",
        "law unique nulls_distinct",
        "law not_null",
        "law preserves_sum",
        "law preserves_count",
        "law preserves_count filtered",
        "law preserves_sum by",
        "law preserves_sum filtered",
        "law preserves_sum by filtered",
        "law preserves_count by",
        "law preserves_count by filtered",
        "law no_overlap",
        "law no_overlap by",
        "law at_most_once",
        "law at_most_once filtered",
        "law at_most_once by",
        "law at_most_once by filtered",
        "law at_least_once",
        "law at_least_once filtered",
        "law at_least_once by",
        "law at_least_once by filtered",
        "axiom unique",
        "axiom not_null",
        "axiom preserves_sum",
        "axiom preserves_count",
        "axiom foreign_key",
        "axiom no_overlap",
        "axiom at_most_once",
        "axiom at_least_once",
    ];
    for kind in expected {
        assert!(drawn.contains(kind), "the fuzzer never draws {kind}: {drawn:#?}");
    }
}

#[test]
fn candidates_include_flag_copies() {
    let catalog = catalog(vec![table_schema("t", vec![null_col("a", SqlType::Int)])]);
    let offered = law_candidates(&catalog, &scan("t", None));
    assert!(offered.contains(&unique_law(&["a"], false)), "no unique(a): {offered:#?}");
    assert!(offered.contains(&unique_law(&["a"], true)), "no nulls_distinct copy: {offered:#?}");
    let axioms = axiom_candidates(&catalog);
    assert!(axioms.contains(&unique_axiom("t", &["a"], false)), "no unique axiom: {axioms:#?}");
    assert!(axioms.contains(&unique_axiom("t", &["a"], true)), "no axiom copy: {axioms:#?}");
}

const COUNTING_LAWS: [&str; 3] = ["preserves_count", "at_most_once", "at_least_once"];

fn counting_law(law: &str, input_table: &str) -> Call {
    Call::new(LawName::new(law))
        .with("input_table", Value::table(input_table))
        .with("input_schema", Value::Schema(SchemaName::public()))
}

const SUMMING_LAW: &str = "preserves_sum";

fn summing_law(input_table: &str, input_column: &str, output_column: &str) -> Call {
    Call::new(LawName::new(SUMMING_LAW))
        .with("input_table", Value::table(input_table))
        .with("input_schema", Value::Schema(SchemaName::public()))
        .with("input_column", Value::column(input_column))
        .with("output_column", Value::column(output_column))
}

fn self_join(table: &str) -> RelationalExpression {
    let join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan(table, Some("x"))),
        right: Box::new(scan(table, Some("y"))),
        on: bin(BinaryOp::Eq, qcol("x", "a"), qcol("y", "a")),
    };
    RelationalExpression::Project {
        input: Box::new(join),
        items: vec![proj_item(qcol("x", "a"), "p0"), proj_item(qcol("y", "a"), "p1")],
    }
}

fn filtered_copies<'a>(calls: &'a [Call], laws: &[&str]) -> Vec<&'a Call> {
    calls
        .iter()
        .filter(|call| laws.contains(&call.law().as_str()) && call.get("filtered").is_some())
        .collect()
}

#[test]
fn candidates_drop_refused_flag_copies() {
    let catalog = catalog(vec![table_schema("t", vec![null_col("a", SqlType::Int)])]);
    let axioms = axiom_candidates(&catalog);
    let count_axiom = as_axiom(&counting_law("preserves_count", "t"), &TableName::public("t"))
        .expect("preserves_count has an axiom subject");
    assert!(axioms.contains(&count_axiom), "no preserves_count(t) on t: {axioms:#?}");
    let sum_axiom = as_axiom(&summing_law("t", "a", "a"), &TableName::public("t"))
        .expect("preserves_sum has an axiom subject");
    assert!(axioms.contains(&sum_axiom), "no preserves_sum(t.a -> a) on t: {axioms:#?}");
    let flagged: Vec<&Call> = axioms.iter().filter(|call| call.get("filtered").is_some()).collect();
    assert!(flagged.is_empty(), "an axiom keeps `filtered`: {flagged:#?}");

    let twice = law_candidates(&catalog, &self_join("t"));
    let once = law_candidates(&catalog, &scan("t", None));
    for law in COUNTING_LAWS {
        assert!(twice.contains(&counting_law(law, "t")), "no {law}(t): {twice:#?}");
        let filtered = counting_law(law, "t").with("filtered", Value::Flag(true));
        assert!(once.contains(&filtered), "no filtered {law} copy over one scan: {once:#?}");
    }
    assert_eq!(filtered_copies(&twice, &COUNTING_LAWS), Vec::<&Call>::new(), "t is scanned twice");

    assert!(
        twice.contains(&summing_law("t", "a", "p0")),
        "no preserves_sum(t.a -> p0): {twice:#?}"
    );
    let filtered_sum = summing_law("t", "a", "a").with("filtered", Value::Flag(true));
    assert!(
        once.contains(&filtered_sum),
        "no filtered preserves_sum copy over one scan: {once:#?}"
    );
    assert_eq!(filtered_copies(&twice, &[SUMMING_LAW]), Vec::<&Call>::new(), "t is scanned twice");
}

#[test]
fn candidates_leave_out_laws_duckdb_cannot_judge() {
    let catalog = catalog(vec![table_schema("t", vec![numeric_col("x", true)])]);
    let mut offered = law_candidates(&catalog, &scan("t", None));
    offered.extend(axiom_candidates(&catalog));
    let unjudged: Vec<&Call> =
        offered.iter().filter(|call| call.law().as_str() == "finite").collect();
    assert_eq!(unjudged, Vec::<&Call>::new());
}
