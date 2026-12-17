mod git;
mod inspect;
mod registry;
mod source;

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use git::Diff;
use source::Sources;

const LAWS: &str = "crates/laws/src/laws";
const REGISTRY: &str = "crates/laws/src/laws/mod.rs";

#[expect(clippy::disallowed_methods, reason = "CLI entrypoint binds stdio writers")]
fn main() -> ExitCode {
    match check(&mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "check-law: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check(out: &mut dyn Write) -> io::Result<()> {
    let mut args = env::args().skip(1);
    let name = args.next().unwrap_or_default();
    let mut base = args.next().unwrap_or_default();
    if args.next().is_some() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(io::Error::other("usage: just check-law [name] [base]"));
    }
    if base.is_empty() {
        base = env::var("SQLWS_LAW_BASE").unwrap_or_default();
    }
    let diff = Diff::read(&base)?;
    let sources = Sources::read(&diff)?;
    let mut violations = Vec::new();
    let law = registry::check(&diff, &sources, &name, &mut violations)?;
    if let Some(law) = law.as_ref() {
        check_scope(law, &sources, &diff, &mut violations)?;
    }
    violations.extend(inspect::check(&sources, &diff)?);
    if !violations.is_empty() {
        return Err(io::Error::other(violations.join("\n")));
    }
    let scope = law.as_deref().unwrap_or("all consumers");
    writeln!(out, "Law isolation passed for {scope} (base {:.10})", diff.base)
}

fn check_scope(
    name: &str,
    sources: &Sources,
    diff: &Diff,
    violations: &mut Vec<String>,
) -> io::Result<()> {
    let module = format!("{LAWS}/{name}.rs");
    let mut extra = Vec::new();
    for path in &diff.changed {
        if path == &module || path == REGISTRY || is_supporting_file(path) {
            continue;
        }
        if !sources.test_only_change(diff, path)? {
            extra.push(path.as_str());
        }
    }
    if !extra.is_empty() {
        violations.push(format!(
            "Law `{name}` may change only {module} and its registration. \
             Move the following files into a prerequisite PR.\n  {}\n\
             For a stack, run `just check-law {name} <parent-branch>`.",
            extra.join("\n  ")
        ));
    }
    Ok(())
}

fn is_supporting_file(path: &str) -> bool {
    if path.starts_with("docs/") || !path.contains('/') && path.strip_suffix(".md").is_some() {
        return true;
    }
    let mut parts = path.split('/');
    parts.next() == Some("crates")
        && parts.next().is_some()
        && (parts.next() == Some("tests")
            || path.contains("/snapshots/") && path.strip_suffix(".snap").is_some())
}
