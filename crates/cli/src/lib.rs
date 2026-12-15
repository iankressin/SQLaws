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

    use super::{Cli, ExitStatus, OutputFormat, QueryInput, run};

    struct FailingWriter;

    impl io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn help_and_version_write_to_stdout_with_pass_status() {
        let mut help_out = Vec::new();
        let mut help_err = Vec::new();
        let help_status = run(["sqlws", "--help"], &mut help_out, &mut help_err);
        assert_eq!(help_status, ExitStatus::Pass);
        assert!(!help_out.is_empty());
        assert!(help_err.is_empty());

        let mut ver_out = Vec::new();
        let mut ver_err = Vec::new();
        let ver_status = run(["sqlws", "--version"], &mut ver_out, &mut ver_err);
        assert_eq!(ver_status, ExitStatus::Pass);
        let ver_text = String::from_utf8(ver_out).unwrap();
        assert!(ver_text.contains(env!("CARGO_PKG_VERSION")));
        assert!(ver_err.is_empty());
    }

    #[test]
    fn help_stdout_write_error_returns_error_status() {
        let mut out = FailingWriter;
        let mut err = Vec::new();
        let status = run(["sqlws", "--help"], &mut out, &mut err);
        assert_eq!(status, ExitStatus::Error);
        let stderr = String::from_utf8(err).unwrap();
        assert!(stderr.contains("failed to write output"));
    }

    #[test]
    fn missing_subcommand_writes_to_stderr_with_error_status() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run(["sqlws"], &mut out, &mut err);
        assert_eq!(status, ExitStatus::Error);
        assert!(out.is_empty());
        assert!(!err.is_empty());
    }

    #[test]
    fn command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_trailing_flags_after_queries() {
        let cli = Cli::try_parse_from([
            "sqlws",
            "check",
            "--schema",
            "schema.toml",
            "a.sql",
            "b.sql",
            "--bound",
            "2",
            "--format",
            "json",
        ])
        .unwrap();
        let Cli::Check(args) = cli;
        assert_eq!(args.schema, PathBuf::from("schema.toml"));
        assert_eq!(args.bound, VerificationBound::new(2));
        assert_eq!(args.format, OutputFormat::Json);
        assert_eq!(args.queries, ["a.sql", "b.sql"].map(|path| QueryInput::File(path.into())));
    }

    #[test]
    fn defaults_format_to_text_and_bound_to_none() {
        let cli = Cli::try_parse_from(["sqlws", "check", "--schema", "s.toml", "q.sql"]).unwrap();
        let Cli::Check(args) = cli;
        assert_eq!(args.bound, None);
        assert_eq!(args.format, OutputFormat::Text);
        assert_eq!(args.queries, [QueryInput::File("q.sql".into())]);
    }

    #[test]
    fn only_a_bare_dash_selects_stdin_and_empty_paths_still_fail() {
        let check = ["sqlws", "check", "--schema", "s.toml"];
        let cli = Cli::try_parse_from(check.into_iter().chain(["-", "./-"])).unwrap();
        let Cli::Check(args) = cli;
        assert_eq!(args.queries, [QueryInput::Stdin, QueryInput::File("./-".into())]);
        assert!(Cli::try_parse_from(check.into_iter().chain([""])).is_err());
    }

    #[test]
    fn rejects_invalid_format_zero_bound_and_missing_queries() {
        assert!(
            Cli::try_parse_from([
                "sqlws", "check", "--schema", "s.toml", "q.sql", "--format", "yaml",
            ])
            .is_err()
        );
        assert!(Cli::try_parse_from(["sqlws", "check", "--schema", "s.toml"]).is_err());
        let zero_err =
            Cli::try_parse_from(["sqlws", "check", "--schema", "s.toml", "--bound", "0", "q.sql"])
                .unwrap_err();
        assert!(zero_err.to_string().contains("bound must be at least 1"));
        let non_numeric_err = Cli::try_parse_from([
            "sqlws", "check", "--schema", "s.toml", "--bound", "abc", "q.sql",
        ])
        .unwrap_err();
        assert!(non_numeric_err.to_string().contains("invalid verification bound `abc`"));
    }

    #[test]
    fn parses_interleaved_flags_between_positional_queries() {
        let cli = Cli::try_parse_from([
            "sqlws", "check", "a.sql", "--schema", "s.toml", "b.sql", "--bound", "2",
        ])
        .unwrap();
        let Cli::Check(args) = cli;
        assert_eq!(args.schema, PathBuf::from("s.toml"));
        assert_eq!(args.bound, VerificationBound::new(2));
        assert_eq!(args.queries, ["a.sql", "b.sql"].map(|path| QueryInput::File(path.into())));
    }
}
