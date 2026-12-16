//! End-to-end tests of `sqlws check`.
//!
//! Every `.sql` file under `tests/fixtures/` declares its own checks in plain comment lines, which
//! the `every_*_fixture_*` tests run in process:
//!
//! ```text
//! -- check: schema_numeric.toml => Violated, Proven
//! --   text: Input table: public.orders
//! --   counterexample 0: len(/inputs/public.orders/rows) = 2
//! -- check: schema_numeric_stock.toml --bound 2 => Proven
//! -- check: schema_events_unknown_zone.toml => error: invalid time_zone
//! --   snapshot: session_unknown_time_zone_stderr
//! ```
//!
//! A `-- check:` line runs `sqlws check --schema tests/fixtures/<schema> [args] <fixture>`.
//! `=> A, B` adds `--format json` and expects these outcomes in law order, through every file of
//! the run, a violation sentence on exactly the violated laws, an empty stderr, and exit 1 when a
//! law is violated, else 0. `=> error: <message>` expects exit 2, an empty stdout, and `<message>`
//! in stderr.
//!
//! The indented lines below a check assert on its output. For an error that is its stderr, which
//! must not quote the check lines. Otherwise the JSON assertions read the JSON report, and the
//! text assertions read the stdout of an extra `--format text` run, which must exit like the JSON
//! run and print `FAIL` exactly when a law is violated.
//!
//! - `text: <s>` and `no text: <s>`: the output contains, or lacks, `<s>`.
//! - `line: <s>`: some output line equals `<s>`, ignoring trailing whitespace.
//! - `snapshot: <name>`: the output is section `## <name>` of the batched insta snapshot
//!   `fixture_outputs`, whose sections follow in name order.
//! - `json snapshot: <name>`: so is the JSON report, which must use two-space indentation; the
//!   section puts every block whose one-line form fits in 100 characters on one line.
//! - `json: <a> = <b>` and `json: <a> != <b>`: compares two values, each a JSON literal, a JSON
//!   pointer into the report (`/files/0/bound`), `len(<pointer>)` (an array length) or
//!   `keys(<pointer>)` (the sorted keys of an object).
//! - `counterexample <n>: <a> = <b>`: the same, with pointers into the counterexample of the law at
//!   index `<n>` (from 0).
//!
//! A fixture whose error output quotes its own lines keeps its checks in a sibling `<name>.checks`
//! file, so the quoted lines and their numbers stay put. A query in `laws/<law>/pass/` or
//! `laws/<law>/fail/` needs no checks: it runs against its folder's `schema.toml`, and every result
//! must be labelled `<law>` and be `Proven` or `Violated` respectively.
//!
//! The Rust tests cover the rest: stdin, `--query`, the compiled binary, and counterexample
//! witnesses whose expected properties need more than a comparison.
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Debug, Write as _};
use std::io::Write;
use std::ops::RangeBounds;
use std::path::Path;
use std::process::{Command, Stdio};
use std::str::Lines;
use std::{fs, panic};

use serde_json::{Value, json};
use sqlws::ExitStatus;

const FIXTURES: &str = "tests/fixtures";
const SCHEMA_PATH: &str = "tests/fixtures/schema.toml";
const PASSING_QUERY_PATH: &str = "tests/fixtures/passing_order_totals.sql";
const FAILING_QUERY_PATH: &str = "tests/fixtures/failing_left_join_fanout.sql";

