#![doc = "Native Node-API bindings for the Rust verifier."]

pub mod input;
pub mod laws;
pub mod report;

use std::path::PathBuf;

use napi::tokio::{sync::Semaphore, task::spawn_blocking};
use napi::{Error, Result};
use napi_derive::napi;
use sqlws_rs::typescript::{self, GenerateError};

use input::Request;
use report::Report;

static PROOF_SLOTS: Semaphore = Semaphore::const_new(4);

#[napi]
#[doc = "# Errors\nRejects invalid requests and verification failures."]
pub async fn verify(request: Request) -> Result<Vec<Report>> {
    let permit =
        PROOF_SLOTS.acquire().await.map_err(|error| Error::from_reason(error.to_string()))?;
    spawn_blocking(move || {
        let _permit = permit;
        request.verify()?.into_iter().map(Report::try_from).collect()
    })
    .await
    .map_err(|_| Error::from_reason("The Rust verifier failed unexpectedly"))?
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
