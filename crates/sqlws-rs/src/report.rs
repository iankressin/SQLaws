use std::fmt;

use serde::{Deserialize, Serialize};
use sqlws_ir::{CellValue, ClaimLabel, Outcome, TableInstance, VerificationBound};

use crate::{Error, ParameterInfo, Result};

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReportedResult {
    pub label: ClaimLabel,
    pub outcome: Outcome,
    pub violation: Option<String>,
}

impl fmt::Display for ReportedResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = &self.label.text;
        let example = match &self.outcome {
            Outcome::Proven { bound, .. } => return write!(f, "PASS  {label} (bound {bound})"),
            Outcome::Violated { counterexample, .. } => counterexample,
        };
        write!(f, "FAIL  {label}")?;
        if let Some(reason) = &self.violation {
            write!(f, "\n  {reason}")?;
        }
        for (position, value) in &example.parameters {
            write!(f, "\n  ${position} = {}", format_cell(value))?;
        }
        for (name, table) in &example.inputs {
            write!(f, "\n  Input table {name}")?;
            write_rows(f, table)?;
        }
        write!(f, "\n  Query output")?;
        write_rows(f, &example.output)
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
            && self.results.iter().all(|item| matches!(item.outcome, Outcome::Proven { .. }))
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