struct CliRun {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn run_check(schema: &str, args: &[&str]) -> CliRun {
    let args = [&["sqlws", "check", "--schema", schema], args].concat();
    let mut out = Vec::new();
    let mut err_out = Vec::new();
    let status = sqlws::run(args, &mut out, &mut err_out);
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

fn file_results(file: &Value) -> &[Value] {
    file["results"].as_array().expect("results should be a JSON array")
}

fn law_results(report: &Value) -> Vec<&Value> {
    let files = report["files"].as_array().expect("files should be a JSON array");
    files.iter().flat_map(file_results).collect()
}

fn outcome_names(report: &Value) -> Vec<&str> {
    law_results(report)
        .into_iter()
        .map(|result| {
            let outcome = result["outcome"].as_object().expect("outcome should be a JSON object");
            outcome.keys().next().expect("outcome should name its variant").as_str()
        })
        .collect()
}

fn is_violated(result: &Value) -> bool {
    result["outcome"].get("Violated").is_some()
}

fn assert_violation_sentences<'a>(results: impl IntoIterator<Item = &'a Value>) {
    for result in results {
        assert_eq!(
            result["violation"].is_string(),
            is_violated(result),
            "expected a violation sentence exactly on violated results, got: {result}",
        );
    }
}

fn assert_all_outcomes_have_variant(file: &Value, variant: &str) {
    let results = file_results(file);
    assert!(!results.is_empty(), "expected at least one law result");
    assert!(
        results.iter().all(|entry| entry["outcome"].get(variant).is_some()),
        "expected every result to have outcome `{variant}`, got: {results:?}",
    );
    assert_violation_sentences(results);
}

/// Named outputs that become sections of the batched `fixture_outputs` snapshot.
type Sections = Vec<(String, String)>;

#[derive(Debug)]
struct Check {
    query: String,
    schema: String,
    args: Vec<String>,
    expected: Expected,
    text: Vec<TextAssertion>,
    json: Vec<JsonComparison>,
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

#[derive(Debug)]
struct JsonComparison {
    counterexample: Option<usize>,
    comparison: String,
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
        let (text, json, json_snapshot) = (Vec::new(), Vec::new(), None);
        Self { query, schema, args, expected, text, json, json_snapshot }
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
        let mut folders = query.strip_prefix(&fixture("laws/"))?.split('/');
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
            "json" => self.json.push(JsonComparison { counterexample: None, comparison: value }),
            _ => {
                let law = key.strip_prefix("counterexample ").and_then(|law| law.parse().ok());
                let Some(law) = law else {
                    panic!("`{}`: unknown assertion `{key}`", self.query);
                };
                self.json.push(JsonComparison { counterexample: Some(law), comparison: value });
            }
        }
    }

    fn run(&self, format: Option<&str>) -> CliRun {
        let mut args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        args.extend(format.into_iter().flat_map(|format| ["--format", format]));
        args.push(&self.query);
        run_check(&self.schema, &args)
    }

