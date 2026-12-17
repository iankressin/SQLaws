# AGENTS.md

This repository is a static SQL verifier written in Rust. It lowers a defined SQL subset and user-declared laws into a relational IR and uses Z3 to either prove a law holds (within a bounded scope) or produce a minimal counterexample.

Read this entire file before modifying any code. Every rule here is mandatory.

---

## 1. Workspace Architecture & Ownership

The workspace is a strict dependency DAG enforced by `Cargo.toml`. Never bypass a boundary.

| Crate | Responsibility | Allowed Internal Deps | Forbidden External Deps |
| :--- | :--- | :--- | :--- |
| `crates/ir` | Pure domain types: schemas, relational IR, claims and probes, verification results, counterexamples | None | `sqlparser`, `z3`, `toml`, `clap`, `miette` |
| `crates/laws` | Law definitions: the `Law` trait, the registry, the `shared` module, probes and `holds` | `ir` | `sqlparser`, `z3`, `toml`, `clap`, `miette` |
| `crates/frontend` | SQL parsing (`sqlparser`), TOML schema loading, the directive grammar, binding laws and axioms through `laws`, lowering to `ir` | `ir`, `laws` | `z3`, `clap`, `comfy-table` |
| `crates/solver` | `ir` to Z3 encoding, bounded model checking, counterexample extraction | `ir`; `laws` in `[dev-dependencies]` only | `sqlparser`, `toml`, `clap` |
| `crates/sqlws-rs` | Rust verifier API, optional ORM adapters, verification of application and annotated SQL, structured reports | `ir`, `frontend`, `solver`, optional `macros` | `sqlws` (CLI), `clap`, `comfy-table`, `miette`, direct `sqlparser` or `z3` |
| `crates/macros` | Compile-time schema keys | `frontend` | `sqlws`, `sqlws-rs`, `sqlws-solver`, `z3` |
| `crates/node` | Native Node-API bindings, generated declarations and asynchronous verification | `sqlws-rs` | `sqlws` (CLI), direct `sqlws-solver`, `z3`, `clap`, `miette` |
| `crates/cli` | `sqlws` commands, file handling, JSON transport, diagnostics and terminal formatting | `sqlws-rs`, plus `ir` and `frontend` in `[dev-dependencies]` only | `sqlws-solver`, `sqlparser`, `z3` (direct) |
| `crates/lsp` | Language server: diagnostics, completion and hover over directives; runs the `sqlws` binary for checks | `ir`, `frontend` | `sqlws` (the cli crate), `sqlws-rs`, `sqlws-solver`, `z3`, `duckdb`, `comfy-table`, `clap`, `miette` |

### Where SQL support lives

* `crates/ir`: `RelationalExpression::{inputs, expressions, map_inputs, nodes, scanned_tables, max_rows}` and `ScalarExpression::{children, nodes, columns, conjuncts, try_map_columns}` are the only exhaustive walks. Other passes build on them and `match` per variant only where they make a SQL decision for each node. `AggOp { func, arg, distinct }` with `AggFunc::result` types every aggregate. `ColumnType { sql, typmod, collation }` describes every column, and `project_schema`, `join_schema`, `aggregate_schema` and `rename_schema` alone decide how modifiers propagate. `InDialect` prints expressions in a `SqlDialect`.
* `crates/frontend/src/lower`: `parse.rs` (PostgreSQL parser fixes and name rules), `select.rs` (the clause pipeline; each stage owns a `*_CLAUSES` list of rejected clauses), `analyze.rs` (column binding, opaque rejection, the collation check and type widening), `operators.rs` and `functions.rs` (tables keyed by operator and function name), `rewrite.rs` (syntax sugar into canonical forms).
* `crates/solver`: one `AggEncoder` per aggregate function over a shared `GroupView`. Relations carry the IR `OutputSchema`.

### Human-Owned Files (Hard Stop)
Do **not** edit any of the following without first presenting a written plan and receiving explicit human approval:
* Any file under `crates/ir/`
* Any file under `crates/laws/src/shared/`
* Any file under `crates/cli/tests/fixtures/laws/`
* Root `Cargo.toml` (especially `[workspace.lints]` and `[workspace.dependencies]`)
* `clippy.toml`, `deny.toml`, `rustfmt.toml`, `rust-toolchain.toml`
* `AGENTS.md`, `CODEOWNERS`, `.github/workflows/**`

