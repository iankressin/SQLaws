use ls_types::{Diagnostic, DiagnosticSeverity, InlayHint, Range};
use sqlws_frontend::TextSpan;
use sqlws_ir::{CellValue, Counterexample, Outcome, TableInstance, VerificationBound};

use crate::position;
use crate::report::LawResult;
use crate::session::Document;

fn located(doc: &Document) -> impl Iterator<Item = (TextSpan, &LawResult)> {
    let sites = doc.analysis.check_input.iter().flat_map(|input| &input.sites);
    let results = doc.report.iter().flat_map(|report| &report.results);
    sites.zip(results).map(|(site, result)| (site.span, result))
}

pub(crate) fn violations(doc: &Document) -> Vec<Diagnostic> {
    located(doc)
        .filter_map(|(span, result)| {
            let message = result.violation.as_deref()?;
            Some(Diagnostic {
                range: position::range(&doc.text, span)?,
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("sqlws".to_owned()),
                message: escape_controls(message),
                ..Diagnostic::default()
            })
        })
        .collect()
}

fn proof(bound: VerificationBound) -> String {
    let rows = if bound.get() == 1 { "row" } else { "rows" };
    format!("Proven up to {bound} {rows}/table")
}

pub(crate) fn has_hints(doc: &Document) -> bool {
    located(doc).any(|(_, result)| matches!(result.outcome, Outcome::Proven { .. }))
}

pub(crate) fn hints(doc: &Document, within: Range) -> Vec<InlayHint> {
    located(doc)
        .filter_map(|(span, result)| {
            let Outcome::Proven { bound, .. } = result.outcome else { return None };
            let position = position::range(&doc.text, span)?.end;
            if !(within.start..within.end).contains(&position) {
                return None;
            }
            Some(InlayHint {
                position,
                label: proof(bound).into(),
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
    let (_, result) = located(doc).find(|(span, _)| span.offset == offset)?;
    match &result.outcome {
        Outcome::Proven { bound, .. } => Some(proof(*bound)),
        Outcome::Violated { counterexample, .. } => {
            let violation = escape_controls(result.violation.as_deref()?);
            Some(format!("Violated\n{violation}\n\n{}", counterexample_text(counterexample)))
        }
    }
}

fn counterexample_text(example: &Counterexample) -> String {
    let mut sections = Vec::new();
    for (name, input) in &example.inputs {
        sections.push(table_text(&escape_controls(&name.to_string()), input));
    }
    sections.push(table_text("Query output", &example.output));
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
    let mut escaped = String::new();
    for ch in text.chars() {
        if ch.is_control() {
            escaped.extend(ch.escape_debug());
        } else {
            escaped.push(ch);
        }
    }
    escaped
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::counterexample_text;

    #[test]
    fn counterexample_hover() {
        let row = json!({"cells": [
            "Null", {"Text": "NULL"}, {"Numeric": "12345678901234567890.123456789"},
            {"Timestamp": "2026-11-01 10:11:12.5"}, {"TimestampTz": "2026-11-01 10:11:12.5+00"}
        ]});
        let example = serde_json::from_value(json!({
            "inputs": {
                "public.payments": {"columns": ["id"], "rows": []},
                "public.orders": {"columns": ["note\tx"], "rows": [
                    {"cells": [{"Text": "a\nb\t\"quoted\""}]}
                ]}
            },
            "output": {
                "columns": ["a", "b", "c", "d", "e"], "rows": [row, row]
            }
        }))
        .unwrap();
        let text = counterexample_text(&example);
        let line = "NULL\t\"NULL\"\t12345678901234567890.123456789\t2026-11-01 10:11:12.5\t2026-11-01 10:11:12.5+00";
        assert_eq!(text.lines().filter(|&s| s == line).count(), 2);
        assert_eq!(
            text,
            format!(
                "public.orders\nnote\\tx\n\"a\\nb\\t\\\"quoted\\\"\"\n\npublic.payments\nid\n(empty)\n\nQuery output\na\tb\tc\td\te\n{line}\n{line}"
            )
        );
    }
}
