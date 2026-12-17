use std::collections::BTreeMap;
use std::fs;
use std::io;

use toml::map::Map;
use toml::{Table, Value};

const BANNED_DIRECT_DEPS: &[&str] = &["hashbrown", "ahash", "fxhash"];
const DEP_TABLES: &[&str] = &["dependencies", "dev-dependencies", "build-dependencies"];

#[derive(Debug)]
pub(crate) struct WorkspaceConfig {
    pub(crate) members: Vec<String>,
    pub(crate) allowed_expects: BTreeMap<(String, String), usize>,
}

pub(crate) fn check(violations: &mut Vec<String>) -> io::Result<WorkspaceConfig> {
    let root = read_toml("Cargo.toml")?;
    let members = read_members(&root)?;
    check_workspace_deps(&root, violations);
    let allowed_expects = read_allowed_expects(&root, violations);
    for member in &members {
        check_member(&format!("{member}/Cargo.toml"), violations)?;
    }
    Ok(WorkspaceConfig { members, allowed_expects })
}

fn check_workspace_deps(root: &Table, violations: &mut Vec<String>) {
    let Some(deps) =
        root.get("workspace").and_then(|ws| ws.get("dependencies")).and_then(Value::as_table)
    else {
        return;
    };
    for (name, spec) in deps {
        let package_name = spec
            .as_table()
            .and_then(|table| table.get("package"))
            .and_then(Value::as_str)
            .unwrap_or(name.as_str());
        if BANNED_DIRECT_DEPS.contains(&package_name) {
            violations.push(format!(
                "Cargo.toml: [workspace.dependencies] `{name}` ({package_name}) is banned; use BTreeMap/BTreeSet for deterministic ordering"
            ));
        }
    }
}

fn read_toml(path: &str) -> io::Result<Table> {
    let text = fs::read_to_string(path).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
    text.parse::<Table>().map_err(|e| io::Error::other(format!("{path}: invalid TOML: {e}")))
}

fn read_members(root: &Table) -> io::Result<Vec<String>> {
    let list = root
        .get("workspace")
        .and_then(|ws| ws.get("members"))
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::other("Cargo.toml: missing [workspace].members array"))?;
    let mut members = Vec::new();
    for entry in list {
        let member = entry
            .as_str()
            .ok_or_else(|| io::Error::other("Cargo.toml: [workspace].members must be strings"))?;
        members.push(member.to_owned());
    }
    Ok(members)
}

fn read_allowed_expects(
    root: &Table,
    violations: &mut Vec<String>,
) -> BTreeMap<(String, String), usize> {
    let mut allowed = BTreeMap::new();
    let Some(entries) = root
        .get("workspace")
        .and_then(|ws| ws.get("metadata"))
        .and_then(|meta| meta.get("policy"))
        .and_then(|policy| policy.get("allowed-expects"))
        .and_then(Value::as_array)
    else {
        return allowed;
    };
    for entry in entries {
        let Some(table) = entry.as_table() else {
            violations.push("Cargo.toml: allowed-expects entries must be inline tables".to_owned());
            continue;
        };
        parse_expect_entry(table, &mut allowed, violations);
    }
    allowed
}

fn parse_expect_entry(
    table: &Map<String, Value>,
    allowed: &mut BTreeMap<(String, String), usize>,
    violations: &mut Vec<String>,
) {
    let Some(path) = table.get("path").and_then(Value::as_str) else {
        violations.push("Cargo.toml: allowed-expects entry missing string `path`".to_owned());
        return;
    };
    let Some(lint) = table.get("lint").and_then(Value::as_str) else {
        violations.push(format!("Cargo.toml: allowed-expects for {path} missing string `lint`"));
        return;
    };
    let count = match table.get("count") {
        None => 1,
        Some(value) => match value.as_integer().and_then(|n| usize::try_from(n).ok()) {
            Some(n) if n > 0 => n,
            Some(_) | None => {
                violations.push(format!(
                    "Cargo.toml: allowed-expects for {path} ({lint}) must have positive integer `count`"
                ));
                return;
            }
        },
    };
    let key = (path.to_owned(), lint.to_owned());
    if allowed.insert(key, count).is_some() {
        violations.push(format!("Cargo.toml: duplicate allowed-expects entry for {path} ({lint})"));
    }
}

fn check_member(path: &str, violations: &mut Vec<String>) -> io::Result<()> {
    let root = read_toml(path)?;
    check_lints(path, &root, violations);
    for section in DEP_TABLES {
        if let Some(deps) = root.get(*section).and_then(Value::as_table) {
            check_dep_table(path, section, deps, violations);
        }
    }
    if let Some(targets) = root.get("target").and_then(Value::as_table) {
        check_target_deps(path, targets, violations);
    }
    Ok(())
}

fn check_lints(path: &str, root: &Map<String, Value>, violations: &mut Vec<String>) {
    let Some(lints) = root.get("lints").and_then(Value::as_table) else {
        violations.push(format!("{path}: missing `[lints] workspace = true`"));
        return;
    };
    let inherits = lints.get("workspace").and_then(Value::as_bool) == Some(true);
    if !inherits || lints.len() != 1 {
        violations.push(format!(
            "{path}: `[lints]` must contain only `workspace = true` (no per-crate lint overrides)"
        ));
    }
}

fn check_target_deps(path: &str, targets: &Map<String, Value>, violations: &mut Vec<String>) {
    for (cfg, entry) in targets {
        let Some(table) = entry.as_table() else {
            continue;
        };
        for section in DEP_TABLES {
            if let Some(deps) = table.get(*section).and_then(Value::as_table) {
                check_dep_table(path, &format!("target.{cfg}.{section}"), deps, violations);
            }
        }
    }
}

fn check_dep_table(
    path: &str,
    section: &str,
    deps: &Map<String, Value>,
    violations: &mut Vec<String>,
) {
    for (name, spec) in deps {
        let package_name = spec
            .as_table()
            .and_then(|table| table.get("package"))
            .and_then(Value::as_str)
            .unwrap_or(name.as_str());
        if BANNED_DIRECT_DEPS.contains(&package_name) {
            violations.push(format!(
                "{path}: [{section}] `{name}` is banned; use BTreeMap/BTreeSet for deterministic ordering"
            ));
        }
        let is_workspace =
            spec.as_table().and_then(|table| table.get("workspace")).and_then(Value::as_bool)
                == Some(true);
        if !is_workspace {
            violations.push(format!(
                "{path}: [{section}] `{name}` must use `workspace = true` (declare approved crates in root Cargo.toml)"
            ));
        }
    }
}
