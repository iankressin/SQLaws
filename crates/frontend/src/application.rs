use std::io;

use serde::Deserialize;
use sqlws_ir::{OutputSchema, VerificationBound};
pub use sqlws_laws::{Call, TableRef, Value, calls};

pub use crate::axioms::{AxiomCall, LawCall};
use crate::directives::QueryDirectives;
use crate::error::{BoundSource, FrontendError};
use crate::lower::Parameters;
pub use crate::lower::{ParameterSpec, ResolvedParameter};
use crate::prepare::{DeclaredLaw, LawInputs, PreparedQuery, without_references};
pub use crate::schema::{AdapterColumn, AdapterTable};
use crate::schema::{RawSchema, SchemaSpec};

#[doc = "A schema in the `schema.toml` format, read from any serde source or built from adapter tables."]
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct SchemaInput(RawSchema);

impl SchemaInput {
    #[doc = "Uses the default session and bound. Omitted axiom schemas default to `public`.\n\n# Errors\nRejects invalid names and column types. `build` checks the catalog and the axioms."]
    pub fn from_tables(
        tables: impl IntoIterator<Item = AdapterTable>,
        axioms: Vec<AxiomCall>,
    ) -> Result<Self, FrontendError> {
        RawSchema::from_tables(tables, axioms).map(Self)
    }

    #[doc = "# Errors\nRejects invalid tables, bounds or axioms."]
    pub fn build(self) -> Result<SchemaSpec, FrontendError> {
        self.0.build()
    }
}

#[derive(Debug)]
pub struct ApplicationQuery<'a>(LawInputs<'a>);

impl<'a> ApplicationQuery<'a> {
    #[doc = "Lowers the query for the specified laws before checking field mappings. Leaves each parameter symbolic and infers its type from the query.\n\n# Errors\nRejects directives, unknown or empty laws and unsupported SQL."]
    pub fn parse(
        sql: &str,
        schema: &'a SchemaSpec,
        laws: &'a [Call],
    ) -> Result<Self, FrontendError> {
        Self::parse_with_params(sql, schema, laws, &[])
    }

    #[doc = "# Errors\nRejects what `parse` rejects, conflicting or absent parameters, and parameters without a type."]
    pub fn parse_with_params(
        sql: &str,
        schema: &'a SchemaSpec,
        laws: &'a [Call],
        params: &[ParameterSpec],
    ) -> Result<Self, FrontendError> {
        reject_directives(sql, schema)?;
        let parameters = Parameters::declare(params)?;
        let laws = laws.iter().map(|call| DeclaredLaw { call, span: None }).collect();
        LawInputs::lower(sql, schema, laws, parameters).map(Self)
    }

    #[doc = "Every parameter in the SQL, by position."]
    #[must_use]
    pub fn parameters(&self) -> &[ResolvedParameter] {
        self.0.parameters()
    }

    #[doc = "The selected fields, unless the verifier needs only operand evidence."]
    #[must_use]
    pub fn output_schema(&self) -> Option<&OutputSchema> {
        self.0.output_schema()
    }

    #[doc = "# Errors\nRejects reference queries and laws that do not bind to the query."]
    pub fn bind(self, bound: Option<VerificationBound>) -> Result<PreparedQuery, FrontendError> {
        self.bind_with_loader(bound, without_references)
    }

    #[doc = "Reads each reference query a law names through `load`.\n\n# Errors\nRejects invalid references and laws that do not bind to the query."]
    pub fn bind_with_loader(
        self,
        bound: Option<VerificationBound>,
        load: impl FnMut(&str) -> io::Result<String>,
    ) -> Result<PreparedQuery, FrontendError> {
        self.0.bind(bound, BoundSource::Application, load)
    }
}

#[doc = "# Errors\nRejects directives, invalid SQL, empty law lists, reference queries and binding errors."]
pub fn prepare(
    sql: &str,
    schema: &SchemaSpec,
    laws: &[Call],
    bound: Option<VerificationBound>,
) -> Result<PreparedQuery, FrontendError> {
    prepare_with_loader(sql, schema, laws, bound, without_references)
}

#[doc = "Reads each reference query a law names through `load`.\n\n# Errors\nRejects directives, invalid SQL, empty law lists, invalid references and binding errors."]
pub fn prepare_with_loader(
    sql: &str,
    schema: &SchemaSpec,
    laws: &[Call],
    bound: Option<VerificationBound>,
    load: impl FnMut(&str) -> io::Result<String>,
) -> Result<PreparedQuery, FrontendError> {
    ApplicationQuery::parse(sql, schema, laws)?.bind_with_loader(bound, load)
}

fn reject_directives(sql: &str, schema: &SchemaSpec) -> Result<(), FrontendError> {
    let QueryDirectives { bound_override, laws } = schema.parse_sql_directives(sql)?;
    let bound = bound_override.map(|(_, span)| span);
    let Some(first) = laws.iter().map(|law| law.span).chain(bound).min() else { return Ok(()) };
    let construct = "`@law` or `@bound` directive in a query whose laws are supplied separately";
    Err(FrontendError::UnsupportedConstruct { construct: construct.to_owned(), span: Some(first) })
}
