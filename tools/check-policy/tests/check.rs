#![cfg(test)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const ROOT_MANIFEST: &str = r#"[workspace]
members = ["crates/sample"]

[workspace.metadata.policy]
allowed-expects = [
  { path = "crates/sample/src/lib.rs", lint = "clippy::disallowed_methods" },
]
"#;

const MEMBER_MANIFEST: &str = r#"[package]
name = "sample"
version = "0.1.0"
edition = "2024"

[dependencies]
serde = { workspace = true }

[lints]
workspace = true
"#;

const SAMPLE_SRC: &str = r#"#[expect(clippy::disallowed_methods, reason = "test fixture")]
pub fn hello() {}
"#;

const CODEOWNERS: &str =
    "/Cargo.toml @owner\n/crates/*/Cargo.toml @owner\n**/proptest-regressions/** @owner\n";

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "policy-check-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let repo = Self(dir);
        repo.git(&["init", "-q", "-b", "main"]);
        repo.put("Cargo.toml", ROOT_MANIFEST);
        repo.put("CODEOWNERS", CODEOWNERS);
        repo.put("crates/sample/Cargo.toml", MEMBER_MANIFEST);
        repo.put("crates/sample/src/lib.rs", SAMPLE_SRC);
        repo.commit();
        repo.git(&["switch", "-qc", "feature"]);
        repo
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(&self.0)
            .env_remove("SQLWS_POLICY_BASE")
            .env_remove("SQLWS_LAW_BASE")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        cmd
    }

    fn git(&self, args: &[&str]) {
        let out = self
            .command("git")
            .args([
                "-c",
                "user.email=test@example.com",
                "-c",
                "user.name=Test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn put(&self, rel: &str, text: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    fn remove(&self, rel: &str) {
        fs::remove_file(self.0.join(rel)).unwrap();
    }

    fn commit(&self) {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "fixture"]);
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_check-policy")).args(args).output().unwrap()
    }

    fn check(&self, args: &[&str], expected: &[&str]) {
        let out = self.run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            out.status.success(),
            expected.is_empty(),
            "stdout:\n{stdout}\nstderr:\n{stderr}"
        );
        for snippet in expected {
            assert!(stderr.contains(snippet), "missing {snippet:?} in stderr:\n{stderr}");
        }
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn clean_repo_passes_all_policy_checks() {
    let repo = Repo::new();
    repo.check(&[], &[]);
}

