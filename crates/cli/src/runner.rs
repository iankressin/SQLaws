use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::thread;

use sqlws_frontend::{FrontendError, PreparedQuery, SchemaSpec};
use sqlws_ir::{Catalog, Claim, ClaimResult, Outcome, VerificationBound};
use sqlws_solver::SolverError;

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
    let files = verify_all(prepared)?;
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

fn verify_all(prepared: Vec<PreparedFile>) -> Result<Vec<FileReport>, CliError> {
    let worker_count =
        prepared.len().min(thread::available_parallelism().map_or(1, NonZeroUsize::get));
    verify_with_workers(prepared, worker_count)
}

fn verify_with_workers(
    prepared: Vec<PreparedFile>,
    worker_count: usize,
) -> Result<Vec<FileReport>, CliError> {
    if prepared.len() <= 1 {
        return prepared.into_iter().map(verify_query).collect();
    }

    let queue = Mutex::new(prepared.into_iter().enumerate());
    let results = Mutex::new(BTreeMap::new());

    thread::scope(|scope| {
        for _ in 0..worker_count.saturating_sub(1) {
            let _ = thread::Builder::new().spawn_scoped(scope, || run_worker(&queue, &results));
        }
        run_worker(&queue, &results);
    });

    results.into_inner().unwrap_or_else(PoisonError::into_inner).into_values().collect()
}

fn run_worker(
    queue: &Mutex<std::iter::Enumerate<std::vec::IntoIter<PreparedFile>>>,
    results: &Mutex<BTreeMap<usize, Result<FileReport, CliError>>>,
) {
    while let Some((index, file)) = next_job(queue) {
        let result = verify_query(file);
        results.lock().unwrap_or_else(PoisonError::into_inner).insert(index, result);
    }
}

fn next_job<I: Iterator>(queue: &Mutex<I>) -> Option<I::Item> {
    queue.lock().unwrap_or_else(PoisonError::into_inner).next()
}

