use crate::input::{BoolCell, IntCell, NullValue, TextCell};
use napi::bindgen_prelude::{Either, Either9};
use napi::{Error, Result};
use napi_derive::napi;
use sqlws_rs::{
    CellValue, ParameterInfo, ReportOutcome, ReportViolation, ReportedResult, Row, Source, SqlType,
    TableInstance,
};

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Report {
    pub name: String,
    pub bound: u32,
    pub parameters: Vec<ReportedParameter>,
    pub results: Vec<Either<Proven, Violated>>,
    pub assumptions: Vec<ReportedAssumption>,
}

fn count(value: usize) -> Result<u32> {
    u32::try_from(value).map_err(|_| Error::from_reason("Report index or bound exceeds 32 bits"))
}

impl TryFrom<sqlws_rs::Report> for Report {
    type Error = Error;

    fn try_from(report: sqlws_rs::Report) -> Result<Self> {
        Ok(Self {
            name: report.name,
            bound: count(report.bound.get())?,
            parameters: report
                .parameters
                .into_iter()
                .map(ReportedParameter::try_from)
                .collect::<Result<_>>()?,
            results: report.results.into_iter().map(law_result).collect::<Result<_>>()?,
            assumptions: report.assumptions.into_iter().map(ReportedAssumption::from).collect(),
        })
    }
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct ReportedAssumption {
    pub axiom: String,
    pub source: String,
    pub because: Option<String>,
}

impl From<sqlws_rs::Assumption> for ReportedAssumption {
    fn from(input: sqlws_rs::Assumption) -> Self {
        let source = match input.source {
            Source::Schema => "schema",
            Source::Adapter => "adapter",
            Source::Application => "application",
        };
        Self { axiom: input.label.text, source: source.to_owned(), because: input.because }
    }
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct ReportedParameter {
    pub position: u32,
    pub name: Option<String>,
    pub shared_position: u32,
    #[napi(js_name = "type")]
    pub ty: ReportedType,
    pub nullable: bool,
    pub fixed: Option<Cell>,
    pub parsed_from: Option<String>,
}

impl TryFrom<ParameterInfo> for ReportedParameter {
    type Error = Error;

    fn try_from(input: ParameterInfo) -> Result<Self> {
        Ok(Self {
            position: count(input.position.get())?,
            name: input.name,
            shared_position: count(input.shared_position.get())?,
            ty: input.ty.into(),
            nullable: input.nullable,
            fixed: input.fixed.map(Cell::from),
            parsed_from: input.parsed_from,
        })
    }
}

#[derive(Debug)]
#[napi(string_enum = "lowercase")]
pub enum ReportedType {
    Int,
    Bool,
    Text,
    Numeric,
    Date,
    Timestamp,
    Timestamptz,
    Opaque,
}

impl From<SqlType> for ReportedType {
    fn from(ty: SqlType) -> Self {
        match ty {
            SqlType::Int => Self::Int,
            SqlType::Bool => Self::Bool,
            SqlType::Text => Self::Text,
            SqlType::Numeric => Self::Numeric,
            SqlType::Date => Self::Date,
            SqlType::Timestamp => Self::Timestamp,
            SqlType::TimestampTz => Self::Timestamptz,
            SqlType::Opaque => Self::Opaque,
        }
    }
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Proven {
    pub proven: String,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Violated {
    pub law: String,
    pub explanation: Option<String>,
    pub witness: Witness,
    pub counterexample: Counterexample,
}

fn law_result(result: ReportedResult) -> Result<Either<Proven, Violated>> {
    let law = result.label.text;
    match result.outcome {
        ReportOutcome::Proven { .. } => Ok(Either::A(Proven { proven: law })),
        ReportOutcome::Violated(ReportViolation::Rows { witness, counterexample }) => {
            Ok(Either::B(Violated {
                law,
                explanation: result.violation,
                witness: Witness { probe: count(witness.probe)?, row: cells(witness.row) },
                counterexample: Counterexample::try_from(counterexample)?,
            }))
        }
        ReportOutcome::Violated(
            ReportViolation::Schema { .. } | ReportViolation::Operands { .. },
        ) => Err(Error::from_reason(format!("The Node binding requires row evidence for {law}"))),
        ReportOutcome::Inconclusive { reason } => {
            Err(Error::from_reason(format!("{law} is inconclusive: {reason}")))
        }
    }
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Witness {
    pub probe: u32,
    pub row: Vec<Cell>,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Counterexample {
    pub parameters: Vec<Assignment>,
    pub inputs: Vec<InputRows>,
    pub output: TableRows,
}

impl TryFrom<sqlws_rs::Counterexample> for Counterexample {
    type Error = Error;

    fn try_from(example: sqlws_rs::Counterexample) -> Result<Self> {
        let parameters = example
            .parameters
            .into_iter()
            .map(|(position, value)| {
                Ok(Assignment { position: count(position.get())?, cell: Cell::from(value) })
            })
            .collect::<Result<_>>()?;
        let inputs = example
            .inputs
            .into_iter()
            .map(|(name, table)| InputRows {
                name: name.to_string(),
                table: TableRows::from(table),
            })
            .collect();
        Ok(Self { parameters, inputs, output: example.output.into() })
    }
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct TableRows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

impl From<TableInstance> for TableRows {
    fn from(table: TableInstance) -> Self {
        Self {
            columns: table.columns.into_iter().map(|column| column.to_string()).collect(),
            rows: table.rows.into_iter().map(cells).collect(),
        }
    }
}

fn cells(row: Row) -> Vec<Cell> {
    row.cells.into_iter().map(Cell::from).collect()
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Assignment {
    pub position: u32,
    pub cell: Cell,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct InputRows {
    pub name: String,
    pub table: TableRows,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct DateCell {
    #[napi(js_name = "Date")]
    pub value: String,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct TimestampCell {
    #[napi(js_name = "Timestamp")]
    pub value: String,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct TimestampTzCell {
    #[napi(js_name = "TimestampTz")]
    pub value: String,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct NumericCell {
    #[napi(js_name = "Numeric")]
    pub value: String,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct OpaqueCell {
    #[napi(js_name = "Opaque")]
    pub value: String,
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Cell {
    pub value: Either9<
        NullValue,
        IntCell,
        TextCell,
        BoolCell,
        DateCell,
        TimestampCell,
        TimestampTzCell,
        NumericCell,
        OpaqueCell,
    >,
}

impl From<CellValue> for Cell {
    fn from(cell: CellValue) -> Self {
        let value = match cell {
            CellValue::Null => Either9::A(NullValue::Null),
            CellValue::Int(n) => Either9::B(IntCell { value: n.to_string() }),
            CellValue::Text(value) => Either9::C(TextCell { value }),
            CellValue::Bool(value) => Either9::D(BoolCell { value }),
            CellValue::Date(d) => Either9::E(DateCell { value: d.to_string() }),
            CellValue::Timestamp(t) => Either9::F(TimestampCell { value: t.to_string() }),
            CellValue::TimestampTz(t) => {
                Either9::G(TimestampTzCell { value: t.display_utc().to_string() })
            }
            CellValue::Numeric(n) => Either9::H(NumericCell { value: n.to_string() }),
            CellValue::Opaque(value) => Either9::I(OpaqueCell { value }),
        };
        Self { value }
    }
}