    fn verify(&self) -> Sections {
        match &self.expected {
            Expected::Outcomes(outcomes) => {
                let (run, report) = self.json_run();
                assert_eq!(outcome_names(&report), *outcomes, "{self}");
                self.verify_report(&run, &report)
            }
            Expected::LawVerdict { law, outcome } => {
                let (run, report) = self.json_run();
                let results = law_results(&report);
                assert!(!results.is_empty(), "{self} should check at least one law");
                for result in results {
                    assert_eq!(result["label"]["law"], law.as_str(), "{self}: {result}");
                    assert!(result["outcome"].get(outcome).is_some(), "{self}: {result}");
                }
                self.verify_report(&run, &report)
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

    fn verify_report(&self, json_run: &CliRun, report: &Value) -> Sections {
        let results = law_results(report);
        assert_violation_sentences(results.iter().copied());
        let violated = results.into_iter().any(is_violated);
        let status = if violated { ExitStatus::Violated } else { ExitStatus::Pass };
        assert_eq!(json_run.status, status, "{self}");
        for comparison in &self.json {
            self.verify_comparison(report, comparison);
        }
        let mut sections = Sections::new();
        if let Some(name) = &self.json_snapshot {
            sections.push((name.clone(), reflow_json(&json_run.stdout)));
        }
        if self.text.is_empty() {
            return sections;
        }
        let text_run = self.run(Some("text"));
        assert_eq!(text_run.status, status, "{self} --format text");
        assert!(text_run.stderr.is_empty(), "{self}: expected empty stderr: {}", text_run.stderr);
        assert_eq!(text_run.stdout.contains("FAIL"), violated, "{self}: {}", text_run.stdout);
        sections.extend(self.verify_text(&text_run.stdout));
        sections
    }

    fn verify_comparison(&self, report: &Value, assertion: &JsonComparison) {
        let JsonComparison { counterexample, comparison } = assertion;
        let root = match counterexample {
            Some(law) => law_results(report)
                .get(*law)
                .and_then(|result| result.pointer("/outcome/Violated/counterexample"))
                .unwrap_or_else(|| panic!("{self}: law {law} has no counterexample")),
            None => report,
        };
        let (left, compared) = comparison.split_once(' ').unwrap_or_default();
        let (expect_equal, right) = match compared.split_once(' ') {
            Some(("=", right)) => (true, right),
            Some(("!=", right)) => (false, right),
            _ => panic!("{self}: `{comparison}` should read `<a> = <b>` or `<a> != <b>`"),
        };
        let (left, right) = (json_operand(root, left), json_operand(root, right));
        let message = format!("{self}: `{comparison}` compares {left} with {right}");
        assert_eq!(left == right, expect_equal, "{message}");
    }

    fn verify_error(&self, message: &str) -> Sections {
        let reads_json = self.json_snapshot.is_some() || !self.json.is_empty();
        assert!(!reads_json, "{self}: an error has no JSON report");
        let run = self.run(None);
        assert_eq!(run.status, ExitStatus::Error, "{self}: {}", run.stdout);
        assert!(run.stdout.is_empty(), "{self}: expected empty stdout, got: {}", run.stdout);
        assert!(run.stderr.contains(message), "{self}: expected `{message}` in: {}", run.stderr);
        let quotes_checks = run.stderr.contains("-- check:") || run.stderr.contains("--   ");
        assert!(!quotes_checks, "{self} quotes its own checks: {}", run.stderr);
        self.verify_text(&run.stderr)
    }

    fn verify_text(&self, output: &str) -> Sections {
        let mut sections = Sections::new();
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
                TextAssertion::Snapshot(name) => sections.push((name.clone(), output.to_owned())),
            }
        }
        sections
    }
}

fn json_operand(root: &Value, operand: &str) -> Value {
    let at =
        |pointer: &str| root.pointer(pointer).unwrap_or_else(|| panic!("no `{pointer}` in {root}"));
    let call = |function: &str| operand.strip_prefix(function)?.strip_suffix(')');
    if let Some(pointer) = call("len(") {
        let items = at(pointer).as_array().unwrap_or_else(|| panic!("`{pointer}` is no array"));
        return Value::from(items.len());
    }
    if let Some(pointer) = call("keys(") {
        let object = at(pointer).as_object().unwrap_or_else(|| panic!("`{pointer}` is no object"));
        return object.keys().map(String::as_str).collect();
    }
    if operand.starts_with('/') {
        return at(operand).clone();
    }
    serde_json::from_str(operand).unwrap_or_else(|err| panic!("`{operand}` is no JSON: {err}"))
}

/// One line of serde's pretty JSON, with the lines up to its closing bracket if it opens a block.
enum PrettyJson {
    Line(String),
    Block { open: String, items: Vec<PrettyJson>, close: String },
}

impl PrettyJson {
    fn parse(line: &str, lines: &mut Lines<'_>, depth: usize) -> Self {
        let indent = "  ".repeat(depth);
        let text = line.strip_prefix(&indent).filter(|text| !text.starts_with(' '));
        let text = text.unwrap_or_else(|| panic!("`{line}` should be indented by {depth} levels"));
        if !text.ends_with(['{', '[']) {
            return Self::Line(text.to_owned());
        }
        let mut items = Vec::new();
        loop {
            let line = lines.next().expect("a JSON block should close");
            let close = line.strip_prefix(&indent).filter(|rest| rest.starts_with(['}', ']']));
            if let Some(close) = close {
                return Self::Block { open: text.to_owned(), items, close: close.to_owned() };
            }
            items.push(Self::parse(line, lines, depth + 1));
        }
    }

    fn one_line(&self) -> String {
        match self {
            Self::Line(text) => text.clone(),
            Self::Block { open, items, close } => {
                let items: Vec<String> = items.iter().map(Self::one_line).collect();
                format!("{open}{}{close}", items.join(" "))
            }
        }
    }