### Adding a law

**One law per PR. Limit production changes to two files** ([ADR 0009](docs/adr/0009-laws-as-violation-queries.md)).

* In `crates/laws/src/laws/<name>.rs`, declare the parameters, define what counts as a violation and supply examples. Reuse shared helpers. Never import another law.
* In `crates/laws/src/laws/mod.rs`, add only the module declaration and one `REGISTRY` entry.

**Keep consumers generic.** Use registry metadata, claims and probes. Outside the law module and its registration, never special-case a law by name, parameter name or evidence key. This includes shared helpers, the frontend, IR, solver, CLI, language server and test generators.

**Add missing capabilities in a separate prerequisite PR.** Expose reusable facts or operations and leave the violation criteria to the law. Test the capability directly. The prerequisite must pass `just check` without the new law.

**Run `just check-law <name>` while building the law.** For a stack, pass the immediate parent as `just check-law <name> <parent-branch>` and run `SQLWS_LAW_BASE=<parent-branch> just check`. The check includes uncommitted changes. Test files, `#[cfg(test)]` code, documentation, fixtures and snapshots may accompany the law under the existing approval rules.

**Review the diff against the immediate base before opening the PR.** Check the contents of `mod.rs` and look for indirect dependencies the [static check](CONTRIBUTING.md#adding-a-law) cannot resolve. Split out any other production changes.

### Adding SQL support

Lower new syntax into existing IR unless its Z3 encoding has to differ ([ADR 0016](docs/adr/0016-lower-to-existing-ir.md)). Most constructs touch three to five files:

| The construct is | Change |
| :--- | :--- |
| Sugar for existing IR (`BETWEEN SYMMETRIC`, `IS DISTINCT FROM`, `NULLIF`) | A rule in `lower/rewrite.rs` and its arm in `lower/expr.rs` |
| An operator with existing semantics | A row in `lower/operators.rs` |
| A function the frontend recognises by name | A row in `lower/functions.rs` |
| A new aggregate function | An `AggFunc` variant and its `result` rule in `crates/ir/src/aggregate.rs`, an `AggEncoder` in `crates/solver/src/relational/aggregate.rs`, and a `functions.rs` row |
| A clause that is currently rejected | Remove its row from the stage's `*_CLAUSES` list and add the stage in `lower/select.rs` |
| A new column modifier | A `ColumnType` field and its propagation rule in `crates/ir/src/validate.rs` |

Then add a fixture `crates/cli/tests/fixtures/<feature>.sql` using the [fixture header and case table guide](docs/sql-test-cases.md). Add a row in `SQL_FEATURES` (`crates/frontend/src/reference.rs`) and copy it into the README between `<!-- sql:begin -->` and `<!-- sql:end -->`.

Number a new ADR when its PR merges, not when it opens, so that reordering a PR stack never renumbers ADRs.

---

## 2. Mandatory Workflow

1. **Plan first:** Before writing code, state concisely:
   * The exact files you intend to touch.
   * The invariant or behavior being added or changed.
   * How it will be tested.
2. **Keep diffs small and surgical:** Change one logical unit per task. Do not opportunistically refactor, rename, or reformat unrelated code.
3. **Never weaken guardrails to make a check pass:** Fix the underlying code instead of relaxing lints, tests, or thresholds.
4. **Verify before finishing:** Run `just check` and confirm zero errors and zero warnings.
5. **Use subagents where possible:** Use subagents to parallelize the most amount of work as possible

---

## 3. Code Clarity & Rust Standards

Write code optimized for fast human auditing, not cleverness.

* **Domain types over primitives:** Use newtypes and enums (`TableName`, `ColumnName`, `JoinType`) rather than raw `String`, `bool`, or integer flags.
* **Exhaustive matching:** Never use wildcard `_ =>` arms on project enums (`RelExpr`, `Expr`, `Law`, `SqlType`, etc.). Every variant must be handled explicitly.
* **Flat control flow:** Prefer early returns (`let ... else { return ...; }`, `?`) over deeply nested `if`/`match` blocks. Keep functions small enough to read on one screen (enforced by `clippy.toml`).
* **Deterministic collections only:** Use `BTreeMap` and `BTreeSet`. `HashMap` and `HashSet` are forbidden so IR serialization, snapshots, and Z3 constraint ordering remain deterministic.
* **Zero panics in library and CLI code:** Never use `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, or direct slice indexing (`slice[i]`) outside `#[cfg(test)]`.
* **Typed errors only:** Libraries (`ir`, `frontend`, `solver`) must expose structured `thiserror` enums. `anyhow` is forbidden workspace-wide. Use `miette` only at the `cli` presentation boundary.
* **Testable CLI output:** Do not call `println!` or `eprintln!`. Accept `mut out: impl std::io::Write` and write with `writeln!`.
* **No lint suppression via `#[allow]`:** `#[allow(...)]` is denied by the compiler. Only if a suppression is genuinely unavoidable, use `#[expect(clippy::..., reason = "...")]` and explicitly flag it in your final summary.
* **No unapproved dependencies:** Do not add new crates to any `Cargo.toml` without explaining why the standard library or existing workspace crates are insufficient and getting approval.
* **No `unsafe` code:** `unsafe` is forbidden workspace-wide.
* **Find the balance between local implementation and importing and external crate**: agents tend to reimplement a problem that already very well-solved by external crates. So you need to reason about the sized of the implementation, the risks for code readability and correctness, and make a decision.

---

## 4. Comment Policy (Strict Ban with One Exception)

**Code comments (`//`, `/* */`) are explicitly banned.** Code must be self-explanatory through clear naming, small functions, and explicit types.

### The Sole Exception
You may write a concise comment **only** on code that implements SQL semantics or edge cases that would not make sense without explaining the underlying SQL rule.

**Allowed:**
* `// SQL 3-valued logic: NULL = NULL evaluates to UNKNOWN, not TRUE; WHERE filters out UNKNOWN.`
* `// LEFT JOIN emits one row with NULL-padded right columns when no right-hand row satisfies the ON predicate.`
* `// SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.`
* `// SQL tables use bag (multiset) semantics: identical rows are distinct and must not be deduplicated unless DISTINCT is present.`

**Strictly Forbidden:**
* Narrating what Rust code does (`// iterate over columns`, `// return error if empty`, `// convert to BTreeMap`).
* Explaining refactors, fixes, or history (`// fixed bug from earlier`, `// faster than cloning`).
* Section banners (`// === Helpers ===`), commented-out code, or `// TODO` / `// FIXME` notes.
* Explaining Rust syntax, lifetimes, or library boilerplate.

If you feel tempted to write a comment outside of non-obvious SQL logic, extract a well-named helper function or enum variant instead.

---

## 5. Testing & Snapshot Discipline

* **Never silently accept snapshot changes:** Tests run with `INSTA_UPDATE=no`. If your change produces `.snap.new` files, do **not** run `cargo insta accept` or commit `.snap.new` files. Report the exact snapshot diff for human review.
* **Keep property-test regressions:** Never delete or ignore files under `proptest-regressions/`.
* **Respect SMT timeouts:** Tests run under `cargo-nextest` with strict timeouts. If a Z3 test hits a timeout, treat it as an encoding bug—never raise the timeout to hide it.
* **Prefer data-driven tests:** CLI behaviour lives in fixture headers (`-- check:`, with `.checks` sidecars when the error output quotes the query) run by `crates/cli/tests/cli_integration.rs`. Write repetitive tests as `(input, expected)` tables over the shared helpers (`crates/frontend/tests/frontend/common.rs`, `crates/solver/tests/integration/support`, the unit-test preludes).
* **Test SQL edge cases explicitly:** Whenever implementing or modifying SQL lowering or Z3 encoding, include tests covering `NULL` values, empty tables, and duplicate rows (bag semantics).

---

## 6. Definition of Done

A task is **not** complete until:
1. `just check` passes with exit code `0` (`fmt-check`, `lint`, `docs`, `test`, `policy`).
2. No unapproved changes were made to human-owned files.
3. No banned comments were introduced.
4. Your final response summarizes:
   * Files changed and why.
   * Any `#[expect(...)]` attributes added (if any).
   * Any pending `.snap.new` diffs awaiting human review (if any).
