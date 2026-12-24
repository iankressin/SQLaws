//! Law definitions for the SQL verifier: violation queries and a plain check over rows.

mod call;
mod counts;
mod example;
mod host;
mod label;
mod law;
mod laws;
mod output;
mod params;
mod relation;
pub mod shared;
mod site;
mod sql_text;
#[cfg(test)]
mod testing;

pub use call::{Call, Value};
pub mod calls {
    pub use crate::counts::Comparison;
    pub use crate::laws::{
        at_least_once, at_most_once, finite, foreign_key, no_overlap, not_null, preserves_count,
        preserves_sum, unique,
    };
}
pub use example::{Example, ExampleTable, QueryCase};
pub use host::{Host, HostError, TableRef};
pub use law::{DuckDb, Evidence, FilterRefusal, LawDoc, LawError, QueryInput};
pub use laws::{
    accepts_operands, as_axiom, axiom_subject, bind, candidates, doc, duckdb, evidence, examples,
    forms, holds, names, params, query_cases, query_input, readme_table,
};
pub use output::OutputContract;
pub use params::{Form, Forms, Param, Params, SubjectFields};
pub use relation::{ProjectedNumber, Relation};
pub use shared::world::{World, WorldError};
pub use site::Site;
pub use sql_text::{SqlText, SqlTextError};
