#![cfg(test)]

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::io::Write;
use std::ops::RangeBounds;
use std::process::{Command, Output, Stdio};

use sqlws::ExitStatus;

const SCHEMA_PATH: &str = "tests/fixtures/schema.toml";
const LEGACY_LAWS_SCHEMA_PATH: &str = "tests/fixtures/invalid_schema_legacy_laws.toml";
const AXIOM_UNKNOWN_KIND_SCHEMA_PATH: &str = "tests/fixtures/schema_axiom_unknown_kind.toml";
const AXIOM_UNKNOWN_FIELD_SCHEMA_PATH: &str = "tests/fixtures/schema_axiom_unknown_field.toml";
const PASSING_QUERY_PATH: &str = "tests/fixtures/passing_order_totals.sql";
const FAILING_QUERY_PATH: &str = "tests/fixtures/failing_left_join_fanout.sql";
const GROUPED_FANOUT_QUERY_PATH: &str = "tests/fixtures/failing_grouped_order_totals.sql";
const BOUND_OVERRIDE_QUERY_PATH: &str = "tests/fixtures/bound_override.sql";
const BAD_LAW_COLUMN_QUERY_PATH: &str = "tests/fixtures/bad_law_column.sql";
const UNKNOWN_LAW_QUERY_PATH: &str = "tests/fixtures/unknown_law.sql";
const LAW_WITHOUT_LAW_FORM_QUERY_PATH: &str = "tests/fixtures/law_without_law_form.sql";
const NO_LAWS_QUERY_PATH: &str = "tests/fixtures/no_laws.sql";
const UNSUPPORTED_CTE_QUERY_PATH: &str = "tests/fixtures/unsupported_cte.sql";
const CTE_QUERY_PATH: &str = "tests/fixtures/cte_paid_orders.sql";

const TEMPORAL_SCHEMA_PATH: &str = "tests/fixtures/schema_temporal.toml";
const TEMPORAL_NO_KEY_SCHEMA_PATH: &str = "tests/fixtures/schema_temporal_no_key.toml";
const EVENTS_SCHEMA_PATH: &str = "tests/fixtures/schema_events.toml";
const EVENTS_DMY_SCHEMA_PATH: &str = "tests/fixtures/schema_events_dmy.toml";
const EVENTS_KOLKATA_SCHEMA_PATH: &str = "tests/fixtures/schema_events_kolkata.toml";
const EVENTS_SAO_PAULO_SCHEMA_PATH: &str = "tests/fixtures/schema_events_sao_paulo.toml";
const EVENTS_NEW_YORK_SCHEMA_PATH: &str = "tests/fixtures/schema_events_new_york.toml";
const EVENTS_UNKNOWN_ZONE_SCHEMA_PATH: &str = "tests/fixtures/schema_events_unknown_zone.toml";
const SESSION_DST_GAP_QUERY_PATH: &str = "tests/fixtures/session_dst_gap.sql";
const UNKNOWN_ZONE_LITERAL_QUERY_PATH: &str = "tests/fixtures/temporal_unknown_zone_literal.sql";
const BTC_WEEK_QUERY_PATH: &str = "tests/fixtures/temporal_btc_week.sql";
const EVENTS_WEEK_QUERY_PATH: &str = "tests/fixtures/temporal_events_week.sql";
const SESSION_DATE_ORDER_QUERY_PATH: &str = "tests/fixtures/session_date_order.sql";
const SESSION_TIME_ZONE_QUERY_PATH: &str = "tests/fixtures/session_time_zone.sql";
const INVALID_TIMESTAMP_QUERY_PATH: &str = "tests/fixtures/temporal_invalid_timestamp.sql";
const INVERTED_RANGE_QUERY_PATH: &str = "tests/fixtures/temporal_inverted_range.sql";
const NAMED_ZONE_LITERAL_QUERY_PATH: &str = "tests/fixtures/temporal_named_zone_literal.sql";
const NOW_QUERY_PATH: &str = "tests/fixtures/temporal_now.sql";
const MIXED_COLUMN_TYPES_QUERY_PATH: &str = "tests/fixtures/temporal_mixed_column_types.sql";

const JOIN_USING_SCHEMA_PATH: &str = "tests/fixtures/schema_join_using.toml";
const JOIN_USING_PASSING_QUERY_PATH: &str = "tests/fixtures/join_using_passing.sql";
const JOIN_USING_LEFT_FANOUT_QUERY_PATH: &str = "tests/fixtures/join_using_left_fanout.sql";
const JOIN_USING_ANTI_JOIN_QUERY_PATH: &str = "tests/fixtures/join_using_anti_join.sql";
const JOIN_USING_ALIAS_QUERY_PATH: &str = "tests/fixtures/join_using_alias.sql";
const JOIN_USING_NULLABLE_KEY_QUERY_PATH: &str = "tests/fixtures/join_using_nullable_key.sql";
const JOIN_USING_NULLABLE_INNER_QUERY_PATH: &str = "tests/fixtures/join_using_nullable_inner.sql";
const JOIN_USING_INVALID_MISSING_QUERY_PATH: &str = "tests/fixtures/join_using_invalid_missing.sql";
const JOIN_USING_INVALID_AMBIGUOUS_QUERY_PATH: &str =
    "tests/fixtures/join_using_invalid_ambiguous.sql";
const JOIN_USING_INVALID_DUPLICATE_QUERY_PATH: &str =
    "tests/fixtures/join_using_invalid_duplicate.sql";

const NUMERIC_SCHEMA_PATH: &str = "tests/fixtures/schema_numeric.toml";
const NUMERIC_STOCK_SCHEMA_PATH: &str = "tests/fixtures/schema_numeric_stock.toml";
const INT_STOCK_SCHEMA_PATH: &str = "tests/fixtures/schema_int_stock.toml";
const UNCONSTRAINED_NUMERIC_SCHEMA_PATH: &str = "tests/fixtures/schema_numeric_unconstrained.toml";
const INVALID_TYPMOD_SCHEMA_PATH: &str = "tests/fixtures/schema_numeric_invalid_typmod.toml";
const QUANTITY_TOTALS_QUERY_PATH: &str = "tests/fixtures/numeric_quantity_totals.sql";
const NUMERIC_FANOUT_QUERY_PATH: &str = "tests/fixtures/numeric_left_join_fanout.sql";
const NUMERIC_EMPTY_SUM_QUERY_PATH: &str = "tests/fixtures/numeric_empty_sum.sql";
const NAN_QUANTITY_QUERY_PATH: &str = "tests/fixtures/numeric_nan_quantity.sql";
const EXACT_EQUALITY_QUERY_PATH: &str = "tests/fixtures/numeric_exact_equality.sql";
const ONE_THIRD_QUERY_PATH: &str = "tests/fixtures/numeric_one_third.sql";
const ONE_HALF_QUERY_PATH: &str = "tests/fixtures/numeric_one_half.sql";
const INVALID_NUMERIC_LITERAL_QUERY_PATH: &str = "tests/fixtures/numeric_invalid_literal.sql";
const NUMERIC_FIELD_OVERFLOW_QUERY_PATH: &str = "tests/fixtures/numeric_field_overflow.sql";
const NUMERIC_CAST_TO_BOOL_QUERY_PATH: &str = "tests/fixtures/numeric_cast_to_bool.sql";

const OPAQUE_SCHEMA_PATH: &str = "tests/fixtures/schema_opaque.toml";
const OPAQUE_JOIN_UNIQUE_QUERY_PATH: &str = "tests/fixtures/opaque_join_unique.sql";
const OPAQUE_JOIN_FANOUT_QUERY_PATH: &str = "tests/fixtures/opaque_join_fanout.sql";
const OPAQUE_UUID_LITERAL_QUERY_PATH: &str = "tests/fixtures/opaque_uuid_literal.sql";

