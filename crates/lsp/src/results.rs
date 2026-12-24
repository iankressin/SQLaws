use std::collections::BTreeMap;

use ls_types::{Diagnostic, DiagnosticSeverity, InlayHint, Range};
use sqlws_frontend::Evidence;
use sqlws_ir::{
    CellValue, Counterexample, ReportOutcome, ReportViolation, TableInstance, TableName,
    VerificationBound,
};

use crate::diagnostics::{LawSite, diagnostic};
use crate::position;
use crate::report::LawResult;
use crate::session::Document;

fn located(doc: &Document) -> impl Iterator<Item = (&LawSite, &LawResult)> {
    let sites = doc.analysis.check_input.iter().flat_map(|input| &input.sites);
    let results = doc.report.iter().flat_map(|report| &report.results);
    sites.zip(results)
}

pub(crate) fn unproven(doc: &Document) -> Vec<Diagnostic> {
    located(doc)
        .filter_map(|(site, result)| {
            let (severity, message) = match &result.outcome {
                ReportOutcome::Proven { .. } => return None,
                ReportOutcome::Violated(_) => {
                    (DiagnosticSeverity::ERROR, result.violation.as_deref()?)
                }
                ReportOutcome::Inconclusive { reason } => {
                    (DiagnosticSeverity::WARNING, reason.as_str())
                }
            };
            let range = position::range(&doc.text, site.span)?;
            Some(diagnostic(range, severity, escape_controls(message)))
        })
        .collect()
}

fn proof(site: &LawSite, bound: VerificationBound) -> String {
    if site.format == Evidence::Schema {
        return "Proven from the output schema".to_owned();
    }
    let rows = if bound.get() == 1 { "row" } else { "rows" };
    format!("Proven up to {bound} {rows}/table")
}

pub(crate) fn has_hints(doc: &Document) -> bool {
    located(doc).any(|(_, result)| matches!(result.outcome, ReportOutcome::Proven { .. }))
}

pub(crate) fn hints(doc: &Document, within: Range) -> Vec<InlayHint> {
    located(doc)
        .filter_map(|(site, result)| {
            let ReportOutcome::Proven { bound, .. } = result.outcome else { return None };
            let position = position::range(&doc.text, site.span)?.end;
            if !(within.start..within.end).contains(&position) {
                return None;
            }
            Some(InlayHint {
                position,
                label: proof(site, bound).into(),
                padding_left: Some(true),
                padding_right: None,
                kind: None,
                text_edits: None,
                tooltip: None,
                data: None,
            })
        })
        .collect()
}

pub(crate) fn verdict(doc: &Document, offset: usize) -> Option<String> {
    let (site, result) = located(doc).find(|(site, _)| site.span.offset == offset)?;
    match &result.outcome {
        ReportOutcome::Proven { bound, .. } => Some(proof(site, *bound)),
        ReportOutcome::Inconclusive { reason } => {
            Some(format!("Inconclusive\n{}", escape_controls(reason)))
        }
        ReportOutcome::Violated(evidence) => {
            let violation = escape_controls(result.violation.as_deref()?);
            match evidence {
                ReportViolation::Schema { .. } => Some(format!("Violated\n{violation}")),
                ReportViolation::Operands { data, .. } => {
                    let Evidence::Operands { title, .. } = site.format else { return None };
                    Some(format!(
                        "Violated\n{violation}\n\n{}",
                        evidence_text(&data.inputs, title, &data.operands)
                    ))
                }
                ReportViolation::Rows { counterexample, .. } => Some(format!(
                    "Violated\n{violation}\n\n{}",
                    counterexample_text(counterexample)
                )),
            }
        }
    }
}

pub(crate) fn counterexample_text(example: &Counterexample) -> String {
    evidence_text(&example.inputs, "Query output", &example.output)
}

fn evidence_text(
    inputs: &BTreeMap<TableName, TableInstance>,
    heading: &str,
    table: &TableInstance,
) -> String {
    let mut sections = Vec::new();
    for (name, input) in inputs {
        sections.push(table_text(&escape_controls(&name.to_string()), input));
    }
    sections.push(table_text(heading, table));
    sections.join("\n\n")
}

fn table_text(heading: &str, table: &TableInstance) -> String {
    let columns = table.columns.iter().map(|column| escape_controls(column.as_str()));
    let mut lines = vec![heading.to_owned(), columns.collect::<Vec<_>>().join("\t")];
    if table.rows.is_empty() {
        lines.push("(empty)".to_owned());
    }
    for row in &table.rows {
        lines.push(row.cells.iter().map(cell_text).collect::<Vec<_>>().join("\t"));
    }
    lines.join("\n")
}

fn escape_controls(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ch.escape_debug().collect() } else { String::from(ch) })
        .collect()
}

fn cell_text(cell: &CellValue) -> String {
    match cell {
        CellValue::Null => "NULL".to_owned(),
        CellValue::Int(value) => value.to_string(),
        CellValue::Bool(value) => value.to_string(),
        CellValue::Text(value) => format!("{value:?}"),
        CellValue::Date(value) => value.to_string(),
        CellValue::Timestamp(value) => value.to_string(),
        CellValue::TimestampTz(value) => value.display_utc().to_string(),
        CellValue::Numeric(value) => value.to_string(),
        CellValue::Opaque(value) => escape_controls(value),
    }
}
