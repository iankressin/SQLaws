//! End-to-end tests of `sqlws check`.
//!
//! Every `.sql` file under `tests/fixtures/` declares its own checks in plain comment lines, which
//! the `every_*_fixture_*` tests run through the compiled binary:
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
//! A `-- check:` line runs `sqlws check --schema tests/fixtures/<schema> [args] <fixture>`. In
//! `<schema> [args] with <key> = <value>`, the schema is a copy of `<schema>` that starts with the
//! line `<key> = <value>` and drops its own one-line `<key> = ...` entry, if any; a JSON snapshot
//! shows the declared `<schema> with <key> = <value>` in place of the copy's path. `=> A, B` adds
//! `--format json` and expects these outcomes in law order, through every file of the run, a
//! violation sentence on exactly the violated laws, an empty stderr, and exit 1 when a law is
//! violated, else 0. `=> error: <message>` expects exit 2, an empty stdout, and `<message>` in
//! stderr.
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
//!   pointer into the report (`/files/0/bound`), `len(<pointer>)` (an array length),
//!   `keys(<pointer>)` (the sorted keys of an object) or `column(<pointer>, <name>)` (the cells of
//!   column `<name>` of the table at `<pointer>`, which must have rows, as an array).
//! - `counterexample <n>: <a> = <b>`: the same, with pointers into the counterexample of the law at
//!   index `<n>` (from 0).
//!
//! A fixture whose error output quotes its own lines keeps its checks in a sibling `<name>.checks`
//! file, so the quoted lines and their numbers stay put; its errors must name the fixture. A query
//! in `laws/<law>/pass/` or `laws/<law>/fail/` needs no checks: it runs against its folder's
//! `schema.toml`, and every result must be labelled `<law>` and be `Proven` or `Violated`
//! respectively.
//!
//! The Rust tests cover the rest: stdin, `--query`, and a text report read failure by failure.
#![cfg(test)]

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::Path;
use std::process::{self, Command, Stdio};
use std::{fs, panic, thread};

use serde_json::Value;
use sqlws::ExitStatus;
use sqlws_ir::LawName;

const FIXTURES: &str = "tests/fixtures";
const SCHEMA_PATH: &str = "tests/fixtures/schema.toml";
const PASSING_QUERY_PATH: &str = "tests/fixtures/passing_order_totals.sql";
const FAILING_QUERY_PATH: &str = "tests/fixtures/failing_left_join_fanout.sql";

struct CliRun {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_sqlws(schema: &str, args: &[&str], stdin: &[u8]) -> CliRun {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sqlws"))
        .args(["check", "--schema", schema])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sqlws should start");
    child.stdin.take().unwrap().write_all(stdin).expect("should send stdin");
    let output = child.wait_with_output().expect("sqlws should finish");
    let utf8 = |bytes| String::from_utf8(bytes).expect("output should be valid UTF-8");
    CliRun { code: output.status.code(), stdout: utf8(output.stdout), stderr: utf8(output.stderr) }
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

fn law_results(report: &Value) -> Vec<&Value> {
    let files = report["files"].as_array().expect("files should be a JSON array");
    let results = files.iter().map(|file| file["results"].as_array());
    results.flat_map(|results| results.expect("results should be a JSON array")).collect()
}

fn outcome_names(report: &Value) -> Vec<&str> {
    let outcomes = law_results(report).into_iter().map(|result| result["outcome"].as_object());
    let outcomes = outcomes.map(|outcome| outcome.expect("outcome should be a JSON object"));
    outcomes
        .map(|outcome| outcome.keys().next().expect("outcome should name its variant").as_str())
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

/// Named outputs that become sections of the batched `fixture_outputs` snapshot.
type Sections = Vec<(String, String)>;

#[derive(Debug)]
struct Check {
    query: String,
    schema: String,
    schema_file: String,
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
        self.args.iter().try_for_each(|arg| write!(f, " {arg}"))?;
        write!(f, " {}", self.query)
    }
}

impl Check {
    fn new(query: &str, schema: String, args: Vec<String>, expected: Expected) -> Self {
        let query = query.to_owned();
        let (text, json, json_snapshot) = (Vec::new(), Vec::new(), None);
        let schema_file = schema.clone();
        Self { query, schema, schema_file, args, expected, text, json, json_snapshot }
    }