struct CliRun {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn run_cli(args: &[&str]) -> CliRun {
    let mut out = Vec::new();
    let mut err_out = Vec::new();
    let status = sqlws::run(args.iter().copied(), &mut out, &mut err_out);
    let stdout = String::from_utf8(out).expect("stdout should be valid UTF-8");
    let stderr = String::from_utf8(err_out).expect("stderr should be valid UTF-8");
    CliRun { status, stdout, stderr }
}

fn assert_all_outcomes_have_variant(file: &serde_json::Value, variant: &str) {
    let results = file["results"].as_array().expect("results should be a JSON array");
    assert!(!results.is_empty(), "expected at least one law result");
    assert!(
        results.iter().all(|entry| entry["outcome"].get(variant).is_some()),
        "expected every result to have outcome `{variant}`, got: {results:?}",
    );
    let described = variant == "Violated";
    assert!(
        results.iter().all(|entry| entry["violation"].is_string() == described),
        "expected a violation sentence exactly on violated results, got: {results:?}",
    );
}

fn run_check(schema: &str, format: &str, query: &str) -> CliRun {
    run_cli(&["sqlws", "check", "--schema", schema, "--format", format, query])
}

fn run_check_json(schema: &str, query: &str) -> (ExitStatus, serde_json::Value) {
    let run = run_check(schema, "json", query);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    let report = serde_json::from_str(&run.stdout).expect("stdout should be valid JSON");
    (run.status, report)
}

fn law_results(report: &serde_json::Value) -> &[serde_json::Value] {
    report["files"][0]["results"].as_array().expect("results should be a JSON array")
}

fn outcome_names(report: &serde_json::Value) -> Vec<&str> {
    law_results(report)
        .iter()
        .map(|result| {
            let outcome = result["outcome"].as_object().expect("outcome should be a JSON object");
            outcome.keys().next().expect("outcome should name its variant").as_str()
        })
        .collect()
}

fn violated_output_columns(result: &serde_json::Value) -> Vec<&str> {
    result["outcome"]["Violated"]["counterexample"]["output"]["columns"]
        .as_array()
        .expect("output columns should be a JSON array")
        .iter()
        .map(|name| name.as_str().expect("column name should be a JSON string"))
        .collect()
}

fn violated_output_cells<'a>(
    result: &'a serde_json::Value,
    column: &str,
) -> Vec<&'a serde_json::Value> {
    let output = &result["outcome"]["Violated"]["counterexample"]["output"];
    let columns = output["columns"].as_array().expect("output columns should be a JSON array");
    let index = columns
        .iter()
        .position(|name| name == column)
        .unwrap_or_else(|| panic!("output should have column `{column}`, got: {columns:?}"));
    let rows = output["rows"].as_array().expect("output rows should be a JSON array");
    assert!(!rows.is_empty(), "a violated law should have output rows");
    rows.iter().map(|row| &row["cells"][index]).collect()
}

fn violated_output_column(
    result: &serde_json::Value,
    column: &str,
    cell_type: &str,
) -> Vec<String> {
    typed_column_values(
        &result["outcome"]["Violated"]["counterexample"]["output"],
        column,
        cell_type,
    )
}

fn violated_input_column(
    result: &serde_json::Value,
    table: &str,
    column: &str,
    cell_type: &str,
) -> Vec<String> {
    typed_column_values(
        &result["outcome"]["Violated"]["counterexample"]["inputs"][table],
        column,
        cell_type,
    )
}

fn typed_column_values(instance: &serde_json::Value, column: &str, cell_type: &str) -> Vec<String> {
    let columns = instance["columns"].as_array().expect("table columns should be a JSON array");
    let index = columns
        .iter()
        .position(|name| name == column)
        .unwrap_or_else(|| panic!("table should have column `{column}`, got: {columns:?}"));
    let rows = instance["rows"].as_array().expect("table rows should be a JSON array");
    assert!(!rows.is_empty(), "a counterexample table should have rows: {instance}");
    rows.iter()
        .map(|row| {
            let cell = &row["cells"][index];
            let value = cell[cell_type].as_str();
            value.unwrap_or_else(|| panic!("`{column}` should hold {cell_type}, got: {cell}"))
        })
        .map(str::to_owned)
        .collect()
}

fn utc_wall_clocks(timestamptz_values: &[String]) -> Vec<String> {
    timestamptz_values
        .iter()
        .map(|value| {
            let wall_clock = value.strip_suffix("+00");
            wall_clock.unwrap_or_else(|| panic!("`{value}` should render in UTC as `...+00`"))
        })
        .map(str::to_owned)
        .collect()
}

fn assert_iso_values_within(values: &[String], range: &(impl RangeBounds<&'static str> + Debug)) {
    for value in values {
        assert!(!value.ends_with(" BC"), "`{value}` should be an AD value");
        assert!(range.contains(&value.as_str()), "`{value}` should lie in {range:?}");
    }
}

fn check_error_stderr(schema: &str, query: &str, message: &str) -> String {
    let run = run_cli(&["sqlws", "check", "--schema", schema, query]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains(message), "expected `{message}` in stderr, got: {}", run.stderr);
    assert!(run.stderr.contains(query), "expected `{query}` in stderr, got: {}", run.stderr);
    run.stderr
}

fn run_binary(args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_sqlws"))
        .args(args)
        .output()
        .expect("sqlws binary should execute");
    let stdout = String::from_utf8(output.stdout).expect("stdout should be valid UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("stderr should be valid UTF-8");
    (output.status.code(), stdout, stderr)
}

fn check_with_stdin(args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sqlws"))
        .args(["check", "--schema", SCHEMA_PATH])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sqlws should start");
    child.stdin.take().unwrap().write_all(input).expect("should send the query");
    child.wait_with_output().expect("sqlws should finish")
}

#[test]
fn stdin_accepts_annotated_sql_and_reports_json() {
    let output = check_with_stdin(
        &["--format", "json", "-"],
        b"-- @bound 2\n-- @law unique(order_id)\nSELECT order_id FROM orders",
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["files"][0]["query"], "<stdin>");
    assert_eq!(report["files"][0]["bound"], 2);
    assert_all_outcomes_have_variant(&report["files"][0], "Proven");
}

#[test]
fn stdin_preserves_file_order_and_respects_the_cli_bound() {
    let output = check_with_stdin(
        &[PASSING_QUERY_PATH, "-", FAILING_QUERY_PATH, "--bound", "2"],
        include_bytes!("fixtures/bound_override.sql"),
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let headers: Vec<_> = stdout.lines().filter(|line| line.starts_with("==>")).collect();
    assert_eq!(
        headers,
        [PASSING_QUERY_PATH, "<stdin>", FAILING_QUERY_PATH]
            .map(|path| format!("==> {path} (bound: 2)"))
    );
}

#[test]
fn invalid_stdin_reports_the_source_without_partial_json() {
    let output = check_with_stdin(
        &["--format", "json", PASSING_QUERY_PATH, "-"],
        include_bytes!("fixtures/bad_law_column.sql"),
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("<stdin>") && stderr.contains("ordr_id"), "{stderr}");
}

#[test]
fn non_utf8_stdin_reports_a_query_read_error() {
    let output = check_with_stdin(&["-"], &[0xff]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("failed to read query `<stdin>`"), "{stderr}");
}

#[test]
fn repeated_stdin_is_rejected_before_reading_the_schema() {
    let (code, stdout, stderr) = run_binary(&["check", "--schema", "missing.toml", "-", "-"]);
    assert_eq!(code, Some(2));
    assert!(stdout.is_empty());
    assert!(stderr.contains("stdin") && stderr.contains("only once"), "{stderr}");
}

#[test]
fn query_flag_accepts_leading_directives_and_trailing_options() {
    let (code, stdout, stderr) = run_binary(&[
        "check",
        "--schema",
        SCHEMA_PATH,
        "--query",
        "-- @law unique(order_id)\nSELECT order_id FROM payments",
        "--bound",
        "2",
        "--format",
        "json",
    ]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.is_empty());
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["files"][0]["query"], "<query>");
    assert_eq!(report["files"][0]["bound"], 2);
    assert_all_outcomes_have_variant(&report["files"][0], "Violated");
}

#[test]
fn query_flag_requires_laws_and_identifies_the_source() {
    let run =
        run_cli(&["sqlws", "check", "--schema", SCHEMA_PATH, "--query", "SELECT * FROM orders"]);
    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty());
    assert!(
        run.stderr.contains("<query>") && run.stderr.contains("law directive"),
        "{}",
        run.stderr
    );
}

#[test]
fn query_flag_cannot_be_combined_with_other_inputs() {
    let sql = include_str!("fixtures/passing_order_totals.sql");
    for extra in [&[PASSING_QUERY_PATH][..], &["-"], &["--query", sql]] {
        let mut args = vec!["sqlws", "check", "--schema", SCHEMA_PATH, "--query", sql];
        args.extend_from_slice(extra);
        let run = run_cli(&args);
        assert_eq!(run.status, ExitStatus::Error);
        assert!(run.stdout.is_empty());
        assert!(run.stderr.contains("--query"), "{}", run.stderr);
    }
}

#[test]
fn single_file_all_pass_text() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        SCHEMA_PATH,
        "--format",
        "text",
        PASSING_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Pass);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    assert!(run.stdout.contains(PASSING_QUERY_PATH));
    assert!(run.stdout.contains("(bound: 3)"));
    assert!(run.stdout.contains("PASS"));
    assert!(run.stdout.contains("[proven up to 3 rows/table]"));
    assert!(!run.stdout.contains("FAIL"));

    insta::assert_snapshot!("single_file_pass_text", run.stdout);
}

