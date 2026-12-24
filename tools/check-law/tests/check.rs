#![cfg(test)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const LAWS: &str = "crates/laws/src/laws";
const CLIENT: &str = "crates/frontend/src/lib.rs";
const BEFORE: &str = r"
mod first;
const REGISTRY: &[LawDef] = &[LawDef::of::<first::First>(Forms::Both)];
";
const AFTER: &str = r"
mod first;
mod second;
const REGISTRY: &[LawDef] = &[
    LawDef::of::<first::First>(Forms::Both),
    LawDef::of::<second::Second>(Forms::Law),
];
";

struct Repo(PathBuf);

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Repo {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name =
            format!("law-check-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Self(path);
        repo.git(&["init", "-q", "-b", "main"]);
        repo.registry(BEFORE);
        repo.put(
            &format!("{LAWS}/first.rs"),
            r#"impl Law for First {
            const DOC: LawDoc = LawDoc { name: "first" };
        }"#,
        );
        repo.put(CLIENT, "fn bind() {}");
        repo.commit();
        repo.git(&["switch", "-qc", "feature"]);
        repo
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.0)
            .env_remove("SQLWS_LAW_BASE")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }

    fn git(&self, args: &[&str]) {
        let out = self
            .command("git")
            .args([
                "-c",
                "user.email=law@example.org",
                "-c",
                "user.name=Test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    fn commit(&self) {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "fixture"]);
    }

    fn put(&self, path: &str, source: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    fn registry(&self, source: &str) {
        self.put(&format!("{LAWS}/mod.rs"), source);
    }

    fn add_law(&self) {
        self.registry(AFTER);
        self.put(
            &format!("{LAWS}/second.rs"),
            r#"impl Law for Second {
            const DOC: LawDoc = LawDoc { name: "second" };
        }"#,
        );
    }

    fn check(&self, args: &[&str], expected: &[&str]) {
        let output = self.command(env!("CARGO_BIN_EXE_check-law")).args(args).output().unwrap();
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.success(), expected.is_empty(), "{args:?} {err}");
        for text in expected {
            assert!(err.contains(text), "missing {text:?} in {err:?}");
        }
    }
}

#[test]
fn checks_local_changes_and_the_immediate_base_of_a_stack() {
    let repo = Repo::new();
    repo.put(CLIENT, "fn shared_capability() {}");
    repo.commit();
    repo.git(&["branch", "prerequisite"]);
    repo.add_law();
    repo.put("docs/laws.md", "A new law.");
    repo.put("crates/cli/tests/fixtures/laws/second/pass/a.sql", "SELECT 1");
    repo.check(&["second", "prerequisite"], &[]);
    repo.check(&["second", "main"], &[CLIENT]);
    repo.commit();
    repo.check(&["", "prerequisite"], &[]);
    repo.check(&["", "main"], &[CLIENT]);
    repo.check(&["second", "no-such-base"], &["no-such-base"]);
    repo.git(&["config", "branch.feature.gh-merge-base", "prerequisite"]);
    repo.check(&["second"], &[]);
    repo.check(&["second", "main"], &[CLIENT]);
}

#[test]
fn catches_staged_unstaged_and_untracked_production_changes() {
    let repo = Repo::new();
    repo.add_law();
    repo.put(CLIENT, "fn changed() {}");
    repo.check(&["second"], &[CLIENT]);
    repo.git(&["add", CLIENT]);
    repo.check(&[], &[CLIENT]);
    repo.put(CLIENT, "fn bind() {}");
    repo.git(&["add", CLIENT]);
    let other = "crates/cli/src/a file.rs";
    repo.put(other, "fn new() {}");
    repo.check(&[], &[other]);
    fs::remove_file(repo.0.join(other)).unwrap();
    repo.check(&[], &[]);
}

