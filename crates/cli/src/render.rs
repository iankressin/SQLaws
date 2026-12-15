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
    use std::collections::BTreeMap;
    use std::io;

    use miette::Diagnostic;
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
    use crate::violation::ViolationError;
    use crate::{ExitStatus, OutputFormat};

    fn bound(value: usize) -> VerificationBound {
        VerificationBound::new(value).expect("test bound must be non-zero")
    }

    fn make_row(cells: Vec<CellValue>) -> Row {
        Row { cells }
    }

    fn make_table(columns: &[&str], rows: Vec<Row>) -> TableInstance {
        TableInstance { columns: columns.iter().map(|col| ColumnName::new(*col)).collect(), rows }
    }

    fn render_to_string(reports: &[FileReport]) -> String {
        let mut buf = Vec::new();
        write_text_report(reports, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn render_json(schema: &str, files: Vec<FileReport>) -> String {
        let mut buf = Vec::new();
        Report { schema: String::from(schema), files }.write(OutputFormat::Json, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn finite_numeric(negative: bool, digits: &str, exponent: i64) -> CellValue {
        let decimal = Decimal::from_parts(negative, digits, exponent).expect("valid decimal parts");
        CellValue::Numeric(Numeric::Finite(decimal))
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
        let witness = Witness { probe: 0, row: make_row(vec![CellValue::Null]) };
        let outcome = Outcome::Violated { counterexample, witness };
        ReportedResult { label: label(text), outcome, violation: Some(String::from(violation)) }
    }

    fn report_with_results(results: Vec<ReportedResult>) -> FileReport {
        FileReport { query: String::from("queries/sample.sql"), bound: bound(2), results }
    }

    struct FailingWriter;

    impl io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn formats_all_cell_value_variants() {
        let cases = [
            (CellValue::Null, "<NULL>"),
            (CellValue::Int(-42), "-42"),
            (CellValue::Bool(true), "true"),
            (CellValue::Bool(false), "false"),
            (CellValue::Text(String::from("alice")), "\"alice\""),
            (CellValue::Text(String::from("<NULL>")), "\"<NULL>\""),
            (finite_numeric(false, "1250", 2), "12.5"),
            (finite_numeric(true, "1", -2), "-0.001"),
            (finite_numeric(false, "12", 4), "1200"),
            (finite_numeric(false, "1", 25), "1000000000000000000000000"),
            (CellValue::Numeric(Numeric::zero()), "0"),
            (CellValue::Numeric(Numeric::NaN), "NaN"),
            (CellValue::Numeric(Numeric::Infinity), "Infinity"),
            (CellValue::Numeric(Numeric::NegInfinity), "-Infinity"),
            (CellValue::Opaque(String::from("v0")), "v0"),
            (CellValue::Opaque(String::from("v12")), "v12"),
        ];
        for (value, expected) in cases {
            assert_eq!(format_cell(&value), expected, "{value:?}");
        }
    }

    #[test]
    fn opaque_cells_serialize_to_json_as_tagged_tokens_and_round_trip() {
        let cells = vec![
            CellValue::Opaque(String::from("v0")),
            CellValue::Text(String::from("v0")),
            CellValue::Opaque(String::from("v12")),
        ];
        let json = serde_json::to_value(&cells).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                {"Opaque": "v0"},
                {"Text": "v0"},
                {"Opaque": "v12"},
            ])
        );
        let decoded: Vec<CellValue> = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, cells);
        assert!(serde_json::from_value::<CellValue>(serde_json::json!({"Opaque": 0})).is_err());
    }

    #[test]
    fn numeric_cells_serialize_to_json_as_canonical_postgres_text_and_round_trip() {
        let cells = vec![
            finite_numeric(false, "125", 2),
            finite_numeric(true, "1", -2),
            CellValue::Numeric(Numeric::NaN),
            CellValue::Numeric(Numeric::Infinity),
            CellValue::Numeric(Numeric::NegInfinity),
        ];
        let json = serde_json::to_value(&cells).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                {"Numeric": "12.5"},
                {"Numeric": "-0.001"},
                {"Numeric": "NaN"},
                {"Numeric": "Infinity"},
                {"Numeric": "-Infinity"},
            ])
        );
        let decoded: Vec<CellValue> = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, cells);
        let non_canonical = [
            serde_json::json!(12.5),
            serde_json::json!("12.50"),
            serde_json::json!("012.5"),
            serde_json::json!(".5"),
            serde_json::json!("+12.5"),
            serde_json::json!("-0"),
            serde_json::json!("1e3"),
            serde_json::json!("nan"),
            serde_json::json!("inf"),
        ];
        for value in non_canonical {
            let cell = serde_json::json!({"Numeric": value});
            let decoded = serde_json::from_value::<CellValue>(cell.clone());
            assert!(decoded.is_err(), "{cell} should be rejected, got: {decoded:?}");
        }
    }

    fn civil_timestamp(year: i32, month: u8, day: u8, time: CivilTime) -> Timestamp {
        Timestamp::from_civil(CivilDate::new(year, month, day), time).expect("valid timestamp")
    }

    #[test]
    fn formats_temporal_cells_in_postgres_iso_style() {
        let date = Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date");
        let midnight = civil_timestamp(2026, 11, 1, CivilTime::default());
        let half_second = CivilTime { hour: 0, minute: 0, second: 0, microsecond: 500_000 };
        let fractional = civil_timestamp(2026, 11, 1, half_second);
        assert_eq!(format_cell(&CellValue::Date(date)), "2026-11-01");
        assert_eq!(format_cell(&CellValue::Timestamp(midnight)), "2026-11-01 00:00:00");
        assert_eq!(format_cell(&CellValue::TimestampTz(midnight)), "2026-11-01 00:00:00+00");
        assert_eq!(format_cell(&CellValue::TimestampTz(fractional)), "2026-11-01 00:00:00.5+00");
    }

    #[test]
    fn temporal_cells_serialize_to_json_as_postgres_iso_text_and_round_trip() {
        let date = Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date");
        let half_second = CivilTime { hour: 9, minute: 30, second: 0, microsecond: 500_000 };
        let stamp = civil_timestamp(2026, 11, 1, half_second);
        let cells = vec![
            CellValue::Date(date),
            CellValue::Timestamp(stamp),
            CellValue::TimestampTz(stamp),
            CellValue::TimestampTz(Timestamp::NEG_INFINITY),
        ];
        let json = serde_json::to_value(&cells).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                {"Date": "2026-11-01"},
                {"Timestamp": "2026-11-01 09:30:00.5"},
                {"TimestampTz": "2026-11-01 09:30:00.5+00"},
                {"TimestampTz": "-infinity"},
            ])
        );
        let decoded: Vec<CellValue> = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, cells);
        let raw_micros = serde_json::json!([{"Timestamp": 0}]);
        assert!(serde_json::from_value::<Vec<CellValue>>(raw_micros).is_err());
    }

    #[test]
    fn formats_bc_and_infinite_temporal_cells() {
        let bc_date = Date::from_civil(CivilDate::new(0, 1, 1)).expect("year 0 is 1 BC");
        let bc_timestamp = civil_timestamp(-4713, 11, 24, CivilTime::default());
        assert_eq!(format_cell(&CellValue::Date(bc_date)), "0001-01-01 BC");
        assert_eq!(format_cell(&CellValue::Timestamp(bc_timestamp)), "4714-11-24 00:00:00 BC");
        assert_eq!(format_cell(&CellValue::TimestampTz(bc_timestamp)), "4714-11-24 00:00:00+00 BC");
        assert_eq!(format_cell(&CellValue::Date(Date::INFINITY)), "infinity");
        assert_eq!(format_cell(&CellValue::Date(Date::NEG_INFINITY)), "-infinity");
        assert_eq!(format_cell(&CellValue::Timestamp(Timestamp::INFINITY)), "infinity");
        assert_eq!(format_cell(&CellValue::TimestampTz(Timestamp::NEG_INFINITY)), "-infinity");
    }

    #[test]
    fn renders_proven_with_pluralization() {
        let reports = vec![FileReport {
            query: String::from("queries/a.sql"),
            bound: bound(1),
            results: vec![
                proven("not_null(id)", 1),
                proven("unique(id)", 4),
                proven("preserves_sum(public.items.price -> sum_price)", 2),
            ],
        }];

        let rendered = render_to_string(&reports);
        let expected = "\
==> queries/a.sql (bound: 1)
PASS  not_null(id)  [proven up to 1 row/table]
PASS  unique(id)  [proven up to 4 rows/table]
PASS  preserves_sum(public.items.price -> sum_price)  [proven up to 2 rows/table]
";
        assert_eq!(rendered, expected);
    }

    #[test]
    fn renders_violated_with_tables_and_all_cell_types() {
        let mut inputs = BTreeMap::new();
        inputs.insert(
            TableName::public("orders"),
            make_table(
                &["id", "active", "note", "empty", "token", "amount"],
                vec![
                    make_row(vec![
                        CellValue::Int(1),
                        CellValue::Bool(true),
                        CellValue::Text(String::from("ok")),
                        CellValue::Null,
                        CellValue::Opaque(String::from("v0")),
                        finite_numeric(true, "1", -2),
                    ]),
                    make_row(vec![
                        CellValue::Null,
                        CellValue::Bool(false),
                        CellValue::Text(String::from("bad")),
                        CellValue::Null,
                        CellValue::Opaque(String::from("v1")),
                        CellValue::Numeric(Numeric::NaN),
                    ]),
                ],
            ),
        );

        let output = make_table(&["id"], vec![make_row(vec![CellValue::Null])]);

        let report = FileReport {
            query: String::from("queries/orders.sql"),
            bound: bound(3),
            results: vec![violated(
                "not_null(id)",
                Counterexample { inputs, output },
                "id is NULL",
            )],
        };

        let rendered = render_to_string(&[report]);
        assert!(rendered.starts_with(
            "==> queries/orders.sql (bound: 3)\n\
             FAIL  not_null(id)  [counterexample found: 2 input rows]\n\
             \x20\x20Violation: id is NULL\n\
             \x20\x20Input table: public.orders (2 rows)\n\
             \x20\x20┌"
        ));
        assert!(rendered.contains("<NULL>"));
        assert!(rendered.contains("true"));
        assert!(rendered.contains("false"));
        assert!(rendered.contains("\"ok\""));
        assert!(rendered.contains("\"bad\""));
        assert!(rendered.contains("┆ v0    ┆"));
        assert!(rendered.contains("┆ v1    ┆"));
        assert!(!rendered.contains("\"v0\""));
        assert!(rendered.contains("┆ -0.001 │"));
        assert!(rendered.contains("┆ NaN    │"));
        assert!(rendered.contains("  Query output (1 row)\n  ┌"));
        for line in rendered.lines().skip(2) {
            assert!(line.starts_with("  "), "expected 2-space indent: {line:?}");
        }
    }

    #[test]
    fn renders_violated_with_zero_total_input_rows() {
        let mut inputs = BTreeMap::new();
        inputs.insert(TableName::public("empty_tbl"), make_table(&["id"], Vec::new()));

        let report = FileReport {
            query: String::from("queries/zero.sql"),
            bound: bound(2),
            results: vec![violated(
                "preserves_sum(public.empty_tbl.id -> id)",
                Counterexample { inputs, output: make_table(&["id"], Vec::new()) },
                "SUM(id) = 1, SUM(public.empty_tbl.id) = NULL",
            )],
        };

        let rendered = render_to_string(&[report]);
        let expected = "\
==> queries/zero.sql (bound: 2)
FAIL  preserves_sum(public.empty_tbl.id -> id)  [counterexample found: 0 input rows]
  Violation: SUM(id) = 1, SUM(public.empty_tbl.id) = NULL
  Input table: public.empty_tbl (0 rows)
  Query output (0 rows)
";
        assert_eq!(rendered, expected);
    }

    #[test]
    fn renders_violated_with_empty_input_and_output_tables() {
        let mut inputs = BTreeMap::new();
        inputs.insert(TableName::public("a_empty"), make_table(&["id"], Vec::new()));
        inputs.insert(
            TableName::public("b_single"),
            make_table(&["id"], vec![make_row(vec![CellValue::Int(7)])]),
        );

        let output = make_table(&["total"], Vec::new());

        let report = FileReport {
            query: String::from("queries/empty.sql"),
            bound: bound(2),
            results: vec![violated(
                "unique(id, nulls_distinct = true)",
                Counterexample { inputs, output },
                "id = 7: 2 rows",
            )],
        };

        let rendered = render_to_string(&[report]);
        assert!(rendered.contains(
            "FAIL  unique(id, nulls_distinct = true)  [counterexample found: 1 input row]\n"
        ));
        assert!(rendered.contains(
            "  Input table: public.a_empty (0 rows)\n  Input table: public.b_single (1 row)\n"
        ));
        assert!(rendered.ends_with("  Query output (0 rows)\n"));
    }

    #[test]
    fn separates_multiple_file_reports_with_single_blank_line() {
        let reports = vec![
            FileReport {
                query: String::from("first.sql"),
                bound: bound(2),
                results: vec![proven("not_null(a)", 2)],
            },
            FileReport {
                query: String::from("second.sql"),
                bound: bound(3),
                results: vec![proven("not_null(b)", 3)],
            },
        ];

        let rendered = render_to_string(&reports);
        let expected = "\
==> first.sql (bound: 2)
PASS  not_null(a)  [proven up to 2 rows/table]

==> second.sql (bound: 3)
PASS  not_null(b)  [proven up to 3 rows/table]
";
        assert_eq!(rendered, expected);
    }

    #[test]
    fn text_fail_line_is_followed_by_the_violation() {
        let mut inputs = BTreeMap::new();
        inputs.insert(TableName::public("t"), make_table(&["a"], Vec::new()));
        let counterexample = Counterexample { inputs, output: TableInstance::default() };
        let violated = violated("not_null(a)", counterexample, "a is NULL");
        let report = report_with_results(vec![violated, proven("unique(a)", 2)]);

        let rendered = render_to_string(&[report]);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines[1], "FAIL  not_null(a)  [counterexample found: 0 input rows]");
        assert_eq!(lines[2], "  Violation: a is NULL");
        assert_eq!(lines[3], "  Input table: public.t (0 rows)");
        assert_eq!(lines[5], "PASS  unique(a)  [proven up to 2 rows/table]");
        assert_eq!(lines.len(), 6, "a proven result prints one line:\n{rendered}");
    }

    #[test]
    fn renders_empty_report_slice_as_empty_output() {
        assert_eq!(render_to_string(&[]), "");
    }

    #[test]
    fn renders_empty_files_pretty_json_with_trailing_newline() {
        let output = render_json("schema.toml", Vec::new());
        assert!(output.ends_with('\n'));
        assert!(!output.ends_with("\n\n"));

        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "schema": "schema.toml",
                "files": []
            })
        );
    }

    fn sample_counterexample() -> Counterexample {
        let mut inputs = BTreeMap::new();
        inputs.insert(
            TableName::public("orders"),
            make_table(
                &["id", "flag", "label", "empty"],
                vec![make_row(vec![
                    CellValue::Int(1),
                    CellValue::Bool(true),
                    CellValue::Text(String::from("x")),
                    CellValue::Null,
                ])],
            ),
        );

        Counterexample { inputs, output: TableInstance::default() }
    }

    #[test]
    fn renders_files_in_pretty_json_with_query_bound_and_results() {
        let files = vec![
            FileReport {
                query: String::from("q1.sql"),
                bound: bound(3),
                results: vec![
                    proven("unique(id, nulls_distinct = true)", 3),
                    violated("not_null(id)", sample_counterexample(), "id is NULL"),
                ],
            },
            FileReport {
                query: String::from("q2.sql"),
                bound: bound(2),
                results: vec![proven("preserves_sum(public.orders.amount -> total)", 2)],
            },
        ];

        let output = render_json("db/schema.toml", files);
        assert!(output.ends_with('\n'));
        assert!(output.contains("\n  \"schema\": \"db/schema.toml\","));

        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(parsed["schema"], "db/schema.toml");
        assert_eq!(parsed["files"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["files"][0]["query"], "q1.sql");
        assert_eq!(parsed["files"][0]["bound"], 3);
        assert_eq!(parsed["files"][0]["results"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["files"][1]["query"], "q2.sql");
        assert_eq!(parsed["files"][1]["results"][0]["outcome"]["Proven"]["bound"], 2);
        assert_eq!(
            parsed["files"][1]["results"][0]["label"]["text"],
            "preserves_sum(public.orders.amount -> total)"
        );
    }

    fn first_json_result(result: ReportedResult) -> serde_json::Value {
        let output = render_json("schema.toml", vec![report_with_results(vec![result])]);
        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
        parsed["files"][0]["results"][0].clone()
    }

    #[test]
    fn json_proven_result_has_label_outcome_and_null_violation() {
        let result = first_json_result(proven("unique(id)", 3));
        let expected = serde_json::json!({
            "label": { "law": "unique", "text": "unique(id)", "part_of": null, "on": null },
            "outcome": { "Proven": { "bound": 3, "uses": [] } },
            "violation": null
        });
        assert_eq!(result, expected);
    }

    #[test]
    fn json_violated_result_has_counterexample_witness_and_violation() {
        let minus_one = || CellValue::Int(-1);
        let mut inputs = BTreeMap::new();
        let order = make_row(vec![minus_one(), minus_one()]);
        inputs
            .insert(TableName::public("orders"), make_table(&["order_id", "amount"], vec![order]));
        let output = make_table(
            &["order_id", "total_amount"],
            vec![make_row(vec![minus_one(), minus_one()])],
        );
        let witness = Witness { probe: 0, row: make_row(vec![minus_one(), CellValue::Int(-2)]) };
        let text = "preserves_sum(public.orders.amount -> total_amount)";
        let sentence = "SUM(total_amount) = -2, SUM(public.orders.amount) = -1";
        let outcome =
            Outcome::Violated { counterexample: Counterexample { inputs, output }, witness };
        let reported =
            ReportedResult { label: label(text), outcome, violation: Some(String::from(sentence)) };

        let expected = serde_json::json!({
            "label": { "law": "preserves_sum", "text": text, "part_of": null, "on": null },
            "outcome": { "Violated": {
                "counterexample": {
                    "inputs": { "public.orders": {
                        "columns": ["order_id", "amount"],
                        "rows": [{ "cells": [{ "Int": -1 }, { "Int": -1 }] }]
                    } },
                    "output": {
                        "columns": ["order_id", "total_amount"],
                        "rows": [{ "cells": [{ "Int": -1 }, { "Int": -1 }] }]
                    }
                },
                "witness": { "probe": 0, "row": { "cells": [{ "Int": -1 }, { "Int": -2 }] } }
            } },
            "violation": sentence
        });
        assert_eq!(first_json_result(reported), expected);
    }

    #[test]
    fn file_report_round_trips_bound_and_positional_rows_through_json() {
        let report = FileReport {
            query: String::from("q1.sql"),
            bound: bound(3),
            results: vec![
                proven("unique(id)", 3),
                violated("not_null(id)", sample_counterexample(), "id is NULL"),
            ],
        };

        let json = serde_json::to_string(&report).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["bound"], 3);
        assert_eq!(value["results"][0]["outcome"]["Proven"]["bound"], 3);
        let counterexample = &value["results"][1]["outcome"]["Violated"]["counterexample"];
        assert_eq!(
            counterexample["inputs"]["public.orders"]["rows"][0]["cells"],
            serde_json::json!([{"Int": 1}, {"Bool": true}, {"Text": "x"}, "Null"])
        );

        let decoded: FileReport = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, report);
        assert!(serde_json::from_str::<VerificationBound>("0").is_err());
    }

    #[test]
    fn exit_status_for_empty_and_all_proven_returns_pass() {
        let empty = Report { schema: String::from("schema.toml"), files: Vec::new() };
        assert_eq!(empty.exit_status(), ExitStatus::Pass);

        let all_proven = Report {
            schema: String::from("schema.toml"),
            files: vec![report_with_results(vec![
                proven("not_null(id)", 2),
                proven("not_null(id)", 3),
            ])],
        };
        assert_eq!(all_proven.exit_status(), ExitStatus::Pass);
    }

    #[test]
    fn exit_status_for_violated_returns_violated() {
        let null_id = || violated("not_null(id)", sample_counterexample(), "id is NULL");
        let one_violated = Report {
            schema: String::from("schema.toml"),
            files: vec![report_with_results(vec![proven("not_null(id)", 2), null_id()])],
        };
        assert_eq!(one_violated.exit_status(), ExitStatus::Violated);

        let multi_file = Report {
            schema: String::from("schema.toml"),
            files: vec![
                report_with_results(vec![null_id()]),
                report_with_results(vec![proven("not_null(id)", 2)]),
            ],
        };
        assert_eq!(multi_file.exit_status(), ExitStatus::Violated);
    }

    #[test]
    fn report_write_failure_is_reported_via_write_error_without_io_or_solver() {
        let report = Report {
            schema: String::from("schema.toml"),
            files: vec![report_with_results(vec![proven("not_null(id)", 2)])],
        };
        let mut out = FailingWriter;
        let write_err = report.write(OutputFormat::Text, &mut out).unwrap_err();
        let mut err_out = Vec::new();
        write_error(&CliError::WriteOutput(write_err), &mut err_out);
        let stderr = String::from_utf8(err_out).unwrap();
        assert_eq!(stderr, "failed to write output: broken pipe\n");
    }

    #[test]
    fn write_error_formats_read_source_and_solver_errors() {
        let read_err = CliError::ReadSource {
            kind: SourceKind::Schema,
            path: String::from("missing.toml"),
            source: io::Error::new(io::ErrorKind::NotFound, "not found"),
        };
        let mut buf = Vec::new();
        write_error(&read_err, &mut buf);
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "failed to read schema `missing.toml`: not found\n"
        );

        let solver_err = CliError::Solver {
            query: String::from("queries/a.sql"),
            source: SolverError::ModelMissing,
        };
        let mut solver_buf = Vec::new();
        write_error(&solver_err, &mut solver_buf);
        let solver_text = String::from_utf8(solver_buf).unwrap();
        assert!(solver_text.starts_with("solver error for `queries/a.sql`: "));
        assert!(solver_text.ends_with('\n'));
    }

    #[test]
    fn write_error_formats_violation_errors() {
        let violation_err = CliError::Violation {
            query: String::from("queries/a.sql"),
            source: ViolationError::MissingProbe { probe: 3 },
        };
        let mut buf = Vec::new();
        write_error(&violation_err, &mut buf);
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "queries/a.sql: cannot describe the violation: the witness names probe 3, which the \
             claim lacks\n"
        );
    }

    #[test]
    fn write_miette_report_is_deterministic_without_ansi_escapes() {
        let sql = "-- @bogus\nSELECT 1;";
        let err = CliError::Frontend {
            error: Box::new(FrontendError::UnknownDirective {
                name: String::from("bogus"),
                span: TextSpan { offset: 3, len: 6 },
            }),
            source: SourceFile {
                display_path: String::from("queries/bad.sql"),
                text: String::from(sql),
            },
        };

        let mut first = Vec::new();
        let mut second = Vec::new();
        write_error(&err, &mut first);
        write_error(&err, &mut second);

        assert_eq!(first, second);
        let rendered = String::from_utf8(first).expect("miette output should be valid UTF-8");
        assert!(!rendered.contains('\x1b'));
        assert!(rendered.contains("unknown directive `@bogus`"));
        assert!(rendered.contains("queries/bad.sql"));
        assert!(rendered.ends_with('\n'));
        assert!(!rendered.ends_with("\n\n"));

        let unspanned = CliError::Frontend {
            error: Box::new(FrontendError::EmptyQuery),
            source: SourceFile {
                display_path: String::from("queries/empty.sql"),
                text: String::new(),
            },
        };
        let mut unspanned_buf = Vec::new();
        write_error(&unspanned, &mut unspanned_buf);
        let unspanned_rendered =
            String::from_utf8(unspanned_buf).expect("miette output should be valid UTF-8");
        assert!(!unspanned_rendered.contains('\x1b'));
        assert!(unspanned_rendered.contains("query contains no SQL statement"));
        assert!(unspanned_rendered.contains("source: queries/empty.sql"));
        assert!(unspanned_rendered.ends_with('\n'));
        assert!(!unspanned_rendered.ends_with("\n\n"));

        let schema_err = CliError::Frontend {
            error: Box::new(FrontendError::EmptyCatalog),
            source: SourceFile {
                display_path: String::from("schemas/empty.toml"),
                text: String::new(),
            },
        };
        let mut schema_buf = Vec::new();
        write_error(&schema_err, &mut schema_buf);
        let schema_rendered = String::from_utf8(schema_buf).expect("stderr should be valid UTF-8");
        assert!(schema_rendered.contains("source: schemas/empty.toml"));
    }

    #[test]
    fn frontend_diagnostic_attaches_label_only_when_span_is_present_without_duplicate_cause() {
        let sql = "-- @bogus\nSELECT 1";
        let span = TextSpan { offset: 3, len: 6 };
        let err = FrontendError::UnknownDirective { name: String::from("bogus"), span };
        let source =
            SourceFile { display_path: String::from("query.sql"), text: String::from(sql) };
        let diag = frontend_diagnostic(&err, &source);
        assert_eq!(diag.to_string(), "unknown directive `@bogus`");
        assert!(diag.source_code().is_some());
        let labels: Vec<_> =
            diag.labels().expect("spanned diagnostic should expose labels").collect();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].offset(), span.offset);
        assert_eq!(labels[0].len(), span.len);

        let mut rendered = String::new();
        miette::NarratableReportHandler::new()
            .render_report(&mut rendered, &diag)
            .expect("narratable handler should render spanned diagnostic");
        assert!(rendered.contains("Begin snippet for query.sql"));
        assert!(!rendered.contains("Caused by:"), "unexpected duplicate cause:\n{rendered}");

        let unspanned_source =
            SourceFile { display_path: String::from("empty.sql"), text: String::new() };
        let unspanned_err = FrontendError::EmptyQuery;
        let unspanned = frontend_diagnostic(&unspanned_err, &unspanned_source);
        assert_eq!(unspanned.labels().map_or(0, Iterator::count), 0);
    }

    #[test]
    fn write_miette_report_renders_multiline_directive_spans() {
        let sql = "\
            -- @law preserves_sum(\n\
            --   orders.amount -> total_amount,\n\
            --   sorted = true\n\
            -- )\n\
            SELECT 1\n";
        let err = sqlws_frontend::parse_sql_directives(sql)
            .expect_err("unknown option on multi-line law should fail");
        let cli_err = CliError::Frontend {
            error: Box::new(err),
            source: SourceFile {
                display_path: String::from("queries/multiline.sql"),
                text: String::from(sql),
            },
        };

        let mut out = Vec::new();
        write_error(&cli_err, &mut out);
        let rendered = String::from_utf8(out).expect("miette output should be valid UTF-8");
        assert!(!rendered.contains('\x1b'));
        assert!(rendered.contains("`preserves_sum` takes no option `sorted`"));
        assert!(rendered.contains("queries/multiline.sql:1:4"));
        assert!(rendered.contains("--   sorted = true"));
        assert!(rendered.contains("-- )"));
    }
}
