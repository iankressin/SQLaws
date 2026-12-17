//! Law definitions for the SQL verifier: violation queries and a plain check over rows.

mod call;
mod counts;
mod example;
mod host;
mod label;
mod law;
mod laws;
mod params;
mod relation;
pub mod shared;
mod site;
#[cfg(test)]
mod testing;

pub use call::{Call, Value};
pub use example::{Example, ExampleTable};
pub use host::{Host, HostError, TableRef};
pub use law::{DuckDb, FilterRefusal, LawDoc, LawError};
pub use laws::{
    as_axiom, axiom_subject, bind, candidates, doc, duckdb, examples, forms, holds, names, params,
    readme_table,
};
pub use params::{Form, Forms, Param, Params, SubjectFields};
pub use relation::{ProjectedNumber, Relation};
pub use shared::world::{World, WorldError};
pub use site::Site;
