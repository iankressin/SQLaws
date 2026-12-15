# sqlws

Catch SQL logic bugs before a query ever touches your database.

Add `-- @law` invariants as plain SQL comments above a PostgreSQL `SELECT`, point `sqlws` at your `schema.toml`, and Z3 either proves every law holds for all valid databases up to `N` rows per table or prints the smallest input tables that break it. Because `-- @law` lines are standard SQL comments, your `.sql` files still run unmodified in PostgreSQL, `psql`, dbt, or your application code. No database server and no fixture data required.

[Try It in 60 Seconds](#try-it-in-60-seconds) · [Bugs It Catches](#bugs-it-catches) · [Daily Workflow](#daily-workflow) · [Reference](#reference) · [How Verification Works](#how-verification-works)

---

## One Bug Your Tests Probably Missed

Suppose you want each order's total amount and payment count. A `LEFT JOIN` with `GROUP BY o.order_id` passes staging tests where every order has one payment, and `order_id` stays unique and non-null:

```sql
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, SUM(o.amount) AS total_amount, COUNT(p.payment_id) AS payment_count
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
GROUP BY o.order_id
```

Run `sqlws`:

```sh
sqlws check --schema schema.toml order_report.sql
```

```text
==> order_report.sql (bound: 3)
PASS  unique(order_id)  [proven up to 3 rows/table]
PASS  not_null(order_id)  [proven up to 3 rows/table]
FAIL  preserves_sum(public.orders.amount -> total_amount)  [counterexample found: 4 input rows]
  Violation: SUM(total_amount) = 1, SUM(public.orders.amount) = 0
  Input table: public.orders (2 rows)
  ┌──────────┬────────┐
  │ order_id ┆ amount │
  ╞══════════╪════════╡
  │ 0        ┆ 1      │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌┤
  │ -1       ┆ -1     │
  └──────────┴────────┘
  Input table: public.payments (2 rows)
  ┌────────────┬──────────┐
  │ payment_id ┆ order_id │
  ╞════════════╪══════════╡
  │ 0          ┆ 0        │
  ├╌╌╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌┤
  │ 0          ┆ 0        │
  └────────────┴──────────┘
  Query output (2 rows)
  ┌──────────┬──────────────┬───────────────┐
  │ order_id ┆ total_amount ┆ payment_count │
  ╞══════════╪══════════════╪═══════════════╡
  │ 0        ┆ 2            ┆ 2             │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌┤
  │ -1       ┆ -1           ┆ 0             │
  └──────────┴──────────────┴───────────────┘
```

`unique` and `not_null` both pass, which is why row-key checks alone miss this. When `order_id = 0` has two payments, the join repeats the order row before `SUM` runs, doubling `amount = 1` into `total_amount = 2`.

Pre-aggregate `payments` in a CTE and tighten the law to check every order individually with `by = order_id`:

```sql
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount, by = order_id)
WITH payment_counts AS (
  SELECT order_id, COUNT(payment_id) AS payment_count
  FROM payments
  GROUP BY order_id
)
SELECT o.order_id, o.amount AS total_amount, pc.payment_count
FROM orders o
LEFT JOIN payment_counts pc ON o.order_id = pc.order_id
```

```text
==> order_report.sql (bound: 3)
PASS  unique(order_id)  [proven up to 3 rows/table]
PASS  not_null(order_id)  [proven up to 3 rows/table]
PASS  preserves_sum(public.orders.amount -> total_amount, by = order_id)  [proven up to 3 rows/table]
```

Exit code `0`.

---

## Try It in 60 Seconds

### 1. Install

Requires Rust 1.93+.

```sh
cargo install --locked sqlws
```

On macOS (arm64/x64) and glibc Linux (glibc 2.38+, x64/arm64), `cargo install --locked sqlws` downloads a prebuilt static `libz3` automatically, so you do not need a system Z3 installation or C++ build.

<details>
<summary>Build from source, GitHub download rate limits, or offline Z3</summary>

Clone the repository and build the release binary (`rustup` picks up `rust-toolchain.toml` automatically):

```sh
git clone https://github.com/iankressin/sqlws.git
cd sqlws
cargo build --release --bin sqlws
export PATH="$PWD/target/release:$PATH"
```

* If you hit GitHub's 60 req/hr unauthenticated rate limit while downloading `libz3` on a cold build, set `READ_ONLY_GITHUB_TOKEN`.
* If linking fails with `Invalid archive terminator` for `libz3.a`, run `cargo clean -p z3-sys` and rebuild.
* For offline builds from source with `cmake` and a C++ compiler, run `cargo build -p sqlws-solver --no-default-features --features vendored-z3` (never pass `--all-features`). See [`CONTRIBUTING.md`](https://github.com/iankressin/sqlws/blob/main/CONTRIBUTING.md).

</details>

### 2. Run a self-contained check (works in any directory)

Paste this block into any terminal to create `schema.toml` and `order_report.sql` and watch `sqlws` catch the double-counting bug (expect exit code `1`):

```sh
mkdir -p try-sqlws && cd try-sqlws

cat <<'EOF' > schema.toml
[[tables]]
name = "orders"
columns = [
  { name = "order_id", type = "int", nullable = false },
  { name = "amount", type = "int", nullable = false },
]

[[tables]]
name = "payments"
columns = [
  { name = "payment_id", type = "int", nullable = false },
  { name = "order_id", type = "int", nullable = false },
]

[[axioms]]
kind = "unique"
table = "orders"
columns = ["order_id"]
EOF

cat <<'EOF' > order_report.sql
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, SUM(o.amount) AS total_amount, COUNT(p.payment_id) AS payment_count
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
GROUP BY o.order_id
EOF

sqlws check --schema schema.toml order_report.sql
```

Now replace `order_report.sql` with the pre-aggregated CTE and verify again (expect exit code `0`, all three laws proven up to 3 rows per table):

```sh
cat <<'EOF' > order_report.sql
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount, by = order_id)
WITH payment_counts AS (
  SELECT order_id, COUNT(payment_id) AS payment_count
  FROM payments
  GROUP BY order_id
)
SELECT o.order_id, o.amount AS total_amount, pc.payment_count
FROM orders o
LEFT JOIN payment_counts pc ON o.order_id = pc.order_id
EOF

sqlws check --schema schema.toml order_report.sql
```

### 3. Or run the repository fixtures directly

If you cloned the repository, test all three stages of the join-fanout progression in a single batch from the repository root:

```sh
cargo run --bin sqlws -- check \
  --schema crates/cli/tests/fixtures/schema.toml \
  crates/cli/tests/fixtures/failing_left_join_fanout.sql \
  crates/cli/tests/fixtures/failing_grouped_order_totals.sql \
  crates/cli/tests/fixtures/passing_order_totals.sql
```

Expect exit code `1` for this mixed batch: the first two fixtures double-count revenue (raw `LEFT JOIN` fanout, then `GROUP BY` over the fanned-out join), while `passing_order_totals.sql` passes all three laws and exits `0` when run on its own.

---

## Bugs It Catches

`sqlws` ships eight query laws (`unique`, `not_null`, `preserves_sum`, `preserves_count`, `at_most_once`, `at_least_once`, `no_overlap`, and `finite`) with PostgreSQL 16 semantics for `date`, `timestamp`, `timestamptz`, exact `numeric`, and `opaque` columns.

### Grand total passes while per-key rows are wrong (`by = ...`)

A whole-table row count or sum passes even when rows end up under the wrong key. Compare `preserves_count(orders)` against `preserves_count(orders, by = order_id)` when a projection swaps columns:

```sql
-- @law preserves_count(orders)
-- @law preserves_count(orders, by = order_id)
SELECT amount AS order_id, amount
FROM orders
```

```text
==> swapped_key.sql (bound: 3)
PASS  preserves_count(public.orders)  [proven up to 3 rows/table]
FAIL  preserves_count(public.orders, by = order_id)  [counterexample found: 1 input row]
  Violation: key order_id = 0: COUNT(*) = NULL, COUNT(*) FROM public.orders = 1
```

One order row `(order_id = 0, amount = 1)` outputs `(order_id = 1, amount = 1)`. Total row count matches (`1 = 1`), so the unkeyed law passes, while `by = order_id` fails immediately. When input and output column names differ, write `by = (input_key -> output_key)` (or multiple pairs). `by` works on `preserves_sum`, `preserves_count`, `at_most_once`, and `at_least_once`.

### Intentional `WHERE` filter vs downstream join fanout (`filtered = true`)

Most production queries filter rows intentionally. Adding `filtered = true` tells `sqlws` to compare against the `orders` rows that pass the query's top-level `WHERE` conditions on `orders`, while still catching fanout or accidental row loss from joins:

```sql
-- @law preserves_sum(orders.amount -> total_amount, filtered = true)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
WHERE o.amount > 0
```

```text
FAIL  preserves_sum(public.orders.amount -> total_amount, filtered = true)  [counterexample found: 4 input rows]
  Violation: SUM(total_amount) = 3, SUM(public.orders.amount) (filtered) = 2
```

Remove the fanout join (keeping `WHERE o.amount > 0`), and the same law passes with exit `0`. `filtered = true` works on `preserves_sum`, `preserves_count`, `at_most_once`, and `at_least_once`.

### Empty tables turning `NOT NULL` aggregates into `NULL` (`not_null`)

Even when `orders.amount` is `NOT NULL`, SQL `SUM` over zero rows evaluates to `NULL`:

```sql
-- @law not_null(total_amount)
SELECT SUM(o.amount) AS total_amount
FROM orders o
```

```text
==> empty_sum.sql (bound: 3)
FAIL  not_null(total_amount)  [counterexample found: 0 input rows]
  Violation: total_amount is NULL
  Input table: public.orders (0 rows)
  Query output (1 row)
  ┌──────────────┐
  │ total_amount │
  ╞══════════════╡
  │ <NULL>       │
  └──────────────┘
```

### Overlapping billing, pricing, or schedule windows (`no_overlap`)

Verify that half-open `[start, end)` intervals never collide within a key group (`date`, `timestamp`, `timestamptz`, `int`, or `numeric`):

```sql
-- @law no_overlap(starts_at, ends_at, by = plan_id)
SELECT plan_id, starts_at, ends_at, price
FROM price_windows
```

```text
FAIL  no_overlap(starts_at, ends_at, by = plan_id)  [counterexample found: 2 input rows]
  Violation: key plan_id = 7: [starts_at, ends_at): [1999-12-31 23:59:59.999998+00, 2000-01-01 00:00:00+00) overlaps [1999-12-31 23:59:59.999999+00, 2000-01-01 00:00:00.000001+00)
```

### PostgreSQL `numeric` `NaN` and `Infinity` (`finite`)

PostgreSQL `numeric` columns accept `NaN` even when declared `NOT NULL` with a precision and scale (`numeric(5,0)`), and unconstrained `numeric` columns also accept `Infinity` and `-Infinity`:

```sql
-- @law preserves_sum(stock.quantity -> quantity)
SELECT item_id, quantity
FROM stock
WHERE quantity + 1 > quantity
```

With `quantity` declared `int`, the law passes. Declared `numeric(5,0)`, `sqlws` finds a 1-row counterexample where `quantity = NaN` (`NaN + 1` is `NaN`, and `NaN > NaN` is false, so the row disappears):

```text
FAIL  preserves_sum(public.stock.quantity -> quantity)  [counterexample found: 1 input row]
  Violation: SUM(quantity) = NULL, SUM(public.stock.quantity) = NaN
```

If your data forbids `NaN` and infinities, declare a `finite` axiom on `stock.quantity` in `schema.toml`, or assert `-- @law finite(col)` on query output columns.

---

## Daily Workflow

Writing `schema.toml` by hand for a production database and remembering to run a CLI command manually are the two quickest ways a static verifier gets abandoned. `sqlws` ships tools for both.

### Pull `schema.toml` directly from PostgreSQL

Never hand-transcribe your schema. Download [`introspect.sql`](https://github.com/iankressin/sqlws/tree/main/skills/sqlws-schema) and run it in a read-only transaction against your local or staging PostgreSQL database:

```sh
curl -fsSLO https://raw.githubusercontent.com/iankressin/sqlws/main/skills/sqlws-schema/introspect.sql
psql "$DATABASE_URL" -X -f introspect.sql -o schema.toml
```

Scope it to the tables or schemas you care about:

```sh
psql "$DATABASE_URL" -X -v tables='orders,payments' -f introspect.sql -o schema.toml
psql "$DATABASE_URL" -X -v schemas='app,billing' -f introspect.sql -o schema.toml
```

The script runs inside `BEGIN TRANSACTION READ ONLY` against `pg_catalog`:

* Writes only constraints PostgreSQL enforces, so proofs never rely on guessed axioms.
* Maps types `sqlws` does not model (`uuid`, `jsonb`, `inet`, enums, arrays) to `opaque` rather than `text`.
* Copies `[session]` settings (`time_zone`, `date_order`, `search_path`) and appends a `# Notes` block listing every constraint, partial index, or view it left out.

The [`skills/sqlws-schema`](https://github.com/iankressin/sqlws/tree/main/skills/sqlws-schema) folder is also an agent skill. Copy it into `.claude/skills/` or `~/.claude/skills/` (or your coding agent's skills directory) and ask your agent to generate or refresh `schema.toml`.

### Check queries on save in your editor (`sqlws-lsp`)

`sqlws` ships a standalone language server (`sqlws-lsp`) with zero Z3 dependency for editing features, calling your installed `sqlws` binary whenever you save a query:

* Syntax highlighting for directives, completion after `-- @` and `-- @law `, and live parse/schema diagnostics while typing.
* Inline inlay hints beside each `-- @law` showing `Proven up to 3 rows/table` or failure summaries on save.
* Hover (`K`) over any law to read its syntax, an example, and the full counterexample input/output tables without leaving your buffer.
* Automatic discovery of the nearest `schema.toml` walking up to your repository root. Files without `-- @law` comments stay quiet.

Install the language server:

```sh
cargo install --locked --git https://github.com/iankressin/sqlws sqlws-lsp
```

(From a local clone, run `cargo install --locked --path crates/lsp`.)

For Neovim 0.11+, drop [`editors/nvim/sqlws.lua`](https://github.com/iankressin/sqlws/blob/main/editors/nvim/sqlws.lua) into your config (or `:source editors/nvim/sqlws.lua` to try it for one session). For other stdio LSP editors and custom `schemaPath` / `sqlwsPath` overrides, see [`docs/lsp.md`](https://github.com/iankressin/sqlws/blob/main/docs/lsp.md).

### Gate pull requests in CI

Start small: annotate the 3 to 5 queries in your codebase where silent bugs cost the most (revenue reports, billing rollups, ledger sums, pricing windows). Because `-- @law` comments are ignored by PostgreSQL, you check the exact `.sql` files your app runs:

```sh
sqlws check --schema schema.toml queries/*.sql
```

`sqlws` validates every file before solving, runs verification in parallel, and preserves file order in output. Add it to GitHub Actions (passing `READ_ONLY_GITHUB_TOKEN` avoids GitHub's unauthenticated API rate limit when downloading prebuilt `libz3` on shared runners):

```yaml
name: Verify SQL laws
on: [pull_request]

jobs:
  sqlws:
    runs-on: ubuntu-latest
    env:
      READ_ONLY_GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
    steps:
      - uses: actions/checkout@v4
      - run: rustup toolchain install 1.93.0 --profile minimal && rustup default 1.93.0
      - run: cargo install --locked sqlws
      - run: sqlws check --schema schema.toml queries/*.sql
```

Pass `--format json` when you want to feed results into custom CI checks or PR comments.

### Pair with coding agents

Coding agents write plausible SQL quickly, and join fanout, `NULL` aggregates, or `numeric` `NaN` bugs slip past small test fixtures. Add `sqlws` to the agent's edit loop:

1. Generate or refresh `schema.toml` with [`skills/sqlws-schema`](https://github.com/iankressin/sqlws/tree/main/skills/sqlws-schema).
2. Instruct your agent (in `AGENTS.md` or `CLAUDE.md`) to annotate queries it writes or edits with `-- @law` invariants and run `sqlws check --schema schema.toml --format json <query.sql>`.
3. On exit `1`, the JSON report hands the agent the exact violating rows and output table so it can repair the SQL before you review the diff. On exit `2`, `miette` diagnostics point to the offending line and span.

---

## Reference

### CLI Usage & Exit Codes

```sh
sqlws check --schema <PATH> [--bound <N>] [--format text|json] <QUERIES>...
```

Flags and query file paths can appear in any order (queries are passed as file paths; stdin `-` is not supported). All files are parsed and validated before solving begins; any error exits `2` without printing partial results.

| Flag | Default | Purpose |
| :--- | :--- | :--- |
| `--schema <PATH>` | required | Path to `schema.toml`. |
| `--bound <N>` | `3` | Max rows per base table (`N >= 1`). Precedence: `--bound` > `-- @bound` > `schema.toml` `max_bound` > `3`. |
| `--format <FMT>` | `text` | `text` for human-readable tables, `json` for CI, editors, and scripts. |

| Exit Code | Meaning |
| :--- | :--- |
| `0` | Every declared law was proven up to the active bound. |
| `1` | At least one law was violated (counterexample printed). |
| `2` | Invalid schema/directives, unsupported SQL construct, IO error, or solver error. |

### JSON Output

`--format json` prints one object, `{"schema": <path>, "files": [...]}`. Each file has `query`, `bound`, and `results`. Each result has three keys:

| Key | Value |
| :--- | :--- |
| `label` | `{"law": "preserves_sum", "text": "preserves_sum(public.orders.amount -> total_amount)", "part_of": null, "on": null}`. `text` is the label the text output prints. |
| `outcome` | `{"Proven": {"bound": 3, "uses": []}}` or `{"Violated": {"counterexample": {"inputs": {...}, "output": {...}}, "witness": {"probe": 0, "row": {"cells": [...]}}}}`. `inputs` maps each table in scope for this law to `{"columns", "rows"}`. `witness.row` is the row of probe `probe` that breaks the law. |
| `violation` | The line the text output prints after `Violation:`, or `null` when the law holds. |

### Query Directives (`-- @law`, `-- @bound`)

Directives must use `--` line comments and appear before the SQL statement (`/* ... */` block comments and trailing directives are rejected). Every query file must declare at least one `-- @law`. A `-- @law` declaration whose argument list opens `(` on the `@law` line may span contiguous `--` comment lines until its matching `)`.

<!-- laws:begin -->
| Directive | Semantics |
| :--- | :--- |
| `-- @law unique(columns[, nulls_distinct = true])` | No two output rows collide on `columns`. Defaults to `nulls_distinct = false`, meaning `NULL`s collide (`IS NOT DISTINCT FROM`), the opposite of PostgreSQL's default `UNIQUE`. |
| `-- @law not_null(column)` | Output column `column` is never `NULL`. |
| `-- @law preserves_sum([input_schema.]input_table.input_column -> output_column[, by = (a -> b)][, filtered = true])` | `COALESCE(SUM(input_table.input_column), 0) = COALESCE(SUM(output_column), 0)` where the input side sums the raw base table. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the equality holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone are summed; a condition that reads another table excuses nothing, and the query must read `input_table` once. Unqualified `input_table.input_column` resolves through `[session].search_path`; `input_schema.input_table.input_column` binds directly (double-quoted identifiers supported; 4-part catalog-qualified names exit `2`). Each summed column must be `int` or `numeric`, in any combination; an `int` total is compared as `numeric` against a `numeric` one. |
| `-- @law preserves_count([input_schema.]input_table[ -> output_column][, by = (a -> b)][, filtered = true])` | The output has as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` equals that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the count holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s. |
| `-- @law no_overlap(start, end[, by = (a, b)])` | No two output rows share overlapping half-open `[start, end)` ranges. With `by = (k1, k2)` (or `by = key`), ranges are checked within each key group, and `NULL` keys form one group (`IS NOT DISTINCT FROM`). An empty range `[x, x)`, an inverted range (`start > end`), and a range with a `NULL` bound overlap nothing. `start` and `end` must have compatible orderable types (`int`/`numeric`, `date`, `timestamp`, or `timestamptz`). |
| `-- @law at_most_once([input_schema.]input_table[ -> output_column][, by = (a -> b)][, filtered = true])` | The output has at most as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at most that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s. |
| `-- @law at_least_once([input_schema.]input_table[ -> output_column][, by = (a -> b)][, filtered = true])` | The output has at least as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s. |
| `-- @law finite(column)` | `numeric` output column `column` is never `NULL`, `NaN`, `Infinity` or `-Infinity`. |
<!-- laws:end -->

`-- @bound N` overrides `max_bound` from `schema.toml` for this file (`N >= 1`).

### Schema & Axioms (`schema.toml`)

Unknown keys are rejected (`deny_unknown_fields`). Top-level keys are `tables` (required, non-empty), `axioms` (optional), `max_bound` (optional, default `3`), and `session` (optional: `time_zone`, `date_order`, and `search_path`; see [Dates & Times](#dates--times)). Every `[[tables]]` entry accepts an optional `schema` field defaulting to `"public"`, so tables sharing a bare name in different schemas (such as `billing.orders` and `public.orders`) can coexist.

Columns support `int`, `bool`, `text`, `numeric`, `numeric(p)`, `numeric(p,s)` (precision `1..=1000`, scale `-1000..=1000`; see [Exact Numerics](#exact-numerics-numeric)), `date`, `timestamp`, `timestamptz`, and `opaque` (see [Opaque Columns](#opaque-columns-opaque)), with `nullable = true` by default. Express a primary key as `nullable = false` plus a `unique` axiom. Schema, table, and column names keep their exact case from `schema.toml`, while unquoted SQL identifiers are lowercased, so quote mixed-case or dotted names in SQL.

| Axiom `kind` | Required fields | Optional fields & behavior |
| :--- | :--- | :--- |
| `unique` | `table`, `columns` | `schema` (default `"public"`), `nulls_distinct` (default `false`). Forbids duplicate keys across rows of the table. |
| `not_null` | `table`, `column` | `schema` (default `"public"`). Forbids `NULL` in the column (equivalent to `nullable = false`). |
| `foreign_key` | `child_table`, `child_column`, `parent_table`, `parent_column` | `child_schema`, `parent_schema` (both default `"public"`). Non-null child values must match a non-null parent value of the same type. `NULL` child values satisfy the key; parent uniqueness is not implied. |
| `preserves_sum` | `input_table`, `input_column`, `output_table`, `output_column` | `input_schema`, `output_schema` (both default `"public"`), `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["customer_id", "cust"]]`). `COALESCE(SUM(output_column), 0)` over `output_table` equals `COALESCE(SUM(input_column), 0)` over `input_table`, whole-table or per `by` key group. `filtered = true` is rejected. |
| `preserves_count` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["block_hash", "hash"]]`). `output_table` has as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` equals that row count, whole-table or per `by` key group. `filtered = true` is rejected. |
| `no_overlap` | `table`, `start`, `end` | `schema` (default `"public"`), `by` (array of column names, e.g. `by = ["token", "interval"]`). No two rows in the same `by` key group (`NULL` keys form one group) have overlapping half-open `[start, end)` ranges. Empty `[x, x)`, inverted (`start > end`), and `NULL`-bounded ranges overlap nothing. |
| `at_most_once` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["symbol", "token"]]`). `output_table` has at most as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` is at most that row count, whole-table or per `by` key group. `filtered = true` is rejected. |
| `at_least_once` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["symbol", "token"]]`). `output_table` has at least as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count, whole-table or per `by` key group. `filtered = true` is rejected. |
| `finite` | `table`, `column` | `schema` (default `"public"`). The `numeric` column never holds `NULL`, `NaN`, `Infinity` or `-Infinity`. |

### Supported SQL Subset

Queries are parsed with PostgreSQL syntax (`sqlparser`'s `PostgreSqlDialect`) and lowered through an explicit allow-list. Anything outside the subset exits `2` with a source-spanned diagnostic instead of being silently approximated into a false proof.

| Supported | Explicitly Rejected (Exit 2) |
| :--- | :--- |
| Single `SELECT` statement with `FROM`, including 2-part `schema.table`, 3-part `schema.table.column`, and `schema.table.*` | `UNION`/`INTERSECT`/`EXCEPT`, `VALUES`, non-`SELECT`, 3-part catalog-qualified table names (`database.schema.table`, `database.schema.table.col`, `database.schema.table.*`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path` |
| `WITH` CTEs, including chained, nested, and self-joined CTEs; unqualified `FROM t` matches a visible CTE before `[session].search_path`, while schema-qualified `FROM s.t` bypasses CTEs and `search_path` to read the base table; `[NOT] MATERIALIZED` is accepted and ignored | `WITH RECURSIVE`, CTE column lists `name(a, b)`, a CTE name declared twice in one `WITH` |
| `INNER JOIN` and `LEFT [OUTER] JOIN` with `ON`, `USING (...)`, or `USING (...) AS alias` (including chained joins, self-joins with aliases, and cross-schema joins on shared bare table names such as `billing.orders JOIN public.orders`, where unqualified `orders.col` is rejected as ambiguous) | `RIGHT`/`FULL`/`CROSS` joins, comma joins, `NATURAL JOIN`, subqueries in `FROM` |
| `WHERE`, `SELECT [DISTINCT]`, `*` / `t.*` / `s.t.*`, expressions with `AS alias` | `ORDER BY`, `LIMIT`/`OFFSET`, `FETCH`, `HAVING`, `WINDOW`/`OVER`, `QUALIFY`, `DISTINCT ON` |
| `GROUP BY` on plain column references; `COUNT(*)`, `COUNT(col)`, `SUM(col)` on `int` or `numeric` | `GROUP BY` expressions, `FILTER`, `DISTINCT` inside aggregates, nested aggregates, other aggregates (`AVG`, `MIN`, `MAX`), non-aggregate functions, qualified function names (`pg_catalog.sum`) |
| `=`, `!=`/`<>`, `+`, `-`, unary `-`, `AND`, `OR`, `NOT`, `IS [NOT] NULL`; `<`, `<=`, `>`, `>=` on `int`, `numeric`, `date`, `timestamp`, `timestamptz` | `*`, `/`, `%`, `IN`, `LIKE`, `CASE`, `COALESCE`, scalar subqueries, `real`/`double precision` values, ordering on `text`, `bool` or `opaque`, string literals compared with `opaque` columns |
| `x [NOT] BETWEEN a AND b` | |
| Date/time literals: `DATE '…'`, `TIMESTAMP[(p)] '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH[OUT] TIME ZONE '…'`, `'…'::type`, `CAST('…' AS type)`, typed `NULL` (`NULL::date`, `CAST(NULL AS int)`) | Other literal casts (`'5'::int`, `1.5::text`), casts of a column to another type, qualified type names (`pg_catalog.date`), `INTERVAL` and date/time arithmetic, `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP`, `date_trunc`, `EXTRACT`, `time`/`timetz` |
| Numeric literals: `1.5`, `.5`, `5.`, `1e3`, `1_000.5`, integers beyond `bigint`, `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric)`, `NUMERIC '…'`/`DECIMAL '…'`/`DEC '…'`, `int` ↔ `numeric` literal casts (`5::numeric`, `1.5::int`), typed `NULL` (`NULL::numeric(10,2)`) | Casts between `numeric` and `bool` or date/time types |
| `elem <@ range` and `range @> elem` over a constant `daterange`/`tsrange`/`tstzrange` | Range-typed columns, range bounds that reference columns, range-to-range operators, `numrange` |

### Dates & Times

`date`, `timestamp`, and `timestamptz` columns follow PostgreSQL 16 semantics, including `-infinity`/`infinity`, constant `daterange`/`tsrange`/`tstzrange` containment (`<@` and `@>`), bundled IANA time zones (release 2026f), and daylight-saving transitions:

```sql
-- @law unique(open_time)
-- @law not_null(open_time)
SELECT token, open_time, close_time, open, high, low, close
FROM analytics.int_binance_token_prices
WHERE token = 'BTC'
  AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')
```

With a `unique` axiom on `(token, open_time)` both laws pass. Without it, `unique(open_time)` fails with two `BTC` rows that both open at `2026-11-01 00:00:00+00`.

Configure session-dependent resolution in `[session]` inside `schema.toml`:

```toml
[session]
time_zone = "UTC"          # default
date_order = "MDY"         # default
search_path = ["public"]   # default
```

| Key | Default | Accepted values | Affects |
| :--- | :--- | :--- | :--- |
| `time_zone` | `"UTC"` | `UTC` and its aliases (`GMT`, `Z`, `Zulu`, `Etc/UTC`, `Universal`, ...), an ISO 8601 offset such as `"+05:30"` or `"-08"` (positive is east of UTC), a bare number of hours east (`"5.5"`), an IANA zone name (`"America/Sao_Paulo"`), or a POSIX zone spec (`"UTC+05"`, `"EST5EDT"`; positive is *west* of UTC, as in PostgreSQL) | `timestamptz` literals without an explicit zone, and implicit conversions between `timestamptz` and `date`/`timestamp` |
| `date_order` | `"MDY"` | `"MDY"`, `"DMY"`, `"YMD"` | Field order of ambiguous numeric dates such as `03/02/2026` |
| `search_path` | `["public"]` | List of concrete schema names; `[]` is allowed (requiring every base table reference to be schema-qualified); `"$user"`, empty strings, and NUL bytes are rejected (exit `2`) | Unqualified table lookups in `FROM`/`JOIN` (after in-scope CTEs) and the input table of `-- @law preserves_sum`, `preserves_count`, `at_most_once` and `at_least_once`; never changes which schema a `[[tables]]` or `[[axioms]]` entry belongs to |

<details>
<summary>Full PostgreSQL 16 temporal domain, DST rules, literals, typed NULL, ranges, and unsupported constructs</summary>

**Value domain.** Values use PostgreSQL's storage representation, so every input cell ranges over exactly the values PostgreSQL can store:

| Type | Stored as | Finite range | Special values |
| :--- | :--- | :--- | :--- |
| `date` | Days since 2000-01-01 | `4714-11-24 BC` to `5874897-12-31` | `-infinity`, `infinity` |
| `timestamp` | Microseconds since 2000-01-01 00:00:00, wall clock | `4714-11-24 00:00:00 BC` to `294276-12-31 23:59:59.999999` | `-infinity`, `infinity` |
| `timestamptz` | Microseconds since 2000-01-01 00:00:00 UTC, an instant | Same as `timestamp`, read in UTC | `-infinity`, `infinity` |

Calendar math is proleptic Gregorian, as in PostgreSQL. Column precision is not modelled: declare a `timestamp(3)` column as `timestamp`, and it ranges over every microsecond, which only widens the set of databases a proof covers.

**Sign convention and session scope.** Offsets with a leading sign use the ISO 8601 sign. PostgreSQL reads `SET TimeZone = '+05:30'` as a POSIX zone 5:30 *west* of UTC; write that session as `time_zone = "-05:30"`. Session-dependent literals and unqualified table names are resolved statically, so a proof holds for the configured session only.

**Named time zones.** Zone names resolve through the bundled IANA time zone database (release 2026f); the host's `zoneinfo` is never read, so a verdict does not depend on the machine. An unknown `time_zone` exits `2` when the schema loads. Daylight-saving changes follow PostgreSQL:

* A wall-clock time skipped by a spring-forward change or repeated by a fall-back change denotes the *later* of its two instants (`TIMESTAMPTZ '2026-03-08 02:30'` under `America/New_York` is `07:30+00`).
* A `date` or `timestamp` column compared with a `timestamptz` value is converted per row through the zone, as PostgreSQL does. `sqlws` lowers that to the exact set of wall-clock values whose instant satisfies the comparison, which around a spring-forward gap can be two windows: under `America/New_York`, `logged_at >= TIMESTAMPTZ '2026-03-08 07:00+00' AND logged_at < TIMESTAMPTZ '2026-03-08 07:30+00'` holds for `02:00 <= logged_at < 02:30` and for `03:00 <= logged_at < 03:30`.
* Past a zone's last scheduled change its rules repeat every 400 years, and before its first change its local mean time applies, as in PostgreSQL.

A PostgreSQL server uses its own copy of the tzdb, which can be older or newer than 2026f. Where the two disagree, `sqlws` follows 2026f (for example, the `postgres:16` image ships 2026c, which still has Cuba changing clocks in November 2026).

**Literals and casts.** Every PostgreSQL date/time input form for the three types is accepted, with the result PostgreSQL 16 gives under the configured session: ISO 8601 (`2026-11-01`, `2026-11-01T10:00:00.5Z`, `20261101T100000`), a date with a zone and no time (`2026-11-01+00`), month names (`November 1, 2026`, `1-Nov-2026`), `date_order`-dependent numeric dates (`11/01/2026`), day of year (`2026.305`), Julian days (`J2461346`), `AM`/`PM`, `BC`/`AD`, `24:00:00`, numeric offsets (`-8`, `-08:00`, `+05:30:15`), `Z`/`UTC`/`GMT`, the abbreviations of PostgreSQL's `Default` set (`EST`, `PDT`, `CET`, and date-dependent ones such as `MSK`, which take the offset the zone used them with at that date), IANA zone names (`'2026-11-01 00:00 America/Sao_Paulo'`), POSIX zone specs (`'2026-11-01 00:00 UTC+05'`), and `epoch`, `infinity`, `-infinity`. Clock-dependent inputs (`now`, `today`, `tomorrow`, `yesterday`) exit `2`.

Write literals as typed literals (`DATE '…'`, `TIMESTAMP '…'`, `TIMESTAMP(3) '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH TIME ZONE '…'`, `TIMESTAMP WITHOUT TIME ZONE '…'`) or as casts of string literals (`'…'::date`, `CAST('…' AS timestamptz)`). A literal can also be cast from one temporal type to another (`DATE '2026-11-01'::timestamp`), and a precision `p` rounds the literal as PostgreSQL does. Casting a column to its own type is a no-op; casting it to any other type exits `2`.

**Typed `NULL`.** `NULL::type` and `CAST(NULL AS type)` keep their type, as in PostgreSQL, for `int` (`smallint`, `integer`, `bigint`, `int2`/`int4`/`int8`), `bool`, `text`, `varchar[(n)]`, `numeric[(p[,s])]` (also `decimal`, `dec`), `date`, `timestamp[(p)]`, and `timestamptz`. `SELECT NULL::date AS d` projects a nullable `date` column, `NULL::date = '2026-11-01'` reads the string as a `date`, and a typed `NULL` range bound is unbounded while still requiring a type the range accepts. Casts of a typed `NULL` follow PostgreSQL's explicit casts (`NULL::text::date` is a `date`); a pair PostgreSQL cannot cast, such as `NULL::int::date`, exits `2` with `cannot cast type INT to DATE`. `int` to `bool` exits `2` as well because PostgreSQL casts only a 4-byte integer to `boolean`, and `sqlws` `int` does not track width. Other types (`real`, `char`, `json`, ...) are rejected.

**Comparisons and coercion.** Both operands of a comparison must have the same type (except `int` with `numeric`, see [Exact Numerics](#exact-numerics-numeric)), with PostgreSQL's literal resolution on top:

* An untyped string literal takes the type of the temporal operand it is compared with, so `seen_at >= '2026-11-01'` reads the literal as `timestamptz`.
* A literal of another temporal type compared with a column follows PostgreSQL's implicit casts `date` → `timestamp` → `timestamptz` through the session `time_zone`. `sqlws` folds the conversion into the literal, or rewrites the comparison when PostgreSQL would convert the column (`date_col < TIMESTAMP '2026-11-01 12:00'` becomes `date_col <= DATE '2026-11-01'`).
* Two columns of different types, such as a `timestamp` and a `timestamptz`, are a type error.

**`BETWEEN` and ranges.** `x [NOT] BETWEEN a AND b` lowers to `x >= a AND x <= b`, wrapped in `NOT` when negated. `elem <@ range` and `range @> elem` lower to comparisons when the range is a constant: a `daterange`/`tsrange`/`tstzrange(lo, hi[, '[)' | '[]' | '(]' | '()'])` call or a range literal with an explicit cast (`'[2026-11-01,2026-11-08)'::tstzrange`, `'empty'::daterange`):

```text
open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')
  →  open_time >= TIMESTAMPTZ '2026-11-01 00:00:00+00' AND open_time < TIMESTAMPTZ '2026-11-08 00:00:00+00'
```

A `NULL` or omitted bound is unbounded on that side, an empty range matches no row, and a `NULL` element never matches. A lower bound above the upper bound exits `2`, because PostgreSQL raises an error for it. Range bounds that reference columns are rejected.

**Counterexample rendering.** Cells print in PostgreSQL's ISO output style: `2026-11-01` (`date`), `2026-11-01 08:00:00` (`timestamp`), `2026-11-01 00:00:00.5+00` (`timestamptz`, always in UTC whatever the session `time_zone`), `0001-12-31 BC`, `infinity`, `-infinity`. JSON output tags each cell with its type: `{"Date": "2026-11-01"}`, `{"Timestamp": "2026-11-01 08:00:00"}`, `{"TimestampTz": "2026-11-01 00:00:00+00"}`, and `{"Numeric": "12.5"}` for `numeric`.

**Not supported.** Intervals and date/time arithmetic (`event_day + 1`, `INTERVAL '1 day'`), `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP` and other clock-dependent input, `date_trunc`/`EXTRACT`, `time`/`timetz`, casts of columns to other types, range-typed columns and range-to-range operators, POSIX zone specs with explicit transition rules (`EST5EDT,M3.2.0,M11.1.0`) or a daylight-saving offset beyond 24:59:59, 3-part catalog-qualified names (`database.schema.table`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path`, and `timestamp(p)` column precision.

</details>

### Exact Numerics (`numeric`)

`numeric` columns follow PostgreSQL 16 semantics (`numeric`, `numeric(p)`, or `numeric(p,s)` in `schema.toml`; `DECIMAL` and `DEC` are SQL aliases). Money and quantity columns support comparisons, `+`, `-`, `SUM`, and `preserves_sum`, including PostgreSQL's `NaN`, `Infinity`, and `-Infinity` rules.

| Type | Finite values | Special values |
| :--- | :--- | :--- |
| `numeric(p,s)` | `u * 10^-s` for an integer `u` of at most `p` digits; `p` is `1..=1000`, `s` is `-1000..=1000` | `NaN` |
| `numeric(p)` | Same as `numeric(p,0)` | `NaN` |
| `numeric` | Up to 131072 digits before the decimal point and 16383 after | `NaN`, `Infinity`, `-Infinity` |

<details>
<summary>Full PostgreSQL 16 numeric literals, casts, coercion, rendering, and unsupported constructs</summary>

**Ordering and scale.** Scale may be negative or exceed precision: `numeric(2,-3)` holds `12000`, and `numeric(3,5)` holds `0.0012`. Equality and ordering compare values (`1.0 = 1.00`). `NaN = NaN` is true and `NaN` sorts above `Infinity` (so `NaN > 100000`); `GROUP BY`, `DISTINCT`, `unique`, and join keys use the same equality.

**Literals and casts.**

* Numeric constants `1.5`, `.5`, `5.`, `1e3`, `1.5E-3`, and `1_000.5` are `numeric`, as are integer constants outside the `bigint` range (`99999999999999999999`). Underscores also work in integer constants (`1_000`).
* String input through `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric(10,2))`, `NUMERIC '…'`, `DECIMAL '…'`, and `DEC '…'` follows PostgreSQL's `numeric_in`: surrounding whitespace, a sign, underscores between digits, an exponent, `0x`/`0o`/`0b` prefixes (`'0x1F'::numeric` is `31`), and `'NaN'`, `'Infinity'`, `'-Infinity'`, or `'inf'` (case-insensitive). Invalid input exits `2` with PostgreSQL's message, such as `invalid input syntax for type numeric: "abc"`.
* A typmod rounds half away from zero to `s` fractional digits, then checks precision: `'1.005'::numeric(10,2)` is `1.01`, `'12500'::numeric(2,-3)` is `13000`, and `'123.45'::numeric(4,2)` or `'Infinity'::numeric(5,0)` exits `2` with `numeric field overflow`.
* `int` to `numeric` is exact (`5::numeric`). `numeric` to `smallint`, `int`, or `bigint` rounds half away from zero (`2.5::int` is `3`) and exits `2` on `NaN`, infinities, and out-of-range values. Casts between `numeric` and `bool` or date/time types exit `2` (`cannot cast type NUMERIC to BOOL`).
* `NULL::numeric[(p[,s])]` and `CAST(NULL AS numeric)` are typed `NULL`s.

**Typing and coercion.**

* `+`, `-`, and unary `-` on `numeric` yield `numeric`. `NaN` absorbs every operand, `Infinity + -Infinity` is `NaN`, and an infinity absorbs finite values.
* An `int` operand combined with a `numeric` one is promoted to `numeric` (`order_id + amount` and `quantity >= order_id` are valid).
* An untyped string literal compared with, added to, or subtracted from a `numeric` operand is read as `numeric`: `amount > '1.5'`, and `1.5 + '2.5'` is `4.0`.
* `SUM(numeric)` is `numeric` and evaluates to `NULL` over zero non-`NULL` rows, even when the column is `nullable = false`.

**Counterexample rendering.** Cells print in canonical form without trailing zeros: `12.5`, `-0.001`, `NaN`, `Infinity`, `-Infinity`. Display scale is not modelled. JSON output carries the exact text, `{"Numeric": "12.5"}`.

**Not supported.** `*`, `/`, `%`, `AVG`, `round`, `trunc`, `abs`, and other numeric functions; `real`, `double precision`, and `money`; display scale; casts of columns to other types (a bare `::numeric` on a `numeric` column is a no-op; a cast with a typmod exits `2`); `numrange`; and foreign keys between `int` and `numeric` columns (leaving such an axiom out of `schema.toml` only widens the set of databases a proof covers).

</details>

### Opaque Columns (`opaque`)

`opaque` represents PostgreSQL types `sqlws` does not model (or `text`/`varchar` columns with nondeterministic collations): `uuid`, `json`, `jsonb`, `inet`, `char(n)`, `citext`, `interval`, `time`, arrays, and enums. `introspect.sql` writes these as `type = "opaque"` with a `# uuid` comment naming the original type while keeping deterministic `text`/`varchar` columns as `text`.

| Supported | Rejected (Exit 2) |
| :--- | :--- |
| `=` and `<>` between `opaque` columns, `IS [NOT] NULL`, comparison with `NULL` | Comparing an `opaque` column with a string literal: `id = '…'`, `'…' <> id`, `id BETWEEN '…' AND '…'` |
| Join keys, `GROUP BY`, `DISTINCT`, `COUNT(col)` | `<`, `<=`, `>`, `>=`, `+`, `-`, `SUM`, `preserves_sum` |
| `unique`, `not_null`, and `foreign_key` axioms; a foreign key joins two `opaque` columns; row-count and `opaque`-keyed `by` forms of `preserves_count`, `at_most_once`, and `at_least_once` (and `opaque`-keyed `by` on `preserves_sum`) | Comparing with a column of another type (`text` included); casts such as `id::text`, `NULL::opaque`, or `'…'::uuid` |

String literals are rejected on `opaque` columns because PostgreSQL parses literals through the column's input function, where multiple spellings denote one value (uppercase and lowercase `uuid`, `jsonb` key order, `inet` `'10.0.0.1'` vs `'10.0.0.1/32'`, `citext` case). Treating a `uuid` as `text` would make `id = 'a0eebc99-...' AND id = 'A0EEBC99-...'` look impossible and yield a false proof. Opaque counterexample cells render as distinct labels `v0`, `v1`, ... (JSON: `{"Opaque": "v0"}`).

---

## How Verification Works

```mermaid
flowchart LR
    S["schema.toml<br/>Tables + Axioms"] --> F["Frontend<br/>sqlparser + TOML"]
    Q["query.sql<br/>-- @law + SELECT"] --> F
    F --> IR["Relational IR<br/>Typed & Validated"]
    IR --> Z3["Z3 Solver<br/>k = 1..N rows/table"]
    Z3 -->|"UNSAT up to N"| P["PASS (exit 0)<br/>Proven up to N rows/table"]
    Z3 -->|"SAT at bound k"| C["FAIL (exit 1)<br/>Counterexample tables"]
```

For each law, `sqlws` starts with the tables read by the query and the law, then follows dependencies through the schema axioms. For example, if `payments` references `orders` through a foreign key, checking `payments` includes `orders`. Checking `orders` alone can omit `payments` because an empty child table satisfies the foreign key. Counterexamples include empty tables in scope. When replaying a counterexample, treat omitted tables as empty.

Each law is solved independently with iterative deepening (`k = 1..=max_bound`). Each table in scope gets `k` symbolic row slots with a boolean `present` guard, so bound `k` covers every valid database with `0` to `k` rows per table (including empty tables, `NULL`s, duplicate bag rows, negative integers, numeric `NaN`/infinities, and infinite dates/timestamps). Stopping at the first failing `k` guarantees a minimal-bound counterexample whenever one exists.

### Guarantees and boundaries

* Every `FAIL` is a concrete witness extracted from a Z3 model that satisfies your schema and axioms while breaking the law. Within the smallest failing bound, Z3 returns the first satisfying model without further minimizing integer magnitudes or total row count.
* A `PASS [proven up to N rows/table]` rules out every valid database with `0..=N` rows per base table. It does not rule out bugs that only appear when a table holds more than `N` rows.
* `INT` is modelled as unbounded mathematical integers (64-bit overflow is not modelled). `TEXT` and `OPAQUE` model equality only (no collation, ordering, or string length; `sqlws` does not reject equality on PostgreSQL types like `json` that lack `=`).
* Temporal and numeric values are exact over PostgreSQL's full storage range, except that session-dependent literals hold for `[session]` only, `timestamp(p)` column precision and numeric display scale are not modelled, and unsupported constructs exit `2`.

### Workspace architecture

The workspace is split into six crates with a strict one-way dependency DAG:

| Crate | Role | External Boundary |
| :--- | :--- | :--- |
| `crates/ir` | Pure domain types (`Catalog`, `RelationalExpression`, `ScalarExpression`, `Claim`, `Probe`, `ClaimResult`, `Counterexample`) and type/nullability validation. | Zero parser or solver dependencies. |
| `crates/laws` | Each law as violation queries (probes) and as a plain check over rows; the registry the frontend binds through. | Depends on `ir` only. |
| `crates/frontend` | Parses `schema.toml`, `-- @law` directives, and PostgreSQL SQL; binds laws and axioms through `laws`; lowers them into validated `ir` plans and claims. | Owns `sqlparser` and `toml`. |
| `crates/solver` | Encodes `ir` plans and claims into Z3 constraints and extracts concrete counterexamples and witness rows. | Owns `z3`. |
| `crates/cli` | CLI parsing, text/JSON rendering, exit codes, and `miette` diagnostics (`sqlws` binary). | Owns `clap`, `comfy-table`, `miette`. |
| `crates/lsp` | Standalone language server (`sqlws-lsp` binary) for directive highlighting, completion, hover, inlay hints, and check-on-save via `sqlws --format json`. | Depends on `frontend` and `ir` only; never links Z3 or the solver. |

All maps and sets across IR and solver are ordered (`BTreeMap`/`BTreeSet`) with stable Z3 symbol names (`t{i}_{table}__r{r}__present`, `t{i}_{table}__r{r}__c{j}_{col}__null`, `t{i}_{table}__r{r}__c{j}_{col}__val`), keeping SMT output deterministic across runs.

<details>
<summary>Internals: iterative deepening, Z3 symbolic encoding, relational operators, and DuckDB oracle testing</summary>

#### Iterative deepening loop

```mermaid
flowchart TD
    Start["Claims + Validated Plan + Schema"] --> Loop["k = 1"]
    Loop --> Encode["Fresh Z3 Solver<br/>Assert: Schema ∧ Plan(k) ∧ no axiom probe row ∧ some law probe row"]
    Encode --> Check{"Z3 check()"}
    Check -->|"SAT"| Extract["Extract Concrete Model<br/>(active slots only)"]
    Extract --> Fail["Violated(Counterexample, Witness)"]
    Check -->|"UNSAT"| Done{"k == max_bound?"}
    Done -->|"No"| Inc["k = k + 1"] --> Encode
    Done -->|"Yes"| Pass["Proven(max_bound)"]
    Check -->|"UNKNOWN"| Err["SolverError::SolverUnknown"]
```

#### Symbolic encoding of SQL semantics

**Nullable values (`SymVal`).** Every scalar value is a pair `(is_null: Bool, val)`:

* `INT` maps to an unbounded Z3 `Int` (linear integer arithmetic).
* `BOOL` maps to a Z3 `Bool`.
* `DATE`, `TIMESTAMP`, and `TIMESTAMPTZ` map to Z3 `Int`s counting days or microseconds since `2000-01-01`, constrained to PostgreSQL's finite range or `-infinity`/`infinity`.
* `NUMERIC` maps to a pair (`kind`, `finite`): `kind` is a Z3 `Int` in `0..=3` for `-Infinity`, finite, `Infinity`, and `NaN`, and `finite` is a Z3 `Real` fixed to `0` unless finite. `numeric(p,s)` constrains `finite` to `u * 10^-s` for a Z3 `Int` `u` of at most `p` digits (or `NaN`). Unconstrained `numeric` solves over the reals, retrying with scale `10^-16383` (and digit cap `< 10^131072`) if a model picks a non-terminating rational like `1/3`, keeping verdicts exact. Queries without numeric operands stay in pure integer arithmetic.
* `TEXT` maps to an integer ID backed by a `TextDomain`: distinct query literals receive IDs `0..n-1`, and any other ID decodes to fresh strings (`s0`, `s1`, ...), avoiding Z3's string theory.
* `OPAQUE` maps to an unconstrained Z3 `Int` ID with no literals; distinct IDs decode to `v0`, `v1`, ....

**Tables and bag semantics.** Each base table allocates `k` slots `SymRow { present, cols }` with prefix-packing symmetry breaking (`present[i+1] => present[i]`). Two active slots can hold identical column values, preserving SQL multiset (bag) semantics until an explicit `DISTINCT` runs.

**Three-valued (Kleene) logic.**

* `is_true(b) = ¬b.is_null ∧ b.val`, `is_false(b) = ¬b.is_null ∧ ¬b.val`.
* `AND` yields `FALSE` if either side is definitely false, `TRUE` if both are definitely true, and `UNKNOWN` otherwise (`OR` is its dual; `NOT` preserves `is_null` and negates `val`).
* Comparisons and arithmetic yield `NULL` when either operand is `NULL`. `IS NULL` and `IS NOT NULL` always return non-null booleans.
* `WHERE` and `ON` predicates use `is_true(pred)`, filtering out `UNKNOWN`.
* `GROUP BY`, `DISTINCT`, and `unique(..., nulls_distinct = false)` compare via `IS NOT DISTINCT FROM`: `(a.is_null ∧ b.is_null) ∨ (¬a.is_null ∧ ¬b.is_null ∧ a.val = b.val)`.

**Purely structural relational operators.** Operators transform input slot vectors into output slot vectors with updated `present` guards without asserting global side constraints:

| IR Operator | Output Slots | Encoding |
| :--- | :--- | :--- |
| `Scan` | `k` | Reuses base table slots, qualifying columns under the table alias when aliased or `schema.table` otherwise. |
| `Filter` | `n` | `present' = present ∧ is_true(pred)`. |
| `Project` | `n` | Same `present` flags; evaluates each projection expression per slot (no deduplication). |
| `Inner Join` | `n × m` | Cross product with `present = l.present ∧ r.present ∧ is_true(on)`. |
| `Left Join` | `n × (m + 1)` | For each left row: `m` match slots (`l.present ∧ r.present ∧ is_true(on)`) plus 1 fallback slot (`l.present ∧ ¬⋁ matches`) with right columns set to typed `NULL`s. |
| `Distinct` | `n` | Slot `i` stays active iff `present_i ∧ ∀ j < i: ¬(present_j ∧ row_j ≡ row_i)` under `IS NOT DISTINCT FROM`. |
| `Aggregate` (grouped) | `n` | Slot `i` is a group representative active iff no earlier active slot `j < i` shares its group key (`IS NOT DISTINCT FROM`). Aggregates fold over the member mask for `rows[i..]`. |
| `Aggregate` (ungrouped) | `1` | Single row with `present = true`, even when all input slots are absent. |

Aggregates over member mask `m_i`: `COUNT(*)` is `Σ ite(m_i, 1, 0)`; `COUNT(c)` is `Σ ite(m_i ∧ ¬c_i.is_null, 1, 0)`; `SUM(c)` sets `is_null = ¬⋁(m_i ∧ ¬c_i.is_null)` so summing zero non-null rows yields `NULL` (with PostgreSQL `NaN`/infinity propagation on `numeric`).

**Axioms and laws as probes.** Every axiom and law compiles to relational probe plans whose rows represent violations (`not_null` filters `col IS NULL`, `finite` filters `NULL`/`NaN`/`±Infinity`, `unique` groups and keeps `COUNT(*) > 1`, `foreign_key` keeps unmatched child keys, totals laws compare totals overall or via paired grouped `LEFT JOIN` probes for `by`, and `no_overlap` uses one grouped probe for duplicate ranges plus one self-join probe for distinct overlapping ranges). The solver asserts that no axiom probe row is present and at least one law probe row is present; the first present probe row is the counterexample witness.

#### DuckDB oracle testing

`crates/solver/tests/integration/fuzz_oracle.rs` runs a bidirectional `proptest` fuzzer against DuckDB (a test-only dependency never linked into `sqlws`). Every Z3 counterexample is replayed in DuckDB to confirm the violation reproduces, and every proven law is cross-checked against 25 sampled valid datasets within the bound. Because DuckDB has a narrower max timestamp (`294247-01-10 04:00:54.775806`) and lacks `DECIMAL` `NaN`/infinities, oracle runs use `sqlws_solver::verify_in_domain` while PostgreSQL 16 `NaN`/infinity behavior and `finite` are tested against expectations recorded directly from PostgreSQL 16 and the concrete row checker. For inspecting generated constraints in Rust tests, `sqlws_solver::dump_smt2` emits deterministic SMT-LIB2 assertions.

</details>

---

## Development

Read [`CONTRIBUTING.md`](https://github.com/iankressin/sqlws/blob/main/CONTRIBUTING.md) and [`AGENTS.md`](https://github.com/iankressin/sqlws/blob/main/AGENTS.md) before opening a change. The full local gate (formatting, Clippy, rustdoc, tests, snapshot checks, and dependency policy) runs with:

```sh
just check
```

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/iankressin/sqlws/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/iankressin/sqlws/blob/main/LICENSE-MIT) at your option.
