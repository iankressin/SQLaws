#![doc = r##"Check `PostgreSQL` queries without connecting to a database.

Use [`Verifier`] to give a query its laws in Rust. Use [`AnnotatedQuery`] for
statements that already contain `-- @law` directives. Both paths check every
database allowed by the schema up to the chosen row bound.

```
use sqlws_rs::{Verifier, laws::not_null, sql::column};

# fn main() -> sqlws_rs::Result<()> {
let verifier = Verifier::from_toml(r#"
    [[tables]]
    name = "orders"
    columns = [{ name = "id", type = "int", nullable = true }]
"#)?;
let sql = "SELECT id FROM orders WHERE id IS NOT NULL";
verifier.assert_sql(sql, &[not_null(column("id"))])?;
# Ok(())
# }
```

Enable `schema` for compile-time table and column keys. The `sqlx`, `diesel`
and `sea-orm` features each add an adapter for the corresponding query builder.
"##]

mod application;
mod report;
#[cfg(feature = "typescript")]
pub mod typescript;
mod verify;
mod violation;

#[cfg(any(feature = "sqlx", feature = "diesel", feature = "sea-orm"))]
pub use application::adapters;
pub use application::{
    CheckError, Error, Field, InputColumn, Law, Mapping as OutputMapping, Override, Param,
    ParameterInfo, ParameterKey, Projection, Query, QuerySpec, RawSql, Result, RowType, Schema,
    SqlNames, SqlRow, Statement, Table, UnmappedQuery, Verifier, WithParams, axioms, laws, sql,
    with_params,
};
pub use report::{Assumption, Report, ReportedResult, Source, format_cell};
pub use sqlws_frontend::application::{
    AdapterColumn, AdapterTable, AxiomCall, LawCall, ParameterSpec, SchemaInput,
};
pub use sqlws_frontend::{
    Dialect, Evidence, FrontendError, IntegerInputs, NumericInputs, SchemaSpec, ValueRequirements,
    directive_help, evidence_for, load_reference, parse_schema_toml,
};
pub use sqlws_ir::{
    Catalog, CellValue, ClaimLabel, ColumnName, Counterexample, Literal, OperandEvidence,
    OutputSchema, ParameterValues, RelationName, ReportOutcome, ReportViolation, Row, SchemaName,
    SqlType, TableInstance, TableName, TableSchema, VerificationBound, Witness,
};
pub use sqlws_solver::{InputDomainError, SolverError};
pub use verify::{AnnotatedQuery, SolveError};
pub use violation::ViolationError;

#[cfg(feature = "schema")]
#[doc(hidden)]
pub use sqlws_macros::schema as __schema;

#[cfg(feature = "schema")]
#[doc = "Generates `SCHEMA` and typed table and column keys from a schema file, inside a module of \
         the caller's. The path is relative to the calling package's `Cargo.toml`.\n\n\
         Tables of the `public` schema become modules such as `payments`, and tables of any other \
         schema nest under it, as in `billing::orders`. Each has a `TABLE` key and one uppercase \
         key per column. The keys hold the exact SQL names."]
#[macro_export]
macro_rules! schema {
    ($path:literal $(,)?) => {
        $crate::__schema!($crate, $path);
    };
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{Catalog, CellValue, Claim, Row, Witness};

    const TABLE_T_SCHEMA: &str = r#"tables = [{ name = "t", columns = [
  { name = "a", type = "int", nullable = true }, { name = "b", type = "text", nullable = true }] }]"#;

    pub(crate) fn law_claims(sql: &str) -> (Catalog, Vec<Claim>) {
        let schema = sqlws_frontend::parse_schema_toml(TABLE_T_SCHEMA).unwrap();
        let prepared = sqlws_frontend::prepare_query(sql, &schema, None).unwrap();
        (prepared.spec.catalog, prepared.spec.laws)
    }

    pub(crate) fn text(value: &str) -> CellValue {
        CellValue::Text(String::from(value))
    }

    pub(crate) fn witness(probe: usize, cells: Vec<CellValue>) -> Witness {
        Witness { probe, row: Row { cells } }
    }
}
