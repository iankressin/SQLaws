#[cfg(any(feature = "sqlx", feature = "diesel", feature = "sea-orm"))]
pub mod adapters;
pub mod axioms;
mod keys;
pub mod laws;
mod parameters;

use std::collections::BTreeSet;
use std::fmt;
use std::marker::PhantomData;

use serde::Serialize;
use sqlws_frontend::application::{ApplicationQuery, Call, ParameterSpec};
use sqlws_frontend::{FrontendError, SchemaSpec, parse_schema_toml};
use sqlws_ir::{ClaimLabel, OutputSchema, ReportOutcome, VerificationBound};

use crate::render::ReportedResult;
use crate::runner::{SolveError, solve};

use axioms::Axiom;
pub(crate) use keys::Mapping;
pub use keys::{Field, InputColumn, Projection, RowType, SqlNames, SqlRow, Table, sql};
pub use laws::Law;
pub use parameters::{Override, Param, ParameterInfo, ParameterKey, WithParams, with_params};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error(transparent)]
    Frontend(#[from] FrontendError),
    #[error(transparent)]
    Solve(#[from] SolveError),
    #[error("expected at least one query")]
    EmptyBatch,
    #[error("supply at least one law to check the query")]
    EmptyLaws,
    #[error("query `{name}`: {source}")]
    Query { name: String, source: Box<Self> },
    #[error("cannot render query: {0}")]
    Render(String),
    #[error("no verified mapping for parameter `{0}`, use a positional list")]
    UnknownName(String),
    #[error("parameter `{0}` has more than one override")]
    DuplicateName(String),
    #[error("conflicting overrides for parameter ${0}")]
    ConflictingOverride(std::num::NonZeroUsize),
    #[error("cannot check a projection when the selected laws examine only operands")]
    NoOutput,
    #[error(
        "result field `{field}` expects SQL column `{column}`, available columns: {available:?}"
    )]
    Projection { field: String, column: String, available: Vec<String> },
    #[error("the declared {expected} output fields do not match the {actual} SQL columns")]
    Width { expected: usize, actual: usize },
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Check(Box<CheckError>),
    #[error("{0}")]
    Violated(Box<Report>),
}

impl From<CheckError> for Error {
    fn from(error: CheckError) -> Self {
        Self::Check(Box::new(error))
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
            let mut rendered = Vec::new();
            crate::render::write_result(result, &mut rendered).map_err(|_| fmt::Error)?;
            f.write_str(std::str::from_utf8(&rendered).map_err(|_| fmt::Error)?)?;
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

#[derive(Debug)]
pub struct RawSql;

#[derive(Debug)]
pub struct Schema<'a, I = SqlNames> {
    toml: &'a str,
    inputs: PhantomData<fn(I)>,
}

impl<I> Copy for Schema<'_, I> {}

impl<I> Clone for Schema<'_, I> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a> Schema<'a> {
    #[must_use]
    pub const fn toml(toml: &'a str) -> Self {
        Self::generated(toml)
    }
}

impl<'a> From<&'a str> for Schema<'a> {
    fn from(toml: &'a str) -> Self {
        Self::toml(toml)
    }
}

impl<'a, I> Schema<'a, I> {
    #[doc(hidden)]
    #[must_use]
    pub const fn generated(toml: &'a str) -> Self {
        Self { toml, inputs: PhantomData }
    }
}

#[derive(Debug)]
pub struct Statement {
    pub sql: String,
    pub parameters: Vec<ParameterSpec>,
}

pub trait Query {
    type Adapter;
    type Row;

    #[doc = "# Errors\nReturns an error if the adapter cannot render the statement."]
    fn render(self) -> Result<Statement, CheckError>;
}

impl Query for Statement {
    type Adapter = RawSql;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(self)
    }
}

impl Query for String {
    type Adapter = RawSql;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self))
    }
}

impl Query for &str {
    type Adapter = RawSql;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        self.to_owned().render()
    }
}

pub trait UnmappedQuery<A> {
    const POSITIONAL: bool;

    #[doc = "# Errors\nReturns an error if the adapter cannot render the statement."]
    fn render_unmapped(self) -> Result<Statement, CheckError>;
}

#[derive(Debug)]
pub struct QuerySpec<I = SqlNames> {
    pub(crate) name: String,
    pub(crate) statement: Statement,
    pub(crate) laws: Vec<Call>,
    pub(crate) projection: Vec<Mapping>,
    pub(crate) bound: Option<VerificationBound>,
    inputs: PhantomData<fn(I)>,
}

impl<I> QuerySpec<I> {
    pub(crate) fn new(statement: Statement, laws: Vec<Call>, projection: Vec<Mapping>) -> Self {
        Self { name: "query".into(), statement, laws, projection, bound: None, inputs: PhantomData }
    }

