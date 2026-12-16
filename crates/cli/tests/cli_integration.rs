//! End-to-end tests of `sqlws check`.
//!
//! Every `.sql` file under `tests/fixtures/` declares its own checks in plain comment lines, and
//! `every_fixture_meets_its_checks` runs them in process:
//!
//! ```text
//! -- check: schema_numeric.toml => Violated, Proven
//! --   text: Input table: public.orders
//! -- check: schema_numeric_stock.toml --bound 2 => Proven
//! -- check: schema_events_unknown_zone.toml => error: invalid time_zone
//! --   snapshot: session_unknown_time_zone_stderr
//! ```
//!
//! A `-- check:` line runs `sqlws check --schema tests/fixtures/<schema> [args] <fixture>`.
//! `=> A, B` adds `--format json` and expects these outcomes in law order, a violation sentence on
//! exactly the violated laws, an empty stderr, and exit 1 when a law is violated, else 0.
//! `=> error: <message>` expects exit 2, an empty stdout, and `<message>` in stderr.
//!
//! The indented lines below a check assert on its text output. For an error that is its stderr,
//! which must not quote the check lines. Otherwise it is the stdout of an extra `--format text`
//! run, which must exit like the JSON run and print `FAIL` exactly when a law is violated.
//!
//! - `text: <s>` and `no text: <s>`: the output contains, or lacks, `<s>`.
//! - `line: <s>`: some output line equals `<s>`, ignoring trailing whitespace.
//! - `snapshot: <name>`: the output matches the insta snapshot `<name>`.
//! - `json snapshot: <name>`: the JSON report matches the insta snapshot `<name>`.
//!
//! A fixture whose error output quotes its own lines keeps its checks in a sibling `<name>.checks`
//! file, so the quoted lines and their numbers stay put. A query in `laws/<law>/pass/` or
//! `laws/<law>/fail/` needs no checks: it runs against its folder's `schema.toml`, and every result
//! must be labelled `<law>` and be `Proven` or `Violated` respectively.
//!
//! The Rust tests cover the rest: stdin, `--query`, multi-file runs, the compiled binary, and
//! counterexample witnesses, whose values depend on the solver.
#![cfg(test)]

use std::collections::BTreeSet;
use std::fmt::{self, Debug};
use std::io::Write;
use std::ops::RangeBounds;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::{fs, panic};

use serde_json::{Value, json};
use sqlws::ExitStatus;

const FIXTURES: &str = "tests/fixtures";
const SCHEMA_PATH: &str = "tests/fixtures/schema.toml";
const PASSING_QUERY_PATH: &str = "tests/fixtures/passing_order_totals.sql";
const FAILING_QUERY_PATH: &str = "tests/fixtures/failing_left_join_fanout.sql";
const BAD_LAW_COLUMN_QUERY_PATH: &str = "tests/fixtures/bad_law_column.sql";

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

fn fixture(name: &str) -> String {
    format!("{FIXTURES}/{name}")
}

fn fixture_files(dir: &Path, extension: &str) -> Vec<String> {
    let entries =
        fs::read_dir(dir).unwrap_or_else(|err| panic!("cannot list `{}`: {err}", dir.display()));
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.expect("a fixture entry should be readable").path();
        if path.is_dir() {
            files.extend(fixture_files(&path, extension));
        } else if path.extension().is_some_and(|found| found == extension) {
            files.push(path.to_str().expect("a fixture path should be UTF-8").to_owned());
        }
    }
    files.sort();
    files
}

fn law_results(report: &Value) -> &[Value] {
    report["files"][0]["results"].as_array().expect("results should be a JSON array")
}

fn outcome_names(report: &Value) -> Vec<&str> {
    law_results(report)
        .iter()
        .map(|result| {
            let outcome = result["outcome"].as_object().expect("outcome should be a JSON object");
            outcome.keys().next().expect("outcome should name its variant").as_str()
        })
        .collect()
}

fn is_violated(result: &Value) -> bool {
    result["outcome"].get("Violated").is_some()
}

fn assert_violation_sentences(results: &[Value]) {
    for result in results {
        assert_eq!(
            result["violation"].is_string(),
            is_violated(result),
            "expected a violation sentence exactly on violated results, got: {result}",
        );
    }
}

fn assert_all_outcomes_have_variant(file: &Value, variant: &str) {
    let results = file["results"].as_array().expect("results should be a JSON array");
    assert!(!results.is_empty(), "expected at least one law result");
    assert!(
        results.iter().all(|entry| entry["outcome"].get(variant).is_some()),
        "expected every result to have outcome `{variant}`, got: {results:?}",
    );
    assert_violation_sentences(results);
}

#[derive(Debug)]
struct Check {
    query: String,
    schema: String,
    args: Vec<String>,
    expected: Expected,
    text: Vec<TextAssertion>,
    json_snapshot: Option<String>,
}

