use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::thread;

use sqlws_frontend::{FrontendError, PreparedQuery, SchemaSpec};
use sqlws_ir::{Catalog, Claim, ClaimResult, Outcome, Parameter, VerificationBound};
use sqlws_solver::{InputDomain, SolverError};

use crate::render::{FileReport, Report, ReportedResult};
use crate::violation::{ViolationError, violation};
use crate::{CheckArgs, QueryInput};

#[derive(Debug)]
pub(crate) struct SourceFile {
    pub(crate) display_path: String,
    pub(crate) text: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SourceKind {
    Schema,
    Query,
}

impl SourceKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Schema => "schema",
            Self::Query => "query",
        }
    }
}

#[derive(Debug)]
pub(crate) enum CliError {
    RepeatedStdin,
    ReadSource { kind: SourceKind, path: String, source: io::Error },
    Frontend { error: Box<FrontendError>, source: SourceFile },
    Solver { query: String, source: SolverError },
    Violation { query: String, source: ViolationError },
    WriteOutput(io::Error),
}

struct PreparedFile {
    query: String,
    prepared: PreparedQuery,
}

pub(crate) fn check(args: CheckArgs) -> Result<Report, CliError> {
    if args.queries.iter().filter(|input| matches!(input, QueryInput::Stdin)).count() > 1 {
        return Err(CliError::RepeatedStdin);
    }
    let schema = read_source(&args.schema, SourceKind::Schema)?;
    let spec = match sqlws_frontend::parse_schema_toml(&schema.text) {
        Ok(spec) => spec,
        Err(error) => return Err(CliError::Frontend { error: Box::new(error), source: schema }),
    };
    let prepare = |input| prepare_query(input, &spec, args.bound);
    let inputs = args.queries.into_iter().chain(args.query.map(QueryInput::Inline));
    let prepared: Vec<_> = inputs.map(prepare).collect::<Result<_, _>>()?;
    let workers = prepared.len().min(thread::available_parallelism().map_or(1, NonZeroUsize::get));
    let files = verify_with_workers(prepared, workers)?;
    Ok(Report { schema: schema.display_path, files })
}

fn read_source(path: &Path, kind: SourceKind) -> Result<SourceFile, CliError> {
    source_file(display_path(path, cfg!(windows)), kind, fs::read_to_string(path))
}

fn source_file(
    display_path: String,
    kind: SourceKind,
    contents: io::Result<String>,
) -> Result<SourceFile, CliError> {
    match contents {
        Ok(text) => Ok(SourceFile { display_path, text }),
        Err(source) => Err(CliError::ReadSource { kind, path: display_path, source }),
    }
}

fn prepare_query(
    input: QueryInput,
    spec: &SchemaSpec,
    bound: Option<VerificationBound>,
) -> Result<PreparedFile, CliError> {
    let query = match input {
        QueryInput::File(path) => read_source(&path, SourceKind::Query)?,
        QueryInput::Stdin => source_file(
            "<stdin>".to_owned(),
            SourceKind::Query,
            io::read_to_string(io::stdin().lock()),
        )?,
        QueryInput::Inline(text) => SourceFile { display_path: "<query>".to_owned(), text },
    };
    let prepared = match sqlws_frontend::prepare_query(&query.text, spec, bound) {
        Ok(prepared) => prepared,
        Err(error) => return Err(CliError::Frontend { error: Box::new(error), source: query }),
    };
    Ok(PreparedFile { query: query.display_path, prepared })
}

fn verify_with_workers(
    prepared: Vec<PreparedFile>,
    worker_count: usize,
) -> Result<Vec<FileReport>, CliError> {
    let queue = Mutex::new(prepared.into_iter().enumerate());
    let results = Mutex::new(BTreeMap::new());
    let run_worker = || {
        while let Some((index, file)) = next_job(&queue) {
            let result = verify_query(file);
            results.lock().unwrap_or_else(PoisonError::into_inner).insert(index, result);
        }
    };

    thread::scope(|scope| {
        for _ in 1..worker_count {
            let _ = thread::Builder::new().spawn_scoped(scope, run_worker);
        }
        run_worker();
    });

    results.into_inner().unwrap_or_else(PoisonError::into_inner).into_values().collect()
}

fn next_job<I: Iterator>(queue: &Mutex<I>) -> Option<I::Item> {
    queue.lock().unwrap_or_else(PoisonError::into_inner).next()
}

fn verify_query(PreparedFile { query, prepared }: PreparedFile) -> Result<FileReport, CliError> {
    let bound = prepared.spec.max_bound;
    let results = solve(prepared, &[]).map_err(|error| match error {
        SolveError::Solver(source) => CliError::Solver { query: query.clone(), source },
        SolveError::Violation(source) => CliError::Violation { query: query.clone(), source },
    })?;
    Ok(FileReport { query, bound, results })
}