    fn from_laws<R>(statement: Statement, laws: &[Law<I, R>]) -> Self {
        let calls = laws.iter().map(|law| law.call.clone()).collect();
        let projection = laws.iter().flat_map(|law| law.projection.iter().cloned()).collect();
        Self::new(statement, calls, projection)
    }

    #[must_use]
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    #[must_use]
    pub const fn bound(mut self, bound: VerificationBound) -> Self {
        self.bound = Some(bound);
        self
    }
}

#[derive(Debug)]
pub struct Verifier<A = RawSql, I = SqlNames> {
    schema: SchemaSpec,
    schema_source: Source,
    assumptions: Vec<Assumption>,
    types: PhantomData<fn(A, I)>,
}

impl Verifier {
    #[doc = "# Errors\nReturns a diagnostic for invalid schema contents or assumptions."]
    pub fn from_schema<I>(schema: Schema<'_, I>) -> Result<Verifier<RawSql, I>, CheckError> {
        Verifier::from_toml_for_adapter(schema.toml)
    }

    #[doc = "# Errors\nReturns a schema diagnostic for invalid TOML or assumptions."]
    pub fn from_toml(toml: &str) -> Result<Self, CheckError> {
        Self::from_toml_for_adapter(toml)
    }
}

impl<A, I> Verifier<A, I> {
    #[must_use]
    pub fn from_adapter_schema(schema: SchemaSpec) -> Self {
        Self::new(schema, Source::Adapter)
    }

    #[doc = "Attaches a schema to the adapter and input key types selected by the caller.\n\n# Errors\nRejects an invalid schema or input assumption."]
    pub fn from_toml_for_adapter(toml: &str) -> Result<Self, CheckError> {
        Ok(Self::new(parse_schema_toml(toml)?, Source::Schema))
    }

    pub(crate) fn new(schema: SchemaSpec, source: Source) -> Self {
        let assumptions = schema
            .axioms()
            .iter()
            .map(|claim| Assumption { label: claim.label.clone(), source, because: None })
            .collect();
        Self { schema, schema_source: source, assumptions, types: PhantomData }
    }

    #[doc = "# Errors\nReturns a binding error if an assumption cannot be applied to the inputs."]
    pub fn with_axioms(
        &self,
        axioms: impl IntoIterator<Item = Axiom<I>>,
    ) -> Result<Self, CheckError> {
        let mut schema = self.schema.clone();
        let mut assumptions = self.assumptions.clone();
        for axiom in axioms {
            let added = schema.extend_axioms(&[axiom.call])?;
            assumptions.extend(added.iter().map(|claim| Assumption {
                label: claim.label.clone(),
                source: Source::Application,
                because: axiom.reason.clone(),
            }));
        }
        Ok(Self { schema, schema_source: self.schema_source, assumptions, types: PhantomData })
    }

    #[doc = "# Errors\nReturns a rendering error if the adapter cannot extract the SQL."]
    pub fn query<Q: Query<Adapter = A>>(
        &self,
        query: Q,
        laws: &[Law<I, Q::Row>],
    ) -> Result<QuerySpec<I>, CheckError> {
        Ok(QuerySpec::from_laws(query.render()?, laws))
    }

    #[doc = "# Errors\nReturns a rendering, binding or solver error. A violation is a completed report."]
    pub fn verify<Q: Query<Adapter = A>>(
        &self,
        query: Q,
        laws: &[Law<I, Q::Row>],
    ) -> Result<Report, CheckError> {
        self.run(self.query(query, laws)?)
    }

    #[doc = "# Errors\nReturns the failing case name and diagnostic or rejects an empty batch."]
    pub fn verify_all(
        &self,
        queries: impl IntoIterator<Item = QuerySpec<I>>,
    ) -> Result<Vec<Report>, CheckError> {
        let mut reports = Vec::new();
        for query in queries {
            let name = query.name.clone();
            let report = self
                .run(query)
                .map_err(|source| CheckError::Query { name, source: Box::new(source) })?;
            reports.push(report);
        }
        if reports.is_empty() {
            return Err(CheckError::EmptyBatch);
        }
        Ok(reports)
    }

    #[doc = "# Errors\nReturns a diagnostic or a report with the counterexample."]
    pub fn assert<Q: Query<Adapter = A>>(&self, query: Q, laws: &[Law<I, Q::Row>]) -> Result<()> {
        self.verify(query, laws)?.assert()
    }

    #[doc = "# Errors\nReturns a rendering or parameter error while preparing the SQL case."]
    pub fn query_sql(
        &self,
        sql: impl Query<Adapter = RawSql, Row = SqlRow>,
        laws: &[Law<I, SqlRow>],
    ) -> Result<QuerySpec<I>, CheckError> {
        Ok(QuerySpec::from_laws(sql.render()?, laws))
    }