#[derive(Debug)]
enum Expected {
    Outcomes(Vec<String>),
    LawVerdict { law: String, outcome: &'static str },
    Error(String),
}

#[derive(Debug)]
enum TextAssertion {
    Contains(String),
    Lacks(String),
    Line(String),
    Snapshot(String),
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sqlws check --schema {}", self.schema)?;
        for arg in &self.args {
            write!(f, " {arg}")?;
        }
        write!(f, " {}", self.query)
    }
}

impl Check {
    fn new(query: &str, schema: String, args: Vec<String>, expected: Expected) -> Self {
        let query = query.to_owned();
        Self { query, schema, args, expected, text: Vec::new(), json_snapshot: None }
    }

    fn parse(query: &str, declaration: &str) -> Self {
        let (invocation, expected) = declaration
            .split_once(" => ")
            .unwrap_or_else(|| panic!("`{query}`: `{declaration}` should hold ` => `"));
        let mut words = invocation.split_whitespace().map(str::to_owned);
        let schema = words.next().unwrap_or_else(|| panic!("`{query}`: a check needs a schema"));
        let expected = match expected.strip_prefix("error: ") {
            Some(message) => Expected::Error(message.to_owned()),
            None => Expected::Outcomes(expected.split(", ").map(str::to_owned).collect()),
        };
        Self::new(query, fixture(&schema), words.collect(), expected)
    }

    fn law_folder(query: &str) -> Option<Self> {
        let mut folders = query.strip_prefix("tests/fixtures/laws/")?.split('/');
        let (Some(law), Some(verdict)) = (folders.next(), folders.next()) else {
            return None;
        };
        let outcome = match verdict {
            "pass" => "Proven",
            "fail" => "Violated",
            _ => panic!("`{query}` should sit in a `pass` or `fail` folder"),
        };
        let schema = fixture(&format!("laws/{law}/schema.toml"));
        let expected = Expected::LawVerdict { law: law.to_owned(), outcome };
        Some(Self::new(query, schema, Vec::new(), expected))
    }

    fn add_assertion(&mut self, line: &str) {
        let Some((key, value)) = line.split_once(": ") else {
            panic!("`{}`: `{line}` should hold `: `", self.query);
        };
        let value = value.to_owned();
        match key {
            "text" => self.text.push(TextAssertion::Contains(value)),
            "no text" => self.text.push(TextAssertion::Lacks(value)),
            "line" => self.text.push(TextAssertion::Line(value)),
            "snapshot" => self.text.push(TextAssertion::Snapshot(value)),
            "json snapshot" => self.json_snapshot = Some(value),
            _ => panic!("`{}`: unknown assertion `{key}`", self.query),
        }
    }

    fn run(&self, format: Option<&str>) -> CliRun {
        let mut args = vec!["sqlws", "check", "--schema", &self.schema];
        args.extend(self.args.iter().map(String::as_str));
        args.extend(format.into_iter().flat_map(|format| ["--format", format]));
        args.push(&self.query);
        run_cli(&args)
    }

    fn verify(&self) {
        match &self.expected {
            Expected::Outcomes(outcomes) => {
                let (run, report) = self.json_run();
                assert_eq!(outcome_names(&report), *outcomes, "{self}");
                self.verify_report(&run, &report);
            }
            Expected::LawVerdict { law, outcome } => {
                let (run, report) = self.json_run();
                let results = law_results(&report);
                assert!(!results.is_empty(), "{self} should check at least one law");
                for result in results {
                    assert_eq!(result["label"]["law"], law.as_str(), "{self}: {result}");
                    assert!(result["outcome"].get(outcome).is_some(), "{self}: {result}");
                }
                self.verify_report(&run, &report);
            }
            Expected::Error(message) => self.verify_error(message),
        }
    }

    fn json_run(&self) -> (CliRun, Value) {
        let run = self.run(Some("json"));
        assert!(run.stderr.is_empty(), "{self}: expected empty stderr, got: {}", run.stderr);
        let report = serde_json::from_str(&run.stdout).expect("stdout should be valid JSON");
        (run, report)
    }

    fn verify_report(&self, json_run: &CliRun, report: &Value) {
        let results = law_results(report);
        assert_violation_sentences(results);
        let violated = results.iter().any(is_violated);
        let status = if violated { ExitStatus::Violated } else { ExitStatus::Pass };
        assert_eq!(json_run.status, status, "{self}");
        if let Some(name) = &self.json_snapshot {
            insta::assert_snapshot!(name.as_str(), json_run.stdout);
        }
        if self.text.is_empty() {
            return;
        }
        let text_run = self.run(Some("text"));
        assert_eq!(text_run.status, status, "{self} --format text");
        assert!(text_run.stderr.is_empty(), "{self}: expected empty stderr: {}", text_run.stderr);
        assert_eq!(text_run.stdout.contains("FAIL"), violated, "{self}: {}", text_run.stdout);
        self.verify_text(&text_run.stdout);
    }