    fn parse(query: &str, declaration: &str) -> Self {
        let (invocation, expected) = declaration
            .split_once(" => ")
            .unwrap_or_else(|| panic!("`{query}`: `{declaration}` should hold ` => `"));
        let (invocation, overlay) = match invocation.split_once(" with ") {
            Some((schema, line)) => (schema, Some(line)),
            None => (invocation, None),
        };
        let mut words = invocation.split_whitespace().map(str::to_owned);
        let schema = words.next().unwrap_or_else(|| panic!("`{query}`: a check needs a schema"));
        let expected = match expected.strip_prefix("error: ") {
            Some(message) => Expected::Error(message.to_owned()),
            None => Expected::Outcomes(expected.split(", ").map(str::to_owned).collect()),
        };
        let mut check = Self::new(query, fixture(&schema), words.collect(), expected);
        if let Some(line) = overlay {
            check.schema_file = overlay_schema(&schema, line);
            check.schema = format!("{} with {line}", check.schema);
        }
        check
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
        run_sqlws(&self.schema_file, &args, b"")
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
        let code = Some(status as i32);
        assert_eq!(json_run.code, code, "{self}");
        for comparison in &self.json {
            self.verify_comparison(report, comparison);
        }
        let mut sections = Sections::new();
        if let Some(name) = &self.json_snapshot {
            let declared = json_run.stdout.replace(
                &Value::from(self.schema_file.as_str()).to_string(),
                &Value::from(self.schema.as_str()).to_string(),
            );
            sections.push((name.clone(), reflow_json(&declared)));
        }
        if self.text.is_empty() {
            return sections;
        }
        let text_run = self.run(Some("text"));
        assert_eq!(text_run.code, code, "{self} --format text");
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
        let equal = comparison.split_once(" = ").map(|(left, right)| (left, true, right));
        let unequal = comparison.split_once(" != ").map(|(left, right)| (left, false, right));
        let operands = equal.into_iter().chain(unequal).min_by_key(|(left, ..)| left.len());
        let Some((left, expect_equal, right)) = operands else {
            panic!("{self}: `{comparison}` should read `<a> = <b>` or `<a> != <b>`");
        };
        let (left, right) = (json_operand(root, left), json_operand(root, right));
        let message = format!("{self}: `{comparison}` compares {left} with {right}");
        assert_eq!(left == right, expect_equal, "{message}");
    }