    #[doc = "# Errors\nReturns a rendering, binding or solver error."]
    pub fn verify_sql(
        &self,
        sql: impl Query<Adapter = RawSql, Row = SqlRow>,
        laws: &[Law<I, SqlRow>],
    ) -> Result<Report, CheckError> {
        self.run(self.query_sql(sql, laws)?)
    }

    #[doc = "# Errors\nReturns a diagnostic or a report with the counterexample."]
    pub fn assert_sql(
        &self,
        sql: impl Query<Adapter = RawSql, Row = SqlRow>,
        laws: &[Law<I, SqlRow>],
    ) -> Result<()> {
        self.verify_sql(sql, laws)?.assert()
    }

    #[doc = "# Errors\nReturns a diagnostic for rendering errors or fields outside the projection."]
    pub fn query_as<P: Projection, Q: UnmappedQuery<A>>(
        &self,
        query: Q,
        row: &P,
        laws: &[Law<I, P::Row>],
    ) -> Result<QuerySpec<I>, CheckError> {
        let mut case = QuerySpec::from_laws(query.render_unmapped()?, laws);
        let mut projection: Vec<_> = row.fields().into_iter().map(Field::mapping).collect();
        for key in &case.projection {
            if !projection.contains(key) {
                let columns = projection.iter().map(|key| key.column.clone()).collect();
                return Err(key.mismatch(columns));
            }
        }
        if Q::POSITIONAL {
            for (index, key) in projection.iter_mut().enumerate() {
                key.position = Some(index);
            }
        }
        case.projection = projection;
        Ok(case)
    }

    #[doc = "# Errors\nReturns a rendering, projection, binding or solver error."]
    pub fn verify_as<P: Projection, Q: UnmappedQuery<A>>(
        &self,
        query: Q,
        row: &P,
        laws: &[Law<I, P::Row>],
    ) -> Result<Report, CheckError> {
        self.run(self.query_as(query, row, laws)?)
    }

    #[doc = "# Errors\nReturns an error for a mismatched projection, failed check or violation."]
    pub fn assert_as<P: Projection, Q: UnmappedQuery<A>>(
        &self,
        query: Q,
        row: &P,
        laws: &[Law<I, P::Row>],
    ) -> Result<()> {
        self.verify_as(query, row, laws)?.assert()
    }

    fn run(&self, case: QuerySpec<I>) -> Result<Report, CheckError> {
        if case.laws.is_empty() {
            return Err(CheckError::EmptyLaws);
        }
        let query = ApplicationQuery::parse_with_params(
            &case.statement.sql,
            &self.schema,
            &case.laws,
            &case.statement.parameters,
        )?;
        if !case.projection.is_empty() {
            validate_projection(
                &case.projection,
                query.output_schema().ok_or(CheckError::NoOutput)?,
            )?;
        }
        let symbolic: Vec<_> = query
            .parameters()
            .iter()
            .filter(|input| input.fixed.is_none() && input.position == input.parameter.position)
            .map(|input| input.parameter)
            .collect();
        let parameters: Vec<_> = query.parameters().iter().map(ParameterInfo::from).collect();
        let prepared = query.bind(case.bound)?;
        let active: BTreeSet<_> = prepared.spec.axioms.iter().map(|claim| &claim.label).collect();
        let assumptions =
            self.assumptions.iter().filter(|a| active.contains(&a.label)).cloned().collect();
        let bound = prepared.spec.max_bound;
        let mut results = solve(prepared, &symbolic)?;
        for result in &mut results {
            parameters::record_assignments(&mut result.outcome, &parameters);
        }
        Ok(Report {
            name: case.name,
            schema_source: self.schema_source,
            bound,
            parameters,
            results,
            assumptions,
        })
    }
}

impl Mapping {
    fn mismatch(&self, available: Vec<String>) -> CheckError {
        CheckError::Projection { field: self.field.clone(), column: self.column.clone(), available }
    }
}

fn validate_projection(mapping: &[Mapping], output: &OutputSchema) -> Result<(), CheckError> {
    let positional = mapping.iter().any(|m| m.position.is_some());
    if positional && mapping.len() != output.columns.len() {
        return Err(CheckError::Width { expected: mapping.len(), actual: output.columns.len() });
    }
    let mut positions = BTreeSet::new();
    for item in mapping {
        let matches = |name: &str| name == item.column;
        let valid = if positional {
            item.position.is_some_and(|index| {
                positions.insert(index)
                    && output.columns.get(index).is_some_and(|c| matches(c.name.as_str()))
            })
        } else {
            output.columns.iter().filter(|c| matches(c.name.as_str())).count() == 1
        };
        if !valid {
            let available = output.columns.iter().map(|c| c.name.to_string()).collect();
            return Err(item.mismatch(available));
        }
    }
    Ok(())
}