fn verify_query(PreparedFile { query, prepared }: PreparedFile) -> Result<FileReport, CliError> {
    let bound = prepared.spec.max_bound;
    let (plan, specs) = prepared.into_scoped_specs();
    let mut results = Vec::new();
    for spec in specs {
        let verified = sqlws_solver::verify(&plan, &spec)
            .map_err(|source| CliError::Solver { query: query.clone(), source })?;
        for (claim, result) in spec.laws.iter().zip(verified) {
            let reported = report_result(&spec.catalog, claim, result)
                .map_err(|source| CliError::Violation { query: query.clone(), source })?;
            results.push(reported);
        }
    }
    Ok(FileReport { query, bound, results })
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
    use std::path::{Path, PathBuf};

    use sqlws_ir::{
        ClaimResult, Counterexample, Outcome, Row, TableInstance, VerificationBound, Witness,
    };

    use super::{
        CliError, SourceKind, check, display_path, prepare_query, read_source, report_result,
        verify_with_workers,
    };
    use crate::render::ReportedResult;
    use crate::violation::ViolationError;
    use crate::{CheckArgs, ExitStatus, OutputFormat, QueryInput};

    fn outcome_status(result: &ReportedResult) -> ExitStatus {
        match result.outcome {
            Outcome::Proven { .. } => ExitStatus::Pass,
            Outcome::Violated { .. } => ExitStatus::Violated,
        }
    }

    fn violated(probe: usize) -> Outcome {
        let counterexample =
            Counterexample { inputs: BTreeMap::new(), output: TableInstance::default() };
        Outcome::Violated { counterexample, witness: Witness { probe, row: Row::default() } }
    }

    #[test]
    fn display_path_normalizes_windows_backslashes_to_forward_slashes() {
        assert_eq!(
            display_path(Path::new(r"queries\nested\check.sql"), true),
            "queries/nested/check.sql"
        );
        assert_eq!(
            display_path(Path::new(r"queries\nested\check.sql"), false),
            r"queries\nested\check.sql"
        );
        assert_eq!(
            display_path(Path::new("queries/check.sql"), cfg!(windows)),
            "queries/check.sql"
        );
    }

    #[test]
    fn missing_schema_file_returns_read_source_error() {
        let missing = PathBuf::from("definitely_missing_schema_file_for_cli_runner_test.toml");
        let args = CheckArgs {
            schema: missing,
            bound: None,
            format: OutputFormat::Json,
            query: None,
            queries: vec![QueryInput::File("queries/sample.sql".into())],
        };

        let err = check(args).unwrap_err();
        let CliError::ReadSource { kind, path, .. } = err else {
            panic!("expected ReadSource error, got: {err:?}");
        };
        assert_eq!(kind, SourceKind::Schema);
        assert!(path.contains("definitely_missing_schema_file_for_cli_runner_test.toml"));
    }

    #[test]
    fn multi_file_verification_preserves_exact_input_order() {
        let queries = vec![
            QueryInput::File("tests/fixtures/failing_left_join_fanout.sql".into()),
            QueryInput::File("tests/fixtures/passing_order_totals.sql".into()),
            QueryInput::File("tests/fixtures/bound_override.sql".into()),
        ];
        let args = CheckArgs {
            schema: PathBuf::from("tests/fixtures/schema.toml"),
            bound: None,
            format: OutputFormat::Text,
            query: None,
            queries,
        };

        let report = check(args).expect("multi-file check should succeed");
        let ordered_queries: Vec<&str> =
            report.files.iter().map(|file| file.query.as_str()).collect();
        assert_eq!(
            ordered_queries,
            vec![
                "tests/fixtures/failing_left_join_fanout.sql",
                "tests/fixtures/passing_order_totals.sql",
                "tests/fixtures/bound_override.sql",
            ]
        );
        assert_eq!(report.exit_status(), ExitStatus::Violated);
    }

    #[test]
    fn verify_with_single_worker_drains_multiple_files_on_calling_thread_in_order() {
        let schema = read_source(Path::new("tests/fixtures/schema.toml"), SourceKind::Schema)
            .expect("fixture schema should load");
        let spec =
            sqlws_frontend::parse_schema_toml(&schema.text).expect("fixture schema should parse");
        let paths = [
            "tests/fixtures/failing_left_join_fanout.sql",
            "tests/fixtures/passing_order_totals.sql",
            "tests/fixtures/bound_override.sql",
        ];
        let prepared: Vec<_> = paths
            .into_iter()
            .map(|path| {
                prepare_query(QueryInput::File(path.into()), &spec, None)
                    .expect("query should prepare")
            })
            .collect();

        let files = verify_with_workers(prepared, 1)
            .expect("calling-thread fallback should verify all files");
        let ordered_queries: Vec<&str> = files.iter().map(|file| file.query.as_str()).collect();
        assert_eq!(ordered_queries, paths);
        assert_eq!(files[0].bound.get(), 3);
        assert_eq!(files[1].bound.get(), 3);
        assert_eq!(files[2].bound.get(), 4);
        let statuses =
            |index: usize| files[index].results.iter().map(outcome_status).collect::<Vec<_>>();
        assert_eq!(statuses(0), vec![ExitStatus::Violated, ExitStatus::Violated]);
        assert_eq!(statuses(1), vec![ExitStatus::Pass, ExitStatus::Pass, ExitStatus::Pass]);
        assert_eq!(statuses(2), vec![ExitStatus::Pass, ExitStatus::Pass]);
        for result in files.iter().flat_map(|file| &file.results) {
            let violated = outcome_status(result) == ExitStatus::Violated;
            assert_eq!(result.violation.is_some(), violated, "{result:?}");
        }
    }

    #[test]
    fn report_result_describes_violations_only() {
        let schema = sqlws_frontend::parse_schema_toml(
            "[[tables]]\nname = \"t\"\ncolumns = [{ name = \"a\", type = \"int\", nullable = true }]\n",
        )
        .expect("schema should parse");
        let prepared =
            sqlws_frontend::prepare_query("-- @law not_null(a)\nSELECT a FROM t", &schema, None)
                .expect("query should prepare");
        let (catalog, [claim]) = (&prepared.spec.catalog, prepared.spec.laws.as_slice()) else {
            panic!("expected one law claim, got: {:?}", prepared.spec.laws);
        };
        let result = |outcome| ClaimResult { label: claim.label.clone(), outcome };

        let proven = Outcome::Proven { bound: VerificationBound::MIN, uses: Vec::new() };
        let reported = report_result(catalog, claim, result(proven.clone())).unwrap();
        assert_eq!(
            reported,
            ReportedResult { label: claim.label.clone(), outcome: proven, violation: None }
        );

        let reported = report_result(catalog, claim, result(violated(0))).unwrap();
        assert_eq!(reported.violation.as_deref(), Some("a is NULL"));
        assert_eq!(reported.outcome, violated(0));

        let error = report_result(catalog, claim, result(violated(1))).unwrap_err();
        assert_eq!(error, ViolationError::MissingProbe { probe: 1 });
    }
}
