use std::io::Write;
use std::path::PathBuf;

use clap::{Args, ValueEnum};
use sqlws_rs::typescript::{self, GenerateError};

use crate::ExitStatus;
use crate::render;
use crate::runner::{CliError, SourceFile};

#[derive(Debug, Args)]
pub(crate) struct GenerateArgs {
    #[arg(long, help = "Schema file. The module is written beside it")]
    pub(crate) schema: PathBuf,
    #[arg(long, value_enum, help = "Language of the module")]
    pub(crate) lang: Language,
    #[arg(long, help = "Fail if the module is missing or stale, without writing it")]
    pub(crate) check: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum Language {
    Typescript,
}

pub(crate) fn run(args: GenerateArgs, out: &mut dyn Write, err_out: &mut dyn Write) -> ExitStatus {
    let GenerateArgs { schema, lang, check } = args;
    let generated = match lang {
        Language::Typescript => typescript::generate(&schema, check),
    };
    let written = match generated {
        Ok(generated) => writeln!(out, "{generated}"),
        Err(error) => return report_failure(error, err_out),
    };
    match written {
        Ok(()) => ExitStatus::Pass,
        Err(source) => {
            render::write_error(&CliError::WriteOutput(source), err_out);
            ExitStatus::Error
        }
    }
}

fn report_failure(error: GenerateError, err_out: &mut dyn Write) -> ExitStatus {
    let status = match &error {
        GenerateError::Missing { .. } | GenerateError::Stale { .. } => ExitStatus::Violated,
        GenerateError::ReadSchema { .. }
        | GenerateError::InvalidSchema { .. }
        | GenerateError::Read { .. }
        | GenerateError::Write { .. }
        | GenerateError::Unrelated { .. } => ExitStatus::Error,
    };
    if let GenerateError::InvalidSchema { path, toml, source } = error {
        let source_file = SourceFile { display_path: path.display().to_string(), text: toml };
        render::write_error(&CliError::Frontend { error: source, source: source_file }, err_out);
    } else {
        let _ = writeln!(err_out, "{error}");
    }
    status
}