#[test]
fn quickstart_grouping_can_double_count_revenue_even_with_unique_ids() {
    for (query, status, sum_outcome) in [
        (PASSING_QUERY_PATH, ExitStatus::Pass, "Proven"),
        (GROUPED_FANOUT_QUERY_PATH, ExitStatus::Violated, "Violated"),
    ] {
        let (actual, report) = run_check_json(SCHEMA_PATH, query);
        assert_eq!(actual, status, "{query}");
        let labels: Vec<_> = law_results(&report)
            .iter()
            .map(|result| result["label"]["text"].as_str().unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "unique(order_id)",
                "not_null(order_id)",
                "preserves_sum(public.orders.amount -> total_amount)",
            ],
            "{query}"
        );
        assert_eq!(outcome_names(&report), ["Proven", "Proven", sum_outcome], "{query}");
    }
}

#[test]
fn multi_file_mixed_pass_and_fail_text() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        SCHEMA_PATH,
        PASSING_QUERY_PATH,
        FAILING_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    assert!(run.stdout.contains(PASSING_QUERY_PATH));
    assert!(run.stdout.contains(FAILING_QUERY_PATH));
    assert!(run.stdout.contains("PASS"));
    assert!(run.stdout.contains("FAIL"));
    assert!(run.stdout.contains("Input table: public.orders"));
    assert!(run.stdout.contains("Input table: public.payments"));
    assert!(run.stdout.contains("Query output"));

    insta::assert_snapshot!("multi_file_mixed_text", run.stdout);
}

#[test]
fn cli_bound_overrides_directive_bound() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        SCHEMA_PATH,
        "--bound",
        "2",
        BOUND_OVERRIDE_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Pass);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    assert!(run.stdout.contains(BOUND_OVERRIDE_QUERY_PATH));
    assert!(run.stdout.contains("(bound: 2)"));
    assert!(run.stdout.contains("[proven up to 2 rows/table]"));
    assert!(!run.stdout.contains("(bound: 4)"));
}

#[test]
fn multi_file_json_output() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        SCHEMA_PATH,
        "--format",
        "json",
        PASSING_QUERY_PATH,
        FAILING_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);

    let report: serde_json::Value =
        serde_json::from_slice(run.stdout.as_bytes()).expect("stdout should be valid JSON");
    assert_eq!(report["schema"], SCHEMA_PATH);

    let files = report["files"].as_array().expect("files should be a JSON array");
    assert_eq!(files.len(), 2);

    assert_eq!(files[0]["query"], PASSING_QUERY_PATH);
    assert_eq!(files[0]["bound"], 3);
    assert_all_outcomes_have_variant(&files[0], "Proven");

    assert_eq!(files[1]["query"], FAILING_QUERY_PATH);
    assert_eq!(files[1]["bound"], 3);
    assert_all_outcomes_have_variant(&files[1], "Violated");
}

#[test]
fn cte_joined_on_shared_column_name_verifies_each_law() {
    let run =
        run_cli(&["sqlws", "check", "--schema", SCHEMA_PATH, "--format", "json", CTE_QUERY_PATH]);

    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    let report: serde_json::Value =
        serde_json::from_slice(run.stdout.as_bytes()).expect("stdout should be valid JSON");
    let results = &report["files"][0]["results"];
    assert!(results[0]["outcome"].get("Proven").is_some(), "unique: {results}");
    assert!(results[1]["outcome"].get("Violated").is_some(), "preserves_sum: {results}");
}

#[test]
fn bad_law_column_reports_miette_span_on_line_3() {
    let run = run_cli(&["sqlws", "check", "--schema", SCHEMA_PATH, BAD_LAW_COLUMN_QUERY_PATH]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("ordr_id"));
    assert!(run.stderr.contains(BAD_LAW_COLUMN_QUERY_PATH));

    insta::assert_snapshot!("bad_law_column_stderr", run.stderr);
}

#[test]
fn unknown_law_reports_the_directive_laws() {
    let stderr = check_error_stderr(SCHEMA_PATH, UNKNOWN_LAW_QUERY_PATH, "unknown law `uniq`");
    insta::assert_snapshot!("unknown_law_stderr", stderr);
}

#[test]
fn law_without_a_law_form_is_rejected() {
    let stderr = check_error_stderr(SCHEMA_PATH, LAW_WITHOUT_LAW_FORM_QUERY_PATH, "`foreign_key`");
    insta::assert_snapshot!("law_without_law_form_stderr", stderr);
}

#[test]
fn legacy_laws_in_schema_reports_miette_error() {
    let run = run_cli(&["sqlws", "check", "--schema", LEGACY_LAWS_SCHEMA_PATH, PASSING_QUERY_PATH]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("laws"));
    assert!(run.stderr.contains(LEGACY_LAWS_SCHEMA_PATH));

    insta::assert_snapshot!("invalid_schema_legacy_laws_stderr", run.stderr);
}

#[test]
fn axiom_of_unknown_kind_is_rejected() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        AXIOM_UNKNOWN_KIND_SCHEMA_PATH,
        PASSING_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("unknown variant `uniq`"), "{}", run.stderr);
    assert!(run.stderr.contains(AXIOM_UNKNOWN_KIND_SCHEMA_PATH));

    insta::assert_snapshot!("axiom_unknown_kind_stderr", run.stderr);
}

#[test]
fn axiom_with_unknown_field_is_rejected() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        AXIOM_UNKNOWN_FIELD_SCHEMA_PATH,
        PASSING_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("unknown field `extra_axiom_key`"), "{}", run.stderr);
    assert!(run.stderr.contains(AXIOM_UNKNOWN_FIELD_SCHEMA_PATH));

    insta::assert_snapshot!("axiom_unknown_field_stderr", run.stderr);
}

#[test]
fn zero_law_directives_fails_with_exit_2() {
    let run = run_cli(&["sqlws", "check", "--schema", SCHEMA_PATH, NO_LAWS_QUERY_PATH]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("law directive"));
}

#[test]
fn unsupported_cte_reports_miette_error() {
    let run = run_cli(&["sqlws", "check", "--schema", SCHEMA_PATH, UNSUPPORTED_CTE_QUERY_PATH]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("WITH"));
    assert!(run.stderr.contains(UNSUPPORTED_CTE_QUERY_PATH));

    insta::assert_snapshot!("unsupported_cte_stderr", run.stderr);
}

#[test]
fn missing_file_paths_fail_with_exit_2() {
    let missing_query = "tests/fixtures/does_not_exist.sql";
    let query_run = run_cli(&["sqlws", "check", "--schema", SCHEMA_PATH, missing_query]);
    assert_eq!(query_run.status, ExitStatus::Error);
    assert!(query_run.stdout.is_empty(), "expected empty stdout, got: {}", query_run.stdout);
    assert!(!query_run.stderr.is_empty());
    assert!(query_run.stderr.contains(missing_query));

    let missing_schema = "tests/fixtures/missing_schema.toml";
    let schema_run = run_cli(&["sqlws", "check", "--schema", missing_schema, PASSING_QUERY_PATH]);
    assert_eq!(schema_run.status, ExitStatus::Error);
    assert!(schema_run.stdout.is_empty(), "expected empty stdout, got: {}", schema_run.stdout);
    assert!(!schema_run.stderr.is_empty());
    assert!(schema_run.stderr.contains(missing_schema));
}

#[test]
fn compiled_binary_smoke_test() {
    let (pass_code, pass_stdout, pass_stderr) =
        run_binary(&["check", "--schema", SCHEMA_PATH, PASSING_QUERY_PATH]);
    assert_eq!(pass_code, Some(0));
    assert!(pass_stderr.is_empty(), "expected empty stderr, got: {pass_stderr}");
    assert!(pass_stdout.contains("PASS"));

    let (fail_code, fail_stdout, fail_stderr) =
        run_binary(&["check", "--schema", SCHEMA_PATH, FAILING_QUERY_PATH]);
    assert_eq!(fail_code, Some(1));
    assert!(fail_stderr.is_empty(), "expected empty stderr, got: {fail_stderr}");
    assert!(fail_stdout.contains("FAIL"));
}

#[test]
fn multi_file_json_emits_no_partial_output_when_second_query_fails() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        SCHEMA_PATH,
        "--format",
        "json",
        PASSING_QUERY_PATH,
        BAD_LAW_COLUMN_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("ordr_id"));
}

