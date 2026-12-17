use serde::Deserialize;
use sqlws_ir::{OutputSchema, VerificationBound};
pub use sqlws_laws::{Call, Value};

pub use crate::axioms::{AxiomCall, LawCall};
use crate::directives::{QueryDirectives, parse_sql_directives};
use crate::error::FrontendError;
use crate::lower::{LoweredQuery, parse_and_lower_application_sql};
pub use crate::lower::{ParameterSpec, ResolvedParameter};
use crate::prepare::{DeclaredLaw, PreparedQuery, prepare_laws};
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
pub struct ApplicationQuery<'a> {
    schema: &'a SchemaSpec,
    query: LoweredQuery,
    parameters: Vec<ResolvedParameter>,
}

impl<'a> ApplicationQuery<'a> {
    #[doc = "Leaves every `$n` symbolic and infers its type from the query.\n\n# Errors\nRejects SQL directives, parse errors and unsupported SQL."]
    pub fn parse(sql: &str, schema: &'a SchemaSpec) -> Result<Self, FrontendError> {
        Self::parse_with_params(sql, schema, &[])
    }

    #[doc = "# Errors\nRejects what `parse` rejects, conflicting or absent parameters, and parameters without a type."]
    pub fn parse_with_params(
        sql: &str,
        schema: &'a SchemaSpec,
        params: &[ParameterSpec],
    ) -> Result<Self, FrontendError> {
        reject_directives(sql)?;
        let (query, parameters) =
            parse_and_lower_application_sql(sql, schema.catalog(), schema.session(), params)?;
        Ok(Self { schema, query, parameters })
    }

    #[doc = "Every `$n` in the SQL, by position."]
    #[must_use]
    pub fn parameters(&self) -> &[ResolvedParameter] {
        &self.parameters
    }

    #[must_use]
    pub const fn output_schema(&self) -> &OutputSchema {
        &self.query.output_schema
    }

    #[doc = "# Errors\nRejects empty lists and laws that do not bind to the query."]
    pub fn bind(
        self,
        laws: &[Call],
        bound: Option<VerificationBound>,
    ) -> Result<PreparedQuery, FrontendError> {
        let laws: Vec<_> = laws.iter().map(|call| DeclaredLaw { call, span: None }).collect();
        prepare_laws(self.query, self.schema, &laws, bound)
    }
}

#[doc = "# Errors\nRejects directives, invalid SQL, empty law lists and binding errors."]
pub fn prepare(
    sql: &str,
    schema: &SchemaSpec,
    laws: &[Call],
    bound: Option<VerificationBound>,
) -> Result<PreparedQuery, FrontendError> {
    ApplicationQuery::parse(sql, schema)?.bind(laws, bound)
}

fn reject_directives(sql: &str) -> Result<(), FrontendError> {
    let QueryDirectives { bound_override, laws } = parse_sql_directives(sql)?;
    let bound = bound_override.map(|(_, span)| span);
    let Some(first) = laws.iter().map(|law| law.span).chain(bound).min() else { return Ok(()) };
    let construct = "`@law` or `@bound` directive in a query whose laws are supplied separately";
    Err(FrontendError::UnsupportedConstruct { construct: construct.to_owned(), span: Some(first) })
}