#[test]
fn tests_inside_source_are_allowed_but_cannot_hide_shipped_code() {
    let repo = Repo::new();
    repo.add_law();
    let tests = r#"#[cfg(test)] mod scenarios { const LAW: &str = "second"; }"#;
    repo.put(CLIENT, &format!("fn bind() {{}} {tests}"));
    repo.registry(&format!("{AFTER} {tests}"));
    repo.check(&[], &[]);
    repo.registry(&format!("{AFTER} {tests} fn extra() {{}}"));
    repo.check(&[], &["laws/mod.rs"]);
    repo.registry(AFTER);
    repo.put(CLIENT, &format!("fn bind() {{}} {tests} fn extra() {{}}"));
    repo.check(&[], &[CLIENT]);
}

#[test]
fn checks_consumers_even_in_a_pr_without_a_new_law() {
    let repo = Repo::new();
    repo.put(CLIENT, "fn check() {\n    if law.name() == r#\"first\"# {} \n}");
    repo.check(&[], &["crates/frontend/src/lib.rs:2", "first", "registry"]);
    repo.put(CLIENT, r#"const TEMPLATE: &str = "-- @law first(x)";"#);
    repo.check(&[], &[CLIENT, "first"]);
}

#[test]
fn only_one_new_module_and_its_matching_registration_are_allowed() {
    let repo = Repo::new();
    repo.add_law();
    repo.check(&["typo"], &["typo"]);
    repo.registry(&AFTER.replace("second::Second", "first::First"));
    repo.check(&[], &["second"]);
    repo.registry(&AFTER.replace("Forms::Both", "Forms::Axiom"));
    repo.check(&[], &["laws/mod.rs"]);
    repo.registry(&AFTER.replace("Forms::Law", "first::FORMS"));
    repo.check(&[], &["laws/mod.rs"]);
    repo.registry(&AFTER.replace("mod second;", "mod second; mod third;"));
    repo.check(&[], &["third"]);
    repo.registry(BEFORE);
    repo.check(&["second"], &["second"]);
    repo.check(&[], &["second"]);
}

#[test]
fn disallows_cross_law_dependencies_and_private_lookups() {
    let repo = Repo::new();
    repo.add_law();
    repo.commit();
    for source in [
        "use super::first::First as Alias;",
        "use crate::laws::{first::First, second::Second};",
        "use super::{first as other, second::Second};",
        "fn indirect() { super::first::First::call(); }",
        r#"fn indirect() { registry.lookup("first"); }"#,
        "fn indirect() { vec![super::first::First::example()]; }",
    ] {
        repo.put(&format!("{LAWS}/second.rs"), source);
        repo.check(&["", "HEAD"], &["second.rs", "first"]);
    }
    repo.add_law();
    repo.put(CLIENT, r#"fn lookup() { call.get ("output"); }"#);
    repo.check(&["", "HEAD"], &[CLIENT, "output"]);
}

#[test]
fn rejects_dispatch_in_the_shared_generator_but_ignores_law_examples() {
    let repo = Repo::new();
    let sample = r#"fn example() { matches!(name, "first"); }"#;
    repo.put("crates/solver/tests/integration/first.rs", sample);
    repo.check(&[], &[]);
    for file in ["law_checks/sampled.rs", "law_checks/duck.rs", "fuzz/gen/schema.rs"] {
        let sampler = format!("crates/solver/tests/integration/{file}");
        repo.put(&sampler, sample);
        repo.check(&[], &[&sampler, "first"]);
        repo.put(&sampler, &format!("#[test] {sample}"));
        repo.check(&[], &[&sampler, "first"]);
    }
}

#[test]
fn test_modules_can_have_arbitrary_names_and_nested_files() {
    let repo = Repo::new();
    repo.add_law();
    repo.put(CLIENT, "fn bind() {} #[cfg(test)] mod cases;");
    repo.put("crates/frontend/src/cases.rs", "mod nested;");
    repo.put("crates/frontend/src/cases/nested.rs", r#"fn case() { example("second"); }"#);
    repo.check(&[], &[]);
    repo.put(CLIENT, "fn bind() {} #[cfg(unix)] mod cases;");
    repo.check(&[], &[CLIENT]);
}

#[test]
fn names_in_comments_identifiers_and_sql_data_are_not_dispatch() {
    let repo = Repo::new();
    repo.put(
        CLIENT,
        r#"
        #[doc = "first"]
        fn first() {
            let first = Kind::First;
            visit(ColumnName::new("output"), first);
            options.get("timezone");
        }
    "#,
    );
    repo.check(&[], &[]);
}

#[test]
fn finds_the_declared_spelling_and_evidence_key() {
    let repo = Repo::new();
    repo.put(
        &format!("{LAWS}/first.rs"),
        r#"impl Law for First {
        const DOC: LawDoc = LawDoc { name: "has_score" };
        const EVIDENCE: Evidence = Evidence::Operands { key: "operands_key", title: "Operands" };
    }"#,
    );
    for value in ["has_score", "operands_key"] {
        repo.put(
            CLIENT,
            &format!(r#"fn leak() {{ match name {{ "{value}" => bad(), _ => () }} }}"#),
        );
        repo.check(&[], &[CLIENT, value]);
    }
}

#[test]
fn rejects_aliased_and_wildcard_namespace_imports() {
    let repo = Repo::new();
    repo.add_law();
    for source in [
        "use super::*;",
        "use crate::laws as all; type Test = all::first::First;",
        "use crate::laws::{self as all}; type Test = all::first::First;",
    ] {
        repo.put(&format!("{LAWS}/second.rs"), source);
        repo.check(&[], &["second.rs", "sibling"]);
    }
}

#[test]
fn flags_key_literals_in_dispatch_and_argument_access() {
    let repo = Repo::new();
    repo.put(
        &format!("{LAWS}/first.rs"),
        r#"impl Law for First {
            const PARAMS: Params = Params { positional: &[Param::Column("target")] };
        }"#,
    );
    for source in [
        r#"call.get(("target"))"#,
        r#"self.call.get("target")"#,
        r#"format!("{:?}", call.get("target"))"#,
        r#"if let "target" = field {}"#,
        r#"axiom.with("target", value)"#,
        r#"if "target" == field {}"#,
        r#"match param { Param::Column("target") => bad(), _ => () }"#,
        r#"match field { "target" => bad(), _ => () }"#,
        r#"if let Param::Column("target") = input {}"#,
        r#"matches!(field, "target")"#,
    ] {
        repo.put(CLIENT, &format!("fn leak() {{ {source}; }}"));
        repo.check(&[], &[CLIENT, "target", "parameter"]);
    }
}

#[test]
fn legacy_help_and_sampler_cannot_gain_new_cases_or_copies() {
    let repo = Repo::new();
    let help = "crates/frontend/src/directives/help.rs";
    let sampler = "crates/solver/tests/integration/fuzz/sample.rs";
    let branch = r#"    if law == "first" {}"#;
    let before = format!("fn dispatch() {{\n{branch}\n}}");
    repo.put(sampler, &before);
    repo.put(help, r#"fn help() { if law == "second" {} }"#);
    repo.commit();
    repo.git(&["branch", "legacy"]);
    repo.check(&["", "legacy"], &[]);
    repo.put(sampler, &format!("fn dispatch() {{\n{branch}\n{branch}\n}}"));
    repo.check(&["", "legacy"], &[sampler, "first"]);
    repo.put(sampler, &before);
    repo.add_law();
    repo.check(&["second", "legacy"], &[help, "second"]);
}

#[test]
fn new_test_file_beside_a_law_is_not_another_law() {
    let repo = Repo::new();
    repo.add_law();
    repo.registry(&format!("{AFTER} #[cfg(all(unix, test))] mod cases;"));
    repo.put(&format!("{LAWS}/cases.rs"), r#"fn test() { run("second"); }"#);
    repo.put("CHANGELOG.md", "New law");
    repo.check(&[], &[]);
    repo.registry(&format!("{AFTER} #[cfg(any(unix, test))] mod cases;"));
    repo.check(&[], &["cases"]);
}

#[test]
fn a_missing_base_must_not_silently_skip_committed_changes() {
    let repo = Repo::new();
    repo.git(&["branch", "-m", "main", "trunk"]);
    repo.add_law();
    repo.put(CLIENT, "fn bad() {}");
    repo.commit();
    repo.check(&[], &["base", "SQLWS_LAW_BASE"]);
    repo.check(&["second", "trunk"], &[CLIENT]);
}

#[test]
fn a_generic_adapter_can_build_its_own_declared_arguments() {
    let repo = Repo::new();
    let adapter = "crates/laws/src/adapter.rs";
    let definition = r#"impl Law for Adapter {
        const PARAMS: Params = Params { options: &[Param::Flag("active")] };
    }"#;
    repo.put(adapter, &format!(r#"{definition} fn ok() {{ call.with("active", flag); }}"#));
    repo.check(&[], &[]);
    repo.put(adapter, &format!(r#"{definition} fn bad() {{ call.with("other", flag); }}"#));
    repo.check(&[], &[adapter, "other"]);
}

#[test]
fn parameter_names_can_overlap_sql_types_and_directive_keywords() {
    let repo = Repo::new();
    repo.put(
        CLIENT,
        r#"
        fn column_type(raw: &str) {
            match raw {
                "date" => date(),
                "text" => text(),
                _ => other(),
            }
            if raw == "date" || matches!(raw, "text") {}
            settings.get("date");
        }
        fn directive(name: &str) { match name { "bound" => parse(), _ => unknown() } }
    "#,
    );
    repo.commit();
    repo.add_law();
    repo.put(
        &format!("{LAWS}/second.rs"),
        r#"impl Law for Second {
            const PARAMS: Params = Params { positional: &[
                Param::Column("date"), Param::Column("text"), Param::Column("bound"),
            ] };
        }"#,
    );
    repo.check(&["second", "HEAD"], &[]);
}

#[test]
fn ci_uses_the_base_parent_of_the_tested_merge() {
    let repo = Repo::new();
    repo.add_law();
    repo.commit();
    repo.git(&["switch", "-q", "main"]);
    repo.put(CLIENT, "fn unrelated_base_change() {}");
    repo.commit();
    repo.git(&["switch", "-qc", "pr-merge"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "merge feature", "feature"]);
    let run = || {
        repo.command(env!("CARGO_BIN_EXE_check-law"))
            .env("SQLWS_LAW_BASE", "HEAD^1")
            .output()
            .unwrap()
    };
    let clean = run();
    assert!(clean.status.success(), "{}", String::from_utf8_lossy(&clean.stderr));
    assert!(String::from_utf8_lossy(&clean.stdout).contains("second"));
    repo.put(CLIENT, "fn leaked_change() {}");
    let failed = run();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains(CLIENT));
}

#[test]
fn a_law_can_share_its_name_only_with_the_subcommand_that_the_language_server_runs() {
    let repo = Repo::new();
    let worker = "crates/lsp/src/worker.rs";
    let run = r#"command.args(["check", "--schema"]).arg(path);"#;
    repo.put(
        &format!("{LAWS}/first.rs"),
        r#"impl Law for First {
            const DOC: LawDoc = LawDoc { name: "check" };
        }"#,
    );
    repo.put(worker, &format!("fn run() {{ {run} }}"));
    repo.check(&[], &[]);
    for leak in [
        r#"if law == "check" {}"#,
        r#"command.arg("check");"#,
        r#"command.args(["--schema", "check"]);"#,
        r#"command.args(["check", "check"]);"#,
        r#"command.envs(["check"]);"#,
        r#"law.args(["check"]);"#,
        r#"const LAW: &str = "check";"#,
    ] {
        repo.put(worker, &format!("fn run() {{ {run} {leak} }}"));
        repo.check(&[], &[worker, "hardcoded law \"check\""]);
    }
    repo.put(worker, &format!("fn run() {{ {run} }}"));
    repo.put(CLIENT, &format!("fn run() {{ {run} }}"));
    repo.check(&[], &[CLIENT, "hardcoded law \"check\""]);
}
