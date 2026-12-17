use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sqlws_rs::{
    Assumption, CellValue, ClaimLabel, ColumnName, Literal, ParameterInfo, ParameterSpec,
    ReportedResult, Row, Source, SqlType, TableInstance, TableName, VerificationBound,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ParameterInput {
    position: NonZeroUsize,
    name: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "parameter_type")]
    ty: Option<SqlType>,
    nullable: Option<bool>,
    #[serde(default, deserialize_with = "fixed_value")]
    fixed: Option<Literal>,
}

impl From<ParameterInput> for ParameterSpec {
    fn from(input: ParameterInput) -> Self {
        let ParameterInput { position, name, ty, nullable, fixed } = input;
        Self { position, name, ty, nullable, fixed }
    }
}

fn parameter_type<'de, D: Deserializer<'de>>(source: D) -> Result<Option<SqlType>, D::Error> {
    let ty = String::deserialize(source)?;
    Ok(Some(match ty.as_str() {
        "int" => SqlType::Int,
        "bool" => SqlType::Bool,
        "text" => SqlType::Text,
        "numeric" => SqlType::Numeric,
        "date" => SqlType::Date,
        "timestamp" => SqlType::Timestamp,
        "timestamptz" => SqlType::TimestampTz,
        _ => return Err(D::Error::custom(format!("unsupported parameter type `{ty}`"))),
    }))
}

fn fixed_value<'de, D: Deserializer<'de>>(source: D) -> Result<Option<Literal>, D::Error> {
    #[derive(Deserialize)]
    enum Value {
        Null,
        Int(String),
        Bool(bool),
        Text(String),
    }
    Ok(Some(match Value::deserialize(source)? {
        Value::Null => Literal::Null,
        Value::Int(n) => Literal::Int(n.parse().map_err(D::Error::custom)?),
        Value::Bool(b) => Literal::Bool(b),
        Value::Text(s) => Literal::Text(s),
    }))
}

#[derive(Serialize)]
struct Parameter<'a> {
    position: NonZeroUsize,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    shared_position: NonZeroUsize,
    #[serde(rename = "type")]
    ty: String,
    nullable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    fixed: Option<ExactCell<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parsed_from: Option<&'a str>,
}

impl<'a> From<&'a ParameterInfo> for Parameter<'a> {
    fn from(input: &'a ParameterInfo) -> Self {
        Self {
            position: input.position,
            name: input.name.as_deref(),
            shared_position: input.shared_position,
            ty: input.ty.to_string().to_ascii_lowercase(),
            nullable: input.nullable,
            fixed: input.fixed.as_ref().map(ExactCell),
            parsed_from: input.parsed_from.as_deref(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct Report<'a> {
    name: &'a str,
    schema_source: Source,
    bound: VerificationBound,
    parameters: Vec<Parameter<'a>>,
    results: Vec<LawResult<'a>>,
    assumptions: &'a [Assumption],
}

impl<'a> From<&'a sqlws_rs::Report> for Report<'a> {
    fn from(report: &'a sqlws_rs::Report) -> Self {
        Self {
            name: &report.name,
            schema_source: report.schema_source,
            bound: report.bound,
            parameters: report.parameters.iter().map(Parameter::from).collect(),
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
    parameters: BTreeMap<NonZeroUsize, ExactCell<'a>>,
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
            sqlws_rs::Outcome::Proven { bound, uses } => Outcome::Proven { bound: *bound, uses },
            sqlws_rs::Outcome::Violated { counterexample, witness } => {
                let inputs = counterexample
                    .inputs
                    .iter()
                    .map(|(name, table)| (name, Table::from(table)))
                    .collect();
                let output = Table::from(&counterexample.output);
                let parameters = counterexample
                    .parameters
                    .iter()
                    .map(|(&n, value)| (n, ExactCell(value)))
                    .collect();
                Outcome::Violated {
                    counterexample: Counterexample { inputs, parameters, output },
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
