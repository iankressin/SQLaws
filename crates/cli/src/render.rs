use std::io::{self, Write};

use comfy_table::{Table, presets};
use miette::{Diagnostic, GraphicalReportHandler, GraphicalTheme, NamedSource, SourceSpan};
use serde::{Deserialize, Serialize};
use sqlws_rs::{
    ColumnName, Evidence, FrontendError, ReportOutcome, ReportViolation, ReportedResult, Row,
    TableInstance, VerificationBound, evidence_for, format_cell,
};

use crate::runner::{CliError, SourceFile};
use crate::{ExitStatus, OutputFormat};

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
    /// A failed law decides the status even when another law is inconclusive.
    pub(crate) fn exit_status(&self) -> ExitStatus {
        self.files
            .iter()
            .flat_map(|file| &file.results)
            .map(|result| match result.outcome {
                ReportOutcome::Proven { .. } => ExitStatus::Pass,
                ReportOutcome::Violated(_) => ExitStatus::Violated,
                ReportOutcome::Inconclusive { .. } => ExitStatus::Error,
            })
            .max_by_key(|status| match status {
                ExitStatus::Pass => 0,
                ExitStatus::Error => 1,
                ExitStatus::Violated => 2,
            })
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
    let message = match err {
        CliError::RepeatedStdin => String::from("use '-' for stdin only once per check"),
        CliError::ReadSource { kind, path, source } => {
            format!("failed to read {} `{path}`: {source}", kind.label())
        }
        CliError::Frontend { error, source } => {
            return write_frontend_error(error, source, err_out);
        }
        CliError::InputDomain { query, source } => {
            format!("unsupported input domain for `{query}`: {source}")
        }
        CliError::Solver { query, source } => format!("solver error for `{query}`: {source}"),
        CliError::Violation { query, source } => {
            format!("{query}: cannot describe the violation: {source}")
        }
        CliError::WriteOutput(source) => format!("failed to write output: {source}"),
    };
    let _ = writeln!(err_out, "{message}");
}

#[derive(Debug, Diagnostic, thiserror::Error)]
#[error("{0}")]
struct FrontendDiagnostic(
    FrontendError,
    #[source_code] NamedSource<String>,
    #[label] Option<SourceSpan>,
);

fn frontend_diagnostic(error: &FrontendError, source: &SourceFile) -> FrontendDiagnostic {
    let span = error.span().map(|span| SourceSpan::from((span.offset, span.len)));
    let file = NamedSource::new(source.display_path.clone(), source.text.clone());
    FrontendDiagnostic(error.clone(), file, span)
}

fn write_frontend_error(error: &FrontendError, source: &SourceFile, err_out: &mut dyn Write) {
    let diagnostic = frontend_diagnostic(error, source);
    let handler =
        GraphicalReportHandler::new_themed(GraphicalTheme::unicode_nocolor()).with_width(100);
    let mut rendered = String::new();
    if handler.render_report(&mut rendered, &diagnostic).is_err() {
        rendered = format!("{diagnostic}\n");
    }
    let FrontendDiagnostic(_, _, span) = diagnostic;
    let location =
        span.map_or_else(|| format!("source: {}\n", source.display_path), |_| String::new());
    let _ = write!(err_out, "{location}{rendered}");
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
    let format = evidence_for(&result.label).map_err(io::Error::other)?;
    let tables = match &result.outcome {
        ReportOutcome::Proven { .. } if format == Evidence::Schema => {
            return writeln!(out, "PASS  {label}  [output schema]");
        }
        ReportOutcome::Proven { bound, .. } => {
            let row_unit = row_word(bound.get());
            return writeln!(out, "PASS  {label}  [proven up to {bound} {row_unit}/table]");
        }
        ReportOutcome::Inconclusive { reason } => {
            return writeln!(out, "INCONCLUSIVE  {label}\n  Reason: {reason}");
        }
        ReportOutcome::Violated(ReportViolation::Schema { .. }) => {
            writeln!(out, "FAIL  {label}  [output schema]")?;
            None
        }
        ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) => Some((
            &counterexample.inputs,
            &counterexample.parameters,
            "Query output",
            &counterexample.output,
        )),
        ReportOutcome::Violated(ReportViolation::Operands { data, .. }) => {
            let Evidence::Operands { title, .. } = format else {
                return Err(io::Error::other("missing operand heading"));
            };
            Some((&data.inputs, &data.parameters, title, &data.operands))
        }
    };
    if let Some((inputs, ..)) = tables {
        let rows: usize = inputs.values().map(|table| table.rows.len()).sum();
        writeln!(out, "FAIL  {label}  [counterexample found: {rows} input {}]", row_word(rows))?;
    }
    if let Some(violation) = &result.violation {
        writeln!(out, "  Violation: {violation}")?;
    }
    let Some((inputs, parameters, title, table)) = tables else { return Ok(()) };
    for (position, value) in parameters {
        writeln!(out, "  ${position} = {}", format_cell(value))?;
    }
    for (table_name, instance) in inputs {
        write_table(&format!("Input table: {table_name}"), instance, out)?;
    }
    write_table(title, table, out)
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

