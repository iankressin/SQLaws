use std::path::Path;
use std::process::Output;

use serde::Deserialize;
use sqlws_frontend::{Evidence, accepts_operands};
use sqlws_ir::{
    ClaimLabel, ReportOutcome, ReportViolation, TableInstance, VerificationBound, Witness,
};

use crate::check::{CheckError, CheckJob};
use crate::diagnostics::{CheckInput, LawSite};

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
    pub(crate) outcome: ReportOutcome,
    #[serde(deserialize_with = "Option::deserialize")]
    pub(crate) violation: Option<String>,
}

impl LawResult {
    fn consistent(&self, site: &LawSite, input: &CheckInput) -> bool {
        let has_reason = self.violation.as_ref().is_some_and(|text| !text.trim().is_empty());
        match &self.outcome {
            ReportOutcome::Proven { bound: proven, .. } => {
                *proven == input.bound && self.violation.is_none()
            }
            ReportOutcome::Violated(ReportViolation::Schema { schema }) => {
                site.format == Evidence::Schema
                    && has_reason
                    && schema == &input.output
                    && !schema.columns.is_empty()
            }
            ReportOutcome::Violated(ReportViolation::Operands { key, data, witness }) => {
                has_reason
                    && valid_operands(site, key, &data.operands, witness)
                    && data.inputs.values().all(valid_rows)
            }
            ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) => {
                site.format == Evidence::Rows
                    && has_reason
                    && valid_rows(&counterexample.output)
                    && counterexample.inputs.values().all(valid_rows)
            }
            ReportOutcome::Inconclusive { reason } => {
                !reason.trim().is_empty() && self.violation.is_none()
            }
        }
    }
}

pub(crate) fn decode(output: &Output, job: &CheckJob) -> Result<FileReport, CheckError> {
    let failed = CheckError::Failed(output.status);
    match output.status.code() {
        Some(code @ (0 | 1)) => read_report(output, job, code),
        Some(code @ 2) => read_report(output, job, code).map_err(|_| failed),
        _ => Err(failed),
    }
}

fn read_report(output: &Output, job: &CheckJob, code: i32) -> Result<FileReport, CheckError> {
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
    for (result, site) in file.results.iter().zip(&job.input.sites) {
        if result.label != site.label || !result.consistent(site, &job.input) {
            return Err(CheckError::Incompatible);
        }
    }
    if expected_code(&file.results) != code {
        return Err(CheckError::Incompatible);
    }
    Ok(file)
}

/// A failed law decides the exit code even when another law is inconclusive.
fn expected_code(results: &[LawResult]) -> i32 {
    let any = |found: fn(&ReportOutcome) -> bool| results.iter().any(|law| found(&law.outcome));
    if any(|outcome| matches!(outcome, ReportOutcome::Violated(_))) {
        1
    } else if any(|outcome| matches!(outcome, ReportOutcome::Inconclusive { .. })) {
        2
    } else {
        0
    }
}

fn valid_rows(table: &TableInstance) -> bool {
    table.rows.iter().all(|row| row.cells.len() == table.columns.len())
}

fn valid_operands(site: &LawSite, key: &str, operands: &TableInstance, witness: &Witness) -> bool {
    let Evidence::Operands { key: expected, .. } = site.format else { return false };
    let Some(probe) = site.probes.get(witness.probe) else { return false };
    let [row] = operands.rows.as_slice() else { return false };
    key == expected
        && row == &witness.row
        && valid_rows(operands)
        && probe.columns.iter().map(|column| &column.name).eq(&operands.columns)
        && probe.columns.iter().zip(&row.cells).all(|(column, value)| {
            value.matches_type(column.ty.sql) && (!value.is_null() || column.nullable)
        })
        && accepts_operands(&site.label.law, &operands.columns, row)
}

fn matches_path(reported: &str, expected: &Path) -> bool {
    let Some(path) = expected.to_str() else { return false };
    reported == path || (cfg!(windows) && reported == path.replace('\\', "/"))
}
