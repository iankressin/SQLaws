# ADR 0009: Laws as violation queries

* Status: Proposed
* Date: 2026-12-08

## Context

`sqlws` has three laws (`unique`, `not_null`, `preserves_sum`) and three axioms (`unique`,
`not_null`, `foreign_key`). A new law today touches:

* `frontend`: `ParsedLaw`, a `LawParser` method and an arm of `parse_law`
  (`crates/frontend/src/directives/mod.rs`), then `resolve_law`
  (`crates/frontend/src/prepare.rs`).
* `ir`, which is human-owned: `enum Law` (`crates/ir/src/law.rs`), `Display for Law`
  (`crates/ir/src/display.rs`) and `validate_law` (`crates/ir/src/validate/spec.rs`).
* `solver`: `encode_law_violation` (`crates/solver/src/encode/mod.rs`).
* The test oracle: `evaluate_law` (`crates/solver/tests/integration/oracle/eval.rs`).
* The fuzzer: `laws_strategy` (`crates/solver/tests/integration/fuzz/gen/schema.rs`).
* The law table in `README.md`.

The compiler forces `resolve_law`, `Display`, `validate_law`, `encode_law_violation` and
`evaluate_law`, because each matches on an enum. Nothing checks the two error strings in
`parse_law` that list every law name by hand, `laws_strategy` (a law left out is never fuzzed)
or the README.

A law that should also work as an axiom repeats the work in `enum Axiom`
(`crates/ir/src/schema.rs`), `RawAxiomSpec` (`crates/frontend/src/schema.rs`), `validate_axiom`
and `encode_axiom`. `unique` and `not_null` already exist twice.

The laws we plan to add fall into these kinds:

* Per-key totals: `preserves_count`, `at_most_once` and `at_least_once`, with
  `by = (in_key -> out_key)`.
* Filters: `filtered = true` counts only the rows that pass the query's own `WHERE`.
* SQL conditions: `check(<predicate>)`.
* Pair tests: `no_overlap` and `determines`.
* Laws about a second query file: `with = other.sql` and `same_as(other.sql)`.
* Every law as an axiom, with the same name and fields in `[[axioms]]`.

We rejected keeping a Z3 encoder per law, as today. Each law adds a variant to `ir`, a formula
written by hand in the solver and a second statement in the oracle, and its axiom form adds them
again.

We also rejected a closed set of forms in `ir` (a row test, a pair test, a comparison of
totals), each with one encoder. `by`, `filtered`, `with`, `same_as` and `check` would each need
a new form or option, with arms in `ir`, the solver and the oracle. And once a form may range
over a derived relation, "every row passes" means "this query returns no rows". The forms turn
into violation queries, so we start there.

## Decision

### A law is a query for its violations

We will lower every law to **claims**. A claim lists **probes**. A probe is a relational plan
whose rows are the violations, plus the sentence to print from a violating row, such as
`key hash = "s0": output says 1, transactions has 0 rows`.

A law binds at a site: the query's output for `-- @law`, a named table for `[[axioms]]`. The
solver encodes each probe with the existing `encode_rel`, over the query's symbolic input
tables. For a law it asserts that some probe row exists. For an axiom it asserts that none does.
The same claim serves both, and the solver and the CLI know no law names.

This works because `encode_rel` makes no Z3 constants; only input allocation and decimal
refinement in `crates/solver/src/encode/` do. A probe can therefore encode the query again and
reach the same symbolic rows.

### A fifth crate, `sqlws-laws`

We will add `sqlws-laws` in `crates/laws`. It depends on `sqlws-ir` and `thiserror` only.

```text
ir <- laws <- frontend <- cli
ir <- solver            <- cli
laws <- solver   (dev-dependency only)
```

Only `sqlws-frontend` may depend on it in shipped code. `sqlws-solver` reaches it in tests only,
where DuckDB (ADR 0003) runs each law's probes.

### One file per law

Each law is one file, `crates/laws/src/laws/<name>.rs`, and one line in the registry,
`crates/laws/src/laws/mod.rs`. The file implements one trait, whose names are all new:

