use std::collections::BTreeMap;

use serde::{Serialize, Serializer};
use sqlws_ir::{
    CellValue, ClaimLabel, ColumnName, Row, TableInstance, TableName, VerificationBound,
};

use crate::{Assumption, ReportedResult, Source};

#[derive(Serialize)]
pub(super) struct Report<'a> {
    name: &'a str,
    schema_source: Source,
    bound: VerificationBound,
    results: Vec<LawResult<'a>>,
    assumptions: &'a [Assumption],
}

impl<'a> From<&'a crate::Report> for Report<'a> {
    fn from(report: &'a crate::Report) -> Self {
        Self {
            name: &report.name,
            schema_source: report.schema_source,
            bound: report.bound,
            results: report.results.iter().map(LawResult::from).collect(),
            assumptions: &report.assumptions,
        }
    }
}

#[derive(Serialize)]
struct LawResult<'a> {
    label: &'a ClaimLabel,
    outcome: Outcome<'a>,
    violation: Option<&'a str>,
}

#[derive(Serialize)]
enum Outcome<'a> {
    Proven { bound: VerificationBound, uses: &'a [ClaimLabel] },
    Violated { counterexample: Counterexample<'a>, witness: Witness<'a> },
}

#[derive(Serialize)]
struct Counterexample<'a> {
    inputs: BTreeMap<&'a TableName, Table<'a>>,
    output: Table<'a>,
}

#[derive(Serialize)]
struct Witness<'a> {
    probe: usize,
    row: ExactRow<'a>,
}

impl<'a> From<&'a ReportedResult> for LawResult<'a> {
    fn from(result: &'a ReportedResult) -> Self {
        let outcome = match &result.outcome {
            crate::Outcome::Proven { bound, uses } => Outcome::Proven { bound: *bound, uses },
            crate::Outcome::Violated { counterexample, witness } => {
                let inputs = counterexample
                    .inputs
                    .iter()
                    .map(|(name, table)| (name, Table::from(table)))
                    .collect();
                let output = Table::from(&counterexample.output);
                Outcome::Violated {
                    counterexample: Counterexample { inputs, output },
                    witness: Witness { probe: witness.probe, row: ExactRow::from(&witness.row) },
                }
            }
        };
        Self { label: &result.label, outcome, violation: result.violation.as_deref() }
    }
}

#[derive(Serialize)]
struct Table<'a> {
    columns: &'a [ColumnName],
    rows: Vec<ExactRow<'a>>,
}

impl<'a> From<&'a TableInstance> for Table<'a> {
    fn from(table: &'a TableInstance) -> Self {
        Self { columns: &table.columns, rows: table.rows.iter().map(ExactRow::from).collect() }
    }
}

#[derive(Serialize)]
struct ExactRow<'a> {
    cells: Vec<ExactCell<'a>>,
}

impl<'a> From<&'a Row> for ExactRow<'a> {
    fn from(row: &'a Row) -> Self {
        Self { cells: row.cells.iter().map(ExactCell).collect() }
    }
}

struct ExactCell<'a>(&'a CellValue);

impl Serialize for ExactCell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let CellValue::Int(value) = self.0 {
            return serializer.serialize_newtype_variant("CellValue", 1, "Int", &value.to_string());
        }
        self.0.serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_cells_survive_javascript_json_without_rounding() {
        let cell = CellValue::Int(i128::MAX);
        let json = serde_json::to_string(&ExactCell(&cell)).unwrap();
        assert_eq!(json, format!(r#"{{"Int":"{}"}}"#, i128::MAX));
    }
}
