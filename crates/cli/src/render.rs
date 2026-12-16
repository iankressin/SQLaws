use std::fmt;
use std::io::{self, Write};

use comfy_table::{Table, presets};
use miette::{Diagnostic, GraphicalReportHandler, GraphicalTheme, NamedSource, SourceSpan};
use serde::{Deserialize, Serialize};
use sqlws_frontend::FrontendError;
use sqlws_ir::{
    CellValue, ClaimLabel, ColumnName, Counterexample, Outcome, Row, TableInstance,
    VerificationBound,
};

use crate::runner::{CliError, SourceFile};
use crate::{ExitStatus, OutputFormat};

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ReportedResult {
    pub(crate) label: ClaimLabel,
    pub(crate) outcome: Outcome,
    pub(crate) violation: Option<String>,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct FileReport {
    pub(crate) query: String,
    pub(crate) bound: VerificationBound,
    pub(crate) results: Vec<ReportedResult>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub(crate) schema: String,
    pub(crate) files: Vec<FileReport>,
}

impl Report {
    pub(crate) fn exit_status(&self) -> ExitStatus {
        self.files
            .iter()
            .flat_map(|file| &file.results)
            .map(|result| match result.outcome {
                Outcome::Proven { .. } => ExitStatus::Pass,
                Outcome::Violated { .. } => ExitStatus::Violated,
            })
            .max()
            .unwrap_or(ExitStatus::Pass)
    }

    pub(crate) fn write(&self, format: OutputFormat, out: &mut dyn Write) -> io::Result<()> {
        match format {
            OutputFormat::Text => write_text_report(&self.files, out),
            OutputFormat::Json => {
                serde_json::to_writer_pretty(&mut *out, self)?;
                writeln!(out)
            }
        }
    }
}

pub(crate) fn write_error(err: &CliError, err_out: &mut dyn Write) {
    match err {
        CliError::RepeatedStdin => {
            let _ = writeln!(err_out, "use '-' for stdin only once per check");
        }
        CliError::ReadSource { kind, path, source } => {
            let _ = writeln!(err_out, "failed to read {} `{path}`: {source}", kind.label());
        }
        CliError::Frontend { error, source } => write_frontend_error(error, source, err_out),
        CliError::Solver { query, source } => {
            let _ = writeln!(err_out, "solver error for `{query}`: {source}");
        }
        CliError::Violation { query, source } => {
            let _ = writeln!(err_out, "{query}: cannot describe the violation: {source}");
        }
        CliError::WriteOutput(source) => {
            let _ = writeln!(err_out, "failed to write output: {source}");
        }
    }
}

#[derive(Debug, Diagnostic)]
struct FrontendDiagnostic(
    FrontendError,
    #[source_code] NamedSource<String>,
    #[label] Option<SourceSpan>,
);

impl fmt::Display for FrontendDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for FrontendDiagnostic {}

fn frontend_diagnostic(error: &FrontendError, source: &SourceFile) -> FrontendDiagnostic {
    let span = error.span().map(|span| SourceSpan::from((span.offset, span.len)));
    FrontendDiagnostic(
        error.clone(),
        NamedSource::new(source.display_path.clone(), source.text.clone()),
        span,
    )
}

fn write_frontend_error(error: &FrontendError, source: &SourceFile, err_out: &mut dyn Write) {
    if error.span().is_none() {
        let _ = writeln!(err_out, "source: {}", source.display_path);
    }
    let diagnostic = frontend_diagnostic(error, source);
    let handler =
        GraphicalReportHandler::new_themed(GraphicalTheme::unicode_nocolor()).with_width(100);
    let mut rendered = String::new();
    match handler.render_report(&mut rendered, &diagnostic) {
        Ok(()) => {
            let _ = write!(err_out, "{rendered}");
        }
        Err(_) => {
            let _ = writeln!(err_out, "{diagnostic}");
        }
    }
}

fn write_text_report(files: &[FileReport], out: &mut dyn Write) -> io::Result<()> {
    for (index, file) in files.iter().enumerate() {
        let separator = if index == 0 { "" } else { "\n" };
        writeln!(out, "{separator}==> {} (bound: {})", file.query, file.bound)?;
        file.results.iter().try_for_each(|result| write_result(result, out))?;
    }
    Ok(())
}

fn write_result(result: &ReportedResult, out: &mut dyn Write) -> io::Result<()> {
    let label = &result.label.text;
    match &result.outcome {
        Outcome::Proven { bound, .. } => {
            writeln!(out, "PASS  {label}  [proven up to {bound} {}/table]", row_word(bound.get()))
        }
        Outcome::Violated { counterexample, .. } => {
            write_violated(label, result.violation.as_deref(), counterexample, out)
        }
    }
}

fn write_violated(
    label: &str,
    violation: Option<&str>,
    counterexample: &Counterexample,
    out: &mut dyn Write,
) -> io::Result<()> {
    let rows: usize = counterexample.inputs.values().map(|table| table.rows.len()).sum();
    writeln!(out, "FAIL  {label}  [counterexample found: {rows} input {}]", row_word(rows))?;
    if let Some(violation) = violation {
        writeln!(out, "  Violation: {violation}")?;
    }
    for (table_name, instance) in &counterexample.inputs {
        write_table(&format!("Input table: {table_name}"), instance, out)?;
    }
    write_table("Query output", &counterexample.output, out)
}

fn write_table(title: &str, instance: &TableInstance, out: &mut dyn Write) -> io::Result<()> {
    let count = instance.rows.len();
    writeln!(out, "  {title} ({count} {})", row_word(count))?;
    if count == 0 {
        return Ok(());
    }
    let rows = instance.rows.iter().map(|row| row_cells(row, instance.columns.len()));
    let mut table = Table::new();
    table.load_style(presets::UTF8_FULL).force_no_tty();
    table.set_header(instance.columns.iter().map(ColumnName::as_str)).add_rows(rows);
    table.to_string().lines().try_for_each(|line| writeln!(out, "  {line}"))
}

fn row_cells(row: &Row, column_count: usize) -> Vec<String> {
    (0..column_count)
        .map(|index| row.cells.get(index).map_or_else(String::new, format_cell))
        .collect()
}

pub(crate) fn format_cell(value: &CellValue) -> String {
    match value {
        CellValue::Null => String::from("<NULL>"),
        CellValue::Int(v) => v.to_string(),
        CellValue::Bool(v) => v.to_string(),
        CellValue::Text(s) => format!("{s:?}"),
        CellValue::Date(date) => date.to_string(),
        CellValue::Timestamp(timestamp) => timestamp.to_string(),
        CellValue::TimestampTz(timestamp) => timestamp.display_utc().to_string(),
        CellValue::Numeric(value) => value.to_string(),
        CellValue::Opaque(value) => value.clone(),
    }
}

fn row_word(count: usize) -> &'static str {
    if count == 1 { "row" } else { "rows" }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use miette::Diagnostic;
    use serde_json::{Value, json};
    use sqlws_frontend::{FrontendError, TextSpan};
    use sqlws_ir::{
        CellValue, CivilDate, CivilTime, ClaimLabel, ColumnName, Counterexample, Date, Decimal,
        LawName, Numeric, Outcome, Row, TableInstance, TableName, Timestamp, VerificationBound,
        Witness,
    };
    use sqlws_solver::SolverError;

    use super::{
        FileReport, Report, ReportedResult, format_cell, frontend_diagnostic, write_error,
        write_text_report,
    };
    use crate::runner::{CliError, SourceFile, SourceKind};
    use crate::tests::FailingWriter;
    use crate::violation::ViolationError;
    use crate::{ExitStatus, OutputFormat};

    const NOV_1: CivilDate = CivilDate::new(2026, 11, 1);
    const BC_4714: CivilDate = CivilDate::new(-4713, 11, 24);
    const ITEMS_SUM_LAW: &str = "preserves_sum(public.items.price -> sum_price)";
    const EMPTY_SUM_LAW: &str = "preserves_sum(public.empty_tbl.id -> id)";
    const EMPTY_SUM_SENTENCE: &str = "SUM(id) = 1, SUM(public.empty_tbl.id) = NULL";
    const ORDERS_SUM_LAW: &str = "preserves_sum(public.orders.amount -> total_amount)";
    const ORDERS_SUM_SENTENCE: &str = "SUM(total_amount) = -2, SUM(public.orders.amount) = -1";
    const MULTILINE_LAW: &str = "\
        -- @law preserves_sum(\n\
        --   orders.amount -> total_amount,\n\
        --   sorted = true\n\
        -- )\n\
        SELECT 1\n";
    const NON_CANONICAL_CELL_JSON: &str = r#"[
        {"Opaque": 0}, {"Numeric": 12.5}, {"Numeric": "12.50"}, {"Numeric": "012.5"},
        {"Numeric": ".5"}, {"Numeric": "+12.5"}, {"Numeric": "-0"}, {"Numeric": "1e3"},
        {"Numeric": "nan"}, {"Numeric": "inf"}, {"Timestamp": 0}
    ]"#;

    fn bound(value: usize) -> VerificationBound {
        VerificationBound::new(value).expect("test bound must be non-zero")
    }

    fn text(value: &str) -> CellValue {
        CellValue::Text(String::from(value))
    }

    fn opaque(value: &str) -> CellValue {
        CellValue::Opaque(String::from(value))
    }

    fn numeric(negative: bool, digits: &str, exponent: i64) -> CellValue {
        let decimal = Decimal::from_parts(negative, digits, exponent).expect("valid decimal parts");
        CellValue::Numeric(Numeric::Finite(decimal))
    }

    fn date(civil: CivilDate) -> CellValue {
        CellValue::Date(Date::from_civil(civil).expect("valid date"))
    }

    fn stamp(date: CivilDate, hour: u8, minute: u8, microsecond: u32) -> Timestamp {
        let time = CivilTime { hour, minute, second: 0, microsecond };
        Timestamp::from_civil(date, time).expect("valid timestamp")
    }

    fn table(columns: &[&str], rows: Vec<Vec<CellValue>>) -> TableInstance {
        let columns = columns.iter().copied().map(ColumnName::new).collect();
        TableInstance { columns, rows: rows.into_iter().map(|cells| Row { cells }).collect() }
    }

    fn counterexample(inputs: Vec<(&str, TableInstance)>, output: TableInstance) -> Counterexample {
        let inputs = inputs.into_iter().map(|(name, rows)| (TableName::public(name), rows));
        Counterexample { inputs: inputs.collect(), output }
    }

    fn label(text: &str) -> ClaimLabel {
        let law = text.split_once('(').map_or(text, |(law, _)| law);
        ClaimLabel { law: LawName::new(law), text: String::from(text), part_of: None, on: None }
    }

    fn proven(text: &str, value: usize) -> ReportedResult {
        let outcome = Outcome::Proven { bound: bound(value), uses: Vec::new() };
        ReportedResult { label: label(text), outcome, violation: None }
    }

    fn violated(text: &str, counterexample: Counterexample, violation: &str) -> ReportedResult {
        let witness = Witness { probe: 0, row: Row { cells: vec![CellValue::Null] } };
        let outcome = Outcome::Violated { counterexample, witness };
        ReportedResult { label: label(text), outcome, violation: Some(String::from(violation)) }
    }

    fn file(query: &str, bound_value: usize, results: Vec<ReportedResult>) -> FileReport {
        FileReport { query: String::from(query), bound: bound(bound_value), results }
    }

    fn sample(results: Vec<ReportedResult>) -> FileReport {
        file("queries/sample.sql", 2, results)
    }

    fn render_json(schema: &str, files: Vec<FileReport>) -> String {
        let mut buf = Vec::new();
        Report { schema: String::from(schema), files }.write(OutputFormat::Json, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn stderr_of(error: &CliError) -> String {
        let mut buf = Vec::new();
        write_error(error, &mut buf);
        String::from_utf8(buf).expect("stderr should be valid UTF-8")
    }

    fn source(path: &str, text: &str) -> SourceFile {
        SourceFile { display_path: String::from(path), text: String::from(text) }
    }

    fn unknown_directive() -> FrontendError {
        let span = TextSpan { offset: 3, len: 6 };
        FrontendError::UnknownDirective { name: String::from("bogus"), span }
    }

    #[test]
    fn formats_every_cell_value_variant_in_postgres_style() {
        use CellValue::{Bool, Int, Null, Timestamp as Ts, TimestampTz as Tz};
        let cases = [
            (Null, "<NULL>"),
            (Int(-42), "-42"),
            (Bool(true), "true"),
            (Bool(false), "false"),
            (text("alice"), "\"alice\""),
            (text("<NULL>"), "\"<NULL>\""),
            (numeric(false, "1250", 2), "12.5"),
            (numeric(true, "1", -2), "-0.001"),
            (numeric(false, "12", 4), "1200"),
            (numeric(false, "1", 25), "1000000000000000000000000"),
            (CellValue::Numeric(Numeric::zero()), "0"),
            (CellValue::Numeric(Numeric::NaN), "NaN"),
            (CellValue::Numeric(Numeric::Infinity), "Infinity"),
            (CellValue::Numeric(Numeric::NegInfinity), "-Infinity"),
            (opaque("v0"), "v0"),
            (opaque("v12"), "v12"),
            (date(NOV_1), "2026-11-01"),
            (date(CivilDate::new(0, 1, 1)), "0001-01-01 BC"),
            (CellValue::Date(Date::INFINITY), "infinity"),
            (CellValue::Date(Date::NEG_INFINITY), "-infinity"),
            (Ts(stamp(NOV_1, 0, 0, 0)), "2026-11-01 00:00:00"),
            (Ts(stamp(BC_4714, 0, 0, 0)), "4714-11-24 00:00:00 BC"),
            (Ts(Timestamp::INFINITY), "infinity"),
            (Tz(stamp(NOV_1, 0, 0, 0)), "2026-11-01 00:00:00+00"),
            (Tz(stamp(NOV_1, 0, 0, 500_000)), "2026-11-01 00:00:00.5+00"),
            (Tz(stamp(BC_4714, 0, 0, 0)), "4714-11-24 00:00:00+00 BC"),
            (Tz(Timestamp::NEG_INFINITY), "-infinity"),
        ];
        for (value, expected) in cases {
            assert_eq!(format_cell(&value), expected, "{value:?}");
        }
    }

    #[test]
    fn cells_serialize_to_tagged_json_with_canonical_postgres_text_and_round_trip() {
        use CellValue::{Timestamp as Ts, TimestampTz as Tz};
        let half_past_nine = stamp(NOV_1, 9, 30, 500_000);
        let cases = [
            (CellValue::Null, r#""Null""#),
            (CellValue::Int(1), r#"{"Int":1}"#),
            (CellValue::Bool(true), r#"{"Bool":true}"#),
            (text("x"), r#"{"Text":"x"}"#),
            (opaque("v0"), r#"{"Opaque":"v0"}"#),
            (text("v0"), r#"{"Text":"v0"}"#),
            (opaque("v12"), r#"{"Opaque":"v12"}"#),
            (numeric(false, "125", 2), r#"{"Numeric":"12.5"}"#),
            (numeric(true, "1", -2), r#"{"Numeric":"-0.001"}"#),
            (CellValue::Numeric(Numeric::NaN), r#"{"Numeric":"NaN"}"#),
            (CellValue::Numeric(Numeric::Infinity), r#"{"Numeric":"Infinity"}"#),
            (CellValue::Numeric(Numeric::NegInfinity), r#"{"Numeric":"-Infinity"}"#),
            (date(NOV_1), r#"{"Date":"2026-11-01"}"#),
            (Ts(half_past_nine), r#"{"Timestamp":"2026-11-01 09:30:00.5"}"#),
            (Tz(half_past_nine), r#"{"TimestampTz":"2026-11-01 09:30:00.5+00"}"#),
            (Tz(Timestamp::NEG_INFINITY), r#"{"TimestampTz":"-infinity"}"#),
        ];
        for (cell, json) in cases {
            assert_eq!(serde_json::to_string(&cell).unwrap(), json);
            assert_eq!(serde_json::from_str::<CellValue>(json).unwrap(), cell, "{json}");
        }
        let rejected: Vec<Value> = serde_json::from_str(NON_CANONICAL_CELL_JSON).unwrap();
        for json in rejected {
            let decoded = serde_json::from_value::<CellValue>(json.clone());
            assert!(decoded.is_err(), "{json} should be rejected, got: {decoded:?}");
        }
    }

    fn every_cell_type() -> ReportedResult {
        use CellValue::{Bool, Int, Null};
        let nan = CellValue::Numeric(Numeric::NaN);
        let orders = table(
            &["id", "active", "note", "empty", "token", "amount"],
            vec![
                vec![Int(1), Bool(true), text("ok"), Null, opaque("v0"), numeric(true, "1", -2)],
                vec![Null, Bool(false), text("bad"), Null, opaque("v1"), nan],
            ],
        );
        let output = table(&["id"], vec![vec![Null]]);
        violated("not_null(id)", counterexample(vec![("orders", orders)], output), "id is NULL")
    }

    #[test]
    fn text_report_renders_pass_lines_fail_grids_and_file_separators() {
        let ids = |rows| table(&["id"], rows);
        let empty_sum = counterexample(vec![("empty_tbl", ids(vec![]))], ids(vec![]));
        let seven =
            vec![("a_empty", ids(vec![])), ("b_single", ids(vec![vec![CellValue::Int(7)]]))];
        let seven = counterexample(seven, table(&["total"], Vec::new()));
        let no_output =
            counterexample(vec![("t", table(&["a"], Vec::new()))], TableInstance::default());
        let pass_lines =
            vec![proven("not_null(id)", 1), proven("unique(id)", 4), proven(ITEMS_SUM_LAW, 2)];
        let empty_sum = violated(EMPTY_SUM_LAW, empty_sum, EMPTY_SUM_SENTENCE);
        let seven = violated("unique(id, nulls_distinct = true)", seven, "id = 7: 2 rows");
        let fail_then_pass =
            vec![violated("not_null(a)", no_output, "a is NULL"), proven("unique(a)", 2)];
        let first = file("first.sql", 2, vec![proven("not_null(a)", 2)]);
        let second = file("second.sql", 3, vec![proven("not_null(b)", 3)]);
        let cases = [
            ("an empty report slice renders nothing", vec![]),
            ("proven results pluralize the row bound", vec![file("queries/a.sql", 1, pass_lines)]),
            ("every cell type", vec![file("queries/orders.sql", 3, vec![every_cell_type()])]),
            ("zero input rows print no grids", vec![file("queries/zero.sql", 2, vec![empty_sum])]),
            ("empty then one-row input table", vec![file("queries/empty.sql", 2, vec![seven])]),
            ("the violation follows its fail line", vec![sample(fail_then_pass)]),
            ("files are separated by one blank line", vec![first, second]),
        ];
        let mut rendered = Vec::new();
        for (case, files) in cases {
            writeln!(rendered, "--- {case}").unwrap();
            write_text_report(&files, &mut rendered).unwrap();
        }
        writeln!(rendered, "--- end").unwrap();
        insta::assert_snapshot!(String::from_utf8(rendered).unwrap());
    }

    fn json_files() -> Vec<FileReport> {
        let order = || vec![CellValue::Int(-1), CellValue::Int(-1)];
        let orders = table(&["order_id", "amount"], vec![order()]);
        let totals = table(&["order_id", "total_amount"], vec![order()]);
        let counterexample = counterexample(vec![("orders", orders)], totals);
        let row = Row { cells: vec![CellValue::Int(-1), CellValue::Int(-2)] };
        let outcome = Outcome::Violated { counterexample, witness: Witness { probe: 0, row } };
        let violation = Some(String::from(ORDERS_SUM_SENTENCE));
        let orders_sum = ReportedResult { label: label(ORDERS_SUM_LAW), outcome, violation };
        let total = proven("preserves_sum(public.orders.amount -> total)", 2);
        vec![
            file("q1.sql", 3, vec![proven("unique(id)", 3), orders_sum]),
            file("q2.sql", 2, vec![total]),
        ]
    }

    fn label_json(law: &str, text: &str) -> Value {
        json!({ "law": law, "text": text, "part_of": null, "on": null })
    }

    fn proven_json(law: &str, text: &str, bound: usize) -> Value {
        let outcome = json!({ "Proven": { "bound": bound, "uses": [] } });
        json!({ "label": label_json(law, text), "outcome": outcome, "violation": null })
    }

    fn table_json(columns: &[&str], row: &Value) -> Value {
        json!({ "columns": columns, "rows": [row] })
    }

    fn expected_json_files() -> Value {
        let order = json!({ "cells": [{ "Int": -1 }, { "Int": -1 }] });
        let orders_sum = json!({
            "label": label_json("preserves_sum", ORDERS_SUM_LAW),
            "outcome": { "Violated": {
                "counterexample": {
                    "inputs": { "public.orders": table_json(&["order_id", "amount"], &order) },
                    "output": table_json(&["order_id", "total_amount"], &order)
                },
                "witness": { "probe": 0, "row": { "cells": [{ "Int": -1 }, { "Int": -2 }] } }
            } },
            "violation": ORDERS_SUM_SENTENCE
        });
        let unique = proven_json("unique", "unique(id)", 3);
        let total = proven_json("preserves_sum", "preserves_sum(public.orders.amount -> total)", 2);
        json!([
            { "query": "q1.sql", "bound": 3, "results": [unique, orders_sum] },
            { "query": "q2.sql", "bound": 2, "results": [total] }
        ])
    }

    #[test]
    fn json_report_is_pretty_newline_terminated_and_round_trips_file_reports() {
        let empty = render_json("schema.toml", Vec::new());
        assert_eq!(empty, "{\n  \"schema\": \"schema.toml\",\n  \"files\": []\n}\n");

        let output = render_json("db/schema.toml", json_files());
        assert!(output.starts_with("{\n  \"schema\": \"db/schema.toml\",\n"), "{output}");
        assert!(output.ends_with("\n}\n"), "{output}");
        let parsed: Value = serde_json::from_str(&output).unwrap();
        let expected = json!({ "schema": "db/schema.toml", "files": expected_json_files() });
        assert_eq!(parsed, expected);
        let decoded: Vec<FileReport> = serde_json::from_value(parsed["files"].clone()).unwrap();
        assert_eq!(decoded, json_files());
        assert!(serde_json::from_str::<VerificationBound>("0").is_err());
    }

    #[test]
    fn exit_status_is_violated_when_any_result_in_any_file_is_violated() {
        use ExitStatus::{Pass, Violated};
        let not_null = || proven("not_null(id)", 2);
        let cases = [
            (Vec::new(), Pass),
            (vec![sample(vec![not_null(), proven("not_null(id)", 3)])], Pass),
            (vec![sample(vec![not_null(), every_cell_type()])], Violated),
            (vec![sample(vec![every_cell_type()]), sample(vec![not_null()])], Violated),
        ];
        for (index, (files, expected)) in cases.into_iter().enumerate() {
            let report = Report { schema: String::from("schema.toml"), files };
            assert_eq!(report.exit_status(), expected, "case {index}");
        }
    }

    #[test]
    fn write_error_prints_one_line_for_each_non_frontend_error() {
        let query = || String::from("queries/a.sql");
        let source = io::Error::new(io::ErrorKind::NotFound, "not found");
        let path = String::from("missing.toml");
        let read_schema = CliError::ReadSource { kind: SourceKind::Schema, path, source };
        let solver = CliError::Solver { query: query(), source: SolverError::ModelMissing };
        let solver_text = "solver error for `queries/a.sql`: solver reported SAT without a model\n";
        let probe = ViolationError::MissingProbe { probe: 3 };
        let violation = CliError::Violation { query: query(), source: probe };
        let files = vec![sample(vec![proven("not_null(id)", 2)])];
        let report = Report { schema: String::from("schema.toml"), files };
        let failed_write = report.write(OutputFormat::Text, &mut FailingWriter).unwrap_err();
        let cases = [
            (CliError::RepeatedStdin, "use '-' for stdin only once per check\n"),
            (read_schema, "failed to read schema `missing.toml`: not found\n"),
            (solver, solver_text),
            (
                violation,
                "queries/a.sql: cannot describe the violation: the witness names probe 3, which \
                 the claim lacks\n",
            ),
            (CliError::WriteOutput(failed_write), "failed to write output: broken pipe\n"),
        ];
        for (error, expected) in cases {
            assert_eq!(stderr_of(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn write_error_renders_frontend_errors_as_deterministic_plain_miette_reports() {
        let multiline = sqlws_frontend::parse_sql_directives(MULTILINE_LAW)
            .expect_err("unknown option on multi-line law should fail");
        let cases = [
            ("spanned query error", "queries/bad.sql", "-- @bogus\nSELECT 1;", unknown_directive()),
            ("unspanned query error", "queries/empty.sql", "", FrontendError::EmptyQuery),
            ("unspanned schema error", "schemas/empty.toml", "", FrontendError::EmptyCatalog),
            ("multi-line directive span", "queries/multiline.sql", MULTILINE_LAW, multiline),
        ];
        let mut reports = Vec::new();
        for (case, path, text, error) in cases {
            let error = CliError::Frontend { error: Box::new(error), source: source(path, text) };
            let rendered = stderr_of(&error);
            assert_eq!(rendered, stderr_of(&error), "{case} should render deterministically");
            assert!(!rendered.contains('\x1b'), "{case} has ANSI escapes: {rendered:?}");
            assert!(rendered.ends_with('\n') && !rendered.ends_with("\n\n"), "{case}");
            reports.push(format!("--- {case}\n{rendered}"));
        }
        insta::assert_snapshot!(reports.concat());
    }

    #[test]
    fn frontend_diagnostic_attaches_label_only_when_span_is_present_without_duplicate_cause() {
        let spanned_source = source("query.sql", "-- @bogus\nSELECT 1");
        let diag = frontend_diagnostic(&unknown_directive(), &spanned_source);
        assert_eq!(diag.to_string(), "unknown directive `@bogus`");
        assert!(diag.source_code().is_some());
        let labels = diag.labels().expect("spanned diagnostic should expose labels");
        let spans: Vec<(usize, usize)> =
            labels.map(|label| (label.offset(), label.len())).collect();
        assert_eq!(spans, [(3, 6)]);

        let mut rendered = String::new();
        miette::NarratableReportHandler::new()
            .render_report(&mut rendered, &diag)
            .expect("narratable handler should render spanned diagnostic");
        assert!(rendered.contains("Begin snippet for query.sql"));
        assert!(!rendered.contains("Caused by:"), "unexpected duplicate cause:\n{rendered}");

        let unspanned = frontend_diagnostic(&FrontendError::EmptyQuery, &source("empty.sql", ""));
        assert_eq!(unspanned.labels().map_or(0, Iterator::count), 0);
    }
}
