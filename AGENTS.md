# AGENTS.md

Static SQL verifier written in Rust: lowers a defined SQL subset and user-declared laws into a relational IR and uses Z3 to prove laws (up to a row bound) or produce a minimal counterexample.

Read this entire file before modifying any code. Most mechanical rules (workspace crate boundaries, Clippy/rustfmt standards, zero panics, deterministic collections, typed library errors, `#[allow]`/`#[expect]` governance, comment prefixes, IR walk boundaries, manifest/CODEOWNERS hygiene, snapshot checks and timeouts) are enforced by `just check`. See [`docs/architecture.md`](docs/architecture.md) for the crate map and SQL-feature checklist.

---

## 1. Human-Owned Files (Hard Stop)

Do **not** edit any path listed in [`CODEOWNERS`](CODEOWNERS) without first presenting a written plan and receiving explicit human approval.

---

## 2. Mandatory Workflow

1. **Plan first:** Before writing code, state concisely:
   * The exact files you intend to touch.
   * The invariant or behavior being added or changed.
   * How it will be tested.
2. **Keep diffs small and surgical:** Change one logical unit per task. Do not opportunistically refactor, rename, or reformat unrelated code.
3. **Never weaken guardrails to make a check pass:** Fix the underlying code instead of relaxing lints, tests, allowlists, or thresholds.
4. **Verify before finishing:** Run `just check` and confirm zero errors and zero warnings.
5. **Use subagents where possible:** Parallelize independent work with subagents.

---

## 3. Adding Laws & SQL Support

* **Adding a law:** One law per PR, limited to `crates/laws/src/laws/<name>.rs` and its `REGISTRY` entry in `crates/laws/src/laws/mod.rs` ([ADR 0009](docs/adr/0009-laws-as-violation-queries.md)). Keep consumers generic; split missing capabilities into a prerequisite PR. Run `just check-law <name> [parent-branch]` (`SQLWS_LAW_BASE=<parent-branch> just check` in stacks) and review the diff for indirect dependencies the [static check](CONTRIBUTING.md#adding-a-law) cannot resolve.
* **Adding SQL support:** Lower new syntax into existing IR unless its Z3 encoding has to differ ([ADR 0016](docs/adr/0016-lower-to-existing-ir.md)). Follow [`docs/architecture.md`](docs/architecture.md) for module placement, fixtures, and ADRs.

---

## 4. Judgment Standards (Beyond `just check`)

* **Domain types over primitives:** Prefer newtypes and enums (`TableName`, `ColumnName`, `JoinType`) over raw `String`, `bool`, or integer flags.
* **Local code vs external crates:** Weigh implementation size, readability, and correctness before reimplementing well-solved problems locally—and explain why std/workspace crates are insufficient before asking to add a new crate to root `Cargo.toml`.
* **Comments:** `just check-policy` bans all non-doc comments except standalone `// SQL:` / `// PostgreSQL:` (and `// DuckDB:` under `tests/`). Use those only for non-obvious SQL semantics; never narrate Rust code or history.
* **Snapshots:** Never run `cargo insta accept`. If your change produces `.snap.new` files, report the exact diff for human review.
* **SMT timeouts:** Never raise timeouts to hide a slow Z3 test—treat timeouts as encoding bugs.
* **Tests:** Write repetitive tests as `(input, expected)` tables using the shared helpers (`crates/frontend/tests/frontend/common.rs`, `crates/solver/tests/integration/support`) and put CLI behaviour in fixture headers (`-- check:` / `.checks` in `crates/cli/tests/fixtures/sql/<group>/<feature>.sql`). Explicitly test `NULL` values, empty tables, and duplicate rows (bag semantics).

---

## 5. Definition of Done

A task is **not** complete until:
1. `just check` passes with exit code `0`.
2. No unapproved changes were made to files in [`CODEOWNERS`](CODEOWNERS).
3. Your final response summarizes:
   * Files changed and why.
   * Any `#[expect(...)]` attributes added (if any).
   * Any pending `.snap.new` diffs awaiting human review (if any).