    fn render(&self, depth: usize, out: &mut String) {
        let indent = "  ".repeat(depth);
        let one_line = self.one_line();
        let Self::Block { open, items, close } = self else {
            return writeln!(out, "{indent}{one_line}").expect("writing to a String succeeds");
        };
        if one_line.chars().count() <= 100 {
            return writeln!(out, "{indent}{one_line}").expect("writing to a String succeeds");
        }
        writeln!(out, "{indent}{open}").expect("writing to a String succeeds");
        for item in items {
            item.render(depth + 1, out);
        }
        writeln!(out, "{indent}{close}").expect("writing to a String succeeds");
    }
}

fn reflow_json(pretty: &str) -> String {
    let mut lines = pretty.lines();
    let first = lines.next().expect("a JSON report should not be empty");
    let json = PrettyJson::parse(first, &mut lines, 0);
    assert!(lines.next().is_none(), "a JSON report should hold one value");
    let mut out = String::new();
    json.render(0, &mut out);
    out
}

fn fixture_checks(query: &str) -> Vec<Check> {
    let source = fs::read_to_string(query).expect("a fixture should be readable");
    let sidecar = fs::read_to_string(Path::new(query).with_extension("checks")).unwrap_or_default();
    let mut checks: Vec<Check> = Check::law_folder(query).into_iter().collect();
    for line in source.lines().chain(sidecar.lines()) {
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

fn verify_fixtures(queries: impl Iterator<Item = String>) -> BTreeMap<String, String> {
    let mut checks = Vec::new();
    let mut unchecked = Vec::new();
    for query in queries {
        let found = fixture_checks(&query);
        if found.is_empty() {
            unchecked.push(query);
        }
        checks.extend(found);
    }
    assert!(unchecked.is_empty(), "fixtures without checks: {unchecked:?}");
    let mut sections = BTreeMap::new();
    let mut failures = Vec::new();
    for check in &checks {
        let Ok(outputs) = panic::catch_unwind(|| check.verify()) else {
            failures.push(check.to_string());
            continue;
        };
        for (name, output) in outputs {
            assert!(sections.insert(name.clone(), output).is_none(), "two `{name}` snapshots");
        }
    }
    assert!(failures.is_empty(), "failed fixture checks:\n{}", failures.join("\n"));
    sections
}

#[test]
fn every_fixture_meets_its_checks() {
    let queries = fixture_files(Path::new(FIXTURES), "sql").into_iter();
    let sections = verify_fixtures(queries.filter(|query| Check::law_folder(query).is_none()));
    let mut batch = String::new();
    for (name, output) in &sections {
        write!(batch, "## {name}\n{output}").expect("writing to a String succeeds");
    }
    insta::assert_snapshot!("fixture_outputs", batch);
}

#[test]
fn every_law_fixture_gives_its_verdict() {
    let sections =
        verify_fixtures(fixture_files(&Path::new(FIXTURES).join("laws"), "sql").into_iter());
    assert!(sections.is_empty(), "law fixtures take no snapshots");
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
    let query = fixture(query);
    let run = run_check(&fixture(schema), &["--format", format, &query]);
    assert!(run.stderr.is_empty(), "`{query}`: expected empty stderr, got: {}", run.stderr);
    run
}

fn json_report(schema: &str, query: &str) -> Value {
    serde_json::from_str(&check(schema, query, "json").stdout).expect("stdout should be valid JSON")
}

fn counterexamples(schema: &str, query: &str) -> Vec<Value> {
    let report = json_report(schema, query);
    let results = law_results(&report).into_iter();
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

fn run_binary(args: &[&str], stdin: &[u8]) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sqlws"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sqlws should start");
    child.stdin.take().unwrap().write_all(stdin).expect("should send stdin");
    let output = child.wait_with_output().expect("sqlws should finish");
    let utf8 = |bytes| String::from_utf8(bytes).expect("output should be valid UTF-8");
    (output.status.code(), utf8(output.stdout), utf8(output.stderr))
}

fn assert_one_file_report(args: &[&str], stdin: &[u8], code: i32, source: &str, variant: &str) {
    let args = [&["check", "--schema", SCHEMA_PATH], args].concat();
    let (actual, stdout, stderr) = run_binary(&args, stdin);
    assert_eq!(actual, Some(code), "{args:?}: {stderr}");
    assert!(stderr.is_empty(), "{args:?}: expected empty stderr, got: {stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("stdout should be valid JSON");
    assert_eq!(report["files"][0]["query"], source);
    assert_eq!(report["files"][0]["bound"], 2);
    assert_all_outcomes_have_variant(&report["files"][0], variant);
}

#[test]
fn stdin_and_query_sources_accept_leading_directives_and_trailing_options() {
    let sql = "-- @bound 2\n-- @law unique(order_id)\nSELECT order_id FROM orders";
    assert_one_file_report(&["--format", "json", "-"], sql.as_bytes(), 0, "<stdin>", "Proven");
    let sql = "-- @law unique(order_id)\nSELECT order_id FROM payments";
    let args = ["--query", sql, "--bound", "2", "--format", "json"];
    assert_one_file_report(&args, b"", 1, "<query>", "Violated");
}

#[test]
fn stdin_preserves_file_order_and_respects_the_cli_bound() {
    let args = ["check", "--schema", SCHEMA_PATH];
    let args = [&args[..], &[PASSING_QUERY_PATH, "-", FAILING_QUERY_PATH, "--bound", "2"]].concat();
    let (code, stdout, stderr) = run_binary(&args, include_bytes!("fixtures/bound_override.sql"));
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.is_empty());
    let headers: Vec<_> = stdout.lines().filter(|line| line.starts_with("==>")).collect();
    assert_eq!(
        headers,
        [PASSING_QUERY_PATH, "<stdin>", FAILING_QUERY_PATH]
            .map(|path| format!("==> {path} (bound: 2)"))
    );
}

fn assert_rejected(schema: &str, args: &[&str], stdin: &[u8], messages: &[&str]) {
    let args = [&["check", "--schema", schema], args].concat();
    let (code, stdout, stderr) = run_binary(&args, stdin);
    assert_eq!(code, Some(2), "{args:?}: {stderr}");
    assert!(stdout.is_empty(), "{args:?}: expected empty stdout, got: {stdout}");
    for message in messages {
        assert!(stderr.contains(message), "{args:?}: expected `{message}` in: {stderr}");
    }
}

#[test]
fn rejected_inputs_exit_2_with_an_empty_stdout() {
    let bad_law_column = include_bytes!("fixtures/bad_law_column.sql");
    let args = ["--format", "json", PASSING_QUERY_PATH, "-"];
    assert_rejected(SCHEMA_PATH, &args, bad_law_column, &["<stdin>", "ordr_id"]);
    assert_rejected(SCHEMA_PATH, &["-"], &[0xff], &["failed to read query `<stdin>`"]);
    assert_rejected("missing.toml", &["-", "-"], b"", &["stdin", "only once"]);
    let missing_query = "tests/fixtures/does_not_exist.sql";
    assert_rejected(SCHEMA_PATH, &[missing_query], b"", &[missing_query]);
    let unlawful = ["--query", "SELECT * FROM orders"];
    assert_rejected(SCHEMA_PATH, &unlawful, b"", &["<query>", "law directive"]);
    let sql = include_str!("fixtures/passing_order_totals.sql");
    for extra in [&[PASSING_QUERY_PATH][..], &["-"], &["--query", sql]] {
        assert_rejected(SCHEMA_PATH, &[&["--query", sql], extra].concat(), b"", &["--query"]);
    }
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
        let (actual, stdout, stderr) = run_binary(&["check", "--schema", &schema, &query], b"");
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
fn numeric_nan_quantity_breaks_a_filter_that_holds_for_int() {
    // PostgreSQL: NaN + 1 is NaN and NaN > NaN is false, so the filter drops a NaN quantity.
    let example = counterexample("schema_numeric_stock.toml", "numeric_nan_quantity.sql", 0);
    let quantities = typed_cells(&example["inputs"]["public.stock"], "quantity", "Numeric");
    assert!(quantities.iter().any(|quantity| quantity == "NaN"), "got: {quantities:?}");
}

#[test]
fn opaque_join_fanout_renders_bare_token_and_json_tag() {
    let example = counterexample("schema_opaque.toml", "opaque_join_fanout.sql", 0);
    let cells = typed_cells(&example["output"], "account_id", "Opaque");
    assert!(cells.len() >= 2, "expected duplicate opaque keys in {cells:?}");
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
    let result = law_results(&report)[0];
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