    fn verify_error(&self, message: &str) {
        assert!(self.json_snapshot.is_none(), "{self}: an error has no JSON report");
        let run = self.run(None);
        assert_eq!(run.status, ExitStatus::Error, "{self}: {}", run.stdout);
        assert!(run.stdout.is_empty(), "{self}: expected empty stdout, got: {}", run.stdout);
        assert!(run.stderr.contains(message), "{self}: expected `{message}` in: {}", run.stderr);
        let quotes_checks = run.stderr.contains("-- check:") || run.stderr.contains("--   ");
        assert!(!quotes_checks, "{self} quotes its own checks: {}", run.stderr);
        self.verify_text(&run.stderr);
    }

    fn verify_text(&self, output: &str) {
        for assertion in &self.text {
            match assertion {
                TextAssertion::Contains(text) => {
                    assert!(output.contains(text.as_str()), "{self}: no `{text}` in:\n{output}");
                }
                TextAssertion::Lacks(text) => {
                    assert!(!output.contains(text.as_str()), "{self}: `{text}` in:\n{output}");
                }
                TextAssertion::Line(line) => {
                    let found = output.lines().any(|found| found.trim_end() == line);
                    assert!(found, "{self}: no line `{line}` in:\n{output}");
                }
                TextAssertion::Snapshot(name) => insta::assert_snapshot!(name.as_str(), output),
            }
        }
    }
}

fn fixture_checks(query: &str) -> Vec<Check> {
    let mut source = fs::read_to_string(query).expect("a fixture should be readable");
    if let Ok(sidecar) = fs::read_to_string(Path::new(query).with_extension("checks")) {
        source.push_str(&sidecar);
    }
    let mut checks: Vec<Check> = Check::law_folder(query).into_iter().collect();
    for line in source.lines() {
        if let Some(declaration) = line.strip_prefix("-- check: ") {
            checks.push(Check::parse(query, declaration));
        } else if let Some(assertion) = line.strip_prefix("--   ") {
            let Some(check) = checks.last_mut() else {
                panic!("`{query}`: `{line}` follows no check");
            };
            check.add_assertion(assertion);
        }
    }
    checks
}

fn verify_fixtures(queries: impl Iterator<Item = String>) {
    let mut unchecked = Vec::new();
    let mut failures = Vec::new();
    for query in queries {
        let checks = fixture_checks(&query);
        if checks.is_empty() {
            unchecked.push(query);
        }
        for check in checks {
            if panic::catch_unwind(|| check.verify()).is_err() {
                failures.push(check.to_string());
            }
        }
    }
    assert!(unchecked.is_empty(), "fixtures without checks: {unchecked:?}");
    assert!(failures.is_empty(), "failed fixture checks:\n{}", failures.join("\n"));
}

#[test]
fn every_fixture_meets_its_checks() {
    let queries = fixture_files(Path::new(FIXTURES), "sql").into_iter();
    verify_fixtures(queries.filter(|query| Check::law_folder(query).is_none()));
}

#[test]
fn every_law_fixture_gives_its_verdict() {
    verify_fixtures(fixture_files(&Path::new(FIXTURES).join("laws"), "sql").into_iter());
}

#[test]
fn every_checks_file_sits_beside_its_query() {
    for checks in fixture_files(Path::new(FIXTURES), "checks") {
        let query = Path::new(&checks).with_extension("sql");
        assert!(query.is_file(), "`{checks}` should sit beside `{}`", query.display());
    }
}

#[test]
fn every_directive_law_has_a_fixture_folder() {
    let laws = Path::new(FIXTURES).join("laws");
    let folders: BTreeSet<String> = fs::read_dir(&laws)
        .expect("the law fixtures should be listable")
        .map(|entry| entry.expect("a law fixture entry should be readable").path())
        .filter(|path| path.is_dir())
        .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    let directive_laws: BTreeSet<String> =
        sqlws_frontend::directive_laws().iter().map(|law| law.as_str().to_owned()).collect();
    assert_eq!(folders, directive_laws);
    for law in &folders {
        let folder = laws.join(law);
        assert!(folder.join("schema.toml").is_file(), "`{law}` should have a schema.toml");
        for verdict in ["pass", "fail"] {
            let queries = fixture_files(&folder.join(verdict), "sql");
            assert!(!queries.is_empty(), "`{law}/{verdict}` should hold at least one .sql file");
        }
    }
}

fn check(schema: &str, query: &str, format: &str) -> CliRun {
    let (schema, query) = (fixture(schema), fixture(query));
    let run = run_cli(&["sqlws", "check", "--schema", &schema, "--format", format, &query]);
    assert!(run.stderr.is_empty(), "`{query}`: expected empty stderr, got: {}", run.stderr);
    run
}