#[test]
fn rejects_member_manifest_without_workspace_lints_or_with_overrides() {
    let repo = Repo::new();
    repo.put(
        "crates/sample/Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.check(&[], &["missing `[lints] workspace = true`"]);

    repo.put(
        "crates/sample/Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lints]\nworkspace = true\nrust.unsafe_code = \"allow\"\n",
    );
    repo.check(&[], &["must contain only `workspace = true`"]);
}

#[test]
fn rejects_non_workspace_and_banned_direct_dependencies() {
    let repo = Repo::new();
    repo.put(
        "crates/sample/Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nserde = \"1.0\"\n[lints]\nworkspace = true\n",
    );
    repo.check(&[], &["must use `workspace = true`"]);

    repo.put(
        "crates/sample/Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nhashbrown = { workspace = true }\n[lints]\nworkspace = true\n",
    );
    repo.check(&[], &["`hashbrown` is banned"]);

    repo.put("crates/sample/Cargo.toml", MEMBER_MANIFEST);
    repo.put(
        "Cargo.toml",
        &format!("{ROOT_MANIFEST}\n[workspace.dependencies]\nfast = {{ package = \"hashbrown\", version = \"0.15\" }}\n"),
    );
    repo.check(&[], &["[workspace.dependencies] `fast` (hashbrown) is banned"]);
}

#[test]
fn rejects_stale_codeowners_paths_and_uncovered_member_manifests() {
    let repo = Repo::new();
    repo.put("CODEOWNERS", "/Cargo.toml @owner\n/crates/*/Cargo.toml @owner\n/missing/ @owner\n");
    repo.check(&[], &["path `/missing/` does not match"]);

    repo.put("CODEOWNERS", "/Cargo.toml @owner\n");
    repo.check(&[], &["workspace manifest `crates/sample/Cargo.toml` is not covered"]);

    repo.put("CODEOWNERS", "/Cargo.toml @owner\n/crates/sample @owner\n");
    repo.check(&[], &[]);

    repo.put("CODEOWNERS", "/Cargo.toml @owner\n/crates/** @owner\n");
    repo.check(&[], &[]);
}

#[test]
fn rejects_unapproved_cfg_attr_inner_and_stale_expect_attributes() {
    let repo = Repo::new();
    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"one\")]\npub fn a() {}\n#[expect(clippy::too_many_lines, reason = \"two\")]\npub fn b() {}\n",
    );
    repo.check(&[], &["unapproved `#[expect(clippy::too_many_lines)]`"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#![expect(clippy::too_many_lines, reason = \"inner\")]\n#[expect(clippy::disallowed_methods, reason = \"one\")]\npub fn a() {}\n",
    );
    repo.check(&[], &["unapproved `#[expect(clippy::too_many_lines)]`"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"one\")]\n#[cfg_attr(all(), expect(clippy::too_many_lines, reason = \"hidden\"))]\npub fn a() {}\n",
    );
    repo.check(&[], &["unapproved `#[expect(clippy::too_many_lines)]`"]);

    repo.put("crates/sample/src/lib.rs", "pub fn a() {}\n");
    repo.check(&[], &["stale allowed-expects entry for crates/sample/src/lib.rs"]);
}

#[test]
fn runs_from_subdirectory_and_honors_explicit_base_and_env() {
    let repo = Repo::new();
    let out = repo
        .command(env!("CARGO_BIN_EXE_check-policy"))
        .current_dir(repo.0.join("crates/sample"))
        .env("SQLWS_POLICY_BASE", "")
        .env("SQLWS_LAW_BASE", "main")
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn rejects_deleted_proptest_regressions_and_removed_seeds_while_allowing_additions() {
    let repo = Repo::new();
    repo.git(&["switch", "-q", "main"]);
    repo.put(
        "crates/sample/proptest-regressions/fuzz.txt",
        "# comment\ncc 1111111111111111\ncc 2222222222222222\n",
    );
    repo.commit();
    repo.git(&["switch", "-q", "feature"]);
    repo.git(&["rebase", "-q", "main"]);

    repo.put(
        "crates/sample/proptest-regressions/fuzz.txt",
        "# comment\ncc 1111111111111111\ncc 2222222222222222\ncc 3333333333333333\n",
    );
    repo.check(&[], &[]);

    repo.put("crates/sample/proptest-regressions/fuzz.txt", "# comment\ncc 1111111111111111\n");
    repo.check(&[], &["removed proptest regression seed `cc 2222222222222222`"]);

    repo.remove("crates/sample/proptest-regressions/fuzz.txt");
    repo.check(&[], &["proptest regression file was deleted"]);
}

#[test]
fn allows_tagged_sql_comments_doc_comments_and_comment_like_strings() {
    let repo = Repo::new();
    repo.put(
        "crates/sample/src/lib.rs",
        r##"//! Module docs are allowed.
/// Function docs are allowed.
#[expect(clippy::disallowed_methods, reason = "test fixture")]
pub fn hello<'a>(_s: &'a str) -> &'static str {
    // SQL: 3-valued logic treats NULL = NULL as UNKNOWN.
    // Continuation lines in the same block do not repeat the tag.
    // PostgreSQL: unquoted identifiers fold ASCII letters to lowercase.
    let _sql = "/* @law unique(id) */ -- // not a comment";
    let _raw = r#"/* also not a comment */ // neither is this"#;
    let _ch = '\'';
    "ok"
}
"##,
    );
    repo.put(
        "crates/sample/tests/oracle.rs",
        "/** Doc block comment allowed. */\r\n// DuckDB: stores TIMESTAMPTZ in microseconds.\r\nfn test_oracle<'a>(_x: &'a str) { let _c = 'a'; }\r\n",
    );
    repo.check(&[], &[]);
}

#[test]
fn rejects_untagged_block_trailing_banner_and_todo_comments() {
    let repo = Repo::new();
    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    // iterate over columns\n}\n",
    );
    repo.check(&[], &["start with `// SQL: ` or `// PostgreSQL: `"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    // SQL without colon\n}\n",
    );
    repo.check(&[], &["start with `// SQL: ` or `// PostgreSQL: `"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    /* block comment */\n}\n",
    );
    repo.check(&[], &["block comments (/* ... */) are banned"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    let _x = 1; // SQL: trailing\n}\n",
    );
    repo.check(&[], &["trailing inline comments are banned"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    // SQL: TODO handle edge case\n}\n",
    );
    repo.check(&[], &["TODO/FIXME/HACK/XXX comments are banned"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    // SQL: === helpers ===\n}\n",
    );
    repo.check(&[], &["section banner comments are banned"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    /* outer /* nested */ */\n}\n",
    );
    repo.check(&[], &["block comments (/* ... */) are banned"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    /**/\n}\n",
    );
    repo.check(&[], &["block comments (/* ... */) are banned"]);

    repo.put(
        "crates/sample/src/lib.rs",
        "#[expect(clippy::disallowed_methods, reason = \"test fixture\")]\npub fn hello() {\n    // DuckDB: only allowed under tests/\n}\n",
    );
    repo.check(&[], &["start with `// SQL: ` or `// PostgreSQL: `"]);
}

#[test]
fn rejects_untyped_public_library_errors_while_allowing_typed_and_test_errors() {
    let repo = Repo::new();
    repo.put(
        "crates/ir/src/lib.rs",
        "pub fn ok_typed() -> Result<(), MyError> { Ok(()) }\n\
         #[cfg(test)]\n\
         mod tests { pub fn test_only() -> Result<(), String> { Ok(()) } }\n",
    );
    repo.check(&[], &[]);

    for path in ["crates/ir/src/lib.rs", "crates/sqlws-rs/src/lib.rs"] {
        let repo = Repo::new();
        repo.put(path, "pub fn bad_string() -> Result<(), String> { Ok(()) }\n");
        repo.check(&[], &["public library function `bad_string` returns `String` error"]);
    }

    let repo = Repo::new();
    repo.put(
        "crates/solver/src/lib.rs",
        "pub fn bad_str() -> Result<(), &'static str> { Ok(()) }\n",
    );
    repo.check(&[], &["public library function `bad_str` returns `&str` error"]);

    let repo = Repo::new();
    repo.put(
        "crates/frontend/src/lib.rs",
        "pub fn bad_box() -> Result<(), Box<dyn std::error::Error>> { Ok(()) }\n",
    );
    repo.check(&[], &["public library function `bad_box` returns `Box<dyn Error>` error"]);
}

#[test]
fn rejects_unlisted_exhaustive_ir_matches_including_local_imports_aliases_and_bindings() {
    let repo = Repo::new();
    repo.put(
        "crates/cli/src/lib.rs",
        "fn walk(e: ScalarExpression) {\n\
             use sqlws_ir::ScalarExpression::{Binary, Column, Literal, Unary};\n\
             match e {\n\
                 x @ Column(_) => {}\n\
                 Literal(_) => {}\n\
                 Unary { .. } => {}\n\
                 Binary { .. } => {}\n\
             }\n\
         }\n",
    );
    repo.check(&[], &["exhaustive match over ScalarExpression outside allowlisted"]);

    let repo = Repo::new();
    repo.put(
        "crates/cli/src/lib.rs",
        "use sqlws_ir::ScalarExpression as Expr;\n\
         fn walk(e: Expr) {\n\
             match e {\n\
                 Expr::Column(_) => {}\n\
                 Expr::Literal(_) => {}\n\
                 Expr::Unary { .. } => {}\n\
                 Expr::Binary { .. } => {}\n\
             }\n\
         }\n",
    );
    repo.check(&[], &["exhaustive match over ScalarExpression outside allowlisted"]);

    let repo = Repo::new();
    repo.put(
        "crates/ir/src/lib.rs",
        "fn walk(e: ScalarExpression) {\n\
             match e {\n\
                 ScalarExpression::Column(_) => {}\n\
                 ScalarExpression::Literal(_) => {}\n\
                 ScalarExpression::Unary(_) => {}\n\
                 ScalarExpression::Binary(_) => {}\n\
             }\n\
         }\n",
    );
    repo.check(&[], &[]);
}

#[test]
fn validates_adr_numbering_uniqueness_sequence_and_drafts() {
    let repo = Repo::new();
    repo.put("docs/adr/0000-template.md", "# Template\n");
    repo.put("docs/adr/0001-first.md", "# First\n");
    repo.put("docs/adr/0002-second.md", "# Second\n");
    repo.put("docs/adr/draft-pending.md", "# Draft\n");
    repo.check(&[], &[]);

    repo.put("docs/adr/0002-duplicate.md", "# Dup\n");
    repo.check(&[], &["duplicate ADR number 0002"]);

    repo.remove("docs/adr/0002-duplicate.md");
    repo.put("docs/adr/0004-gap.md", "# Gap\n");
    repo.check(&[], &["expected sequential ADR number 0003, found 0004"]);

    repo.remove("docs/adr/0004-gap.md");
    repo.put("docs/adr/bad-name.md", "# Bad\n");
    repo.check(&[], &["ADR filenames must start with `NNNN-`"]);
}
