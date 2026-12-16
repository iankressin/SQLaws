//! Command-line shell wiring the frontend and solver together.

mod render;
mod runner;
mod violation;

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::builder::{PathBufValueParser, TypedValueParser};
use clap::{ArgGroup, Args, Parser, ValueEnum};
use sqlws_ir::VerificationBound;

use crate::runner::CliError;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ExitStatus {
    Pass = 0,
    Violated = 1,
    Error = 2,
}

impl From<ExitStatus> for ExitCode {
    fn from(status: ExitStatus) -> Self {
        Self::from(status as u8)
    }
}

#[derive(Debug, Parser)]
#[command(name = "sqlws", version, about = "Static SQL law verifier")]
pub(crate) enum Cli {
    Check(CheckArgs),
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("input").required(true).args(["queries", "query"])))]
pub(crate) struct CheckArgs {
    #[arg(long)]
    pub(crate) schema: PathBuf,
    #[arg(long, value_parser = parse_positive_bound)]
    pub(crate) bound: Option<VerificationBound>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub(crate) format: OutputFormat,
    #[arg(
        long,
        value_name = "SQL",
        allow_hyphen_values = true,
        help = "Check one annotated SQL string"
    )]
    pub(crate) query: Option<String>,
    #[arg(
        value_parser = PathBufValueParser::new().map(QueryInput::from_path),
        help = "Query files to check. Use '-' once to read annotated SQL from stdin"
    )]
    pub(crate) queries: Vec<QueryInput>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum QueryInput {
    File(PathBuf),
    Stdin,
    Inline(String),
}

impl QueryInput {
    fn from_path(path: PathBuf) -> Self {
        if path.as_os_str() == "-" { Self::Stdin } else { Self::File(path) }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum OutputFormat {
    Text,
    Json,
}

pub fn run<I, T>(args: I, out: &mut dyn Write, err_out: &mut dyn Write) -> ExitStatus
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => return handle_clap_error(&err, out, err_out),
    };
    let Cli::Check(check_args) = cli;
    let format = check_args.format;
    let report = match runner::check(check_args) {
        Ok(report) => report,
        Err(err) => {
            render::write_error(&err, err_out);
            return ExitStatus::Error;
        }
    };
    if let Err(err) = report.write(format, out) {
        render::write_error(&CliError::WriteOutput(err), err_out);
        return ExitStatus::Error;
    }
    report.exit_status()
}

fn handle_clap_error(
    err: &clap::Error,
    out: &mut dyn Write,
    err_out: &mut dyn Write,
) -> ExitStatus {
    if err.use_stderr() {
        let _ = write!(err_out, "{err}");
        ExitStatus::Error
    } else if let Err(write_err) = write!(out, "{err}") {
        render::write_error(&CliError::WriteOutput(write_err), err_out);
        ExitStatus::Error
    } else {
        ExitStatus::Pass
    }
}

fn parse_positive_bound(raw: &str) -> Result<VerificationBound, String> {
    let value: usize =
        raw.parse().map_err(|err| format!("invalid verification bound `{raw}`: {err}"))?;
    VerificationBound::new(value)
        .ok_or_else(|| format!("invalid verification bound {value}: bound must be at least 1"))
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use clap::{CommandFactory, Parser};
    use sqlws_ir::VerificationBound;

    use super::{CheckArgs, Cli, ExitStatus, OutputFormat, QueryInput, run};

    pub(crate) struct FailingWriter;

    impl io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    type ParsedCheck = (PathBuf, Option<VerificationBound>, OutputFormat, Vec<QueryInput>);

    const REJECTED_CHECKS: &[(&[&str], &str)] = &[
        (&["--schema", "s.toml", "q.sql", "--format", "yaml"], "invalid value 'yaml'"),
        (&["--schema", "s.toml"], "the following required arguments were not provided"),
        (&["--schema", "s.toml", "--bound", "0", "q.sql"], "bound must be at least 1"),
        (&["--schema", "s.toml", "--bound", "abc", "q.sql"], "invalid verification bound `abc`"),
        (&["--schema", "s.toml", ""], "a value is required for '[QUERIES]...'"),
    ];

    fn run_captured(args: &[&str]) -> (ExitStatus, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let status = run(args, &mut out, &mut err);
        (status, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn parse_check(args: &[&str]) -> Result<CheckArgs, clap::Error> {
        let Cli::Check(check) = Cli::try_parse_from(["sqlws", "check"].iter().chain(args))?;
        Ok(check)
    }

    fn files(paths: &[&str]) -> Vec<QueryInput> {
        paths.iter().map(|path| QueryInput::File(PathBuf::from(path))).collect()
    }

    #[test]
    fn run_writes_help_and_version_to_stdout_and_usage_errors_to_stderr() {
        let (status, out, err) = run_captured(&["sqlws", "--help"]);
        assert_eq!((status, out.is_empty(), err.as_str()), (ExitStatus::Pass, false, ""));
        let (status, out, err) = run_captured(&["sqlws", "--version"]);
        let names_version = out.contains(env!("CARGO_PKG_VERSION"));
        assert_eq!((status, names_version, err.as_str()), (ExitStatus::Pass, true, ""), "{out}");
        let (status, out, err) = run_captured(&["sqlws"]);
        assert_eq!((status, out.as_str(), err.is_empty()), (ExitStatus::Error, "", false));

        let mut err = Vec::new();
        let status = run(["sqlws", "--help"], &mut FailingWriter, &mut err);
        assert_eq!(status, ExitStatus::Error);
        assert!(String::from_utf8(err).unwrap().contains("failed to write output"));
    }

    #[test]
    fn command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn check_accepts_flags_anywhere_with_defaults_and_a_bare_dash_for_stdin() {
        use OutputFormat::{Json, Text};
        let two = VerificationBound::new(2);
        let stdin_then_file = vec![QueryInput::Stdin, QueryInput::File("./-".into())];
        let cases: [(&[&str], ParsedCheck); 4] = [
            (
                &["--schema", "schema.toml", "a.sql", "b.sql", "--bound", "2", "--format", "json"],
                ("schema.toml".into(), two, Json, files(&["a.sql", "b.sql"])),
            ),
            (&["--schema", "s.toml", "q.sql"], ("s.toml".into(), None, Text, files(&["q.sql"]))),
            (
                &["a.sql", "--schema", "s.toml", "b.sql", "--bound", "2"],
                ("s.toml".into(), two, Text, files(&["a.sql", "b.sql"])),
            ),
            (&["--schema", "s.toml", "-", "./-"], ("s.toml".into(), None, Text, stdin_then_file)),
        ];
        for (args, expected) in cases {
            let check = parse_check(args).unwrap();
            let parsed = (check.schema, check.bound, check.format, check.queries);
            assert_eq!(parsed, expected, "{args:?}");
        }
    }

    #[test]
    fn check_rejects_unknown_formats_bad_bounds_and_missing_or_empty_queries() {
        for (args, message) in REJECTED_CHECKS {
            let error = parse_check(args).unwrap_err().to_string();
            assert!(error.contains(message), "{args:?}: {error}");
        }
    }
}
