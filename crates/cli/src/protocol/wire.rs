use std::collections::BTreeMap;

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use sqlws_ir::{
    CellValue, ClaimLabel, ColumnName, ReportOutcome, ReportViolation, Row, TableInstance,
    TableName, VerificationBound, Witness,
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
    Violated(Violation<'a>),
}

impl<'a> From<&'a ReportedResult> for LawResult<'a> {
    fn from(result: &'a ReportedResult) -> Self {
        let outcome = match &result.outcome {
            ReportOutcome::Proven { bound, uses } => Outcome::Proven { bound: *bound, uses },
            ReportOutcome::Violated(evidence) => Outcome::Violated(Violation(evidence)),
        };
        Self { label: &result.label, outcome, violation: result.violation.as_deref() }
    }
}

type Inputs<'a> = BTreeMap<&'a TableName, Table<'a>>;

fn inputs(tables: &BTreeMap<TableName, TableInstance>) -> Inputs<'_> {
    tables.iter().map(|(name, table)| (name, Table::from(table))).collect()
}

#[derive(Serialize)]
struct Counterexample<'a> {
    inputs: Inputs<'a>,
    output: Table<'a>,
}

#[derive(Serialize)]
struct Operands<'a> {
    inputs: Inputs<'a>,
    operands: Table<'a>,
}

#[derive(Serialize)]
struct ExactWitness<'a> {
    probe: usize,
    row: ExactRow<'a>,
}

impl<'a> From<&'a Witness> for ExactWitness<'a> {
    fn from(witness: &'a Witness) -> Self {
        Self { probe: witness.probe, row: ExactRow::from(&witness.row) }
    }
}

struct Violation<'a>(&'a ReportViolation);

impl Serialize for Violation<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut fields = serializer.serialize_map(None)?;
        match self.0 {
            ReportViolation::Schema { schema } => fields.serialize_entry("schema", schema)?,
            ReportViolation::Operands { key, data, witness } => {
                if !ReportViolation::valid_operand_key(key) {
                    return Err(serde::ser::Error::custom("invalid operand evidence key"));
                }
                let data = Operands {
                    inputs: inputs(&data.inputs),
                    operands: Table::from(&data.operands),
                };
                fields.serialize_entry(key, &data)?;
                fields.serialize_entry("witness", &ExactWitness::from(witness))?;
            }
            ReportViolation::Rows { counterexample, witness } => {
                let rows = Counterexample {
                    inputs: inputs(&counterexample.inputs),
                    output: Table::from(&counterexample.output),
                };
                fields.serialize_entry("counterexample", &rows)?;
                fields.serialize_entry("witness", &ExactWitness::from(witness))?;
            }
        }
        fields.end()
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
