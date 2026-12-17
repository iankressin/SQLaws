use std::num::NonZeroUsize;

use napi::bindgen_prelude::{Either, Either4, Either5};
use napi::{Error, Result};
use napi_derive::napi;
use sqlws_rs::axioms;
use sqlws_rs::{
    AdapterColumn, AdapterTable, Literal, OutputMapping, ParameterSpec, QuerySpec, SqlType,
    Statement, VerificationBound, Verifier,
};

use crate::laws::{
    ColumnCheck, CountAxiom, CountLaw, ForeignKey, NoOverlap, SumAxiom, SumLaw, TableAxiom, Unique,
    axiom, law,
};

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Request {
    pub schema: Either<FileSchema, AdapterSchema>,
    pub axioms: Vec<Assumption>,
    pub queries: Vec<Query>,
}

impl Request {
    pub(crate) fn verify(self) -> Result<Vec<sqlws_rs::Report>> {
        let base = match self.schema {
            Either::A(FileSchema { toml }) => Verifier::from_toml(&toml),
            Either::B(AdapterSchema { tables, axioms }) => Verifier::from_tables(
                tables.into_iter().map(AdapterTable::from),
                axioms.into_iter().map(axiom),
            ),
        }
        .map_err(|error| Error::from_reason(error.to_string()))?;
        let verifier = base
            .with_axioms(self.axioms.into_iter().map(axioms::Axiom::from))
            .map_err(|error| Error::from_reason(error.to_string()))?;
        let queries = self
            .queries
            .into_iter()
            .map(|query| query.bind(&verifier))
            .collect::<Result<Vec<_>>>()?;
        verifier.verify_all(queries).map_err(|error| Error::from_reason(error.to_string()))
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct FileSchema {
    pub toml: String,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct AdapterSchema {
    pub tables: Vec<Table>,
    pub axioms: Vec<Either4<TableAxiom, ForeignKey, CountAxiom, SumAxiom>>,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Column {
    pub name: String,
    #[napi(js_name = "type")]
    pub ty: String,
    pub nullable: bool,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Table {
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<Column>,
}

impl From<Table> for AdapterTable {
    fn from(table: Table) -> Self {
        let columns = table
            .columns
            .into_iter()
            .map(|column| AdapterColumn {
                name: column.name,
                ty: column.ty,
                nullable: column.nullable,
            })
            .collect();
        Self { name: table.name, schema: table.schema, columns }
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Assumption {
    pub axiom: Either4<TableAxiom, ForeignKey, CountAxiom, SumAxiom>,
    pub because: Option<String>,
}

impl From<Assumption> for axioms::Axiom {
    fn from(input: Assumption) -> Self {
        let axiom = axiom(input.axiom);
        match input.because {
            Some(reason) => axiom.because(reason),
            None => axiom,
        }
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Query {
    pub name: String,
    pub sql: String,
    pub bound: Option<u32>,
    pub laws: Vec<Either5<Unique, ColumnCheck, NoOverlap, CountLaw, SumLaw>>,
    pub projection: Option<Vec<Field>>,
    pub parameters: Option<Vec<Parameter>>,
}

impl Query {
    fn bind(self, verifier: &Verifier) -> Result<QuerySpec> {
        let parameters = self
            .parameters
            .into_iter()
            .flatten()
            .map(ParameterSpec::try_from)
            .collect::<Result<Vec<_>>>()?;
        let statement = Statement { sql: self.sql, parameters };
        let projection = self.projection.into_iter().flatten().map(|key| OutputMapping {
            field: key.field,
            column: key.column,
            position: None,
        });
        let laws: Vec<_> = self.laws.into_iter().map(law).collect();
        let case = verifier
            .query(statement, &laws)
            .map_err(|error| Error::from_reason(error.to_string()))?
            .with_projection(projection)
            .named(self.name);
        let Some(n) = self.bound else { return Ok(case) };
        let bound = VerificationBound::new(n as usize)
            .ok_or_else(|| Error::from_reason("The row bound must be positive"))?;
        Ok(case.bound(bound))
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Field {
    pub field: String,
    pub column: String,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Parameter {
    pub position: u32,
    pub name: Option<String>,
    #[napi(js_name = "type")]
    pub ty: Option<ParameterType>,
    pub nullable: Option<bool>,
    pub fixed: Option<Either4<NullValue, IntCell, TextCell, BoolCell>>,
}

impl TryFrom<Parameter> for ParameterSpec {
    type Error = Error;

    fn try_from(input: Parameter) -> Result<Self> {
        let position = NonZeroUsize::new(input.position as usize)
            .ok_or_else(|| Error::from_reason("SQL parameters start at position 1"))?;
        Ok(Self {
            position,
            name: input.name,
            ty: input.ty.map(SqlType::from),
            nullable: input.nullable,
            fixed: input.fixed.map(fixed_literal).transpose()?,
        })
    }
}

#[derive(Debug)]
#[napi(string_enum = "lowercase")]
pub enum ParameterType {
    Int,
    Bool,
    Text,
    Numeric,
    Date,
    Timestamp,
    Timestamptz,
}

impl From<ParameterType> for SqlType {
    fn from(value: ParameterType) -> Self {
        match value {
            ParameterType::Int => Self::Int,
            ParameterType::Bool => Self::Bool,
            ParameterType::Text => Self::Text,
            ParameterType::Numeric => Self::Numeric,
            ParameterType::Date => Self::Date,
            ParameterType::Timestamp => Self::Timestamp,
            ParameterType::Timestamptz => Self::TimestampTz,
        }
    }
}

#[derive(Debug)]
#[napi(string_enum)]
pub enum NullValue {
    Null,
}

#[derive(Debug)]
#[napi(object)]
pub struct IntCell {
    #[napi(js_name = "Int")]
    pub value: String,
}

#[derive(Debug)]
#[napi(object)]
pub struct BoolCell {
    #[napi(js_name = "Bool")]
    pub value: bool,
}

#[derive(Debug)]
#[napi(object)]
pub struct TextCell {
    #[napi(js_name = "Text")]
    pub value: String,
}

fn fixed_literal(input: Either4<NullValue, IntCell, TextCell, BoolCell>) -> Result<Literal> {
    match input {
        Either4::A(NullValue::Null) => Ok(Literal::Null),
        Either4::B(IntCell { value }) => value.parse().map(Literal::Int).map_err(|error| {
            Error::from_reason(format!("Invalid signed 64-bit integer parameter: {error}"))
        }),
        Either4::C(TextCell { value }) => Ok(Literal::Text(value)),
        Either4::D(BoolCell { value }) => Ok(Literal::Bool(value)),
    }
}