```rust
pub(crate) trait Law: Sized {
    const DOC: LawDoc;
    const PARAMS: Params;
    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError>;
    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError>;
    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError>;
    fn candidates(site: &Site<'_>) -> Vec<Call>;
    fn examples() -> Vec<Example>;
}
```

`probes` builds the violation queries. `holds` states the law a second time, in plain Rust over
rows. `candidates` lists the calls worth trying at a site, for the fuzzer. `examples` gives
small datasets with the verdict each must get.

The registry holds a second kind of entry, the shorthand. A shorthand, such as `grain`, expands
to other laws by name, and each part reports on its own.

A law declares its parameters once, in `PARAMS`. That list gives the directive syntax
(`preserves_count(transactions -> tx_count, by = (block_hash -> hash))`), the `kind`-tagged
`[[axioms]]` fields (`kind = "preserves_count"`, `input_table`, `output_table`, `output_column`,
`by`), the README row and the printed label. `unique`, `not_null` and `foreign_key` declare
today's field names, so today's `schema.toml` files keep loading.

### The `shared` module

Shared logic lives in `crates/laws/src/shared/`:

* `logic.rs`: `TwoValued` predicates such as `same`, `is_true` and `is_null`.
* `totals.rs`: `Totals`, row counts and sums for the whole table or per key.
* `options/`: `filtered`, `by` and `with`, one file each, with its plan side and reference side.
* `keys.rs`: `missing`, an anti-join through a literal marker column.
* `pairs.rs`: `two_rows`, two different row instances.
* `world.rs`: cell helpers for `holds`.

`shared` has three rules:

* A law opts into an option by listing its parameter. The driver rejects any argument the law
  did not read.
* Laws never import each other. A law file exports only its registry entry; shared code goes in
  `shared`.
* Filters and join conditions in `shared` accept only `TwoValued`, so `NOT (a = b)` over nullable
  columns does not compile.

`Totals` holds the hardest plan, per-key totals, once: two `LEFT JOIN` probes over grouped
sides, for keys the input has and for keys only the output has. NULL keys form one group, as in
`GROUP BY`, and a NULL or missing total reads as 0. With `kept_groups = true` the first probe is
an `INNER JOIN`, so the law compares only the keys that the output has. `same_as` is this plan
with every column as the key.

### The `Host` port

`frontend` implements one trait that `sqlws-laws` defines:

```rust
pub trait Host {
    fn relation(&self, name: &TableRef) -> Result<Relation, HostError>;
    fn predicate(&self, sql: &SqlText, over: &Relation) -> Result<ScalarExpression, HostError>;
    fn query(&self, path: &QueryPath) -> Result<Relation, HostError>;
}
```

`relation` gives a table's rows, `predicate` lowers the SQL condition of `check`, and `query`
loads the second file for `with` and `same_as`. The text grammar stays in `frontend`, where ADR
0001 puts parsing. A directive is `name(arg, key = value, a -> b)`; the body of `check` is SQL.

### Changes to `crates/ir`

`ir` gains the types below. `VerificationSpec` exists today and changes two fields; the rest,
and `LawName`, are new.

```rust
pub struct Claim { pub label: ClaimLabel, pub probes: Vec<Probe> }
pub struct ClaimLabel {
    pub law: LawName,
    pub text: String,
    pub part_of: Option<String>,
    pub on: Option<TableName>,
}
pub struct Probe { pub rows: RelationalExpression, pub says: Message }
pub struct Message(pub Vec<Piece>);
pub enum Piece { Text(String), Value(ColumnName), Count(ColumnName) }

pub struct VerificationSpec {
    pub catalog: Catalog,
    pub axioms: Vec<Claim>,
    pub laws: Vec<Claim>,
    pub max_bound: VerificationBound,
}

pub struct ClaimResult { pub label: ClaimLabel, pub outcome: Outcome }
pub enum Outcome {
    Proven { bound: VerificationBound, uses: Vec<ClaimLabel> },
    Violated { counterexample: Counterexample, witness: Witness },
}
pub struct Witness { pub probe: usize, pub row: Row }
pub enum Warning { NeverReturnsRows { bound: VerificationBound } }
```

