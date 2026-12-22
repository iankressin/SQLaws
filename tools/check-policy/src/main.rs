mod adr;
mod codeowners;
mod comments;
mod dialects;
mod errors;
mod expects;
mod git;
mod manifests;
mod regressions;
mod walks;

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use git::Diff;

#[expect(clippy::disallowed_methods, reason = "CLI entrypoint binds stdio writers")]
fn main() -> ExitCode {
    match check(&mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "check-policy: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check(out: &mut dyn Write) -> io::Result<()> {
    let mut args = env::args().skip(1);
    let mut base = args.next().unwrap_or_default();
    if args.next().is_some() {
        return Err(io::Error::other("usage: just check-policy [base]"));
    }
    if base.is_empty() {
        base = non_empty_env("SQLWS_POLICY_BASE")
            .or_else(|| non_empty_env("SQLWS_LAW_BASE"))
            .unwrap_or_default();
    }
    let diff = Diff::read(&base)?;
    let mut violations = Vec::new();
    let workspace = manifests::check(&mut violations)?;
    codeowners::check(&workspace.members, &mut violations)?;
    expects::check(&diff, &workspace.allowed_expects, &mut violations)?;
    comments::check(&diff, &mut violations)?;
    dialects::check(&diff, &mut violations)?;
    errors::check(&diff, &mut violations)?;
    walks::check(&diff, &mut violations)?;
    adr::check(&mut violations)?;
    regressions::check(&diff, &mut violations)?;
    if !violations.is_empty() {
        return Err(io::Error::other(violations.join("\n")));
    }
    writeln!(out, "Policy checks passed (base {:.10})", diff.base)
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.is_empty())
}
