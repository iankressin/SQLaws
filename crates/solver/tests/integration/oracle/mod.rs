mod bag;
mod db;
mod error;
mod eval;
mod numeric;
mod temporal;

use std::collections::BTreeMap;

pub(crate) use bag::assert_bag_eq;
pub(crate) use db::{
    DuckDbSession, OutputTypeHints, execute_in_duckdb, quote_ident, quote_table, sql_type_name,
};
pub(crate) use error::OracleError;
pub(crate) use eval::check_schema_and_axioms;
pub(crate) use numeric::duckdb_decimal_type_name;
pub(crate) use temporal::{duckdb_input_domain, duckdb_max_timestamp};

use crate::support::prelude::*;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Query<'a> {
    pub(crate) sql: &'a str,
    pub(crate) plan: &'a RelationalExpression,
}

pub(crate) fn verify_counterexample(
    sql: &str,
    plan: &RelationalExpression,
    spec: &CallSpec,
    law: &Call,
    cx: &Counterexample,
) -> Result<(), OracleError> {
    let mut session = DuckDbSession::open()?;
    verify_counterexample_with(&mut session, Query { sql, plan }, spec, law, cx)
}

pub(crate) fn verify_counterexample_with(
    session: &mut DuckDbSession,
    query: Query<'_>,
    spec: &CallSpec,
    law: &Call,
    cx: &Counterexample,
) -> Result<(), OracleError> {
    check_schema_and_axioms(spec, &cx.inputs)?;
    let hints = OutputTypeHints::from_instance(&cx.output);
    let actual_output =
        session.execute_one_with_hints(query.sql, &spec.catalog, &cx.inputs, &hints)?;
    assert_bag_eq(&cx.output, &actual_output)?;
    let normalized_inputs = normalize_inputs(&spec.catalog, &cx.inputs);
    if spec.law_holds(query.plan, law, &normalized_inputs, &actual_output)? {
        return Err(OracleError::LawNotViolated { law: Box::new(law.clone()) });
    }
    Ok(())
}

pub(crate) fn normalize_inputs(
    catalog: &Catalog,
    inputs: &BTreeMap<TableName, TableInstance>,
) -> BTreeMap<TableName, TableInstance> {
    let mut normalized = inputs.clone();
    for (table_name, schema) in &catalog.tables {
        normalized.entry(table_name.clone()).or_insert_with(|| TableInstance {
            columns: schema.columns.iter().map(|column| column.name.clone()).collect(),
            rows: Vec::new(),
        });
    }
    normalized
}