#[test]
fn zero_bound_cli_flag_fails_with_exit_2() {
    let run =
        run_cli(&["sqlws", "check", "--schema", SCHEMA_PATH, "--bound", "0", PASSING_QUERY_PATH]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("bound must be at least 1"));
    assert!(!run.stderr.contains(PASSING_QUERY_PATH));

    let missing_schema = "tests/fixtures/missing_schema.toml";
    let early_run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        missing_schema,
        "--bound",
        "0",
        PASSING_QUERY_PATH,
    ]);

    assert_eq!(early_run.status, ExitStatus::Error);
    assert!(early_run.stdout.is_empty(), "expected empty stdout, got: {}", early_run.stdout);
    assert!(early_run.stderr.contains("bound must be at least 1"));
    assert!(!early_run.stderr.contains(missing_schema));
    assert!(!early_run.stderr.contains(PASSING_QUERY_PATH));
}

#[test]
fn btc_week_query_proves_laws_given_token_open_time_key() {
    let run = run_check(TEMPORAL_SCHEMA_PATH, "text", BTC_WEEK_QUERY_PATH);

    assert_eq!(run.status, ExitStatus::Pass);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    assert!(run.stdout.contains("PASS  unique(open_time)  [proven up to 3 rows/table]"));
    assert!(run.stdout.contains("PASS  not_null(open_time)  [proven up to 3 rows/table]"));
    assert!(!run.stdout.contains("FAIL"));
}

#[test]
fn btc_week_query_without_key_violates_unique_open_time_text() {
    let run = run_check(TEMPORAL_NO_KEY_SCHEMA_PATH, "text", BTC_WEEK_QUERY_PATH);

    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    assert!(run.stdout.contains("FAIL  unique(open_time)"));
    assert!(run.stdout.contains("PASS  not_null(open_time)  [proven up to 3 rows/table]"));
    assert!(run.stdout.contains("Input table: public.int_binance_token_prices"));

    insta::assert_snapshot!("temporal_btc_week_violated_text", run.stdout);
}

#[test]
fn btc_week_query_without_key_json_counterexample_lies_in_filter_range() {
    let run = run_check(TEMPORAL_NO_KEY_SCHEMA_PATH, "json", BTC_WEEK_QUERY_PATH);

    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    let report: serde_json::Value =
        serde_json::from_str(&run.stdout).expect("stdout should be valid JSON");
    assert_eq!(outcome_names(&report), ["Violated", "Proven"]);
    let [unique_open_time, _] = law_results(&report) else {
        panic!("expected two law results, got: {report}");
    };
    let tokens = violated_output_column(unique_open_time, "token", "Text");
    assert!(tokens.iter().all(|token| token == "BTC"), "tokens should be BTC, got: {tokens:?}");
    let open_times =
        utc_wall_clocks(&violated_output_column(unique_open_time, "open_time", "TimestampTz"));
    assert_iso_values_within(&open_times, &("2026-11-01 00:00:00".."2026-11-08 00:00:00"));

    insta::assert_snapshot!("temporal_btc_week_violated_json", run.stdout);
}

#[test]
fn btc_week_query_exit_codes_from_compiled_binary() {
    let (pass_code, pass_stdout, _) =
        run_binary(&["check", "--schema", TEMPORAL_SCHEMA_PATH, BTC_WEEK_QUERY_PATH]);
    assert_eq!(pass_code, Some(0), "stdout: {pass_stdout}");

    let (fail_code, fail_stdout, _) =
        run_binary(&["check", "--schema", TEMPORAL_NO_KEY_SCHEMA_PATH, BTC_WEEK_QUERY_PATH]);
    assert_eq!(fail_code, Some(1), "stdout: {fail_stdout}");

    let (error_code, _, error_stderr) =
        run_binary(&["check", "--schema", TEMPORAL_SCHEMA_PATH, INVERTED_RANGE_QUERY_PATH]);
    assert_eq!(error_code, Some(2), "stderr: {error_stderr}");
}

#[test]
fn date_and_timestamp_columns_with_between_casts_and_range_literal() {
    let run = run_check(EVENTS_SCHEMA_PATH, "text", EVENTS_WEEK_QUERY_PATH);
    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    insta::assert_snapshot!("temporal_events_week_text", run.stdout);

    let (status, report) = run_check_json(EVENTS_SCHEMA_PATH, EVENTS_WEEK_QUERY_PATH);
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Proven"]);
    let [unique_event_day, _] = law_results(&report) else {
        panic!("expected two law results, got: {report}");
    };
    let event_days = violated_output_column(unique_event_day, "event_day", "Date");
    assert_iso_values_within(&event_days, &("2026-11-01"..="2026-11-07"));
    let logged_ats = violated_output_column(unique_event_day, "logged_at", "Timestamp");
    assert_iso_values_within(&logged_ats, &("2026-11-01 08:00:00".."2026-11-02 00:00:00"));
    let seen_ats =
        utc_wall_clocks(&violated_output_column(unique_event_day, "seen_at", "TimestampTz"));
    assert_iso_values_within(&seen_ats, &("2026-11-01 00:00:00".."2026-11-08 00:00:00"));
}

#[test]
fn session_date_order_decides_numeric_date_literals() {
    let (default_status, default_report) =
        run_check_json(EVENTS_SCHEMA_PATH, SESSION_DATE_ORDER_QUERY_PATH);
    assert_eq!(default_status, ExitStatus::Pass);
    assert_eq!(outcome_names(&default_report), ["Proven"]);

    let (dmy_status, dmy_report) =
        run_check_json(EVENTS_DMY_SCHEMA_PATH, SESSION_DATE_ORDER_QUERY_PATH);
    assert_eq!(dmy_status, ExitStatus::Violated);
    assert_eq!(outcome_names(&dmy_report), ["Violated"]);
    let [unique_event_day] = law_results(&dmy_report) else {
        panic!("expected one law result, got: {dmy_report}");
    };
    let event_days = violated_output_column(unique_event_day, "event_day", "Date");
    assert_iso_values_within(&event_days, &("2026-02-03"..="2026-03-02"));
}

#[test]
fn session_time_zone_shifts_date_to_timestamptz_coercion() {
    let (utc_status, utc_report) = run_check_json(EVENTS_SCHEMA_PATH, SESSION_TIME_ZONE_QUERY_PATH);
    assert_eq!(utc_status, ExitStatus::Pass);
    assert_eq!(outcome_names(&utc_report), ["Proven"]);

    let (kolkata_status, kolkata_report) =
        run_check_json(EVENTS_KOLKATA_SCHEMA_PATH, SESSION_TIME_ZONE_QUERY_PATH);
    assert_eq!(kolkata_status, ExitStatus::Violated);
    assert_eq!(outcome_names(&kolkata_report), ["Violated"]);
    let [unique_event_day] = law_results(&kolkata_report) else {
        panic!("expected one law result, got: {kolkata_report}");
    };
    let seen_ats =
        utc_wall_clocks(&violated_output_column(unique_event_day, "seen_at", "TimestampTz"));
    assert_iso_values_within(&seen_ats, &("2026-10-31 18:30:00".."2026-11-01 00:00:00"));
}

#[test]
fn session_named_time_zone_resolves_through_the_bundled_tzdb() {
    let (date_status, _) =
        run_check_json(EVENTS_SAO_PAULO_SCHEMA_PATH, SESSION_DATE_ORDER_QUERY_PATH);
    assert_eq!(date_status, ExitStatus::Pass);

    let (zone_status, zone_report) =
        run_check_json(EVENTS_SAO_PAULO_SCHEMA_PATH, SESSION_TIME_ZONE_QUERY_PATH);
    assert_eq!(zone_status, ExitStatus::Pass);
    assert_eq!(outcome_names(&zone_report), ["Proven"]);
}

#[test]
fn session_dst_gap_keeps_both_local_windows_postgres_maps_into_the_instant_range() {
    let (status, report) = run_check_json(EVENTS_NEW_YORK_SCHEMA_PATH, SESSION_DST_GAP_QUERY_PATH);
    assert_eq!(status, ExitStatus::Violated);
    let [unique_event_day] = law_results(&report) else {
        panic!("expected one law result, got: {report}");
    };
    let gap_window = "2026-03-08 02:00:00".."2026-03-08 02:30:00";
    let daylight_window = "2026-03-08 03:00:00".."2026-03-08 03:30:00";
    for logged_at in violated_output_column(unique_event_day, "logged_at", "Timestamp") {
        let value = logged_at.as_str();
        assert!(
            gap_window.contains(&value) || daylight_window.contains(&value),
            "`{logged_at}` should be a New York wall clock that PostgreSQL maps into \
             [07:00, 07:30) UTC"
        );
    }
}

