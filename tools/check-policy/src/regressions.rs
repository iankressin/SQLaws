use std::collections::BTreeSet;
use std::fs;
use std::io;

use crate::git::Diff;

pub(crate) fn check(diff: &Diff, violations: &mut Vec<String>) -> io::Result<()> {
    for path in &diff.original {
        if !is_proptest_regression(path) {
            continue;
        }
        if !diff.files.contains(path) {
            violations.push(format!(
                "{path}: proptest regression file was deleted; never remove files under proptest-regressions/"
            ));
            continue;
        }
        if !diff.changed.contains(path) {
            continue;
        }
        check_regression_entries(diff, path, violations)?;
    }
    Ok(())
}

fn is_proptest_regression(path: &str) -> bool {
    path.starts_with("proptest-regressions/") || path.contains("/proptest-regressions/")
}

fn check_regression_entries(
    diff: &Diff,
    path: &str,
    violations: &mut Vec<String>,
) -> io::Result<()> {
    let before = diff.before(path)?;
    let after = fs::read_to_string(path).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
    let current_lines: BTreeSet<&str> = seed_lines(&after).collect();
    for line in seed_lines(&before) {
        if !current_lines.contains(line) {
            violations.push(format!(
                "{path}: removed proptest regression seed `{line}`; keep existing seeds under proptest-regressions/"
            ));
        }
    }
    Ok(())
}

fn seed_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'))
}
