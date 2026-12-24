use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The line that runs the `check` subcommand, which shares its name with a law.
const SUBCOMMAND: (&str, &str) =
    ("lsp/src/worker.rs", r#"    command.args(["check", "--schema"]).arg(&job.schema_path);"#);

fn sources(root: &Path, files: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() && !path.ends_with("tests") {
            sources(&path, files)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") && !path.ends_with("tests.rs") {
            files.insert(path);
        }
    }
    Ok(())
}

fn references(path: &Path, names: &BTreeSet<String>) -> io::Result<Vec<String>> {
    let source = fs::read_to_string(path)?;
    let mut leaks = Vec::new();
    let mut tests = false;
    for (index, line) in source.lines().enumerate() {
        if line == "mod tests {" {
            tests = true;
        } else if line == "}" {
            tests = false;
        }
        let runs_cli = path.ends_with(SUBCOMMAND.0) && line == SUBCOMMAND.1;
        if !tests && !runs_cli {
            for name in names.iter().filter(|name| line.contains(name.as_str())) {
                leaks.push(format!("{}:{} {name}", path.display(), index + 1));
            }
        }
    }
    Ok(leaks)
}

#[test]
fn law_names_stay_out_of_dispatch_rendering_and_sampling() -> io::Result<()> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut names: BTreeSet<String> = sqlws_laws::names()
        .into_iter()
        .flat_map(|name| [format!("\"{name}\""), format!("`{name}(")])
        .collect();
    names.insert("call.get(\"".to_owned());
    let mut files = BTreeSet::new();
    for folder in ["frontend", "ir", "solver", "cli", "lsp"] {
        sources(&crates.join(folder).join("src"), &mut files)?;
    }
    let laws = crates.join("laws/src");
    sources(&laws, &mut files)?;
    files.retain(|path| !path.starts_with(laws.join("laws")) && !path.ends_with("testing.rs"));
    files.insert(crates.join("solver/tests/integration/law_checks/sampled.rs"));
    let mut leaks = Vec::new();
    for path in files {
        leaks.extend(references(&path, &names)?);
    }
    if !leaks.is_empty() {
        return Err(io::Error::other(format!("use the law registry for {leaks:#?}")));
    }
    Ok(())
}