#[test]
fn unknown_session_time_zone_is_rejected_when_the_schema_loads() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        EVENTS_UNKNOWN_ZONE_SCHEMA_PATH,
        SESSION_TIME_ZONE_QUERY_PATH,
    ]);
    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(run.stderr.contains("invalid time_zone \"Mars/Olympus_Mons\""), "{}", run.stderr);
    insta::assert_snapshot!("session_unknown_time_zone_stderr", run.stderr);
}

#[test]
fn invalid_timestamp_literal_reports_span_on_literal() {
    let stderr = check_error_stderr(
        EVENTS_SCHEMA_PATH,
        INVALID_TIMESTAMP_QUERY_PATH,
        "date/time field value out of range: \"2026-02-30 08:00\"",
    );
    insta::assert_snapshot!("temporal_invalid_timestamp_stderr", stderr);
}

#[test]
fn inverted_tstzrange_bounds_report_span_on_range() {
    let stderr = check_error_stderr(
        TEMPORAL_SCHEMA_PATH,
        INVERTED_RANGE_QUERY_PATH,
        "range lower bound must be less than or equal to range upper bound",
    );
    insta::assert_snapshot!("temporal_inverted_range_stderr", stderr);
}

#[test]
fn named_time_zone_literal_resolves_through_the_bundled_tzdb() {
    let (status, report) = run_check_json(TEMPORAL_SCHEMA_PATH, NAMED_ZONE_LITERAL_QUERY_PATH);
    assert_eq!(status, ExitStatus::Pass);
    assert_eq!(outcome_names(&report), ["Proven"]);
}

#[test]
fn unknown_time_zone_literal_reports_span_on_literal() {
    let stderr = check_error_stderr(
        TEMPORAL_SCHEMA_PATH,
        UNKNOWN_ZONE_LITERAL_QUERY_PATH,
        "time zone \"mars/olympus_mons\" not recognized",
    );
    insta::assert_snapshot!("temporal_unknown_zone_literal_stderr", stderr);
}

#[test]
fn now_function_is_rejected_with_span() {
    let stderr = check_error_stderr(
        TEMPORAL_SCHEMA_PATH,
        NOW_QUERY_PATH,
        "`now`, which depends on the current time",
    );
    insta::assert_snapshot!("temporal_now_stderr", stderr);
}

#[test]
fn timestamp_and_timestamptz_columns_do_not_compare() {
    let stderr = check_error_stderr(
        EVENTS_SCHEMA_PATH,
        MIXED_COLUMN_TYPES_QUERY_PATH,
        "type mismatch in ordering comparison: expected TIMESTAMP, found TIMESTAMPTZ",
    );
    insta::assert_snapshot!("temporal_mixed_column_types_stderr", stderr);
}

#[test]
fn join_using_passing_proves_grouped_laws() {
    let run = run_check(SCHEMA_PATH, "text", JOIN_USING_PASSING_QUERY_PATH);
    assert_eq!(run.status, ExitStatus::Pass);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    assert!(run.stdout.contains("PASS  unique(order_id)  [proven up to 3 rows/table]"));
    assert!(run.stdout.contains("PASS  not_null(order_id)  [proven up to 3 rows/table]"));
    assert!(!run.stdout.contains("FAIL"));

    let (status, report) = run_check_json(SCHEMA_PATH, JOIN_USING_PASSING_QUERY_PATH);
    assert_eq!(status, ExitStatus::Pass);
    assert_eq!(outcome_names(&report), ["Proven", "Proven"]);
}

fn assert_has_duplicate_payment_rows(law_result: &serde_json::Value) {
    let bag_payment_rows =
        law_result["outcome"]["Violated"]["counterexample"]["inputs"]["public.payments"]["rows"]
            .as_array()
            .expect("payments input rows should be a JSON array");
    let distinct_payment_rows: BTreeSet<String> =
        bag_payment_rows.iter().map(serde_json::Value::to_string).collect();
    assert!(
        distinct_payment_rows.len() < bag_payment_rows.len(),
        "bag-semantics fanout counterexample should contain identical duplicate payments rows, \
         got: {bag_payment_rows:?}",
    );
}

#[test]
fn join_using_left_fanout_violates_uniqueness_and_sum_preservation() {
    let text_run = run_check(SCHEMA_PATH, "text", JOIN_USING_LEFT_FANOUT_QUERY_PATH);
    assert_eq!(text_run.status, ExitStatus::Violated);
    assert!(text_run.stderr.is_empty(), "expected empty stderr, got: {}", text_run.stderr);
    for expected in [
        "FAIL  unique(order_id)",
        "FAIL  preserves_sum(public.orders.amount -> amount)",
        "FAIL  unique(order_id, payment_id)",
        "Input table: public.orders",
        "Input table: public.payments",
        "Query output",
    ] {
        assert!(
            text_run.stdout.contains(expected),
            "missing `{expected}` in:\n{}",
            text_run.stdout
        );
    }

    let (status, report) = run_check_json(SCHEMA_PATH, JOIN_USING_LEFT_FANOUT_QUERY_PATH);
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Violated", "Violated"]);
    let [unique_order_id, preserves_sum, unique_order_payment] = law_results(&report) else {
        panic!("expected three law results, got: {report}");
    };
    for result in [unique_order_id, preserves_sum, unique_order_payment] {
        assert_eq!(violated_output_columns(result), ["order_id", "amount", "payment_id"]);
    }

    let rendered_ids: Vec<String> = violated_output_cells(unique_order_id, "order_id")
        .into_iter()
        .map(|cell| {
            assert!(cell["Int"].is_number(), "order_id should be an Int cell, got: {cell}");
            cell["Int"].to_string()
        })
        .collect();
    let distinct_ids: BTreeSet<&str> = rendered_ids.iter().map(String::as_str).collect();
    assert!(
        distinct_ids.len() < rendered_ids.len(),
        "fanout should duplicate an order_id, got: {rendered_ids:?}",
    );
    assert_has_duplicate_payment_rows(unique_order_payment);
}

fn assert_anti_join_counterexample(law_result: &serde_json::Value) {
    let order_ids = violated_output_cells(law_result, "order_id");
    let right_keys = violated_output_cells(law_result, "right_key");
    assert!(
        !order_ids.is_empty(),
        "anti-join counterexample must produce at least one surviving row, got: {law_result}",
    );
    assert_eq!(order_ids.len(), right_keys.len());
    for (order_id, right_key) in order_ids.iter().zip(&right_keys) {
        assert!(order_id["Int"].is_number(), "merged order_id must be non-null Int: {order_id}");
        assert_eq!(right_key.as_str(), Some("Null"), "anti-join right_key must be Null");
    }
}

#[test]
fn join_using_anti_join_keeps_left_key_non_null_when_right_is_null() {
    let (status, report) = run_check_json(SCHEMA_PATH, JOIN_USING_ANTI_JOIN_QUERY_PATH);
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Proven", "Proven", "Violated"]);
    let [_, _, not_null_right] = law_results(&report) else {
        panic!("expected three law results, got: {report}");
    };
    assert_eq!(violated_output_columns(not_null_right), ["order_id", "amount", "right_key"]);
    assert_anti_join_counterexample(not_null_right);
}

#[test]
fn join_using_alias_exposes_merged_columns_via_qualified_wildcard_and_ref() {
    let (status, report) = run_check_json(SCHEMA_PATH, JOIN_USING_ALIAS_QUERY_PATH);
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Proven", "Proven", "Proven", "Violated"]);
    let [_, _, _, not_null_right] = law_results(&report) else {
        panic!("expected four law results, got: {report}");
    };
    assert_eq!(
        violated_output_columns(not_null_right),
        ["order_id", "merged_id", "amount", "right_key"],
    );
    assert_anti_join_counterexample(not_null_right);
    let order_ids = violated_output_cells(not_null_right, "order_id");
    let merged_ids = violated_output_cells(not_null_right, "merged_id");
    assert_eq!(order_ids, merged_ids, "j.* order_id and j.order_id merged_id must match");
}