fn row_word(count: usize) -> &'static str {
    if count == 1 { "row" } else { "rows" }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use miette::{Diagnostic, NarratableReportHandler};
    use serde_json::{Value, json};
    use sqlws_frontend::{FrontendError, TextSpan};
    use sqlws_ir::{
        CellValue, CivilDate, CivilTime, ClaimLabel, ColumnName, Counterexample, Date, Decimal,
        LawName, Numeric, ReportOutcome, ReportViolation, Row, TableInstance, TableName, Timestamp,
        VerificationBound,
    };
    use sqlws_rs::{SolverError, ViolationError};

    use super::{
        FileReport, Report, ReportedResult, format_cell, frontend_diagnostic, write_error,
    };
    use crate::runner::{CliError, SourceFile, SourceKind};
    use crate::tests::{BrokenPipe, text, witness};
    use crate::{ExitStatus, OutputFormat};

    const NOV_1: CivilDate = CivilDate::new(2026, 11, 1);
    const BC_4714: CivilDate = CivilDate::new(-4713, 11, 24);
    const EMPTY_SUM_LAW: &str = "preserves_sum(public.empty_tbl.id -> id)";
    const EMPTY_SUM_SENTENCE: &str = "SUM(id) = 1, SUM(public.empty_tbl.id) = NULL";
    const ORDERS_SUM_LAW: &str = "preserves_sum(public.orders.amount -> total_amount)";
    const ORDERS_SUM_SENTENCE: &str = "SUM(total_amount) = -2, SUM(public.orders.amount) = -1";
    const TOTAL_LAW: &str = "preserves_sum(public.orders.amount -> total)";
    const MULTILINE_LAW: &str = "-- @law preserves_sum(\n--   orders.amount -> total_amount,\n\
                                 --   sorted = true\n-- )\nSELECT 1\n";
    const NON_CANONICAL_CELL_JSON: &str = r#"[{"Opaque": 0}, {"Numeric": 12.5}, {"Numeric": "1e3"},
        {"Numeric": "12.50"}, {"Numeric": "012.5"}, {"Numeric": ".5"}, {"Numeric": "+12.5"},
        {"Numeric": "-0"}, {"Numeric": "nan"}, {"Numeric": "inf"}, {"Timestamp": 0}]"#;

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
        Counterexample {
            parameters: sqlws_ir::ParameterValues::new(),
            inputs: inputs.collect(),
            output,
        }
    }

    fn label(text: &str) -> ClaimLabel {
        let law = text.split_once('(').map_or(text, |(law, _)| law);
        ClaimLabel { law: LawName::new(law), text: String::from(text), part_of: None, on: None }
    }

    fn proven(text: &str, value: usize) -> ReportedResult {
        let outcome =
            ReportOutcome::Proven { bound: VerificationBound::new(value).unwrap(), uses: vec![] };
        ReportedResult { label: label(text), outcome, violation: None }
    }

    fn violated(text: &str, counterexample: Counterexample, violation: &str) -> ReportedResult {
        let witness = witness(0, vec![CellValue::Int(-1), CellValue::Int(-2)]);
        let outcome = ReportOutcome::Violated(ReportViolation::Rows { counterexample, witness });
        ReportedResult { label: label(text), outcome, violation: Some(String::from(violation)) }
    }

    fn inconclusive(text: &str, reason: &str) -> ReportedResult {
        let outcome = ReportOutcome::Inconclusive { reason: String::from(reason) };
        ReportedResult { label: label(text), outcome, violation: None }
    }

    fn file(query: &str, bound: usize, results: Vec<ReportedResult>) -> FileReport {
        let bound = VerificationBound::new(bound).unwrap();
        FileReport { query: String::from(query), bound, results }
    }

    #[test]
    fn operand_evidence_round_trips_without_colliding_with_report_fields() {
        let with_key = |key: &str| {
            let witness = witness(0, vec![CellValue::Int(7)]);
            let operands = TableInstance {
                columns: vec![ColumnName::new("value")],
                rows: vec![witness.row.clone()],
            };
            let data = sqlws_ir::OperandEvidence {
                inputs: std::collections::BTreeMap::new(),
                parameters: sqlws_ir::ParameterValues::from([(
                    std::num::NonZeroUsize::MIN,
                    CellValue::Int(7),
                )]),
                operands,
            };
            ReportViolation::Operands { key: key.to_owned(), data, witness }
        };
        for key in ["schema", "counterexample", "witness", ""] {
            assert!(serde_json::to_value(with_key(key)).is_err());
        }
        let evidence = with_key("calculation");
        let encoded = serde_json::to_string(&evidence).unwrap();
        let decoded: ReportViolation = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, evidence);
        let report = ReportedResult {
            label: label("safe_division()"),
            outcome: ReportOutcome::Violated(with_key("division")),
            violation: None,
        };
        let mut text = Vec::new();
        super::write_result(&report, &mut text).unwrap();
        assert!(String::from_utf8(text).unwrap().contains("  $1 = 7\n"));
        for duplicate in ["witness", "calculation"] {
            let mut extra = serde_json::to_value(&evidence).unwrap();
            let value = extra[duplicate].take();
            let prefix = encoded.strip_suffix('}').unwrap();
            let repeated = format!(r#"{prefix},"{duplicate}":{value}}}"#);
            assert!(serde_json::from_str::<ReportViolation>(&repeated).is_err());
        }
    }

    #[test]
    fn decoded_proofs_keep_the_declared_text_format() {
        for law in sqlws_frontend::directive_laws() {
            let original = proven(&format!("{law}()"), 2);
            let json = serde_json::to_string(&original).unwrap();
            let decoded = serde_json::from_str(&json).unwrap();
            let mut text = Vec::new();
            super::write_result(&decoded, &mut text).unwrap();
            let format = sqlws_frontend::evidence_for(&original.label).unwrap();
            let summary = match format {
                sqlws_frontend::Evidence::Schema => "[output schema]",
                sqlws_frontend::Evidence::Rows => "[proven up to 2 rows/table]",
                sqlws_frontend::Evidence::Operands { key, .. } => {
                    assert!(ReportViolation::valid_operand_key(key));
                    "[proven up to 2 rows/table]"
                }
            };
            assert_eq!(String::from_utf8(text).unwrap(), format!("PASS  {law}()  {summary}\n"));
        }
    }

    #[test]
    fn cells_format_and_serialize_to_tagged_json_as_canonical_postgres_text() {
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
        let json_cases = [
            (Null, r#""Null""#),
            (Int(1), r#"{"Int":1}"#),
            (Bool(true), r#"{"Bool":true}"#),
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
            (Ts(stamp(NOV_1, 9, 30, 500_000)), r#"{"Timestamp":"2026-11-01 09:30:00.5"}"#),
            (Tz(stamp(NOV_1, 9, 30, 500_000)), r#"{"TimestampTz":"2026-11-01 09:30:00.5+00"}"#),
            (Tz(Timestamp::NEG_INFINITY), r#"{"TimestampTz":"-infinity"}"#),
        ];
        for (cell, json) in json_cases {
            assert_eq!(serde_json::to_string(&cell).unwrap(), json);
            assert_eq!(serde_json::from_str::<CellValue>(json).unwrap(), cell, "{json}");
        }
        for json in serde_json::from_str::<Vec<Value>>(NON_CANONICAL_CELL_JSON).unwrap() {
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
    fn each_report_renders_its_text_and_exit_status() {
        let ids = |rows| table(&["id"], rows);
        let empty_sum = counterexample(vec![("empty_tbl", ids(vec![]))], ids(vec![]));
        let seven =
            vec![("a_empty", ids(vec![])), ("b_single", ids(vec![vec![CellValue::Int(7)]]))];
        let seven = counterexample(seven, table(&["total"], Vec::new()));
        let no_output =
            counterexample(vec![("t", table(&["a"], Vec::new()))], TableInstance::default());
        let items_sum = proven("preserves_sum(public.items.price -> sum_price)", 2);
        let pass_lines = vec![proven("not_null(id)", 1), proven("unique(id)", 4), items_sum];
        let empty_sum = violated(EMPTY_SUM_LAW, empty_sum, EMPTY_SUM_SENTENCE);
        let seven = violated("unique(id, nulls_distinct = true)", seven, "id = 7: 2 rows");
        let fail_then_pass =
            vec![violated("not_null(a)", no_output, "a is NULL"), proven("unique(a)", 2)];
        let first = file("queries/sample.sql", 2, fail_then_pass);
        let second = file("second.sql", 3, vec![proven("not_null(b)", 3)]);
        let cases = [
            ("an empty report renders nothing", vec![]),
            ("proven results pluralize the row bound", vec![file("queries/a.sql", 1, pass_lines)]),
            ("every cell type", vec![file("queries/orders.sql", 3, vec![every_cell_type()])]),
            ("zero input rows print no grids", vec![file("queries/zero.sql", 2, vec![empty_sum])]),
            ("empty then one-row input table", vec![file("queries/empty.sql", 2, vec![seven])]),
            ("fail, violation, pass, blank line, next file", vec![first, second]),
        ];
        let mut rendered = Vec::new();
        for (case, files) in cases {
            let report = Report { schema: String::from("schema.toml"), files };
            writeln!(rendered, "--- {case} (exit status {:?})", report.exit_status()).unwrap();
            report.write(OutputFormat::Text, &mut rendered).unwrap();
        }
        writeln!(rendered, "--- end").unwrap();
        insta::assert_snapshot!(String::from_utf8(rendered).unwrap());
        let proven_then_violated = vec![proven("not_null(id)", 2), every_cell_type()];
        let files = vec![file("queries/sample.sql", 2, proven_then_violated)];
        let report = Report { schema: String::from("schema.toml"), files };
        assert_eq!(report.exit_status(), ExitStatus::Violated);
    }

    #[test]
    fn a_failed_law_decides_the_exit_status_before_an_inconclusive_one() {
        let pass = || proven("not_null(id)", 2);
        let tie = || inconclusive("same_as(\"prior.sql\")", "a tie");
        let status = |files: Vec<Vec<ReportedResult>>| {
            let files = files.into_iter().map(|results| file("query.sql", 2, results)).collect();
            Report { schema: String::from("schema.toml"), files }.exit_status()
        };
        for (files, expected) in [
            (vec![vec![pass()]], ExitStatus::Pass),
            (vec![vec![tie()]], ExitStatus::Error),
            (vec![vec![pass(), tie()]], ExitStatus::Error),
            (vec![vec![tie()], vec![pass()]], ExitStatus::Error),
            (vec![vec![tie(), every_cell_type()]], ExitStatus::Violated),
            (vec![vec![every_cell_type(), tie()]], ExitStatus::Violated),
            (vec![vec![every_cell_type()], vec![tie()]], ExitStatus::Violated),
            (vec![vec![tie()], vec![pass(), every_cell_type()]], ExitStatus::Violated),
        ] {
            assert_eq!(status(files), expected);
        }
    }

    #[test]
    fn an_inconclusive_law_shows_its_reason_in_text_and_json() {
        let result = inconclusive("same_as(\"prior.sql\")", "a tie");
        let mut text = Vec::new();
        super::write_result(&result, &mut text).unwrap();
        let expected = "INCONCLUSIVE  same_as(\"prior.sql\")\n  Reason: a tie\n";
        assert_eq!(String::from_utf8(text).unwrap(), expected);
        let encoded = serde_json::to_value(&result).unwrap();
        assert_eq!(encoded["outcome"], json!({ "Inconclusive": { "reason": "a tie" } }));
        assert_eq!(encoded["violation"], Value::Null);
        assert_eq!(serde_json::from_value::<ReportedResult>(encoded).unwrap(), result);
    }

    #[test]
    fn row_evidence_round_trips_full_width_integers() {
        let output = table(&["id"], vec![vec![CellValue::Int(i128::MAX)]]);
        let result = violated("unique(id)", counterexample(vec![], output), "duplicate id");
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(serde_json::from_str::<ReportedResult>(&json).unwrap(), result);
    }

    #[test]
    fn json_report_is_pretty_newline_terminated_and_round_trips_file_reports() {
        let json_of = |report: &Report| {
            let mut buf = Vec::new();
            report.write(OutputFormat::Json, &mut buf).unwrap();
            String::from_utf8(buf).unwrap()
        };
        let empty = Report { schema: String::from("schema.toml"), files: Vec::new() };
        assert_eq!(json_of(&empty), "{\n  \"schema\": \"schema.toml\",\n  \"files\": []\n}\n");

        let order = || vec![CellValue::Int(-1), CellValue::Int(-1)];
        let orders = table(&["order_id", "amount"], vec![order()]);
        let totals = table(&["order_id", "total_amount"], vec![order()]);
        let orders_sum = counterexample(vec![("orders", orders)], totals);
        let orders_sum = violated(ORDERS_SUM_LAW, orders_sum, ORDERS_SUM_SENTENCE);
        let q1 = file("q1.sql", 3, vec![proven("unique(id)", 3), orders_sum]);
        let files = vec![q1, file("q2.sql", 2, vec![proven(TOTAL_LAW, 2)])];
        let report = Report { schema: String::from("db/schema.toml"), files };
        let output = json_of(&report);
        assert!(output.starts_with("{\n  \"schema\": \"db/schema.toml\",\n"), "{output}");
        assert!(output.ends_with("\n}\n"), "{output}");
        let order = json!({ "cells": [{ "Int": -1 }, { "Int": -1 }] });
        let counterexample = json!({
            "inputs": { "public.orders": { "columns": ["order_id", "amount"], "rows": [order] } },
            "output": { "columns": ["order_id", "total_amount"], "rows": [order] }
        });
        let witness = json!({ "probe": 0, "row": { "cells": [{ "Int": -1 }, { "Int": -2 }] } });
        let label = |law, text| json!({ "law": law, "text": text, "part_of": null, "on": null });
        let proven = |law: &'static str, text: &'static str, bound: usize| {
            let outcome = json!({ "Proven": { "bound": bound, "uses": [] } });
            json!({ "label": label(law, text), "outcome": outcome, "violation": null })
        };
        let expected = json!({ "schema": "db/schema.toml", "files": [
            { "query": "q1.sql", "bound": 3, "results": [proven("unique", "unique(id)", 3), {
                "label": label("preserves_sum", ORDERS_SUM_LAW),
                "outcome": { "Violated": { "counterexample": counterexample, "witness": witness } },
                "violation": ORDERS_SUM_SENTENCE
            }] },
            { "query": "q2.sql", "bound": 2, "results": [proven("preserves_sum", TOTAL_LAW, 2)] }
        ] });
        let parsed: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(parsed, expected);
        let decoded: Vec<FileReport> = serde_json::from_value(parsed["files"].clone()).unwrap();
        assert_eq!(decoded, report.files);
        assert!(serde_json::from_str::<VerificationBound>("0").is_err());
    }

    #[test]
    fn frontend_diagnostic_labels_only_spanned_errors_without_repeating_the_cause() {
        let source =
            SourceFile { display_path: "query.sql".into(), text: "-- @bogus\nSELECT 1".into() };
        let span = TextSpan { offset: 3, len: 6 };
        let error = FrontendError::UnknownDirective { name: "bogus".into(), span };
        let diagnostic = frontend_diagnostic(&error, &source);
        assert_eq!(diagnostic.to_string(), "unknown directive `@bogus`");
        assert!(diagnostic.source_code().is_some());
        let labels = diagnostic.labels().unwrap().map(|label| (label.offset(), label.len()));
        assert_eq!(labels.collect::<Vec<_>>(), [(span.offset, span.len)]);

        let mut rendered = String::new();
        NarratableReportHandler::new().render_report(&mut rendered, &diagnostic).unwrap();
        assert!(rendered.contains("Begin snippet for query.sql"), "{rendered}");
        assert!(!rendered.contains("Caused by:"), "{rendered}");

        let empty = SourceFile { display_path: "empty.sql".into(), text: String::new() };
        let unspanned = frontend_diagnostic(&FrontendError::EmptyQuery, &empty);
        assert_eq!(unspanned.labels().map_or(0, Iterator::count), 0);
    }

    #[test]
    fn write_error_renders_every_cli_error_deterministically_as_plain_text() {
        let query = || String::from("queries/a.sql");
        let source_error = io::Error::new(io::ErrorKind::NotFound, "not found");
        let (kind, path) = (SourceKind::Schema, String::from("missing.toml"));
        let probe = ViolationError::MissingProbe { probe: 3 };
        let files = vec![file("queries/sample.sql", 2, vec![proven("not_null(id)", 2)])];
        let report = Report { schema: String::from("schema.toml"), files };
        let mut full_buffer: &mut [u8] = &mut [];
        let failed_write = report.write(OutputFormat::Text, &mut full_buffer).unwrap_err();
        let multiline = sqlws_frontend::parse_sql_directives(MULTILINE_LAW).unwrap_err();
        let frontend = |path: &str, text: &str, error| {
            let source = SourceFile { display_path: String::from(path), text: String::from(text) };
            CliError::Frontend { error: Box::new(error), source }
        };
        let solver = CliError::Solver { query: query(), source: SolverError::ModelMissing };
        let span = TextSpan { offset: 3, len: 6 };
        let bogus = FrontendError::UnknownDirective { name: String::from("bogus"), span };
        let bogus = frontend("queries/bad.sql", "-- @bogus\nSELECT 1;", bogus);
        let cases = [
            ("repeated stdin", CliError::RepeatedStdin),
            ("unreadable schema", CliError::ReadSource { kind, path, source: source_error }),
            ("solver failure", solver),
            ("undescribable violation", CliError::Violation { query: query(), source: probe }),
            ("failed output write", CliError::WriteOutput(failed_write)),
            ("spanned query", bogus),
            ("unspanned query", frontend("queries/empty.sql", "", FrontendError::EmptyQuery)),
            ("unspanned schema", frontend("schemas/empty.toml", "", FrontendError::EmptyCatalog)),
            ("multi-line span", frontend("queries/multiline.sql", MULTILINE_LAW, multiline)),
        ];
        let stderr_of = |error: &CliError| {
            let mut buf = Vec::new();
            write_error(error, &mut buf);
            String::from_utf8(buf).unwrap()
        };
        let source = sqlws_rs::InputDomainError::NumericPrecisionOutOfRange { max_precision: 39 };
        assert_eq!(
            stderr_of(&CliError::InputDomain { query: query(), source }),
            format!("unsupported input domain for `queries/a.sql`: {source}\n"),
        );
        let broken_pipe = report.write(OutputFormat::Text, &mut BrokenPipe).unwrap_err();
        assert_eq!(
            stderr_of(&CliError::WriteOutput(broken_pipe)),
            "failed to write output: broken pipe\n"
        );
        let mut reports = Vec::new();
        for (case, error) in cases {
            let rendered = stderr_of(&error);
            assert_eq!(rendered, stderr_of(&error), "{case} should render deterministically");
            assert!(!rendered.contains('\x1b'), "{case} has ANSI escapes: {rendered:?}");
            assert!(rendered.ends_with('\n') && !rendered.ends_with("\n\n"), "{case}");
            reports.push(format!("--- {case}\n{rendered}"));
        }
        insta::assert_snapshot!(reports.concat());
    }
}
