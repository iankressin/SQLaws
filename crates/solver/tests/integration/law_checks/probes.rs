use std::cell::RefCell;
use std::slice;

use proptest::prelude::{BoxedStrategy, any};
use proptest::test_runner::TestRunner;
use sqlws_solver::verify_in_domain;

use super::duck::probe_row_counts;
use crate::fuzz::r#gen::{
    FuzzCase, join_aggregate_case_strategy, join_case_strategy, single_table_case_strategy,
};
use crate::fuzz::sample::sample_valid_datasets;
use crate::fuzz_oracle::fuzz_config;
use crate::oracle::{
    DuckDbSession, check_schema_and_axioms, duckdb_input_domain, normalize_inputs,
};
use crate::support::prelude::*;

const PROVEN_SAMPLE_COUNT: usize = 25;

fn run_probe_suite(default_cases: u32, case_strategy: BoxedStrategy<FuzzCase>) {
    let session = RefCell::new(DuckDbSession::open().expect("DuckDB session must initialize"));
    let mut runner = TestRunner::new(fuzz_config(file!(), default_cases));
    let strategy = (case_strategy, any::<u64>());
    runner
        .run(&strategy, |(case, sample_seed)| {
            assert_registry_probes(&case, sample_seed, &mut session.borrow_mut());
            Ok(())
        })
        .unwrap_or_else(|err| panic!("registry probe suite failed:\n{err}"));
}

fn assert_registry_probes(case: &FuzzCase, sample_seed: u64, session: &mut DuckDbSession) {
    let bound = case.bound_spec();
    let results = verify_in_domain(&case.plan, &bound.spec, duckdb_input_domain())
        .unwrap_or_else(|err| panic!("verify_in_domain failed: {err:?}\n{}", case.fmt_context()));
    assert_eq!(
        results.len(),
        bound.spec.laws.len(),
        "one result per law claim:\n{}\nresults: {results:#?}",
        case.fmt_context(),
    );
    let mut proven = Vec::new();
    for ((law, claim), result) in bound.law_calls.iter().zip(&bound.spec.laws).zip(&results) {
        match &result.outcome {
            Outcome::Violated { counterexample, witness } => {
                let violation = Violation { law, claim, counterexample, witness };
                assert_violated_claim(case, &violation, session);
            }
            Outcome::Proven { .. } => proven.push(claim),
        }
    }
    if !proven.is_empty() {
        assert_proven_claims(case, &proven, sample_seed, session);
    }
}

struct Violation<'a> {
    law: &'a Call,
    claim: &'a Claim,
    counterexample: &'a Counterexample,
    witness: &'a Witness,
}

fn assert_violated_claim(case: &FuzzCase, violation: &Violation<'_>, session: &mut DuckDbSession) {
    let Violation { law, claim, counterexample, witness } = violation;
    let context = || {
        format!(
            "{}\nlaw: {law:?}\nclaim: {claim:#?}\ncounterexample: {counterexample:#?}\nwitness: {witness:#?}",
            case.fmt_context()
        )
    };
    if let Err(err) = check_schema_and_axioms(&case.spec, &counterexample.inputs) {
        panic!("counterexample breaks the schema or an axiom: {err:?}\n{}", context());
    }
    let inputs = normalize_inputs(&case.spec.catalog, &counterexample.inputs);
    let counts = probe_row_counts(session, &case.spec.catalog, claim, slice::from_ref(&inputs));
    let witnessed = counts.first().and_then(|probe_counts| probe_counts.get(witness.probe));
    assert!(
        witnessed.is_some_and(|count| *count >= 1),
        "DuckDB finds no row for probe #{} on the counterexample: {counts:?}\n{}",
        witness.probe,
        context(),
    );
    assert_eq!(
        case.spec.law_holds(&case.plan, law, &inputs, &counterexample.output),
        Ok(false),
        "holds must reject the counterexample\n{}",
        context(),
    );
}

fn assert_proven_claims(
    case: &FuzzCase,
    proven: &[&Claim],
    sample_seed: u64,
    session: &mut DuckDbSession,
) {
    let datasets = sample_valid_datasets(
        &case.spec,
        case.spec.max_bound.get(),
        sample_seed,
        PROVEN_SAMPLE_COUNT,
        |dataset| check_schema_and_axioms(&case.spec, dataset).is_ok(),
    );
    assert!(!datasets.is_empty(), "the sampler returned no dataset:\n{}", case.fmt_context());
    for claim in proven {
        let counts = probe_row_counts(session, &case.spec.catalog, claim, &datasets);
        assert_eq!(counts.len(), datasets.len(), "one count row per dataset for {claim:#?}");
        for (dataset, probe_counts) in datasets.iter().zip(&counts) {
            assert!(
                probe_counts.iter().all(|count| *count == 0),
                "a probe of a proven claim finds rows: {probe_counts:?}\n{}\nclaim: {claim:#?}\ndataset: {dataset:#?}",
                case.fmt_context(),
            );
        }
    }
}

#[test]
fn registry_probes_single_table() {
    run_probe_suite(16, single_table_case_strategy());
}

#[test]
fn registry_probes_join() {
    run_probe_suite(12, join_case_strategy());
}

#[test]
fn registry_probes_join_aggregate() {
    run_probe_suite(10, join_aggregate_case_strategy());
}