#[test]
fn join_using_nullable_key_contrasts_left_and_inner_join_with_select_star() {
    let (left_status, left_report) =
        run_check_json(JOIN_USING_SCHEMA_PATH, JOIN_USING_NULLABLE_KEY_QUERY_PATH);
    assert_eq!(left_status, ExitStatus::Violated);
    assert_eq!(outcome_names(&left_report), ["Proven", "Proven", "Violated"]);
    let [_, _, not_null_tracking] = law_results(&left_report) else {
        panic!("expected three law results, got: {left_report}");
    };
    assert_eq!(
        violated_output_columns(not_null_tracking),
        ["tracking_code", "shipment_id", "weight", "carrier_id"],
    );
    let tracking_codes = violated_output_cells(not_null_tracking, "tracking_code");
    let carrier_ids = violated_output_cells(not_null_tracking, "carrier_id");
    assert!(
        tracking_codes.iter().any(|cell| cell.as_str() == Some("Null")),
        "expected a NULL tracking_code in LEFT JOIN counterexample, got: {tracking_codes:?}",
    );
    for (tracking_code, carrier_id) in tracking_codes.into_iter().zip(carrier_ids) {
        if tracking_code.as_str() == Some("Null") {
            assert_eq!(
                carrier_id.as_str(),
                Some("Null"),
                "NULL join key must not match carriers row, got carrier_id: {carrier_id}",
            );
        }
    }

    let (inner_status, inner_report) =
        run_check_json(JOIN_USING_SCHEMA_PATH, JOIN_USING_NULLABLE_INNER_QUERY_PATH);
    assert_eq!(inner_status, ExitStatus::Pass);
    assert_eq!(outcome_names(&inner_report), ["Proven", "Proven", "Proven"]);
}

#[test]
fn join_using_invalid_missing_column_reports_span() {
    let stderr = check_error_stderr(
        SCHEMA_PATH,
        JOIN_USING_INVALID_MISSING_QUERY_PATH,
        "column `amount` specified in USING clause does not exist in right table",
    );
    assert!(
        stderr.contains("tests/fixtures/join_using_invalid_missing.sql:4:"),
        "expected span on line 4, got: {stderr}",
    );
    assert!(stderr.contains("USING (amount)"), "expected source snippet in stderr, got: {stderr}");
}

#[test]
fn join_using_invalid_ambiguous_left_column_reports_span() {
    let stderr = check_error_stderr(
        SCHEMA_PATH,
        JOIN_USING_INVALID_AMBIGUOUS_QUERY_PATH,
        "common column name `order_id` appears more than once in left table",
    );
    assert!(
        stderr.contains("tests/fixtures/join_using_invalid_ambiguous.sql:5:"),
        "expected span on line 5, got: {stderr}",
    );
    assert!(
        stderr.contains("USING (order_id)"),
        "expected source snippet in stderr, got: {stderr}"
    );
}

#[test]
fn join_using_invalid_duplicate_column_reports_span() {
    let stderr = check_error_stderr(
        SCHEMA_PATH,
        JOIN_USING_INVALID_DUPLICATE_QUERY_PATH,
        "column name `order_id` appears more than once in USING clause",
    );
    assert!(
        stderr.contains("tests/fixtures/join_using_invalid_duplicate.sql:4:"),
        "expected span on line 4, got: {stderr}",
    );
    assert!(
        stderr.contains("USING (order_id, order_id)"),
        "expected source snippet in stderr, got: {stderr}",
    );
}

#[test]
fn numeric_grouped_sum_preserves_amount_totals() {
    let run = run_check(NUMERIC_SCHEMA_PATH, "text", QUANTITY_TOTALS_QUERY_PATH);

    assert_eq!(run.status, ExitStatus::Pass);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    let expected = format!(
        "==> {QUANTITY_TOTALS_QUERY_PATH} (bound: 3)\n\
         PASS  unique(quantity)  [proven up to 3 rows/table]\n\
         PASS  not_null(total_amount)  [proven up to 3 rows/table]\n\
         PASS  preserves_sum(public.orders.amount -> total_amount)  [proven up to 3 rows/table]\n"
    );
    assert_eq!(run.stdout, expected);
}

#[test]
fn numeric_left_join_fanout_violates_preserves_sum_text() {
    let run = run_check(NUMERIC_SCHEMA_PATH, "text", NUMERIC_FANOUT_QUERY_PATH);

    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    assert!(run.stdout.contains("FAIL  preserves_sum(public.orders.amount -> total_amount)"));
    assert!(run.stdout.contains("Input table: public.orders"));
    assert!(run.stdout.contains("Input table: public.payments"));

    insta::assert_snapshot!("numeric_violated_text", run.stdout);
}

#[test]
fn numeric_left_join_fanout_json_duplicates_order_amounts() {
    let run = run_check(NUMERIC_SCHEMA_PATH, "json", NUMERIC_FANOUT_QUERY_PATH);

    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    let report: serde_json::Value =
        serde_json::from_str(&run.stdout).expect("stdout should be valid JSON");
    let [preserves_sum] = law_results(&report) else {
        panic!("expected one law result, got: {report}");
    };
    let amounts = violated_input_column(preserves_sum, "public.orders", "amount", "Numeric");
    let totals = violated_output_column(preserves_sum, "total_amount", "Numeric");
    assert!(totals.len() > amounts.len(), "fanout should repeat an order: {amounts:?} {totals:?}");
    assert!(
        totals.iter().all(|total| amounts.contains(total)),
        "every output total should copy an input amount: {amounts:?} {totals:?}"
    );

    insta::assert_snapshot!("numeric_violated_json", run.stdout);
}

#[test]
fn each_failure_reports_only_its_own_inputs() {
    let query = "tests/fixtures/law_inputs.sql";
    let (status, report) = run_check_json(SCHEMA_PATH, query);
    assert_eq!(status, ExitStatus::Violated);
    let [unique, count] = law_results(&report) else {
        panic!("expected two law results, got: {report}");
    };
    let duplicates = &unique["outcome"]["Violated"]["counterexample"]["inputs"];
    assert_eq!(duplicates["public.orders"]["rows"].as_array().unwrap().len(), 2);
    assert!(duplicates.get("public.payments").is_none());
    let totals = &count["outcome"]["Violated"]["counterexample"]["inputs"];
    assert!(totals.get("public.orders").is_some());
    assert!(totals.get("public.payments").is_some());

    let run = run_check(SCHEMA_PATH, "text", query);
    let (first, second) = run.stdout.split_once("FAIL  preserves_count").unwrap();
    assert!(first.contains("FAIL  unique(amount)  [counterexample found: 2 input rows]"));
    assert!(!first.contains("public.payments"));
    assert!(second.contains("Input table: public.payments"));
}

#[test]
fn numeric_sum_over_empty_orders_is_null_despite_not_null_amount() {
    let (status, report) = run_check_json(NUMERIC_SCHEMA_PATH, NUMERIC_EMPTY_SUM_QUERY_PATH);

    assert_eq!(status, ExitStatus::Violated);
    let [not_null_total] = law_results(&report) else {
        panic!("expected one law result, got: {report}");
    };
    let counterexample = &not_null_total["outcome"]["Violated"]["counterexample"];
    assert_eq!(counterexample["inputs"]["public.orders"]["rows"], serde_json::json!([]));
    assert!(counterexample["inputs"].get("public.payments").is_none());
    assert_eq!(counterexample["output"]["rows"], serde_json::json!([{"cells": ["Null"]}]));

    let run = run_check(NUMERIC_SCHEMA_PATH, "text", NUMERIC_EMPTY_SUM_QUERY_PATH);
    assert_eq!(run.status, ExitStatus::Violated);
    assert!(run.stdout.contains("Input table: public.orders (0 rows)"));
    assert!(!run.stdout.contains("public.payments"));
}

#[test]
fn numeric_nan_quantity_breaks_a_filter_that_holds_for_int() {
    let (int_status, int_report) = run_check_json(INT_STOCK_SCHEMA_PATH, NAN_QUANTITY_QUERY_PATH);
    assert_eq!(int_status, ExitStatus::Pass);
    assert_eq!(outcome_names(&int_report), ["Proven"]);

    // PostgreSQL: NaN + 1 is NaN and NaN > NaN is false, so the filter drops a NaN quantity.
    let (status, report) = run_check_json(NUMERIC_STOCK_SCHEMA_PATH, NAN_QUANTITY_QUERY_PATH);
    assert_eq!(status, ExitStatus::Violated);
    let [preserves_sum] = law_results(&report) else {
        panic!("expected one law result, got: {report}");
    };
    let quantities = violated_input_column(preserves_sum, "public.stock", "quantity", "Numeric");
    assert!(quantities.iter().any(|quantity| quantity == "NaN"), "got: {quantities:?}");

    let run = run_check(NUMERIC_STOCK_SCHEMA_PATH, "text", NAN_QUANTITY_QUERY_PATH);
    assert_eq!(run.status, ExitStatus::Violated);
    insta::assert_snapshot!("numeric_nan_quantity_text", run.stdout);
}

#[test]
fn numeric_value_equality_and_int_promotion_verify_cleanly() {
    let (status, report) = run_check_json(NUMERIC_SCHEMA_PATH, EXACT_EQUALITY_QUERY_PATH);

    assert_eq!(status, ExitStatus::Pass);
    assert_eq!(outcome_names(&report), ["Proven", "Proven"]);
}