#[derive(Debug, thiserror::Error)]
pub enum SolveError {
    #[error("solver error: {0}")]
    Solver(#[from] SolverError),
    #[error("cannot describe the violation: {0}")]
    Violation(#[from] ViolationError),
}

pub(crate) fn solve(
    prepared: PreparedQuery,
    parameters: &[Parameter],
) -> Result<Vec<ReportedResult>, SolveError> {
    let (plan, specs) = prepared.into_scoped_specs();
    let mut results = Vec::new();
    for spec in specs {
        let verified =
            sqlws_solver::verify_with_parameters(&plan, &spec, InputDomain::POSTGRES, parameters)?;
        for (claim, result) in spec.laws.iter().zip(verified) {
            results.push(report_result(&spec.catalog, claim, result)?);
        }
    }
    Ok(results)
}

fn report_result(
    catalog: &Catalog,
    claim: &Claim,
    result: ClaimResult,
) -> Result<ReportedResult, ViolationError> {
    let violation = match &result.outcome {
        Outcome::Proven { .. } => None,
        Outcome::Violated { witness, .. } => Some(violation(catalog, claim, witness)?),
    };
    Ok(ReportedResult { label: result.label, outcome: result.outcome, violation })
}

fn display_path(path: &Path, is_windows: bool) -> String {
    let raw = path.to_string_lossy();
    if is_windows { raw.replace('\\', "/") } else { raw.into_owned() }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use sqlws_ir::{ClaimResult, Counterexample, Outcome, TableInstance, VerificationBound};

    use super::{
        SourceKind, check, display_path, prepare_query, read_source, report_result,
        verify_with_workers,
    };
    use crate::render::{FileReport, ReportedResult};
    use crate::tests::{law_claims, parse_check, witness};
    use crate::violation::ViolationError;
    use crate::{ExitStatus, QueryInput};

    const FIXTURE_SCHEMA: &str = "tests/fixtures/schemas/schema.toml";
    const FIXTURE_QUERIES: [&str; 3] = [
        "tests/fixtures/cli/reports/failing_left_join_fanout.sql",
        "tests/fixtures/cli/reports/passing_order_totals.sql",
        "tests/fixtures/cli/options/bound_override.sql",
    ];

    fn summary(files: &[FileReport]) -> Vec<(&str, usize, Vec<ExitStatus>)> {
        let status = |result: &ReportedResult| match result.outcome {
            Outcome::Proven { .. } => ExitStatus::Pass,
            Outcome::Violated { .. } => ExitStatus::Violated,
        };
        let statuses = |file: &FileReport| file.results.iter().map(status).collect();
        files.iter().map(|file| (file.query.as_str(), file.bound.get(), statuses(file))).collect()
    }

    fn violated(probe: usize) -> Outcome {
        let counterexample = Counterexample {
            parameters: sqlws_ir::ParameterValues::new(),
            inputs: BTreeMap::new(),
            output: TableInstance::default(),
        };
        Outcome::Violated { counterexample, witness: witness(probe, Vec::new()) }
    }

    #[test]
    fn display_path_normalizes_windows_backslashes_to_forward_slashes() {
        let cases = [
            (r"queries\nested\check.sql", true, "queries/nested/check.sql"),
            (r"queries\nested\check.sql", false, r"queries\nested\check.sql"),
            ("queries/check.sql", cfg!(windows), "queries/check.sql"),
        ];
        for (path, is_windows, expected) in cases {
            assert_eq!(display_path(Path::new(path), is_windows), expected, "{path} {is_windows}");
        }
    }

    #[test]
    fn check_and_a_single_calling_thread_worker_verify_files_in_exact_input_order() {
        use ExitStatus::{Pass, Violated};
        let [left_join, totals, bound_override] = FIXTURE_QUERIES;
        let expected = vec![
            (left_join, 3, vec![Violated, Violated]),
            (totals, 3, vec![Pass, Pass, Pass]),
            (bound_override, 4, vec![Pass, Pass]),
        ];
        let args = [&["--schema", FIXTURE_SCHEMA][..], &FIXTURE_QUERIES].concat();
        let report = check(parse_check(&args).unwrap()).unwrap();
        assert_eq!(summary(&report.files), expected);
        assert_eq!(report.exit_status(), Violated);

        let schema = read_source(Path::new(FIXTURE_SCHEMA), SourceKind::Schema).unwrap();
        let spec = sqlws_frontend::parse_schema_toml(&schema.text).unwrap();
        let prepare =
            |path: &str| prepare_query(QueryInput::File(path.into()), &spec, None).unwrap();
        let files = verify_with_workers(FIXTURE_QUERIES.map(prepare).into(), 1).unwrap();
        assert_eq!(summary(&files), expected);
        for result in files.iter().flat_map(|file| &file.results) {
            let violated = matches!(result.outcome, Outcome::Violated { .. });
            assert_eq!(result.violation.is_some(), violated, "{result:?}");
        }
    }

    #[test]
    fn report_result_describes_violations_only() {
        let (catalog, claims) = law_claims("-- @law not_null(a)\nSELECT a FROM t");
        let [claim] = claims.as_slice() else { panic!("expected one law claim, got: {claims:?}") };
        let proven = Outcome::Proven { bound: VerificationBound::MIN, uses: Vec::new() };
        let cases = [
            (proven, Ok(None)),
            (violated(0), Ok(Some(String::from("a is NULL")))),
            (violated(1), Err(ViolationError::MissingProbe { probe: 1 })),
        ];
        for (outcome, expected) in cases {
            let label = claim.label.clone();
            let result = ClaimResult { label: label.clone(), outcome: outcome.clone() };
            let expected = expected.map(|violation| ReportedResult { label, outcome, violation });
            assert_eq!(report_result(&catalog, claim, result), expected);
        }
    }
}