    fn verify_error(&self, message: &str) -> Sections {
        let reads_json = self.json_snapshot.is_some() || !self.json.is_empty();
        assert!(!reads_json, "{self}: an error has no JSON report");
        let run = self.run(None);
        assert_eq!(run.code, Some(ExitStatus::Error as i32), "{self}: {}", run.stdout);
        assert!(run.stdout.is_empty(), "{self}: expected empty stdout, got: {}", run.stdout);
        assert!(run.stderr.contains(message), "{self}: expected `{message}` in: {}", run.stderr);
        let quotes_checks = run.stderr.contains("-- check:") || run.stderr.contains("--   ");
        assert!(!quotes_checks, "{self} quotes its own checks: {}", run.stderr);
        let quotes_query = Path::new(&self.query).with_extension("checks").is_file();
        let names_query = !quotes_query || run.stderr.contains(&self.query);
        assert!(names_query, "{self} should name its query: {}", run.stderr);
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

/// Writes the copy of fixture `schema` that starts with `line`, which sets `<key>`, and drops the
/// one-line `<key> = ...` entry of `schema` if it has one, and returns the path of the copy with `/`
/// separators, as sqlws prints it. The copy is renamed into place, so a sqlws run in another test
/// process never reads it half-written.
fn overlay_schema(schema: &str, line: &str) -> String {
    let (key, _) = line.split_once(" = ").unwrap_or_else(|| panic!("`{line}` should set a key"));
    assert!(!line.contains(" --"), "`{line}`: arguments go before ` with `");
    let replaced = format!("{key} = ");
    let base = fs::read_to_string(fixture(schema)).expect("an overlaid schema should be readable");
    let (dropped, kept): (Vec<&str>, Vec<&str>) =
        base.lines().partition(|base_line| base_line.starts_with(&replaced));
    let one_line =
        |entry: &&str| entry.matches(['[', '{']).count() == entry.matches([']', '}']).count();
    assert!(dropped.iter().all(one_line), "`{schema}` should set `{key}` on one line");
    let toml = format!("{line}\n{}\n", kept.join("\n"));
    let mut hasher = DefaultHasher::new();
    toml.hash(&mut hasher);
    let path =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{:x}-{schema}", hasher.finish()));
    let partial = path.with_extension(format!("{}.partial", process::id()));
    fs::write(&partial, toml).expect("the overlaid schema should be writable");
    fs::rename(&partial, &path).expect("the overlaid schema should move into place");
    let path = path.to_str().expect("the overlaid schema path should be UTF-8");
    path.replace('\\', "/")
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
    if let Some(arguments) = call("column(") {
        let (pointer, name) = arguments.split_once(", ").unwrap_or_else(|| {
            panic!("`{operand}` should read `column(<pointer>, <name>)`");
        });
        let table = at(pointer);
        let names =
            table["columns"].as_array().unwrap_or_else(|| panic!("`{pointer}` is no table"));
        let index = names.iter().position(|column| column == name);
        let index = index.unwrap_or_else(|| panic!("`{pointer}` has no column `{name}`"));
        let rows = table["rows"].as_array().filter(|rows| !rows.is_empty());
        let rows = rows.unwrap_or_else(|| panic!("`{pointer}` has no rows"));
        let cell_of = |row: &Value| {
            let found = row["cells"].get(index).cloned();
            found.unwrap_or_else(|| panic!("`{pointer}` has a row without column `{name}`: {row}"))
        };
        return rows.iter().map(cell_of).collect();
    }
    if operand.starts_with('/') {
        return at(operand).clone();
    }
    serde_json::from_str(operand).unwrap_or_else(|err| panic!("`{operand}` is no JSON: {err}"))
}

/// Joins every block of serde's pretty JSON whose one-line form fits in 100 characters onto one
/// line, asserting the two-space indentation of the original.
fn reflow_json(pretty: &str) -> String {
    let mut lines: Vec<(usize, String)> = Vec::new();
    let mut open_blocks: Vec<usize> = Vec::new();
    for line in pretty.lines() {
        let text = line.trim_start();
        let closes = text.starts_with(['}', ']']);
        let depth = open_blocks.len().saturating_sub(usize::from(closes));
        assert_eq!(line.len() - text.len(), 2 * depth, "`{line}` should sit at depth {depth}");
        if closes {
            let start = open_blocks.pop().expect("a JSON block should open before it closes");
            let items: Vec<&str> =
                lines[start + 1..].iter().map(|(_, item)| item.as_str()).collect();
            let one_line = format!("{}{}{text}", lines[start].1, items.join(" "));
            if one_line.chars().count() <= 100 {
                lines.truncate(start);
                lines.push((depth, one_line));
                continue;
            }
        }
        lines.push((depth, text.to_owned()));
        if text.ends_with(['{', '[']) {
            open_blocks.push(lines.len() - 1);
        }
    }
    assert!(open_blocks.is_empty(), "every JSON block should close");
    let mut out = String::new();
    for (depth, text) in lines {
        writeln!(out, "{}{text}", "  ".repeat(depth)).expect("writing to a String succeeds");
    }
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

fn verify_each(checks: &[Check]) -> Vec<thread::Result<Sections>> {
    checks.iter().map(|check| panic::catch_unwind(|| check.verify())).collect()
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
    let workers = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let verified: Vec<_> = thread::scope(|scope| {
        let chunks = checks.chunks(checks.len().div_ceil(workers).max(1));
        let handles: Vec<_> = chunks.map(|chunk| scope.spawn(|| verify_each(chunk))).collect();
        handles.into_iter().flat_map(|handle| handle.join().expect("checks catch panics")).collect()
    });
    let mut sections = BTreeMap::new();
    let mut failures = Vec::new();
    for (check, verified) in checks.iter().zip(verified) {
        let Ok(outputs) = verified else {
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
    let directive_laws = sqlws_frontend::directive_laws();
    for law in directive_laws.iter().map(LawName::as_str) {
        let folder = laws.join(law);
        assert!(folder.join("schema.toml").is_file(), "`{law}` should have a schema.toml");
        for verdict in ["pass", "fail"] {
            let queries = fixture_files(&folder.join(verdict), "sql");
            assert!(!queries.is_empty(), "`{law}/{verdict}` should hold at least one .sql file");
        }
    }
    for entry in fs::read_dir(&laws).expect("the law fixtures should be listable") {
        let path = entry.expect("a law fixture entry should be readable").path();
        let name = path.file_name().unwrap().to_str().unwrap();
        let names_a_law = directive_laws.iter().any(|law| law.as_str() == name);
        assert!(!path.is_dir() || names_a_law, "law folder `{name}` names no directive law");
    }
}

fn assert_one_file_report(args: &[&str], stdin: &[u8], code: i32, source: &str, variant: &str) {
    let CliRun { code: actual, stdout, stderr } = run_sqlws(SCHEMA_PATH, args, stdin);
    assert_eq!(actual, Some(code), "{args:?}: {stderr}");
    assert!(stderr.is_empty(), "{args:?}: expected empty stderr, got: {stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("stdout should be valid JSON");
    assert_eq!(report["files"][0]["query"], source);
    assert_eq!(report["files"][0]["bound"], 2);
    assert_eq!(outcome_names(&report), [variant], "{args:?}");
    assert_violation_sentences(law_results(&report));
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
    let args = [PASSING_QUERY_PATH, "-", FAILING_QUERY_PATH, "--bound", "2"];
    let stdin = include_bytes!("fixtures/bound_override.sql");
    let CliRun { code, stdout, stderr } = run_sqlws(SCHEMA_PATH, &args, stdin);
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
    let CliRun { code, stdout, stderr } = run_sqlws(schema, args, stdin);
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
fn each_failure_renders_only_its_own_inputs() {
    let run = run_sqlws(SCHEMA_PATH, &[&fixture("law_inputs.sql")], b"");
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    let (first, second) = run.stdout.split_once("FAIL  preserves_count").unwrap();
    assert!(first.contains("FAIL  unique(amount)  [counterexample found: 2 input rows]"));
    assert!(!first.contains("public.payments"));
    assert!(second.contains("Input table: public.payments"));
}
