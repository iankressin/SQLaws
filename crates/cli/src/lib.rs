#![doc = "Commands and terminal output for the sqlws verifier."]

mod generate;
mod protocol;
mod render;
mod runner;

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::builder::{PathBufValueParser, TypedValueParser};
use clap::{ArgGroup, Args, Parser, ValueEnum};

use sqlws_rs::VerificationBound;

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
#[command(
    name = "sqlws",
    version,
    about = "Static SQL law verifier",
    after_help = "Run `sqlws check --help` to see the laws"
)]
pub(crate) enum Cli {
    #[command(
        about = "Check SQL files against the laws written above each query",
        after_help = law_help()
    )]
    Check(CheckArgs),
    #[command(about = "Generate typed schema names for an application")]
    Generate(generate::GenerateArgs),
    #[command(about = "Check an application request on stdin and write a JSON reply")]
    VerifyJson,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("input").required(true).args(["queries", "query"])))]
pub(crate) struct CheckArgs {
    #[arg(long, help = "Schema file with the tables and axioms")]
    pub(crate) schema: PathBuf,
    #[arg(
        long,
        value_parser = parse_positive_bound,
        help = "Most rows per table to test. Overrides `-- @bound N` in the file and `max_bound` \
                in the schema. The default is 3"
    )]
    pub(crate) bound: Option<VerificationBound>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text, help = "Format of the report")]
    pub(crate) format: OutputFormat,
    #[arg(long, hide = true)]
    pub(crate) confirm_editor_inputs: bool,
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
    let outcome = match Cli::try_parse_from(args) {
        Ok(Cli::Check(check_args)) => run_check(check_args, out),
        Ok(Cli::Generate(args)) => return generate::run(args, out, err_out),
        Ok(Cli::VerifyJson) => return protocol::run(std::io::stdin().lock(), out, err_out),
        Err(err) if err.use_stderr() => {
            let _ = write!(err_out, "{err}");
            return ExitStatus::Error;
        }
        Err(err) => write!(out, "{err}").map(|()| ExitStatus::Pass).map_err(CliError::WriteOutput),
    };
    outcome.unwrap_or_else(|err| {
        render::write_error(&err, err_out);
        ExitStatus::Error
    })
}

fn run_check(args: CheckArgs, out: &mut dyn Write) -> Result<ExitStatus, CliError> {
    let format = args.format;
    let report = runner::check(args)?;
    report.write(format, out).map_err(CliError::WriteOutput)?;
    Ok(report.exit_status())
}

fn law_help() -> String {
    let mut lines = vec![String::from("Put at least one law above each query:")];
    let laws = sqlws_rs::directive_help().unwrap_or_default();
    lines.extend(laws.iter().map(|law| format!("  -- @law {}", law.example)));
    lines.join("\n")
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
    use sqlws_ir::{CellValue, Row, VerificationBound, Witness};

    use super::{CheckArgs, Cli, ExitStatus, OutputFormat, QueryInput, run};

    pub(crate) struct BrokenPipe;

    impl io::Write for BrokenPipe {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub(crate) fn text(value: &str) -> CellValue {
        CellValue::Text(String::from(value))
    }

    pub(crate) fn witness(probe: usize, cells: Vec<CellValue>) -> Witness {
        Witness { probe, row: Row { cells } }
    }

    fn run_captured(args: &[&str]) -> (ExitStatus, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let status = run(args, &mut out, &mut err);
        (status, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    pub(crate) fn parse_check(args: &[&str]) -> Result<CheckArgs, clap::Error> {
        let Cli::Check(check) = Cli::try_parse_from(["sqlws", "check"].iter().chain(args))? else {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::InvalidSubcommand,
                "expected the check subcommand",
            ));
        };
        Ok(check)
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

        let mut full_buffer: &mut [u8] = &mut [];
        let mut err = Vec::new();
        assert_eq!(run(["sqlws", "--help"], &mut full_buffer, &mut err), ExitStatus::Error);
        let failed_write = "failed to write output: failed to write whole buffer\n";
        assert_eq!(String::from_utf8(err).unwrap(), failed_write);

        let mut err = Vec::new();
        assert_eq!(run(["sqlws", "--help"], &mut BrokenPipe, &mut err), ExitStatus::Error);
        assert_eq!(err, b"failed to write output: broken pipe\n");
    }

    #[test]
    fn command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_command_and_visible_argument_has_a_description() {
        let root = Cli::command();
        for command in std::iter::once(&root).chain(root.get_subcommands()) {
            let name = command.get_name();
            assert!(command.get_about().is_some(), "`{name}` has no description");
            for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                assert!(arg.get_help().is_some(), "`{name}` does not describe `{}`", arg.get_id());
            }
        }
    }

    #[test]
    fn check_help_lists_every_law_and_the_top_level_help_points_to_it() {
        let (status, out, err) = run_captured(&["sqlws", "check", "--help"]);
        assert_eq!((status, err.as_str()), (ExitStatus::Pass, ""));
        for law in sqlws_frontend::directive_laws() {
            assert!(out.contains(&format!("\n  -- @law {law}(")), "{law}: {out}");
        }
        let (_, out, _) = run_captured(&["sqlws", "--help"]);
        assert!(out.contains("sqlws check --help"), "{out}");
    }

    #[test]
    fn bound_help_names_what_it_overrides_and_the_default() {
        let schema = sqlws_frontend::parse_schema_toml(
            r#"tables = [{ name = "t", columns = [{ name = "a", type = "int", nullable = true }] }]"#,
        )
        .unwrap();
        let default = format!("The default is {}", schema.default_max_bound().get());
        let command = Cli::command();
        let check = command.find_subcommand("check").unwrap();
        let bound = check.get_arguments().find(|arg| arg.get_id() == "bound").unwrap();
        let help = bound.get_help().map(ToString::to_string).unwrap_or_default();
        for fact in ["-- @bound", "max_bound", &default] {
            assert!(help.contains(fact), "{fact}: {help}");
        }
    }

    #[test]
    fn check_accepts_flags_anywhere_with_defaults_and_a_bare_dash_for_stdin() {
        use OutputFormat::{Json, Text};
        let cases = [
            ("--schema s.toml a.sql b.sql --bound 2 --format json", Some(2), Json, "a.sql b.sql"),
            ("--schema s.toml q.sql", None, Text, "q.sql"),
            ("a.sql --schema s.toml b.sql --bound 2", Some(2), Text, "a.sql b.sql"),
        ];
        let file_inputs = |paths: &str| -> Vec<QueryInput> {
            paths.split_whitespace().map(|path| QueryInput::File(path.into())).collect()
        };
        for (args, bound, format, files) in cases {
            let check = parse_check(&args.split_whitespace().collect::<Vec<_>>()).unwrap();
            let bound = bound.and_then(VerificationBound::new);
            let expected = (PathBuf::from("s.toml"), bound, format, file_inputs(files));
            let parsed = (check.schema, check.bound, check.format, check.queries);
            assert_eq!(parsed, expected, "{args}");
        }
        let stdin = parse_check(&["--schema", "s.toml", "-", "./-"]).unwrap();
        assert_eq!(stdin.queries, [QueryInput::Stdin, QueryInput::File("./-".into())]);
    }

    #[test]
    fn check_rejects_missing_or_empty_queries() {
        for (args, message) in [
            (&["--schema", "s.toml"][..], "the following required arguments were not provided"),
            (&["--schema", "s.toml", ""], "a value is required for '[QUERIES]...'"),
        ] {
            let error = parse_check(args).unwrap_err().to_string();
            assert!(error.contains(message), "{args:?}: {error}");
        }
    }
}