fn json_report(schema: &str, query: &str) -> Value {
    serde_json::from_str(&check(schema, query, "json").stdout).expect("stdout should be valid JSON")
}

fn counterexamples(schema: &str, query: &str) -> Vec<Value> {
    let report = json_report(schema, query);
    let results = law_results(&report).iter();
    results.map(|result| result["outcome"]["Violated"]["counterexample"].clone()).collect()
}

fn counterexample(schema: &str, query: &str, law: usize) -> Value {
    counterexamples(schema, query).swap_remove(law)
}

fn rows(table: &Value) -> &[Value] {
    table["rows"].as_array().expect("table rows should be a JSON array")
}

fn input_tables(example: &Value) -> BTreeSet<&str> {
    let inputs = example["inputs"].as_object().expect("inputs should be a JSON object");
    inputs.keys().map(String::as_str).collect()
}

fn column_names(table: &Value) -> Vec<&str> {
    let columns = table["columns"].as_array().expect("table columns should be a JSON array");
    columns.iter().map(|name| name.as_str().expect("column name should be a JSON string")).collect()
}

fn cells<'a>(table: &'a Value, column: &str) -> Vec<&'a Value> {
    let index = column_names(table)
        .iter()
        .position(|name| *name == column)
        .unwrap_or_else(|| panic!("table should have column `{column}`, got: {table}"));
    let rows = rows(table);
    assert!(!rows.is_empty(), "a counterexample table should have rows: {table}");
    rows.iter().map(|row| &row["cells"][index]).collect()
}