#[test]
fn unconstrained_numeric_rejects_non_decimal_models() {
    // A finite PostgreSQL numeric is a terminating decimal, so no x has x + x + x = 1, while 0.5 + 0.5 = 1.
    let (third_status, third_report) =
        run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, ONE_THIRD_QUERY_PATH);
    assert_eq!(third_status, ExitStatus::Pass);
    assert_eq!(outcome_names(&third_report), ["Proven"]);

    let (half_status, half_report) =
        run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, ONE_HALF_QUERY_PATH);
    assert_eq!(half_status, ExitStatus::Violated);
    let [not_null_y] = law_results(&half_report) else {
        panic!("expected one law result, got: {half_report}");
    };
    assert_eq!(violated_input_column(not_null_y, "public.t", "x", "Numeric"), ["0.5"]);
}

#[test]
fn invalid_numeric_literal_reports_span_on_literal() {
    let stderr = check_error_stderr(
        NUMERIC_SCHEMA_PATH,
        INVALID_NUMERIC_LITERAL_QUERY_PATH,
        "invalid input syntax for type numeric: \"abc\"",
    );
    insta::assert_snapshot!("numeric_invalid_literal_stderr", stderr);
}

#[test]
fn numeric_typmod_overflow_reports_span_on_literal() {
    let stderr = check_error_stderr(
        NUMERIC_SCHEMA_PATH,
        NUMERIC_FIELD_OVERFLOW_QUERY_PATH,
        "numeric field overflow",
    );
    insta::assert_snapshot!("numeric_field_overflow_stderr", stderr);
}

#[test]
fn numeric_cast_to_bool_reports_span_on_operand() {
    let stderr = check_error_stderr(
        NUMERIC_SCHEMA_PATH,
        NUMERIC_CAST_TO_BOOL_QUERY_PATH,
        "cannot cast type NUMERIC to BOOL",
    );
    insta::assert_snapshot!("numeric_cast_to_bool_stderr", stderr);
}

#[test]
fn invalid_numeric_typmod_in_schema_reports_span_on_type() {
    let run = run_cli(&[
        "sqlws",
        "check",
        "--schema",
        INVALID_TYPMOD_SCHEMA_PATH,
        NUMERIC_EMPTY_SUM_QUERY_PATH,
    ]);

    assert_eq!(run.status, ExitStatus::Error);
    assert!(run.stdout.is_empty(), "expected empty stdout, got: {}", run.stdout);
    assert!(
        run.stderr.contains("NUMERIC precision 0 must be between 1 and 1000"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains(INVALID_TYPMOD_SCHEMA_PATH), "{}", run.stderr);
    insta::assert_snapshot!("numeric_invalid_typmod_stderr", run.stderr);
}

#[test]
fn numeric_exit_codes_from_compiled_binary() {
    let (pass_code, pass_stdout, _) =
        run_binary(&["check", "--schema", NUMERIC_SCHEMA_PATH, QUANTITY_TOTALS_QUERY_PATH]);
    assert_eq!(pass_code, Some(0), "stdout: {pass_stdout}");

    let (fail_code, fail_stdout, _) =
        run_binary(&["check", "--schema", NUMERIC_SCHEMA_PATH, NUMERIC_FANOUT_QUERY_PATH]);
    assert_eq!(fail_code, Some(1), "stdout: {fail_stdout}");

    let (error_code, _, error_stderr) =
        run_binary(&["check", "--schema", NUMERIC_SCHEMA_PATH, INVALID_NUMERIC_LITERAL_QUERY_PATH]);
    assert_eq!(error_code, Some(2), "stderr: {error_stderr}");
}

#[test]
fn opaque_column_join_verifies_uniqueness_and_not_null() {
    let run = run_check(OPAQUE_SCHEMA_PATH, "text", OPAQUE_JOIN_UNIQUE_QUERY_PATH);
    assert_eq!(run.status, ExitStatus::Pass, "stdout: {}\nstderr: {}", run.stdout, run.stderr);
    assert!(run.stdout.contains("PASS  unique(entry_id)"), "{}", run.stdout);
    assert!(run.stdout.contains("PASS  not_null(account_id)"), "{}", run.stdout);
}

#[test]
fn opaque_join_fanout_renders_bare_token_and_json_tag() {
    let text_run = run_check(OPAQUE_SCHEMA_PATH, "text", OPAQUE_JOIN_FANOUT_QUERY_PATH);
    assert_eq!(text_run.status, ExitStatus::Violated);
    assert!(text_run.stdout.contains("FAIL  unique(account_id)"), "{}", text_run.stdout);
    assert!(text_run.stdout.contains("v0"), "{}", text_run.stdout);
    assert!(!text_run.stdout.contains("\"v0\""), "{}", text_run.stdout);

    let (json_status, report) = run_check_json(OPAQUE_SCHEMA_PATH, OPAQUE_JOIN_FANOUT_QUERY_PATH);
    assert_eq!(json_status, ExitStatus::Violated);
    let cells = violated_output_column(&report["files"][0]["results"][0], "account_id", "Opaque");
    assert!(cells.len() >= 2, "expected duplicate opaque keys in {cells:?}");
}

#[test]
fn opaque_column_compared_with_uuid_string_literals_exits_error() {
    let stderr = check_error_stderr(
        OPAQUE_SCHEMA_PATH,
        OPAQUE_UUID_LITERAL_QUERY_PATH,
        "comparing an opaque column with a string literal",
    );
    assert!(stderr.contains("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"), "{stderr}");
}

#[test]
fn order_by_retains_nulls_and_duplicate_rows() {
    let (status, report) = run_check_json(JOIN_USING_SCHEMA_PATH, "tests/fixtures/ordered_bag.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Violated", "Proven"]);
}