`ir` loses `enum Law`, `enum Axiom`, `LawResult` and `VerificationOutcome`, and with them
`validate_law`, `validate_axiom` and both `Display` impls. We add no relational node now: when
we build `with`, we will choose between a third side in `Totals` and a `UnionAll` node.

### Reports

The claim types carry what the CLI prints:

* A failure prints the probe's `Message`, filled from the `Witness` row. `Piece::Count` prints
  a NULL total as 0.
* A pass lists in `uses` the axioms the proof needed. At first it lists `[[axioms]]` entries
  only, and the output says so.
* `Warning::NeverReturnsRows` marks a pass on a query that can return no row.
* Behind a flag, off by default, a failure also suggests up to three axioms that together make
  the law pass, marked "only if your data holds this". The search stops after a fixed number
  of solver calls.

### Checks

Each law gets three independent checks:

1. Z3 on the probes. This ships.
2. DuckDB runs the same probes as SQL, through the test renderer in
   `crates/solver/tests/integration/fuzz/sql_render.rs`. This tests the solver.
3. `holds`, plain Rust over rows, which sees no plans. A test compares it with check 2 on
   thousands of sampled datasets, without Z3. This tests the law's definition.

We will also require:

* Examples with an empty table, a NULL in a column the law reads and a duplicate row. A test
  checks that the data has each property. Each example runs through all three checks.
* A human-owned fixture per law with its must-pass and must-fail cases, so one change cannot
  alter both a law and the cases that test it.
* Fuzz candidates drawn from the registry. A law that offers none fails a test.

### Law meanings

| Law or option | Meaning |
| --- | --- |
| `filtered` | Keeps each `WHERE` condition that reads only that table; excuses nothing else. We refuse it when the query reads the table twice, inside an axiom, or with `with`. |
| `kept_groups` | Compares only the key groups that the output has, so a group that `LIMIT` or `HAVING` drops does not fail. It does not promise that any group is there: an empty output passes. An output key that the input lacks is still compared with 0. We refuse it without `by`. An axiom takes it too. |
| `at_most_once`, `at_least_once` | Count comparisons. They take `-> output_column`, `filtered` and `by`, like `preserves_count`. |
| `no_overlap` | Ranges are half-open, `[start, end)`. An empty range `[x, x)` overlaps nothing, as in PostgreSQL. An inverted range and a range with a NULL bound also overlap nothing. Add `check` and `not_null` where those should fail. |
| `grain` | Expands to plain `unique` on its columns and `not_null` on each. One result line per part, tagged with `grain`. |
| `with` | All four totals laws take it. Only the columns the law reads must exist in both files. Paths are relative to the folder of `schema.toml`. The other file's laws run only when the user passes that file too. |
| `same_as` | Matches columns by position and type. It has no axiom form; `kind = "same_as"` fails with an error that says so. |
| `copies` | Two matching source rows that disagree make the law fail. |
| `determines` | NULL keys form one group, and NULL differs from any value. |
| `finite` | NULL fails. |

### Out of scope

* `@builds` and the folder check. We do not block them. Law code asks `Host::relation` for a
  table's rows and never writes `Scan`, so a table can later stand for a query's result. A law
  has the same fields in both forms, so a law proven on a query can be written out as an axiom
  on the table that query builds.
* `session_independent`.
* Row tracking. No law follows a row from input to output.

### Migration

`just check` passes after each step.

1. `ir` gains the claim and result types. The solver turns today's `Law` and `Axiom` into probes
   in a private function, and reads text literals from the probes as well as the query (today
   `TextDomain::from_plan` reads the query alone). The old oracle and fuzzer stay. A test
   proves that old and new formulas agree: for every fuzz case, `old XOR new` is UNSAT. We time
   the suite.
