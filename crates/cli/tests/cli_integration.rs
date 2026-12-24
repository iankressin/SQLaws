#![cfg(test)]

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::{fs, panic, thread};

use serde_json::Value;
use sqlws::ExitStatus;
use sqlws_ir::LawName;

const FIXTURES: &str = "tests/fixtures";
const SCHEMA_PATH: &str = "tests/fixtures/schemas/schema.toml";
const PASSING_QUERY_PATH: &str = "tests/fixtures/cli/reports/passing_order_totals.sql";
const FAILING_QUERY_PATH: &str = "tests/fixtures/cli/reports/failing_left_join_fanout.sql";

struct CliRun {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_sqlws(schema: &str, args: &[&str], stdin: &[u8]) -> CliRun {
    run_sqlws_in(Path::new("."), schema, args, stdin)
}

fn run_sqlws_in(root: &Path, schema: &str, args: &[&str], stdin: &[u8]) -> CliRun {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sqlws"))
        .current_dir(root)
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

struct FixtureProject {
    root: PathBuf,
}

impl FixtureProject {
    fn new() -> Self {
        let root =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fixtures-{}", process::id()));
        fs::create_dir(&root).expect("a fixture project should be new");
        let project = Self { root };
        fs::create_dir_all(project.root.join(FIXTURES))
            .expect("the fixture directory should exist");
        project
    }

    fn stage(&self) -> Vec<String> {
        let sources = ["sql", "pgsql", "checks", "toml"]
            .into_iter()
            .flat_map(|extension| fixture_files(Path::new(FIXTURES), extension));
        let mut queries = Vec::new();
        for source in sources {
            let relative = Path::new(&source).strip_prefix(FIXTURES).unwrap();
            let extension = relative.extension().unwrap();
            let parts: Vec<_> = relative.iter().map(|part| part.to_str().unwrap()).collect();
            let name = match parts.as_slice() {
                ["laws", ..] => continue,
                ["sql" | "cli", _, name] => name,
                ["schemas", name] if extension == "toml" => name,
                _ => panic!("unexpected fixture path `{source}`"),
            };
            let path = fixture(name);
            let target = self.root.join(&path);
            assert!(!target.exists(), "duplicate fixture name `{name}` in `{source}`");
            fs::copy(&source, target).unwrap_or_else(|err| panic!("cannot copy `{source}`: {err}"));
            if extension == "sql" {
                queries.push(path);
            }
        }
        queries
    }
}

impl Drop for FixtureProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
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

type Sections = Vec<(String, String)>;

#[derive(Debug)]
struct Check {
    root: PathBuf,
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
    fn new(
        root: &Path,
        query: &str,
        schema: String,
        args: Vec<String>,
        expected: Expected,
    ) -> Self {
        let root = root.to_owned();
        let query = query.to_owned();
        let (text, json, json_snapshot) = (Vec::new(), Vec::new(), None);
        let schema_file = schema.clone();
        Self { root, query, schema, schema_file, args, expected, text, json, json_snapshot }
    }

    fn parse(root: &Path, query: &str, declaration: &str) -> Self {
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
        let mut check = Self::new(root, query, fixture(&schema), words.collect(), expected);
        if let Some(line) = overlay {
            check.schema_file = overlay_schema(root, &schema, line);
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
        Some(Self::new(Path::new("."), query, schema, Vec::new(), expected))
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
        run_sqlws_in(&self.root, &self.schema_file, &args, b"")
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
        let has = |outcome| results.iter().any(|result| result["outcome"].get(outcome).is_some());
        let (violated, inconclusive) = (has("Violated"), has("Inconclusive"));
        let status = match (violated, inconclusive) {
            (true, _) => ExitStatus::Violated,
            (false, true) => ExitStatus::Error,
            (false, false) => ExitStatus::Pass,
        };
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
        for (word, expected) in [("FAIL", violated), ("INCONCLUSIVE", inconclusive)] {
            assert_eq!(text_run.stdout.contains(word), expected, "{self}: {}", text_run.stdout);
        }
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
        let quotes_query = self.root.join(&self.query).with_extension("checks").is_file();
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

fn overlay_schema(root: &Path, schema: &str, line: &str) -> String {
    let (key, _) = line.split_once(" = ").unwrap_or_else(|| panic!("`{line}` should set a key"));
    assert!(!line.contains(" --"), "`{line}`: arguments go before ` with `");
    let replaced = format!("{key} = ");
    let base = fs::read_to_string(root.join(fixture(schema)))
        .expect("an overlaid schema should be readable");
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

fn fixture_checks(root: &Path, query: &str) -> Vec<Check> {
    let path = root.join(query);
    let source = fs::read_to_string(&path).expect("a fixture should be readable");
    let sidecar = fs::read_to_string(path.with_extension("checks")).unwrap_or_default();
    let mut checks: Vec<Check> = Check::law_folder(query).into_iter().collect();
    for line in source.lines().chain(sidecar.lines()) {
        if let Some(declaration) = line.strip_prefix("-- check: ") {
            checks.push(Check::parse(root, query, declaration));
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

fn verify_fixtures(
    root: &Path,
    queries: impl IntoIterator<Item = String>,
) -> BTreeMap<String, String> {
    let mut checks = Vec::new();
    let mut unchecked = Vec::new();
    for query in queries {
        let found = fixture_checks(root, &query);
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
fn returns_reports_visible_names_even_when_two_positions_share_a_label() {
    let schema = fixture("laws/returns/schema.toml");
    let sql = "-- @law returns(value integer, value integer)\n\
               SELECT score AS value, score::text AS value FROM players WHERE FALSE";
    let text = run_sqlws(&schema, &["--query", sql], &[]);
    assert_eq!(text.code, Some(1), "{}", text.stderr);
    assert!(text.stdout.contains("[output schema]"));
    let reason = "column 2 (value) has type text, expected integer";
    assert!(text.stdout.contains(reason), "{}", text.stdout);
    assert!(!text.stdout.contains("Query output"));
    let json = run_sqlws(&schema, &["--query", sql, "--format", "json"], &[]);
    assert_eq!(json.code, Some(1), "{}", json.stderr);
    let report: Value = serde_json::from_str(&json.stdout).unwrap();
    let result = law_results(&report)[0];
    assert_eq!(result["violation"], reason);
    let evidence = &result["outcome"]["Violated"];
    assert!(evidence.get("counterexample").is_none());
    assert!(evidence.get("witness").is_none());
    let columns = evidence["schema"]["columns"].as_array().unwrap();
    assert_eq!(columns.len(), 2);
    for (column, ty) in columns.iter().zip(["Int", "Text"]) {
        assert_eq!(column["name"], "value");
        assert_eq!(column["ty"]["sql"], ty);
    }
}

#[test]
fn returns_reports_the_count_schema_without_fabricating_an_empty_result() {
    let schema = fixture("laws/returns/schema.toml");
    let sql = "-- @law returns(n text)\n\
               WITH c AS (SELECT player_id::text AS a FROM players) SELECT COUNT(*) AS n FROM c;";
    let run = run_sqlws(&schema, &["--query", sql, "--format", "json"], &[]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let report: Value = serde_json::from_str(&run.stdout).unwrap();
    let result = law_results(&report)[0];
    assert_eq!(result["violation"], "column 1 (n) has type integer, expected text");
    assert_eq!(
        result["outcome"],
        serde_json::json!({"Violated": {"schema": {
            "columns": [{
                "qualifier": null, "name": "n", "nullable": false,
                "ty": {"sql": "Int", "typmod": null, "collation": null}
            }],
            "scopes": []
        }}})
    );

    let passing = sql.replace("returns(n text)", "returns(n integer)");
    let args = ["--query", &passing, "--format", "json", "--bound", "2"];
    let run = run_sqlws(&schema, &args, &[]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let report: Value = serde_json::from_str(&run.stdout).unwrap();
    let result = law_results(&report)[0];
    assert_eq!(result["outcome"], serde_json::json!({"Proven": {"bound": 2, "uses": []}}));
    assert_eq!(result.get("violation"), Some(&Value::Null));
}

#[test]
fn safe_division_reports_constant_operands_even_when_the_query_returns_no_rows() {
    let schema = fixture("laws/safe_division/schema.toml");
    let sql = "-- @law safe_division()\nSELECT 1 / 0 AS q FROM players WHERE FALSE";
    let text = run_sqlws(&schema, &["--query", sql], &[]);
    assert_eq!(text.code, Some(1), "{}", text.stderr);
    for expected in
        ["FAIL  safe_division()", "division by zero", "1 / 0", "Division operands (1 row)"]
    {
        assert!(text.stdout.contains(expected), "{}", text.stdout);
    }
    assert!(!text.stdout.contains("Query output"));

    let run = run_sqlws(&schema, &["--query", sql, "--format", "json"], &[]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let report: Value = serde_json::from_str(&run.stdout).unwrap();
    let result = law_results(&report)[0];
    let evidence = &result["outcome"]["Violated"];
    let row = serde_json::json!({"cells": [{"Int": 1}, {"Int": 0}]});
    assert_eq!(evidence["witness"], serde_json::json!({"probe": 0, "row": row}));
    assert_eq!(
        evidence["division"]["operands"],
        serde_json::json!({"columns": ["numerator", "denominator"], "rows": [row]})
    );
    assert_eq!(evidence["division"]["inputs"]["public.players"]["rows"], serde_json::json!([]));
    assert!(evidence["division"].get("output").is_none());
    assert!(evidence.get("counterexample").is_none());
    assert!(evidence.get("schema").is_none());
}

#[test]
fn safe_division_reports_only_the_failing_probe_and_its_inputs() {
    let schema = fixture("laws/safe_division/schema.toml");
    let sql = "-- @law safe_division()\n\
               SELECT score / 1 AS safe_rate, score / NULLIF(games, 1) AS rate \
               FROM players WHERE score = 7 AND games = 0";
    let text = run_sqlws(&schema, &["--query", sql], &[]);
    assert_eq!(text.code, Some(1), "{}", text.stderr);
    for expected in ["Input table: public.players (1 row)", "Division operands (1 row)", "null_if"]
    {
        assert!(text.stdout.contains(expected), "{}", text.stdout);
    }
    assert!(!text.stdout.contains("Query output"));

    let run = run_sqlws(&schema, &["--query", sql, "--format", "json"], &[]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let report: Value = serde_json::from_str(&run.stdout).unwrap();
    let result = law_results(&report)[0];
    let reason = result["violation"].as_str().unwrap();
    assert!(reason.contains("division by zero"), "{reason}");
    assert!(reason.contains("score / NULLIF(games, 1)"), "{reason}");
    let evidence = &result["outcome"]["Violated"];
    let row = serde_json::json!({"cells": [{"Int": 7}, {"Int": 0}, {"Int": 1}]});
    assert_eq!(evidence["witness"], serde_json::json!({"probe": 1, "row": row}));
    assert_eq!(
        evidence["division"]["operands"],
        serde_json::json!({"columns": ["numerator", "denominator", "null_if"], "rows": [row]})
    );
    let inputs = &evidence["division"]["inputs"]["public.players"];
    assert_eq!(inputs["rows"].as_array().unwrap().len(), 1);
    assert_eq!(inputs["rows"][0]["cells"][2], serde_json::json!({"Int": 7}));
    assert_eq!(inputs["rows"][0]["cells"][3], serde_json::json!({"Int": 0}));
}

#[test]
fn every_fixture_meets_its_checks() {
    let project = FixtureProject::new();
    let sections = verify_fixtures(&project.root, project.stage());
    let mut batch = String::new();
    for (name, output) in &sections {
        write!(batch, "## {name}\n{output}").expect("writing to a String succeeds");
    }
    insta::assert_snapshot!("fixture_outputs", batch);
}

#[test]
fn every_law_fixture_gives_its_verdict() {
    let queries = fixture_files(&Path::new(FIXTURES).join("laws"), "sql");
    let sections = verify_fixtures(Path::new("."), queries);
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
    let stdin = include_bytes!("fixtures/cli/options/bound_override.sql");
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
    let bad_law_column = include_bytes!("fixtures/cli/directives/bad_law_column.sql");
    let args = ["--format", "json", PASSING_QUERY_PATH, "-"];
    assert_rejected(SCHEMA_PATH, &args, bad_law_column, &["<stdin>", "ordr_id"]);
    assert_rejected(SCHEMA_PATH, &["-"], &[0xff], &["failed to read query `<stdin>`"]);
    assert_rejected("missing.toml", &["-", "-"], b"", &["stdin", "only once"]);
    let missing_query = "tests/fixtures/does_not_exist.sql";
    assert_rejected(SCHEMA_PATH, &[missing_query], b"", &[missing_query]);
    let unlawful = ["--query", "SELECT * FROM orders"];
    assert_rejected(SCHEMA_PATH, &unlawful, b"", &["<query>", "law directive"]);
    let sql = include_str!("fixtures/cli/reports/passing_order_totals.sql");
    for extra in [&[PASSING_QUERY_PATH][..], &["-"], &["--query", sql]] {
        assert_rejected(SCHEMA_PATH, &[&["--query", sql], extra].concat(), b"", &["--query"]);
    }
}

#[test]
fn each_failure_renders_only_its_own_inputs() {
    let run = run_sqlws(SCHEMA_PATH, &[&fixture("cli/reports/law_inputs.sql")], b"");
    assert!(run.stderr.is_empty(), "expected empty stderr, got: {}", run.stderr);
    let (first, second) = run.stdout.split_once("FAIL  preserves_count").unwrap();
    assert!(first.contains("FAIL  unique(amount)  [counterexample found: 2 input rows]"));
    assert!(!first.contains("public.payments"));
    assert!(second.contains("Input table: public.payments"));
}

#[test]
fn deterministic_reports_the_changed_player_and_both_copy_counts() {
    let root = Path::new(FIXTURES).join("laws/deterministic");
    let pass = run_sqlws_in(&root, "schema.toml", &["pass/unique_tiebreaker.sql"], &[]);
    assert_eq!(pass.code, Some(0), "{}", pass.stderr);
    assert!(pass.stdout.contains("PASS  deterministic()"), "{}", pass.stdout);

    let fail = run_sqlws_in(&root, "schema.toml", &["fail/tied_player.sql"], &[]);
    assert_eq!(fail.code, Some(1), "{}", fail.stderr);
    assert!(fail.stdout.contains("FAIL  deterministic()"), "{}", fail.stdout);
    let (player, violation) = fail
        .stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("Violation: row (player_id = "))
        .and_then(|row| row.split_once(", score = "))
        .unwrap_or_else(|| panic!("missing changed player in {}", fail.stdout));
    assert!(player.parse::<i128>().is_ok(), "{}", fail.stdout);
    let counts = [
        ("first result copies = 1", "second result copies = 0"),
        ("first result copies = 0", "second result copies = 1"),
    ];
    assert!(
        counts.into_iter().any(|(a, b)| violation.contains(a) && violation.contains(b)),
        "{violation}"
    );
}

#[test]
fn deterministic_rejects_volatile_functions_and_unordered_limits() {
    let schema = fixture("laws/deterministic/schema.toml");
    for (query, reason) in [
        ("SELECT random() AS draw FROM players", "function `random`"),
        ("SELECT clock_timestamp() AS t FROM players", "depends on the current time"),
        ("SELECT player_id FROM players LIMIT 1", "LIMIT/OFFSET"),
    ] {
        let sql = format!("-- @law deterministic()\n{query}");
        assert_rejected(&schema, &["--query", &sql], &[], &["unsupported SQL construct", reason]);
    }
}

#[test]
fn on_empty_reports_the_row_count_width_and_value() {
    let root = Path::new(FIXTURES).join("laws/on_empty");
    for (file, detail) in [
        ("global_count", "expected no rows on empty input, got 1"),
        ("no_scalar", "expected one row on empty input, got 0"),
        ("multiple_columns", "expected one column on empty input, got 2"),
        ("null_sum", "expected zero on empty input, got NULL"),
        ("default_max", "expected null on empty input, got 0"),
    ] {
        let path = format!("fail/{file}.sql");
        let run = run_sqlws_in(&root, "schema.toml", &[&path], &[]);
        assert_eq!(run.code, Some(1), "{path}: {}", run.stderr);
        assert!(run.stdout.contains(detail), "{path}: {}", run.stdout);
    }
}

#[test]
fn on_empty_uses_mathematical_integers_even_across_postgresql_overflow() {
    let schema = fixture("laws/on_empty/schema.toml");
    for (contract, expression) in [
        ("zero", "COALESCE(MAX(score), 2147483647) + 1 - 2147483648"),
        ("null", "SUM(score) + (2147483647 + 1)"),
        ("no_rows", "2147483647 + 1"),
    ] {
        let sql = format!("-- @law on_empty({contract})\nSELECT {expression} AS n FROM players");
        let report = run_sqlws(&schema, &["--query", &sql], &[]);
        assert_eq!(report.code, Some(0), "{sql}: {} {}", report.stderr, report.stdout);
        assert!(report.stdout.contains(&format!("PASS  on_empty({contract})")), "{sql}");
    }
}

#[test]
fn on_empty_does_not_restrict_other_laws_to_empty_tables() {
    let schema = fixture("laws/on_empty/schema.toml");
    let sql = "-- @law on_empty(no_rows)\n-- @law not_null(score)\nSELECT score FROM players";
    let report = run_sqlws(&schema, &["--query", sql], &[]);
    assert_eq!(report.code, Some(1), "{}", report.stderr);
    assert!(report.stdout.contains("PASS  on_empty(no_rows)"), "{}", report.stdout);
    assert!(report.stdout.contains("FAIL  not_null(score)"), "{}", report.stdout);
    assert!(report.stdout.contains("1 input row"), "{}", report.stdout);
}

#[test]
fn editor_comparisons_require_the_exact_checked_sources() {
    let root = Path::new(FIXTURES).join("laws/same_as");
    let read = |name| fs::read_to_string(root.join(name)).unwrap();
    let query = "pass/foreign_key.sql";
    let inputs = serde_json::json!({
        "query": read(query),
        "schema": read("schema.toml"),
        "references": { "teams.pgsql": read("pass/teams.pgsql") },
    });
    let run = |args: &[&str], input: &Value| {
        run_sqlws_in(&root, "schema.toml", args, &serde_json::to_vec(input).unwrap())
    };
    let args = [query, "--confirm-editor-inputs", "--format", "json"];
    let checked = run(&args, &inputs);
    assert_eq!(checked.code, Some(0), "{}", checked.stderr);
    assert_eq!(outcome_names(&serde_json::from_str(&checked.stdout).unwrap()), ["Proven"]);

    for key in ["/query", "/schema", "/references/teams.pgsql"] {
        let mut stale = inputs.clone();
        let value = stale.pointer_mut(key).unwrap();
        *value = Value::String(format!("{}\n", value.as_str().unwrap()));
        let failed = run(&args, &stale);
        assert_eq!(failed.code, Some(2), "{key}");
        assert!(failed.stdout.is_empty());
        assert!(failed.stderr.contains("changed"), "{key}: {}", failed.stderr);
    }

    let mut missing = inputs.clone();
    missing["references"] = serde_json::json!({});
    assert_eq!(run(&args, &missing).code, Some(2));
    assert_eq!(run(&args, &Value::Null).code, Some(2));
    assert_eq!(run(&["--confirm-editor-inputs", "-"], &inputs).code, Some(2));
    assert_eq!(run(&["--confirm-editor-inputs", query, query], &inputs).code, Some(2));
}

#[test]
fn same_as_uses_the_query_directory_and_cwd_for_stdin_and_inline_queries() {
    let root = Path::new(FIXTURES).join("laws/same_as");
    let sql = "-- @law same_as(\"pass/teams.pgsql\")\nSELECT team_id AS team FROM players";
    for (args, stdin) in [(vec!["--query", sql], &[][..]), (vec!["-"], sql.as_bytes())] {
        let run = run_sqlws_in(&root, "schema.toml", &args, stdin);
        assert_eq!(run.code, Some(0), "{}", run.stderr);
        assert!(run.stdout.contains("PASS  same_as(\"pass/teams.pgsql\")"));
    }
    let run = run_sqlws_in(&root, "schema.toml", &["fail/duplicate_nulls.sql"], &[]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    for part in ["score = NULL", "query copies = 1", "reference copies = 2"] {
        assert!(run.stdout.contains(part), "{}", run.stdout);
    }
}

#[test]
fn same_as_is_inconclusive_on_a_tie_in_either_statement() {
    let root = Path::new(FIXTURES).join("laws/same_as");
    let tied =
        "SELECT DISTINCT ON (team_id) team_id, player_id FROM players ORDER BY team_id, score";
    let tied_rank = "WITH ranked AS (SELECT team_id, player_id, row_number() OVER \
                     (PARTITION BY team_id ORDER BY score DESC NULLS LAST) AS rn FROM players) \
                     SELECT team_id, player_id FROM ranked WHERE rn = 1";
    for (file, query) in [
        ("pass/best_per_team.pgsql", tied),
        ("pass/best_per_team.pgsql", tied_rank),
        ("pass/teams.pgsql", "SELECT team_id FROM players ORDER BY score LIMIT 1"),
        ("fail/tied.pgsql", "SELECT player_id FROM players"),
        ("fail/null_tie.pgsql", "SELECT FALSE AS flag, team_id FROM teams"),
    ] {
        let sql = format!("-- @law same_as(\"{file}\")\n{query}");
        let args = ["--format", "json", "--query", &sql];
        let run = run_sqlws_in(&root, "schema.toml", &args, &[]);
        assert_eq!(run.code, Some(2), "{sql}: {} {}", run.stdout, run.stderr);
        assert!(run.stderr.is_empty(), "{}", run.stderr);
        let report: Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!(outcome_names(&report), ["Inconclusive"], "{sql}");
        let reason = &law_results(&report)[0]["outcome"]["Inconclusive"]["reason"];
        assert!(reason.as_str().unwrap().contains("tie can change"), "{sql}: {reason}");
    }
}

#[test]
fn same_as_rejects_an_unusable_reference() {
    let root = Path::new(FIXTURES).join("laws/same_as");
    for (file, query, expected) in [
        ("pass/teams.pgsql/", "SELECT team_id FROM players", "teams.pgsql"),
        ("pass/teams.pgsql/.", "SELECT team_id FROM players", "teams.pgsql"),
        ("missing.sql", "SELECT player_id FROM players", "missing.sql"),
        ("../outside.sql", "SELECT player_id FROM players", "outside.sql"),
        ("schema.toml", "SELECT player_id FROM players", "schema.toml"),
    ] {
        let sql = format!("-- @law same_as(\"{file}\")\n{query}");
        let run = run_sqlws_in(&root, "schema.toml", &["--query", &sql], &[]);
        assert_eq!(run.code, Some(2), "{sql}: {} {}", run.stdout, run.stderr);
        assert!(run.stdout.is_empty());
        assert!(run.stderr.contains(expected), "{}", run.stderr);
    }
}
