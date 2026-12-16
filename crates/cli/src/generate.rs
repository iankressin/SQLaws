use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use serde_json::Value;
use sqlws_frontend::SchemaSpec;
use sqlws_ir::{Catalog, TableName, TableSchema};

use crate::ExitStatus;
use crate::render;
use crate::runner::{CliError, SourceFile, SourceKind};

const UNBINDABLE_NAMES: &[&str] = &[
    "arguments",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "defineSchema",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "exports",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "require",
    "return",
    "schema",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

#[derive(Debug, Args)]
pub(crate) struct GenerateArgs {
    #[arg(long, help = "Schema file. The module is written beside it")]
    pub(crate) schema: PathBuf,
    #[arg(long, value_enum)]
    pub(crate) lang: Language,
    #[arg(long, help = "Fail if the module is missing or stale, without writing it")]
    pub(crate) check: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum Language {
    Typescript,
}

impl Language {
    fn module_name(self) -> &'static str {
        match self {
            Self::Typescript => "sqlws.generated.ts",
        }
    }

    fn render(self, marker: &str, toml: &str, catalog: &Catalog) -> String {
        match self {
            Self::Typescript => typescript_module(marker, toml, catalog),
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ModuleError {
    #[error("failed to read `{path}`: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("failed to write `{path}`: {source}")]
    Write { path: PathBuf, source: io::Error },
    #[error("`{path}` is missing; run `sqlws generate` without `--check` to create it")]
    Missing { path: PathBuf },
    #[error("`{path}` is stale; run `sqlws generate` without `--check` to update it")]
    Stale { path: PathBuf },
    #[error(
        "`{path}` was not generated from this schema, so sqlws will not replace it; \
         move or delete it, then run `sqlws generate` again"
    )]
    Unrelated { path: PathBuf },
}

impl ModuleError {
    fn exit_status(&self) -> ExitStatus {
        match self {
            Self::Missing { .. } | Self::Stale { .. } => ExitStatus::Violated,
            Self::Read { .. } | Self::Write { .. } | Self::Unrelated { .. } => ExitStatus::Error,
        }
    }
}

#[derive(Debug)]
enum GenerateError {
    Cli(Box<CliError>),
    Module(ModuleError),
}

impl From<CliError> for GenerateError {
    fn from(error: CliError) -> Self {
        Self::Cli(Box::new(error))
    }
}

impl From<ModuleError> for GenerateError {
    fn from(error: ModuleError) -> Self {
        Self::Module(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ModuleState {
    Missing,
    Current,
    Stale,
    Unrelated,
}

pub(crate) fn run(args: GenerateArgs, out: &mut dyn Write, err_out: &mut dyn Write) -> ExitStatus {
    match generate(args, out) {
        Ok(()) => ExitStatus::Pass,
        Err(GenerateError::Cli(error)) => {
            render::write_error(&error, err_out);
            ExitStatus::Error
        }
        Err(GenerateError::Module(error)) => {
            let _ = writeln!(err_out, "{error}");
            error.exit_status()
        }
    }
}

fn generate(args: GenerateArgs, out: &mut dyn Write) -> Result<(), GenerateError> {
    let GenerateArgs { schema, lang, check } = args;
    let (toml, spec) = load_schema(&schema)?;
    let marker = module_marker(&schema);
    let module = lang.render(&marker, &toml, spec.catalog());
    let path = schema.with_file_name(lang.module_name());

    let report = match (module_state(&path, &marker, &module)?, check) {
        (ModuleState::Current, _) => format!("`{}` is up to date", path.display()),
        (ModuleState::Unrelated, _) => return Err(ModuleError::Unrelated { path }.into()),
        (ModuleState::Missing, true) => return Err(ModuleError::Missing { path }.into()),
        (ModuleState::Stale, true) => return Err(ModuleError::Stale { path }.into()),
        (ModuleState::Missing | ModuleState::Stale, false) => {
            fs::write(&path, module)
                .map_err(|source| ModuleError::Write { path: path.clone(), source })?;
            format!("wrote `{}`", path.display())
        }
    };
    writeln!(out, "{report}").map_err(CliError::WriteOutput)?;
    Ok(())
}

fn load_schema(path: &Path) -> Result<(String, SchemaSpec), CliError> {
    let display_path = path.display().to_string();
    let text = fs::read_to_string(path).map_err(|source| CliError::ReadSource {
        kind: SourceKind::Schema,
        path: display_path.clone(),
        source,
    })?;
    match sqlws_frontend::parse_schema_toml(&text) {
        Ok(spec) => Ok((text, spec)),
        Err(error) => Err(CliError::Frontend {
            error: Box::new(error),
            source: SourceFile { display_path, text },
        }),
    }
}

fn module_marker(schema: &Path) -> String {
    let file_name = schema.file_name().unwrap_or_default().to_string_lossy();
    literal(format!("Generated by sqlws from {file_name}. Do not edit."))
}

fn module_state(path: &Path, marker: &str, module: &str) -> Result<ModuleState, ModuleError> {
    match fs::symlink_metadata(path) {
        Ok(entry) if !entry.is_file() => return Ok(ModuleState::Unrelated),
        Ok(_) => {}
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(ModuleState::Missing),
        Err(source) => return Err(ModuleError::Read { path: path.to_owned(), source }),
    }
    let existing = match fs::read(path) {
        Ok(existing) => existing,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(ModuleState::Missing),
        Err(source) => return Err(ModuleError::Read { path: path.to_owned(), source }),
    };
    if existing == module.as_bytes() {
        return Ok(ModuleState::Current);
    }
    if existing.split(|byte| *byte == b'\n').next() == Some(marker.as_bytes()) {
        return Ok(ModuleState::Stale);
    }
    Ok(ModuleState::Unrelated)
}

fn typescript_module(marker: &str, toml: &str, catalog: &Catalog) -> String {
    let toml = literal(toml);
    let tables: String = catalog.tables.iter().map(table_entry).collect();
    let exports: String = named_exports(catalog).into_iter().map(table_export).collect();
    format!(
        "{marker}\n\
         import {{ defineSchema }} from \"@sqlws/node\"\n\n\
         export const schema = defineSchema(\n  {toml},\n  [\n{tables}  ] as const,\n)\n\
         {exports}"
    )
}

fn table_entry((table, schema): (&TableName, &TableSchema)) -> String {
    let columns: Value = schema.columns.iter().map(|column| column.name.as_str()).collect();
    format!(
        "    {{ schema: {}, name: {}, columns: {} }},\n",
        literal(table.schema().as_str()),
        literal(table.name().as_str()),
        literal(columns),
    )
}

fn table_export(table: &TableName) -> String {
    let name = table.name().as_str();
    let schema = literal(table.schema().as_str());
    format!("\nexport const {name} = schema.tables[{schema}][{}]\n", literal(name))
}

fn named_exports(catalog: &Catalog) -> Vec<&TableName> {
    let mut tables_by_name: BTreeMap<&str, Vec<&TableName>> = BTreeMap::new();
    for table in catalog.tables.keys() {
        tables_by_name.entry(table.name().as_str()).or_default().push(table);
    }
    tables_by_name
        .into_iter()
        .filter(|(name, _)| is_bindable(name))
        .filter_map(|(_, tables)| match tables.as_slice() {
            [table] => Some(*table),
            _ => None,
        })
        .collect()
}

fn is_bindable(name: &str) -> bool {
    let is_identifier_byte = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$');
    name.bytes().all(is_identifier_byte)
        && !name.starts_with(|first: char| first.is_ascii_digit())
        && !UNBINDABLE_NAMES.contains(&name)
}

fn literal(value: impl Into<Value>) -> String {
    let json = value.into().to_string();
    json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}