2. We create `sqlws-laws` with `unique`, `not_null`, `preserves_sum` and `foreign_key`, each
   with `holds` and examples. The new reference checks run beside `evaluate_law`.
3. `frontend` binds directives and `[[axioms]]` through the crate. We delete `enum Law`,
   `enum Axiom`, `ParsedLaw`, `RawAxiomSpec`, `evaluate_law` and `laws_strategy`.
4. We add laws in this order: `preserves_count` with `filtered`; `by`; `check` as law and
   axiom; `foreign_key` as a law; `copies`; `no_overlap`; `at_most_once` and `at_least_once`;
   `covers` and `determines`; `finite`; `grain`; `with`; `same_as`.

## Consequences

* A law built from `shared` pieces touches its own file, one line in `laws/mod.rs`, its README row
  and its fixture, and nothing in `ir`, `frontend`, `solver`, `cli`, the oracle or the fuzzer.
  Tests force the registry line and the README row; `CODEOWNERS` review covers the fixture.
* A bug in `shared` reaches every law that uses that piece, so `CODEOWNERS` guards `shared`.
* Formulas grow. Times are medians of three runs on a laptop, in seconds, for a proof up to the
  bound. Bound 3 is the default.

  | Case, proven | Bound 3 | Bound 5 |
  | --- | --- | --- |
  | Today's `unique` law on a join output | 0.006 | 0.029 |
  | `unique` as a grouped count, same query | 0.007 | 0.031 |
  | Per-key count over a grouped `LEFT JOIN` | 0.32 | 3.8 |
  | Per-key sum, same query | 0.34 | 1.7 |
  | `same_as` of that query with itself | 0.17 | 0.93 |
  | Per-key count, its three axioms as probes | 0.31 | 4.0 |
  | A count axiom between two base tables, proving a total | 0.093 | 11.8 |

  Violated cases return in under 0.15 s. `unique`, `not_null` and `foreign_key` axioms written
  as probes cost about the same as today's. A count axiom grows fastest: at bound 5 it nears
  the 15 s at which nextest marks a test slow (`.config/nextest.toml`).
* Count and sum axioms get little fuzzing in the proven direction: random data rarely satisfies
  them, and the sampler gives up after ten tries per target
  (`crates/solver/tests/integration/fuzz/sample.rs`). Drawing valid datasets from Z3 is later
  work.
* `finite` has two checks, not three: DuckDB's `DECIMAL` holds no `NaN` or infinity.
* Three things break, once. `--format json` changes shape in a minor release, with no version
  field: `{"law": {"PreservesSum": {...}}}` becomes a `ClaimLabel`. Error texts for
  malformed `[[axioms]]` change. The SMT-LIB2 snapshots under `crates/solver/tests/snapshots/`
  change, and wait for review as `.snap.new` files.
* This ADR changes files that `CODEOWNERS` guards:
  * `crates/ir`: the types above.
  * ADR 0001: four crates become five.
  * `AGENTS.md`: the crate table, and an exception to exhaustive matching on `Law` for the
    registry.
  * Root `Cargo.toml`: the new member and workspace dependency.
  * `deny.toml`: `sqlws-laws` with `wrappers = ["sqlws-frontend", "sqlws-solver"]`.
  * `CODEOWNERS`: `crates/laws/src/shared/` and the law fixtures.
  * `justfile`: a `just policy` recipe, like `oracle-isolation`, that fails if the shipped
    graph of `sqlws-solver` lists `sqlws-laws`.
* Mechanical enforcement:
  * Cargo, the `deny.toml` rule and the `just policy` recipe hold the crate graph to the one
    drawn above. `CODEOWNERS` covers `shared` and the fixtures.
  * The `TwoValued` type stops a probe from dropping rows through a NULL comparison. Private
    law types stop one law from using another.
  * Tests require every law file in the registry, its README row, the three kinds of example,
    an example for each listed option, fuzz candidates, and agreement between `holds` and the
    probes without Z3.
  * nextest's slow-timeout bounds formula size; `AGENTS.md` treats a timeout as an encoding bug.
