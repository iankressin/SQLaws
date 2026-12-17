#![doc = "Native Node-API bindings for the Rust verifier."]

pub mod input;
pub mod laws;
pub mod report;

use std::panic::catch_unwind;
use std::path::PathBuf;

use napi::bindgen_prelude::AsyncTask;
use napi::{Env, Error, Result, Task};
use napi_derive::napi;
use sqlws_rs::typescript::{self, GenerateError};

use input::Request;
use report::Report;

#[derive(Debug)]
pub struct Verification(Option<Request>);

#[napi]
impl Task for Verification {
    type Output = Vec<Report>;
    type JsValue = Vec<Report>;

    fn compute(&mut self) -> Result<Self::Output> {
        let request = self.0.take().ok_or_else(|| Error::from_reason("Request already checked"))?;
        catch_unwind(|| request.verify()?.into_iter().map(Report::try_from).collect())
            .map_err(|_| Error::from_reason("The Rust verifier failed unexpectedly"))?
    }

    fn resolve(&mut self, _: Env, reports: Self::Output) -> Result<Self::JsValue> {
        Ok(reports)
    }
}

#[napi]
#[must_use]
pub fn verify(request: Request) -> AsyncTask<Verification> {
    AsyncTask::new(Verification(Some(request)))
}

#[derive(Debug)]
#[napi(object, object_from_js = false)]
pub struct Generation {
    pub current: bool,
    pub message: String,
}

#[napi(catch_unwind)]
#[doc = "# Errors\nReturns a diagnostic for invalid schemas or file errors."]
pub fn generate_schema(schema: String, check: bool) -> Result<Generation> {
    match typescript::generate(&PathBuf::from(schema), check) {
        Ok(result) => Ok(Generation { current: true, message: result.to_string() }),
        Err(error @ (GenerateError::Missing { .. } | GenerateError::Stale { .. })) => {
            Ok(Generation { current: false, message: error.to_string() })
        }
        Err(error) => Err(Error::from_reason(error.to_string())),
    }
}
