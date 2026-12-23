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

* `crates/ir`: `RelationalExpression::{inputs, expressions, map_inputs, nodes, scanned_tables, max_rows}` and `ScalarExpression::{children, nodes, columns, conjuncts, try_map_columns}` are the only exhaustive walks. Other passes build on them and `match` per variant only in the SQL-decision modules allowlisted in `tools/check-policy/src/walks.rs`. `AggOp { func, arg, distinct }` with `AggFunc::result` types every aggregate. `ColumnType { sql, typmod, collation }` describes every column, and `project_schema`, `join_schema`, `union_all_schema`, `aggregate_schema` and `rename_schema` alone decide how modifiers propagate. `InDialect` prints expressions in a `SqlDialect`.
* `crates/frontend/src/lower`: `parse.rs` (tokenization, parser invocation and name resolution using the selected dialect), `select.rs` (the clause pipeline; each stage owns a `*_CLAUSES` list of rejected clauses), `set_operation.rs` (UNION, INTERSECT and EXCEPT: matching the columns of both branches and lowering to `UnionAll`, `Distinct`, and semi or anti joins), `analyze.rs` (column binding, opaque rejection, the collation check and type widening), `operators.rs` and `functions.rs` (tables keyed by operator and function name), `rewrite.rs` (syntax sugar into canonical forms).
* `crates/solver`: one `AggEncoder` per aggregate function over a shared `GroupView`. Relations carry the IR `OutputSchema`.

## Adding a SQL dialect

The [dialect contract](adr/draft-sql-dialects.md) starts at schema load. The optional
`[session].dialect` selects one immutable `Dialect`. Omission and schema-free
APIs keep PostgreSQL behavior. Unknown names and incompatible settings are errors.
Use `SchemaSpec::lower_sql` when a schema is available. The same selection drives
directive scanning, axiom binding, references, descriptors, application parameters
and editor diagnostics. Clients pass through the schema and need no registry.

| Decision | Shared implementation | Dialect selection or restriction |
| --- | --- | --- |
| SQL text | Token spans, one query, clause checks | Parser, token repairs, identifier rules, reserved words and placeholder syntax |
| Names | Scopes, aliases, ambiguity and collision checks | Search path or one checked catalog and default schema |
| Relations | Bags, projection, filtering, joins, grouping, DISTINCT and ordered limits | Ordering defaults, limit syntax, merged columns and CTE or subquery forms |
| Values | Three-valued predicates, NULL propagation and type validation | Casts, literal parsing, widening, aggregates and input bounds |
| Extended expressions | Existing IR rewrites where equivalent | Opt into arithmetic, patterns, ranges, temporal literals, intervals and division checks only when modeled |
| Verification | Scoped laws, references, counterexamples and the Z3 encoding | The frontend supplies value requirements for cells and parameters. `sqlws-rs` translates them into `InputDomain`. |

For example, a dialect with anonymous parameters and a different default for
descending keys can start with the following definition in
`crates/frontend/src/dialects/example.rs`. Supply its parser, input requirements,
support rows and conformance tests in that module.

```rust
pub(super) static DEFINITION: Definition = Definition {
    descending_nulls: NullPlacement::First,
    ..Definition::standard(&ExampleParser, INPUTS, SUPPORT)
};
```

Append `example` to `register_dialects!(...)` in `dialects/mod.rs`. Registration
creates the module, selector and support entry. A dialect cannot inherit another
dialect's behavior. Add missing shared capabilities in a prerequisite change.
Keep engine names out of consumers, laws and the IR. The IR's `SqlDialect`
controls rendering only.

`just check-policy` checks registration and restricts new dialects to those
two production files relative to the parent branch. Include a pinned engine
version and offline cases for explicit and implicit defaults, type boundaries,
NULLs, duplicate rows, ties, empty input and unsupported forms. Run stacked
checks against the parent revision and compare the original PostgreSQL cases
with both omitted and explicit selection.

## Adding SQL Support

Lower new syntax into existing IR unless its Z3 encoding has to differ ([ADR 0016](adr/0016-lower-to-existing-ir.md)). Most constructs touch three to five files:

| The construct is | Change |
| :--- | :--- |
| Sugar for existing IR (`BETWEEN SYMMETRIC`, `IS DISTINCT FROM`) | A rule in `lower/rewrite.rs` and its arm in `lower/expr.rs` |
| An operator with existing semantics | A row in `lower/operators.rs` |
| An expression that returns one of several values (`CASE`, `COALESCE`, `NULLIF`) | A `Conditional` variant and its type rules in `lower/coalesce.rs`, and its lowering in `lower/case.rs` |
| A function the frontend recognises by name | A row in `lower/functions.rs` |
| A new aggregate function | An `AggFunc` variant and its `result` rule in `crates/ir/src/aggregate.rs`, an `AggEncoder` in `crates/solver/src/relational/aggregate.rs`, and a `functions.rs` row |
| A clause that is currently rejected | Remove its row from the stage's `*_CLAUSES` list and add the stage in `lower/select.rs` |
| A new column modifier | A `ColumnType` field and its propagation rule in `crates/ir/src/validate.rs` |

Then add a fixture `crates/cli/tests/fixtures/sql/<group>/<feature>.sql` using the [fixture header and case table guide](sql-test-cases.md). Update the support metadata of the affected dialects and copy the resulting `sql_reference_table()` from `crates/frontend/src/reference.rs` into `README.md` between `<!-- sql:begin -->` and `<!-- sql:end -->` (verified by `readme_sql_table_equals_the_generated_reference`).

## ADRs

Draft a new ADR as `docs/adr/draft-<slug>.md` while its PR is open and assign the next sequential `NNNN-<slug>.md` number when the PR merges so reordering a PR stack never renumbers ADRs. `just check-policy` enforces unique, sequential numbering. Because `/docs/adr/` is listed in `CODEOWNERS`, get plan approval before creating or editing ADRs.
