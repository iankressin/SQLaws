use std::fmt;

use serde::{Deserialize, Serialize};
use sqlws_frontend::{Evidence, evidence_for};
use sqlws_ir::{
    CellValue, ClaimLabel, ReportOutcome, ReportViolation, TableInstance, VerificationBound,
};

use crate::{Error, ParameterInfo, Result};

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReportedResult {
    pub label: ClaimLabel,
    pub outcome: ReportOutcome,
    pub violation: Option<String>,
}

impl fmt::Display for ReportedResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = &self.label.text;
        let declared = evidence_for(&self.label).ok();
        let evidence = match &self.outcome {
            ReportOutcome::Proven { .. } if declared == Some(Evidence::Schema) => {
                return write!(f, "PASS  {label} (output schema)");
            }
            ReportOutcome::Proven { bound, .. } => {
                return write!(f, "PASS  {label} (bound {bound})");
            }
            ReportOutcome::Violated(evidence) => evidence,
        };
        write!(f, "FAIL  {label}")?;
        let tables = match evidence {
            ReportViolation::Schema { .. } => {
                write!(f, " (output schema)")?;
                None
            }
            ReportViolation::Rows { counterexample: example, .. } => {
                Some((&example.inputs, &example.parameters, "Query output", &example.output))
            }
            ReportViolation::Operands { key, data, .. } => {
                let title = operands_title(declared, key);
                Some((&data.inputs, &data.parameters, title, &data.operands))
            }
        };
        if let Some(reason) = &self.violation {
            write!(f, "\n  {reason}")?;
        }
        let Some((inputs, parameters, title, rows)) = tables else { return Ok(()) };
        for (position, value) in parameters {
            write!(f, "\n  ${position} = {}", format_cell(value))?;
        }
        for (name, table) in inputs {
            write!(f, "\n  Input table {name}")?;
            write_rows(f, table)?;
        }
        write!(f, "\n  {title}")?;
        write_rows(f, rows)
    }
}

fn operands_title(declared: Option<Evidence>, key: &str) -> &str {
    match declared {
        Some(Evidence::Operands { title, .. }) => title,
        Some(Evidence::Rows | Evidence::Schema) | None => key,
    }
}

fn write_rows(f: &mut fmt::Formatter<'_>, table: &TableInstance) -> fmt::Result {
    let count = table.rows.len();
    let unit = if count == 1 { "row" } else { "rows" };
    write!(f, " ({count} {unit})")?;
    for row in &table.rows {
        write!(f, "\n    ")?;
        for (index, (column, value)) in table.columns.iter().zip(&row.cells).enumerate() {
            if index > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{column} = {}", format_cell(value))?;
        }
    }
    Ok(())
}

/// What a check found out about the query itself. A note changes no verdict.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub kind: NoteKind,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    NeverReturnsRows,
    AtMostOneRow,
}

impl Note {
    pub(crate) fn never_returns_rows(bound: VerificationBound, max_rows: Option<u64>) -> Self {
        let unit = if bound.get() == 1 { "row" } else { "rows" };
        let advice = match max_rows {
            Some(0) => "Check the joins, filters and limits.",
            _ => "Check the joins and filters, or raise the bound.",
        };
        let text =
            format!("no input up to {bound} {unit}/table makes this query return a row. {advice}");
        Self { kind: NoteKind::NeverReturnsRows, text }
    }

