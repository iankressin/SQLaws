use std::path::Path;
use std::process::Output;

use serde::Deserialize;
use sqlws_ir::{ClaimLabel, Outcome, TableInstance, VerificationBound};

use crate::check::{CheckError, CheckJob};

#[derive(Debug, Deserialize)]
struct CheckReport {
    schema: String,
    files: Vec<FileReport>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FileReport {
    query: String,
    pub(crate) bound: VerificationBound,
    pub(crate) results: Vec<LawResult>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct LawResult {
    pub(crate) label: ClaimLabel,
    pub(crate) outcome: Outcome,
    #[serde(deserialize_with = "Option::deserialize")]
    pub(crate) violation: Option<String>,
}

pub(crate) fn decode(output: &Output, job: &CheckJob) -> Result<FileReport, CheckError> {
    let violations = match output.status.code() {
        Some(0) => false,
        Some(1) => true,
        _ => return Err(CheckError::Failed(output.status)),
    };
    let report: CheckReport =
        serde_json::from_slice(&output.stdout).map_err(|_| CheckError::Incompatible)?;
    let [file]: [FileReport; 1] = report.files.try_into().map_err(|_| CheckError::Incompatible)?;
    if !matches_path(&report.schema, &job.schema_path)
        || !matches_path(&file.query, &job.query_path)
        || file.bound != job.input.bound
        || file.results.len() != job.input.sites.len()
    {
        return Err(CheckError::Incompatible);
    }
    let mut violated = false;
    for (result, site) in file.results.iter().zip(&job.input.sites) {
        if result.label != site.label {
            return Err(CheckError::Incompatible);
        }
        match &result.outcome {
            Outcome::Proven { bound, .. } => {
                if *bound != file.bound || result.violation.is_some() {
                    return Err(CheckError::Incompatible);
                }
            }
            Outcome::Violated { counterexample, .. } => {
                if result.violation.as_ref().is_none_or(|text| text.trim().is_empty())
                    || !valid_rows(&counterexample.output)
                    || !counterexample.inputs.values().all(valid_rows)
                {
                    return Err(CheckError::Incompatible);
                }
                violated = true;
            }
        }
    }
    if violated != violations {
        return Err(CheckError::Incompatible);
    }
    Ok(file)
}

fn valid_rows(table: &TableInstance) -> bool {
    table.rows.iter().all(|row| row.cells.len() == table.columns.len())
}

fn matches_path(reported: &str, expected: &Path) -> bool {
    let Some(path) = expected.to_str() else { return false };
    reported == path || (cfg!(windows) && reported == path.replace('\\', "/"))
}