#[test]
fn order_by_aggregate_creates_one_row_on_empty_input() {
    let (status, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/order_only_aggregate.sql");
    assert_eq!(status, ExitStatus::Violated);
    let counterexample = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(counterexample["inputs"]["public.orders"]["rows"], serde_json::json!([]));
    assert_eq!(counterexample["output"]["rows"], serde_json::json!([{"cells": ["Null"]}]));
}

#[test]
fn ordered_limit_allows_different_choices_in_separate_tied_subqueries() {
    let (status, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/limited_ties.sql");
    assert_eq!(status, ExitStatus::Violated);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let rows = example["inputs"]["public.orders"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["cells"][1], rows[1]["cells"][1]);
    assert_ne!(rows[0]["cells"][0], rows[1]["cells"][0]);
    assert_eq!(example["output"]["rows"], serde_json::json!([{"cells": ["Null"]}]));
}

#[test]
fn ordered_limit_checks_filtered_totals_against_the_original_where() {
    let (status, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/limited_count.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Violated", "Proven"]);
}

#[test]
fn count_distinct_can_collapse_different_group_sizes() {
    let (status, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/distinct_count.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Proven", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let rows = example["output"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["cells"][1], rows[1]["cells"][1]);
    assert_ne!(rows[0]["cells"][2], rows[1]["cells"][2]);
}

#[test]
fn in_list_keeps_duplicate_input_rows_once_each_even_with_a_null_item() {
    let (status, report) = run_check_json(JOIN_USING_SCHEMA_PATH, "tests/fixtures/in_list.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Proven", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.shipments"]["rows"].as_array().unwrap().len(), 2);
    let rows = example["output"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
}

#[test]
fn not_in_list_with_null_never_returns_true() {
    let (status, report) = run_check_json(JOIN_USING_SCHEMA_PATH, "tests/fixtures/not_in_null.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Proven", "Violated"]);
    let example = &law_results(&report)[1]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["output"]["rows"], serde_json::json!([]));
}

#[test]
fn text_order_decodes_real_duplicates_between_literals_and_replays_filtered_counts() {
    let (status, report) =
        run_check_json("tests/fixtures/schema_text_order.toml", "tests/fixtures/text_order.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Proven", "Violated"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let rows = example["output"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
    let name = rows[0]["cells"][0]["Text"].as_str().unwrap();
    assert!("a" < name && name < "b", "{name:?}");
    let lost = &law_results(&report)[2]["outcome"]["Violated"]["counterexample"];
    assert_eq!(lost["inputs"]["public.letters"]["rows"].as_array().unwrap().len(), 3);
}

#[test]
fn text_order_desc_nulls_last_never_selects_a_smaller_or_missing_value() {
    let (status, report) =
        run_check_json("tests/fixtures/schema_text_order.toml", "tests/fixtures/text_limit.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Proven", "Violated"]);
}

#[test]
fn text_patterns_preserve_duplicates_nulls_and_filtered_counts() {
    let schema = "tests/fixtures/schema_text_order.toml";
    let (status, report) = run_check_json(schema, "tests/fixtures/like.sql");
    assert_eq!(status, ExitStatus::Violated);
    assert_eq!(outcome_names(&report), ["Violated", "Proven", "Violated"]);
    let rows = law_results(&report)[0]["outcome"]["Violated"]["counterexample"]["output"]["rows"]
        .as_array()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
    let label = rows[0]["cells"][0]["Text"].as_str().unwrap();
    assert!(label.starts_with('A') && label.chars().count() > 1);
    let (_, report) = run_check_json(schema, "tests/fixtures/like_null.sql");
    assert_eq!(outcome_names(&report), ["Proven", "Violated"]);
}

#[test]
fn text_patterns_preserve_distinct_case_variants_in_code_point_order() {
    let (_, report) =
        run_check_json("tests/fixtures/schema_text_order.toml", "tests/fixtures/ilike.sql");
    assert_eq!(outcome_names(&report), ["Violated", "Violated"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let inputs = example["inputs"]["public.letters"]["rows"].as_array().unwrap();
    let mut labels =
        inputs.iter().map(|r| r["cells"][0]["Text"].as_str().unwrap()).collect::<Vec<_>>();
    labels.sort_unstable();
    assert_eq!(labels, ["K", "k", "\u{212a}"]);
}

#[test]
fn text_patterns_rule_out_conflicting_matches_and_orderings() {
    let schema = "tests/fixtures/schema_text_order.toml";
    let (_, report) = run_check_json(schema, "tests/fixtures/like_overlap.sql");
    assert_eq!(outcome_names(&report), ["Proven", "Violated"]);
    let (_, report) = run_check_json(schema, "tests/fixtures/like_order.sql");
    assert_eq!(outcome_names(&report), ["Proven"]);
}

#[test]
fn semijoin_checks_duplicate_matches_empty_inputs_and_shadowed_names() {
    let (_, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/semi_exists.sql");
    assert_eq!(outcome_names(&report), ["Proven", "Violated", "Violated"]);
    let (_, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/semi_shadow.sql");
    assert_eq!(outcome_names(&report), ["Violated"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.orders"]["rows"].as_array().unwrap().len(), 2);
}

#[test]
fn semijoin_preserves_top_level_filtered_laws() {
    let (_, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/semi_filtered.sql");
    assert_eq!(outcome_names(&report), ["Proven", "Proven", "Violated"]);
}

#[test]
fn semijoin_distinguishes_not_in_from_not_exists_on_nulls() {
    let run = |file| run_check_json(JOIN_USING_SCHEMA_PATH, file).1;
    assert_eq!(outcome_names(&run("tests/fixtures/semi_in.sql")), ["Proven", "Violated"]);
    assert_eq!(outcome_names(&run("tests/fixtures/anti_in.sql")), ["Proven"]);
    assert_eq!(outcome_names(&run("tests/fixtures/anti_exists.sql")), ["Violated", "Violated"]);
    let report = run("tests/fixtures/anti_in_empty.sql");
    assert_eq!(outcome_names(&report), ["Violated"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.carriers"]["rows"].as_array().unwrap().len(), 0);
}

#[test]
fn average_global_empty_group_has_null_means() {
    let (_, report) = run_check_json(NUMERIC_SCHEMA_PATH, "tests/fixtures/average_empty.sql");
    assert_eq!(outcome_names(&report), ["Violated", "Violated", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.orders"]["rows"].as_array().unwrap().len(), 0);
}

#[test]
fn average_matches_integer_and_fixed_scale_group_keys() {
    let (_, report) = run_check_json(NUMERIC_SCHEMA_PATH, "tests/fixtures/average_keys.sql");
    assert_eq!(outcome_names(&report), ["Proven"]);
}

#[test]
fn average_uses_duplicate_rows_and_rounds_one_third_before_arithmetic() {
    let (_, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/average_duplicates.sql");
    assert_eq!(outcome_names(&report), ["Violated", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.orders"]["rows"].as_array().unwrap().len(), 3);
    let mean = &example["output"]["rows"][0]["cells"][1]["Numeric"];
    assert_eq!(mean, "0.33333333333333333333");
}

#[test]
fn average_rounds_a_half_integer_at_postgresql_scale_zero() {
    let (_, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/average_rounding.sql");
    assert_eq!(outcome_names(&report), ["Violated"]);
}

#[test]
fn average_preserves_fixed_scale_across_ctes_and_propagates_nan() {
    let (_, report) = run_check_json(NUMERIC_SCHEMA_PATH, "tests/fixtures/average_special.sql");
    assert_eq!(outcome_names(&report), ["Violated", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["output"]["rows"][0]["cells"][1]["Numeric"], "NaN");
}

#[test]
fn extrema_global_empty_input_has_one_row_with_two_nulls() {
    let (_, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/extrema_empty.sql");
    assert_eq!(outcome_names(&report), ["Violated", "Violated", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.orders"]["rows"].as_array().unwrap().len(), 0);
    assert_eq!(example["output"]["rows"].as_array().unwrap().len(), 1);
}

#[test]
fn extrema_text_can_have_a_third_value_between_the_endpoints() {
    let (_, report) =
        run_check_json("tests/fixtures/schema_text_order.toml", "tests/fixtures/extrema_text.sql");
    assert_eq!(outcome_names(&report), ["Violated"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let rows = example["inputs"]["public.letters"]["rows"].as_array().unwrap();
    let mut words: Vec<_> =
        rows.iter().map(|row| row["cells"][0]["Text"].as_str().unwrap()).collect();
    words.sort_unstable();
    assert_eq!(words.len(), 3);
    assert_eq!((words[0], words[2]), ("a", "b"));
    assert!("a" < words[1] && words[1] < "b", "{words:?}");
}

#[test]
fn extrema_numeric_nan_is_above_both_infinities() {
    let (_, report) =
        run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, "tests/fixtures/extrema_special.sql");
    assert_eq!(outcome_names(&report), ["Violated"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let output = &example["output"]["rows"][0]["cells"];
    assert_eq!(output[1]["Numeric"], "-Infinity");
    assert_eq!(output[2]["Numeric"], "NaN");
}

#[test]
fn extrema_grouped_limit_can_select_two_equal_non_null_occurrences() {
    let (_, report) =
        run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, "tests/fixtures/extrema_groups.sql");
    assert_eq!(outcome_names(&report), ["Violated", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let rows = example["inputs"]["public.t"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
}

#[test]
fn scalar_comparison_keeps_duplicate_maxima_but_never_nulls() {
    let (_, report) =
        run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, "tests/fixtures/scalar_max.sql");
    assert_eq!(outcome_names(&report), ["Violated", "Proven"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    let rows = example["output"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
}

#[test]
fn scalar_comparison_mean_can_exceed_the_minimum_but_never_the_maximum() {
    let (_, proof) =
        run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, "tests/fixtures/scalar_average.sql");
    assert_eq!(outcome_names(&proof), ["Proven"]);
    let (_, witness) = run_check_json(
        UNCONSTRAINED_NUMERIC_SCHEMA_PATH,
        "tests/fixtures/scalar_average_witness.sql",
    );
    assert_eq!(outcome_names(&witness), ["Violated"]);
    let example = &law_results(&witness)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.t"]["rows"].as_array().unwrap().len(), 2);
}

#[test]
fn scalar_comparison_drops_unknown_even_with_negation_or_inequality() {
    for query in ["tests/fixtures/scalar_empty.sql", "tests/fixtures/scalar_null.sql"] {
        let (_, report) = run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, query);
        assert_eq!(outcome_names(&report), ["Proven"], "{query}");
    }
}

#[test]
fn scalar_comparison_sees_zero_count_on_empty_input() {
    let (_, report) =
        run_check_json(UNCONSTRAINED_NUMERIC_SCHEMA_PATH, "tests/fixtures/scalar_count.sql");
    assert_eq!(outcome_names(&report), ["Violated"]);
    let example = &law_results(&report)[0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["output"]["rows"][0]["cells"][1]["Int"], 0);
}

#[test]
fn scalar_comparison_of_tied_ordered_limit_uses_one_choice_for_all_outer_rows() {
    let (_, report) = run_check_json(SCHEMA_PATH, "tests/fixtures/scalar_limit.sql");
    assert_eq!(outcome_names(&report), ["Proven", "Violated"]);
    let example = &law_results(&report)[1]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.orders"]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(example["output"]["rows"].as_array().unwrap().len(), 1);
}