fn typed_cells(table: &Value, column: &str, cell_type: &str) -> Vec<String> {
    cells(table, column)
        .into_iter()
        .map(|cell| {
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
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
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
    let report: Value = serde_json::from_str(&stdout).unwrap();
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
fn quickstart_grouping_can_double_count_revenue_even_with_unique_ids() {
    for query in ["passing_order_totals.sql", "failing_grouped_order_totals.sql"] {
        let report = json_report("schema.toml", query);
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

    let report: Value =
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
fn compiled_binary_exits_with_the_verdict_code() {
    for (schema, query, code) in [
        ("schema.toml", "passing_order_totals.sql", 0),
        ("schema.toml", "failing_left_join_fanout.sql", 1),
        ("schema_temporal.toml", "temporal_btc_week.sql", 0),
        ("schema_temporal_no_key.toml", "temporal_btc_week.sql", 1),
        ("schema_temporal.toml", "temporal_inverted_range.sql", 2),
        ("schema_numeric.toml", "numeric_quantity_totals.sql", 0),
        ("schema_numeric.toml", "numeric_left_join_fanout.sql", 1),
        ("schema_numeric.toml", "numeric_invalid_literal.sql", 2),
    ] {
        let (schema, query) = (fixture(schema), fixture(query));
        let (actual, stdout, stderr) = run_binary(&["check", "--schema", &schema, &query]);
        assert_eq!(actual, Some(code), "{query}\nstdout: {stdout}\nstderr: {stderr}");
        let verdict = match code {
            0 => "PASS",
            1 => "FAIL",
            _ => continue,
        };
        assert!(stderr.is_empty(), "{query}: expected empty stderr, got: {stderr}");
        assert!(stdout.contains(verdict), "{query}: expected `{verdict}` in: {stdout}");
    }
}

#[test]
fn numeric_grouped_sum_preserves_amount_totals() {
    let run = check("schema_numeric.toml", "numeric_quantity_totals.sql", "text");
    assert_eq!(run.status, ExitStatus::Pass);
    let expected = "==> tests/fixtures/numeric_quantity_totals.sql (bound: 3)\n\
         PASS  unique(quantity)  [proven up to 3 rows/table]\n\
         PASS  not_null(total_amount)  [proven up to 3 rows/table]\n\
         PASS  preserves_sum(public.orders.amount -> total_amount)  [proven up to 3 rows/table]\n";
    assert_eq!(run.stdout, expected);
}

#[test]
fn each_failure_reports_only_its_own_inputs() {
    let examples = counterexamples("schema.toml", "law_inputs.sql");
    let duplicates = &examples[0]["inputs"];
    assert_eq!(rows(&duplicates["public.orders"]).len(), 2);
    assert!(duplicates.get("public.payments").is_none());
    let totals = &examples[1]["inputs"];
    assert!(totals.get("public.orders").is_some());
    assert!(totals.get("public.payments").is_some());

    let text = check("schema.toml", "law_inputs.sql", "text").stdout;
    let (first, second) = text.split_once("FAIL  preserves_count").unwrap();
    assert!(first.contains("FAIL  unique(amount)  [counterexample found: 2 input rows]"));
    assert!(!first.contains("public.payments"));
    assert!(second.contains("Input table: public.payments"));
}

#[test]
fn btc_week_counterexamples_lie_in_the_requested_week() {
    for (schema, query, table) in [
        ("schema_temporal_no_key.toml", "temporal_btc_week.sql", "public.int_binance_token_prices"),
        (
            "multipart_analytics_prices_no_key.toml",
            "multipart_btc_week.sql",
            "analytics.int_binance_token_prices",
        ),
    ] {
        let example = counterexample(schema, query, 0);
        assert_eq!(input_tables(&example), BTreeSet::from([table]));
        let output = &example["output"];
        assert!(rows(output).len() >= 2, "expected colliding BTC rows: {output}");
        let tokens = typed_cells(output, "token", "Text");
        assert!(tokens.iter().all(|token| token == "BTC"), "tokens should be BTC, got: {tokens:?}");
        let open_times = utc_wall_clocks(&typed_cells(output, "open_time", "TimestampTz"));
        assert_iso_values_within(&open_times, &("2026-11-01 00:00:00".."2026-11-08 00:00:00"));
    }
}

#[test]
fn date_and_timestamp_columns_with_between_casts_and_range_literal() {
    let example = counterexample("schema_events.toml", "temporal_events_week.sql", 0);
    let output = &example["output"];
    let event_days = typed_cells(output, "event_day", "Date");
    assert_iso_values_within(&event_days, &("2026-11-01"..="2026-11-07"));
    let logged_ats = typed_cells(output, "logged_at", "Timestamp");
    assert_iso_values_within(&logged_ats, &("2026-11-01 08:00:00".."2026-11-02 00:00:00"));
    let seen_ats = utc_wall_clocks(&typed_cells(output, "seen_at", "TimestampTz"));
    assert_iso_values_within(&seen_ats, &("2026-11-01 00:00:00".."2026-11-08 00:00:00"));
}

#[test]
fn session_date_order_decides_numeric_date_literals() {
    let example = counterexample("schema_events_dmy.toml", "session_date_order.sql", 0);
    let event_days = typed_cells(&example["output"], "event_day", "Date");
    assert_iso_values_within(&event_days, &("2026-02-03"..="2026-03-02"));
}

#[test]
fn session_time_zone_shifts_date_to_timestamptz_coercion() {
    let example = counterexample("schema_events_kolkata.toml", "session_time_zone.sql", 0);
    let seen_ats = utc_wall_clocks(&typed_cells(&example["output"], "seen_at", "TimestampTz"));
    assert_iso_values_within(&seen_ats, &("2026-10-31 18:30:00".."2026-11-01 00:00:00"));
}

#[test]
fn session_dst_gap_keeps_both_local_windows_postgres_maps_into_the_instant_range() {
    let example = counterexample("schema_events_new_york.toml", "session_dst_gap.sql", 0);
    let gap_window = "2026-03-08 02:00:00".."2026-03-08 02:30:00";
    let daylight_window = "2026-03-08 03:00:00".."2026-03-08 03:30:00";
    for logged_at in typed_cells(&example["output"], "logged_at", "Timestamp") {
        let value = logged_at.as_str();
        assert!(
            gap_window.contains(&value) || daylight_window.contains(&value),
            "`{logged_at}` should be a New York wall clock that PostgreSQL maps into \
             [07:00, 07:30) UTC"
        );
    }
}

fn assert_has_duplicate_rows(table: &Value) {
    let bag_rows = rows(table);
    let distinct_rows: BTreeSet<String> = bag_rows.iter().map(Value::to_string).collect();
    assert!(
        distinct_rows.len() < bag_rows.len(),
        "bag-semantics fanout counterexample should contain identical duplicate rows, \
         got: {bag_rows:?}",
    );
}

#[test]
fn join_using_left_fanout_violates_uniqueness_and_sum_preservation() {
    let examples = counterexamples("schema.toml", "join_using_left_fanout.sql");
    for example in &examples {
        assert_eq!(column_names(&example["output"]), ["order_id", "amount", "payment_id"]);
    }
    let rendered_ids: Vec<String> = cells(&examples[0]["output"], "order_id")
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
    assert_has_duplicate_rows(&examples[2]["inputs"]["public.payments"]);
}

fn assert_anti_join_counterexample(output: &Value) {
    let order_ids = cells(output, "order_id");
    let right_keys = cells(output, "right_key");
    assert!(
        !order_ids.is_empty(),
        "anti-join counterexample must produce at least one surviving row, got: {output}",
    );
    assert_eq!(order_ids.len(), right_keys.len());
    for (order_id, right_key) in order_ids.iter().zip(&right_keys) {
        assert!(order_id["Int"].is_number(), "merged order_id must be non-null Int: {order_id}");
        assert_eq!(right_key.as_str(), Some("Null"), "anti-join right_key must be Null");
    }
}

#[test]
fn join_using_anti_join_keeps_left_key_non_null_when_right_is_null() {
    let example = counterexample("schema.toml", "join_using_anti_join.sql", 2);
    assert_eq!(column_names(&example["output"]), ["order_id", "amount", "right_key"]);
    assert_anti_join_counterexample(&example["output"]);
}

#[test]
fn join_using_alias_exposes_merged_columns_via_qualified_wildcard_and_ref() {
    let example = counterexample("schema.toml", "join_using_alias.sql", 3);
    let output = &example["output"];
    assert_eq!(column_names(output), ["order_id", "merged_id", "amount", "right_key"]);
    assert_anti_join_counterexample(output);
    let order_ids = cells(output, "order_id");
    let merged_ids = cells(output, "merged_id");
    assert_eq!(order_ids, merged_ids, "j.* order_id and j.order_id merged_id must match");
}

#[test]
fn join_using_nullable_key_contrasts_left_and_inner_join_with_select_star() {
    let example = counterexample("schema_join_using.toml", "join_using_nullable_key.sql", 2);
    let output = &example["output"];
    assert_eq!(column_names(output), ["tracking_code", "shipment_id", "weight", "carrier_id"]);
    let tracking_codes = cells(output, "tracking_code");
    let carrier_ids = cells(output, "carrier_id");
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
}

#[test]
fn numeric_left_join_fanout_json_duplicates_order_amounts() {
    let example = counterexample("schema_numeric.toml", "numeric_left_join_fanout.sql", 0);
    let amounts = typed_cells(&example["inputs"]["public.orders"], "amount", "Numeric");
    let totals = typed_cells(&example["output"], "total_amount", "Numeric");
    assert!(totals.len() > amounts.len(), "fanout should repeat an order: {amounts:?} {totals:?}");
    assert!(
        totals.iter().all(|total| amounts.contains(total)),
        "every output total should copy an input amount: {amounts:?} {totals:?}"
    );
}

#[test]
fn numeric_sum_over_empty_orders_is_null_despite_not_null_amount() {
    let example = counterexample("schema_numeric.toml", "numeric_empty_sum.sql", 0);
    assert_eq!(example["inputs"]["public.orders"]["rows"], json!([]));
    assert!(example["inputs"].get("public.payments").is_none());
    assert_eq!(example["output"]["rows"], json!([{"cells": ["Null"]}]));
}

#[test]
fn numeric_nan_quantity_breaks_a_filter_that_holds_for_int() {
    // PostgreSQL: NaN + 1 is NaN and NaN > NaN is false, so the filter drops a NaN quantity.
    let example = counterexample("schema_numeric_stock.toml", "numeric_nan_quantity.sql", 0);
    let quantities = typed_cells(&example["inputs"]["public.stock"], "quantity", "Numeric");
    assert!(quantities.iter().any(|quantity| quantity == "NaN"), "got: {quantities:?}");
}

#[test]
fn unconstrained_numeric_rejects_non_decimal_models() {
    // A finite PostgreSQL numeric is a terminating decimal, so no x has x + x + x = 1, while 0.5 + 0.5 = 1.
    let example = counterexample("schema_numeric_unconstrained.toml", "numeric_one_half.sql", 0);
    assert_eq!(typed_cells(&example["inputs"]["public.t"], "x", "Numeric"), ["0.5"]);
}

#[test]
fn opaque_join_fanout_renders_bare_token_and_json_tag() {
    let example = counterexample("schema_opaque.toml", "opaque_join_fanout.sql", 0);
    let cells = typed_cells(&example["output"], "account_id", "Opaque");
    assert!(cells.len() >= 2, "expected duplicate opaque keys in {cells:?}");
}

#[test]
fn order_by_aggregate_creates_one_row_on_empty_input() {
    let example = counterexample("schema.toml", "order_only_aggregate.sql", 0);
    assert_eq!(example["inputs"]["public.orders"]["rows"], json!([]));
    assert_eq!(example["output"]["rows"], json!([{"cells": ["Null"]}]));
}

#[test]
fn ordered_limit_allows_different_choices_in_separate_tied_subqueries() {
    let example = counterexample("schema.toml", "limited_ties.sql", 0);
    let rows = rows(&example["inputs"]["public.orders"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["cells"][1], rows[1]["cells"][1]);
    assert_ne!(rows[0]["cells"][0], rows[1]["cells"][0]);
    assert_eq!(example["output"]["rows"], json!([{"cells": ["Null"]}]));
}

#[test]
fn count_distinct_can_collapse_different_group_sizes() {
    let example = counterexample("schema.toml", "distinct_count.sql", 0);
    let rows = rows(&example["output"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["cells"][1], rows[1]["cells"][1]);
    assert_ne!(rows[0]["cells"][2], rows[1]["cells"][2]);
}

#[test]
fn in_list_keeps_duplicate_input_rows_once_each_even_with_a_null_item() {
    let example = counterexample("schema_join_using.toml", "in_list.sql", 0);
    assert_eq!(rows(&example["inputs"]["public.shipments"]).len(), 2);
    let rows = rows(&example["output"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
}

#[test]
fn not_in_list_with_null_never_returns_true() {
    let example = counterexample("schema_join_using.toml", "not_in_null.sql", 1);
    assert_eq!(example["output"]["rows"], json!([]));
}

#[test]
fn text_order_decodes_real_duplicates_between_literals_and_replays_filtered_counts() {
    let examples = counterexamples("schema_text_order.toml", "text_order.sql");
    let duplicates = rows(&examples[0]["output"]);
    assert_eq!(duplicates.len(), 2);
    assert_eq!(duplicates[0], duplicates[1]);
    let name = duplicates[0]["cells"][0]["Text"].as_str().unwrap();
    assert!("a" < name && name < "b", "{name:?}");
    assert_eq!(rows(&examples[2]["inputs"]["public.letters"]).len(), 3);
}

#[test]
fn text_patterns_preserve_duplicates_nulls_and_filtered_counts() {
    let example = counterexample("schema_text_order.toml", "like.sql", 0);
    let rows = rows(&example["output"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
    let label = rows[0]["cells"][0]["Text"].as_str().unwrap();
    assert!(label.starts_with('A') && label.chars().count() > 1);
}

#[test]
fn text_patterns_preserve_distinct_case_variants_in_code_point_order() {
    let example = counterexample("schema_text_order.toml", "ilike.sql", 0);
    let inputs = rows(&example["inputs"]["public.letters"]);
    let mut labels: Vec<_> =
        inputs.iter().map(|row| row["cells"][0]["Text"].as_str().unwrap()).collect();
    labels.sort_unstable();
    assert_eq!(labels, ["K", "k", "\u{212a}"]);
}

#[test]
fn semijoin_checks_duplicate_matches_empty_inputs_and_shadowed_names() {
    let example = counterexample("schema.toml", "semi_shadow.sql", 0);
    assert_eq!(rows(&example["inputs"]["public.orders"]).len(), 2);
}

#[test]
fn semijoin_distinguishes_not_in_from_not_exists_on_nulls() {
    let example = counterexample("schema_join_using.toml", "anti_in_empty.sql", 0);
    assert_eq!(rows(&example["inputs"]["public.carriers"]).len(), 0);
}

#[test]
fn average_global_empty_group_has_null_means() {
    let example = counterexample("schema_numeric.toml", "average_empty.sql", 0);
    assert_eq!(rows(&example["inputs"]["public.orders"]).len(), 0);
}

#[test]
fn average_uses_duplicate_rows_and_rounds_one_third_before_arithmetic() {
    let example = counterexample("schema.toml", "average_duplicates.sql", 0);
    assert_eq!(rows(&example["inputs"]["public.orders"]).len(), 3);
    let mean = &example["output"]["rows"][0]["cells"][1]["Numeric"];
    assert_eq!(mean, "0.33333333333333333333");
}

#[test]
fn average_preserves_fixed_scale_across_ctes_and_propagates_nan() {
    let example = counterexample("schema_numeric.toml", "average_special.sql", 0);
    assert_eq!(example["output"]["rows"][0]["cells"][1]["Numeric"], "NaN");
}

#[test]
fn extrema_global_empty_input_has_one_row_with_two_nulls() {
    let example = counterexample("schema.toml", "extrema_empty.sql", 0);
    assert_eq!(rows(&example["inputs"]["public.orders"]).len(), 0);
    assert_eq!(rows(&example["output"]).len(), 1);
}

#[test]
fn extrema_text_can_have_a_third_value_between_the_endpoints() {
    let example = counterexample("schema_text_order.toml", "extrema_text.sql", 0);
    let rows = rows(&example["inputs"]["public.letters"]);
    let mut words: Vec<_> =
        rows.iter().map(|row| row["cells"][0]["Text"].as_str().unwrap()).collect();
    words.sort_unstable();
    assert_eq!(words.len(), 3);
    assert_eq!((words[0], words[2]), ("a", "b"));
    assert!("a" < words[1] && words[1] < "b", "{words:?}");
}

#[test]
fn extrema_numeric_nan_is_above_both_infinities() {
    let example = counterexample("schema_numeric_unconstrained.toml", "extrema_special.sql", 0);
    let output = &example["output"]["rows"][0]["cells"];
    assert_eq!(output[1]["Numeric"], "-Infinity");
    assert_eq!(output[2]["Numeric"], "NaN");
}

#[test]
fn extrema_grouped_limit_can_select_two_equal_non_null_occurrences() {
    let example = counterexample("schema_numeric_unconstrained.toml", "extrema_groups.sql", 0);
    let rows = rows(&example["inputs"]["public.t"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
}

#[test]
fn scalar_comparison_keeps_duplicate_maxima_but_never_nulls() {
    let example = counterexample("schema_numeric_unconstrained.toml", "scalar_max.sql", 0);
    let rows = rows(&example["output"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1]);
}

#[test]
fn scalar_comparison_mean_can_exceed_the_minimum_but_never_the_maximum() {
    let schema = "schema_numeric_unconstrained.toml";
    let example = counterexample(schema, "scalar_average_witness.sql", 0);
    assert_eq!(rows(&example["inputs"]["public.t"]).len(), 2);
}

#[test]
fn scalar_comparison_sees_zero_count_on_empty_input() {
    let example = counterexample("schema_numeric_unconstrained.toml", "scalar_count.sql", 0);
    assert_eq!(example["output"]["rows"][0]["cells"][1]["Int"], 0);
}

#[test]
fn scalar_comparison_of_tied_ordered_limit_uses_one_choice_for_all_outer_rows() {
    let example = counterexample("schema.toml", "scalar_limit.sql", 1);
    assert_eq!(rows(&example["inputs"]["public.orders"]).len(), 2);
    assert_eq!(rows(&example["output"]).len(), 1);
}

#[test]
fn qualified_public_orders_counterexample_has_a_null_id() {
    let schema = "multipart_search_path_orders.toml";
    let example = counterexample(schema, "multipart_qualified_public_orders.sql", 0);
    let inputs = &example["inputs"];
    assert!(inputs.get("public.orders").is_some());
    assert_eq!(inputs["public.orders"]["rows"][0]["cells"][0], json!("Null"));
}

#[test]
fn cross_schema_inner_join_on_colliding_names_handles_nulls_and_bag_duplicates() {
    let schema = "multipart_search_path_orders.toml";
    let example = counterexample(schema, "multipart_cross_schema_inner_join.sql", 1);
    assert_eq!(input_tables(&example), BTreeSet::from(["billing.orders", "public.orders"]));
    let output_rows = rows(&example["output"]);
    assert!(output_rows.len() >= 2, "bag duplicates should yield colliding rows: {output_rows:?}");
    let unique_ids: BTreeSet<String> =
        output_rows.iter().map(|row| row["cells"][0].to_string()).collect();
    assert!(
        unique_ids.len() < output_rows.len(),
        "expected at least two output rows sharing cells[0]: {output_rows:?}"
    );
}

#[test]
fn cross_schema_left_join_on_colliding_names_exposes_null_padding_and_fanout() {
    let schema = "multipart_search_path_orders.toml";
    let examples = counterexamples(schema, "multipart_cross_schema_left_join.sql");
    let padded_rows = rows(&examples[0]["output"]);
    assert!(
        padded_rows.iter().any(|row| row["cells"][1] == json!("Null")),
        "LEFT JOIN should NULL-pad unmatched right columns: {padded_rows:?}"
    );
    let fanout_rows = rows(&examples[1]["output"]);
    assert!(fanout_rows.len() >= 2, "duplicate rows should violate unique: {fanout_rows:?}");
}

#[test]
fn cross_schema_foreign_key_allows_null_children() {
    let example = counterexample("multipart_fk.toml", "multipart_fk_nullable.sql", 0);
    let invoice_rows = rows(&example["inputs"]["billing.invoices"]);
    assert!(
        invoice_rows.iter().any(|row| row["cells"][1] == json!("Null")),
        "NULL child value must satisfy the foreign key: {invoice_rows:?}"
    );
}

#[test]
fn schema_qualified_preserves_sum_fails_with_canonical_rendering() {
    let (schema, query) = ("multipart_preserves_sum.toml", "multipart_preserves_sum_fail.sql");
    let report = json_report(schema, query);
    let result = &law_results(&report)[0];
    assert_eq!(result["label"]["law"], "preserves_sum");
    assert_eq!(result["label"]["text"], "preserves_sum(analytics.orders.amount -> total)");
    let violation = result["violation"].as_str().expect("a violated result names its violation");
    let names_both_totals = violation.starts_with("SUM(total) = ")
        && violation.contains(", SUM(analytics.orders.amount) = ");
    assert!(names_both_totals, "{violation}");
    let text = check(schema, query, "text").stdout;
    assert!(text.contains(&format!("]\n  Violation: {violation}\n")), "{text}");
    let example = &result["outcome"]["Violated"]["counterexample"];
    assert_eq!(input_tables(example), BTreeSet::from(["analytics.orders"]));
}

#[test]
fn literal_dot_table_names_produce_distinct_canonical_json_keys() {
    let example = counterexample("multipart_dotted_names.toml", "multipart_dotted_names.sql", 0);
    assert_eq!(input_tables(&example), BTreeSet::from(["\"a.b\".c", "a.\"b.c\""]));
}