    pub(crate) fn at_most_one_row(law: &ClaimLabel) -> Self {
        let text = format!("this query returns at most one row, so {} cannot fail.", law.text);
        Self { kind: NoteKind::AtMostOneRow, text }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Schema,
    Adapter,
    Application,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Assumption {
    pub label: ClaimLabel,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub because: Option<String>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct Report {
    pub name: String,
    pub schema_source: Source,
    pub bound: VerificationBound,
    pub parameters: Vec<ParameterInfo>,
    pub results: Vec<ReportedResult>,
    pub assumptions: Vec<Assumption>,
}

impl Report {
    #[must_use]
    pub fn passed(&self) -> bool {
        !self.results.is_empty()
            && self.results.iter().all(|item| matches!(item.outcome, ReportOutcome::Proven { .. }))
    }

    #[doc = "# Errors\nReturns the full report if any law was violated."]
    pub fn assert(self) -> Result<()> {
        if self.passed() { Ok(()) } else { Err(Error::Violated(Box::new(self))) }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{} (bound {}, schema {:?})", self.name, self.bound, self.schema_source)?;
        for input in &self.parameters {
            writeln!(f, "{input}")?;
        }
        for result in &self.results {
            writeln!(f, "{result}")?;
        }
        for assumption in &self.assumptions {
            write!(f, "assuming {} ({:?})", assumption.label.text, assumption.source)?;
            if let Some(reason) = &assumption.because {
                write!(f, " ({reason})")?;
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

#[must_use]
pub fn format_cell(value: &CellValue) -> String {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroUsize;

    use sqlws_ir::{
        CellValue, ClaimLabel, ColumnName, Counterexample, LawName, OperandEvidence, OutputSchema,
        ParameterValues, ReportOutcome, ReportViolation, Row, TableInstance, TableName,
        VerificationBound,
    };

    use super::ReportedResult;
    use crate::tests::witness;

    fn table(column: &str, value: CellValue) -> TableInstance {
        TableInstance {
            columns: vec![ColumnName::new(column)],
            rows: vec![Row { cells: vec![value] }],
        }
    }

    fn inputs() -> BTreeMap<TableName, TableInstance> {
        BTreeMap::from([(TableName::public("t"), table("a", CellValue::Null))])
    }

    fn parameters() -> ParameterValues {
        ParameterValues::from([(NonZeroUsize::MIN, CellValue::Int(7))])
    }

    fn rows() -> ReportViolation {
        let output = table("b", CellValue::Int(0));
        let counterexample = Counterexample { inputs: inputs(), parameters: parameters(), output };
        ReportViolation::Rows { counterexample, witness: witness(0, Vec::new()) }
    }

    fn operands() -> ReportViolation {
        let operands = table("b", CellValue::Int(0));
        let data = OperandEvidence { inputs: inputs(), parameters: parameters(), operands };
        ReportViolation::Operands {
            key: String::from("calculation"),
            data,
            witness: witness(0, vec![CellValue::Int(0)]),
        }
    }

    fn printed(law: &str, outcome: ReportOutcome) -> String {
        let label = ClaimLabel {
            law: LawName::new(law),
            text: format!("{law}()"),
            part_of: None,
            on: None,
        };
        let violation = match &outcome {
            ReportOutcome::Proven { .. } => None,
            ReportOutcome::Violated(_) => Some(String::from("the reason")),
        };
        ReportedResult { label, outcome, violation }.to_string()
    }

    #[test]
    fn proofs_print_the_bound_unless_the_law_reads_only_the_output_schema() {
        for (law, expected) in
            [("unique", "PASS  unique() (bound 1)"), ("returns", "PASS  returns() (output schema)")]
        {
            let proven = ReportOutcome::Proven { bound: VerificationBound::MIN, uses: Vec::new() };
            assert_eq!(printed(law, proven), expected);
        }
    }

    #[test]
    fn each_evidence_form_prints_its_reason_inputs_and_rows() {
        let schema = ReportViolation::Schema { schema: OutputSchema::default() };
        let example = "\n  the reason\n  $1 = 7\n  Input table public.t (1 row)\n    a = <NULL>";
        let cases = [
            ("returns", schema, String::from(" (output schema)\n  the reason")),
            ("unique", rows(), format!("{example}\n  Query output (1 row)\n    b = 0")),
            (
                "safe_division",
                operands(),
                format!("{example}\n  Division operands (1 row)\n    b = 0"),
            ),
            ("unregistered", operands(), format!("{example}\n  calculation (1 row)\n    b = 0")),
        ];
        for (law, evidence, expected) in cases {
            let text = printed(law, ReportOutcome::Violated(evidence));
            assert_eq!(text, format!("FAIL  {law}(){expected}"));
        }
    }
}
