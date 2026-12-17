mod wire;

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use sqlws_frontend::application::{AxiomCall, LawCall, SchemaInput};

use crate::application::Mapping;
use crate::axioms::Axiom;
use crate::{CheckError, ExitStatus, QuerySpec, Report, Statement, VerificationBound, Verifier};

const VERSION: u32 = 1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    schema: Schema,
    #[serde(default)]
    axioms: Vec<Assumption>,
    queries: Vec<Query>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Schema {
    Toml(SchemaFile),
    Adapter(SchemaInput),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SchemaFile {
    toml: String,
}

#[derive(Debug, Deserialize)]
struct Assumption {
    because: Option<String>,
    #[serde(flatten)]
    call: AxiomCall,
}

impl From<Assumption> for Axiom {
    fn from(input: Assumption) -> Self {
        let axiom = Self::from_call(input.call.0);
        if let Some(reason) = input.because { axiom.because(reason) } else { axiom }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    name: Option<String>,
    sql: String,
    bound: Option<VerificationBound>,
    laws: Vec<LawCall>,
    #[serde(default)]
    projection: Vec<Mapping>,
    #[serde(default)]
    parameters: Vec<wire::ParameterInput>,
}

impl From<Query> for QuerySpec {
    fn from(query: Query) -> Self {
        let statement = Statement {
            sql: query.sql,
            parameters: query.parameters.into_iter().map(Into::into).collect(),
        };
        let laws = query.laws.into_iter().map(|LawCall(call)| call).collect();
        let mut spec = Self::new(statement, laws, query.projection);
        if let Some(name) = query.name {
            spec = spec.named(name);
        }
        spec.bound = query.bound;
        spec
    }
}

#[derive(Debug, thiserror::Error)]
enum ProtocolError {
    #[error("invalid verification request: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("unsupported request version {0}, expected {VERSION}")]
    Version(u32),
    #[error(transparent)]
    Check(Box<CheckError>),
}

impl From<CheckError> for ProtocolError {
    fn from(error: CheckError) -> Self {
        Self::Check(Box::new(error))
    }
}

#[derive(Serialize)]
struct Reply<'a> {
    version: u32,
    #[serde(flatten)]
    body: Body<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Body<'a> {
    Reports(Vec<wire::Report<'a>>),
    Error { message: String },
}

fn verify(input: impl Read) -> Result<Vec<Report>, ProtocolError> {
    let request: Request = serde_json::from_reader(input)?;
    if request.version != VERSION {
        return Err(ProtocolError::Version(request.version));
    }
    let verifier = match request.schema {
        Schema::Toml(file) => Verifier::from_toml(&file.toml)?,
        Schema::Adapter(schema) => {
            Verifier::from_adapter_schema(schema.build().map_err(CheckError::from)?)
        }
    };
    let verifier = verifier.with_axioms(request.axioms.into_iter().map(Axiom::from))?;
    Ok(verifier.verify_all(request.queries.into_iter().map(QuerySpec::from))?)
}

pub(crate) fn run(input: impl Read, out: &mut dyn Write, err: &mut dyn Write) -> ExitStatus {
    let result = verify(input);
    let (status, body) = match &result {
        Ok(reports) => {
            (ExitStatus::Pass, Body::Reports(reports.iter().map(wire::Report::from).collect()))
        }
        Err(error) => (ExitStatus::Error, Body::Error { message: error.to_string() }),
    };
    let reply = Reply { version: VERSION, body };
    if let Err(error) = serde_json::to_writer(out, &reply) {
        let _ = writeln!(err, "cannot write verification reply: {error}");
        return ExitStatus::Error;
    }
    status
}
