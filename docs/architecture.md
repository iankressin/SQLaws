# Architecture & Extending SQL Support

## Workspace Crates

The workspace is a strict dependency DAG enforced by `deny.toml` and `just policy`.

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
| `tools/check-law` | Static law-isolation checker run by `just check-law` and `just policy` | None | — |
| `tools/check-policy` | Static workspace policy checker (manifests, `CODEOWNERS`, `#[expect]`, comments, typed errors, IR walk boundaries, ADRs, proptest regressions) | None | — |

## Where SQL Support Lives

* `crates/ir`: `RelationalExpression::{inputs, expressions, map_inputs, nodes, scanned_tables, max_rows}` and `ScalarExpression::{children, nodes, columns, conjuncts, try_map_columns}` are the only exhaustive walks. Other passes build on them and `match` per variant only in the SQL-decision modules allowlisted in `tools/check-policy/src/walks.rs`. `AggOp { func, arg, distinct }` with `AggFunc::result` types every aggregate. `ColumnType { sql, typmod, collation }` describes every column, and `project_schema`, `join_schema`, `aggregate_schema` and `rename_schema` alone decide how modifiers propagate. `InDialect` prints expressions in a `SqlDialect`.
* `crates/frontend/src/lower`: `parse.rs` (PostgreSQL parser fixes and name rules), `select.rs` (the clause pipeline; each stage owns a `*_CLAUSES` list of rejected clauses), `analyze.rs` (column binding, opaque rejection, the collation check and type widening), `operators.rs` and `functions.rs` (tables keyed by operator and function name), `rewrite.rs` (syntax sugar into canonical forms).
* `crates/solver`: one `AggEncoder` per aggregate function over a shared `GroupView`. Relations carry the IR `OutputSchema`.

## Adding SQL Support

Lower new syntax into existing IR unless its Z3 encoding has to differ ([ADR 0016](adr/0016-lower-to-existing-ir.md)). Most constructs touch three to five files:

| The construct is | Change |
| :--- | :--- |
| Sugar for existing IR (`BETWEEN SYMMETRIC`, `IS DISTINCT FROM`, `NULLIF`) | A rule in `lower/rewrite.rs` and its arm in `lower/expr.rs` |
| An operator with existing semantics | A row in `lower/operators.rs` |
| A function the frontend recognises by name | A row in `lower/functions.rs` |
| A new aggregate function | An `AggFunc` variant and its `result` rule in `crates/ir/src/aggregate.rs`, an `AggEncoder` in `crates/solver/src/relational/aggregate.rs`, and a `functions.rs` row |
| A clause that is currently rejected | Remove its row from the stage's `*_CLAUSES` list and add the stage in `lower/select.rs` |
| A new column modifier | A `ColumnType` field and its propagation rule in `crates/ir/src/validate.rs` |

Then add a fixture `crates/cli/tests/fixtures/sql/<group>/<feature>.sql` using the [fixture header and case table guide](sql-test-cases.md). Add a row in `SQL_FEATURES` (`crates/frontend/src/reference.rs`) and copy it into `README.md` between `<!-- sql:begin -->` and `<!-- sql:end -->` (verified by `readme_sql_table_equals_the_generated_reference`).

## ADRs

Draft a new ADR as `docs/adr/draft-<slug>.md` while its PR is open and assign the next sequential `NNNN-<slug>.md` number when the PR merges so reordering a PR stack never renumbers ADRs. `just check-policy` enforces unique, sequential numbering. Because `/docs/adr/` is listed in `CODEOWNERS`, get plan approval before creating or editing ADRs.
